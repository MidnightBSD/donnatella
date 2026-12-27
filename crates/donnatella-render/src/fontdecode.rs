 //! Decoding of compressed webfont formats to sfnt (ttf/otf) so fontconfig
//! and freetype can use them. On the target systems fontconfig only applies
//! app fonts in sfnt form; woff/woff2 files register but never match.
//!
//! - **woff1** is decoded in pure Rust: parse the header and table
//!   directory, zlib-decompress each table (flate2) and rebuild the sfnt
//!   with its original table checksums and a recomputed
//!   `head.checkSumAdjustment`.
//! - **woff2** needs brotli plus glyf/loca transform reversal, which is a
//!   large spec to reimplement; when the system provides Google's
//!   `woff2_decompress` tool it is used (write temp file, run, read the
//!   .ttf it produces). Otherwise the woff2 bytes are returned unchanged
//!   and registered as-is (works on systems whose freetype reads woff2).

use std::io::Read;

/// Decode a downloaded font to sfnt bytes. Raw sfnt (ttf/otf/ttc) is
/// returned unchanged; woff1 is decoded in pure Rust; woff2 goes through
/// the system `woff2_decompress` tool when available, else is returned
/// unchanged (some freetype builds read it directly). Returns None when
/// the data is not a recognized font or decoding fails, so the caller
/// skips it.
pub fn decode_to_sfnt(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 4 {
        return None;
    }
    match &bytes[..4] {
        b"wOFF" => woff1_decode(bytes).ok(),
        b"wOF2" => Some(woff2_decode(bytes).unwrap_or_else(|| bytes.to_vec())),
        b"\x00\x01\x00\x00" | b"true" | b"OTTO" | b"ttcf" => Some(bytes.to_vec()),
        _ => None,
    }
}

/// True when the decoded/original bytes are an sfnt font (for cache
/// validation and extension choice).
pub fn sfnt_flavor(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 {
        return None;
    }
    match &bytes[..4] {
        b"\x00\x01\x00\x00" | b"true" => Some("ttf"),
        b"OTTO" => Some("otf"),
        b"ttcf" => Some("ttc"),
        _ => None,
    }
}

fn be_u16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be_u32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Decode a woff1 file to sfnt. See https://www.w3.org/TR/WOFF/
fn woff1_decode(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 44 || &bytes[..4] != b"wOFF" {
        return Err("not a woff1 file".into());
    }
    let flavor = &bytes[4..8];
    let num_tables = be_u16(bytes, 12) as usize;
    if num_tables == 0 || 44 + num_tables * 20 > bytes.len() {
        return Err("bad woff table directory".into());
    }
    struct Table {
        tag: [u8; 4],
        offset: usize,
        comp_length: usize,
        orig_length: usize,
        checksum: u32,
    }
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let at = 44 + i * 20;
        let tag: [u8; 4] = bytes[at..at + 4].try_into().unwrap();
        let offset = be_u32(bytes, at + 4) as usize;
        let comp_length = be_u32(bytes, at + 8) as usize;
        let orig_length = be_u32(bytes, at + 12) as usize;
        let checksum = be_u32(bytes, at + 16);
        if offset + comp_length > bytes.len() {
            return Err("woff table out of bounds".into());
        }
        tables.push(Table { tag, offset, comp_length, orig_length, checksum });
    }
    // The woff directory is sorted by tag, which is also the sfnt order.
    tables.sort_by_key(|t| t.tag);

    // Decompress all tables first so offsets can be computed.
    let mut data: Vec<Vec<u8>> = Vec::with_capacity(num_tables);
    for t in &tables {
        let raw = &bytes[t.offset..t.offset + t.comp_length];
        let decoded = if t.comp_length < t.orig_length {
            let mut out = Vec::with_capacity(t.orig_length);
            flate2::read::ZlibDecoder::new(raw)
                .read_to_end(&mut out)
                .map_err(|e| format!("woff table decompress: {e}"))?;
            out
        } else {
            raw.to_vec()
        };
        if decoded.len() != t.orig_length {
            return Err("woff table length mismatch".into());
        }
        data.push(decoded);
    }

    // sfnt header: flavor, numTables, searchRange, entrySelector, rangeShift.
    let entry_selector = (num_tables as f64).log2().floor() as u16;
    let search_range = 16u16 * 2u16.pow(entry_selector as u32);
    let range_shift = (num_tables as u16) * 16 - search_range;
    let mut out = Vec::new();
    out.extend_from_slice(flavor);
    put_u16(&mut out, num_tables as u16);
    put_u16(&mut out, search_range);
    put_u16(&mut out, entry_selector);
    put_u16(&mut out, range_shift);

    // Table records; data starts after the directory, 4-byte aligned.
    let directory_len = 12 + num_tables * 16;
    let mut offset = directory_len;
    let mut offsets = Vec::with_capacity(num_tables);
    for d in data.iter() {
        offsets.push(offset as u32);
        offset += d.len() + (4 - d.len() % 4) % 4;
    }
    for (i, t) in tables.iter().enumerate() {
        out.extend_from_slice(&t.tag);
        put_u32(&mut out, t.checksum);
        put_u32(&mut out, offsets[i]);
        put_u32(&mut out, t.orig_length as u32);
    }
    for d in &data {
        out.extend_from_slice(d);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    let head_at = tables
        .iter()
        .position(|t| &t.tag == b"head")
        .map(|i| offsets[i] as usize);
    recompute_checksum_adjustment(&mut out, head_at);
    Ok(out)
}

/// Set `head.checkSumAdjustment` so the whole font sums to 0xB1B0AFBA.
/// freetype ignores a wrong value, but correct fonts are better behaved.
fn recompute_checksum_adjustment(out: &mut [u8], head_at: Option<usize>) {
    let Some(head_at) = head_at else { return };
    if head_at + 12 > out.len() {
        return;
    }
    // Zero the adjustment, sum the font as big-endian u32s, then store
    // 0xB1B0AFBA - sum at head+8.
    out[head_at + 8..head_at + 12].fill(0);
    let mut sum = 0u32;
    for chunk in out.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    let adjustment = 0xB1B0_AFBAu32.wrapping_sub(sum);
    out[head_at + 8..head_at + 12].copy_from_slice(&adjustment.to_be_bytes());
}

/// Decode woff2 with the system `woff2_decompress` tool when available.
/// Returns None when the tool is missing or fails (caller falls back to
/// registering the woff2 bytes directly).
fn woff2_decode(bytes: &[u8]) -> Option<Vec<u8>> {
    woff2_decode_with(std::process::Command::new("woff2_decompress"), bytes)
}

fn woff2_decode_with(mut tool: std::process::Command, bytes: &[u8]) -> Option<Vec<u8>> {
    // A new owner-only directory for each call: nobody can plant a link or
    // swap the font, and concurrent decodes cannot collide. Removed on drop.
    let mut builder = tempfile::Builder::new();
    builder.prefix("donnatella-woff2-");
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let dir = builder.tempdir().ok()?;
    let woff2_path = dir.path().join("font.woff2");
    std::fs::write(&woff2_path, bytes).ok()?;
    if !tool.arg(&woff2_path).status().ok()?.success() {
        return None;
    }
    let result = std::fs::read(woff2_path.with_extension("ttf")).ok()?;
    Some(result).filter(|b| sfnt_flavor(b).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    #[cfg(unix)]
    fn woff2_work_files_are_private_and_removed() {
        let scripts = tempfile::tempdir().unwrap();
        let script = scripts.path().join("decompress.sh");
        let log = scripts.path().join("log");
        // stands in for woff2_decompress: echoes the input behind an sfnt tag
        // and records the permissions and name of the directory it was given
        std::fs::write(
            &script,
            format!(
                r#"out="${{1%.woff2}}.ttf"
printf '\000\001\000\000' >"$out"
cat "$1" >>"$out"
ls -ld "$(dirname "$1")" | cut -c1-10 >>'{log}'
dirname "$1" >>'{log}'
"#,
                log = log.display()
            ),
        )
        .unwrap();
        let decode = |input: &[u8]| {
            let mut tool = std::process::Command::new("sh");
            tool.arg(&script);
            woff2_decode_with(tool, input).unwrap()
        };
        assert_eq!(&decode(b"one")[4..], b"one");
        assert_eq!(&decode(b"two")[4..], b"two");
        let log = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 4, "{log}");
        assert_eq!((lines[0], lines[2]), ("drwx------", "drwx------"));
        assert_ne!(lines[1], lines[3]);
        assert!(!std::path::Path::new(lines[1]).exists());
        assert!(!std::path::Path::new(lines[3]).exists());
    }

    /// Build a synthetic woff1 with two tables (one zlib-compressed, one
    /// stored raw) around a minimal fake sfnt payload.
    fn synthetic_woff() -> Vec<u8> {
        // Repetitive so zlib actually shrinks it (a valid woff stores a
        // table raw when compression would not help).
        let head_data = b"HEAD-TABLE-DATA-0123456789abHEAD-TABLE-DATA-0123456789ab"; // 56 bytes
        let cmap_data = b"CMAP"; // 4 bytes, stored raw
        let mut head_compressed = Vec::new();
        {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(head_data).unwrap();
            head_compressed = enc.finish().unwrap();
        }
        // Directory order must be by tag: 'cmap' < 'head'.
        let num_tables = 2u16;
        let directory_len = 44 + num_tables as usize * 20;
        let cmap_at = directory_len;
        let head_at = cmap_at + cmap_data.len();
        let total = head_at + head_compressed.len();

        let mut out = Vec::new();
        out.extend_from_slice(b"wOFF");
        out.extend_from_slice(b"\x00\x01\x00\x00"); // flavor: true type
        put_u32(&mut out, total as u32); // length
        put_u16(&mut out, num_tables);
        put_u16(&mut out, 0); // reserved
        put_u32(&mut out, 0); // totalSfntSize (unused by decoder)
        put_u16(&mut out, 1); // majorVersion
        put_u16(&mut out, 0); // minorVersion
        put_u32(&mut out, 0); // metaOffset
        put_u32(&mut out, 0); // metaLength
        put_u32(&mut out, 0); // metaOrigLength
        put_u32(&mut out, 0); // privOffset
        put_u32(&mut out, 0); // privLength
        debug_assert_eq!(out.len(), 44);
        // cmap record (raw)
        out.extend_from_slice(b"cmap");
        put_u32(&mut out, cmap_at as u32);
        put_u32(&mut out, cmap_data.len() as u32); // compLength == origLength
        put_u32(&mut out, cmap_data.len() as u32);
        put_u32(&mut out, 0x11111111); // origChecksum
        // head record (compressed)
        out.extend_from_slice(b"head");
        put_u32(&mut out, head_at as u32);
        put_u32(&mut out, head_compressed.len() as u32);
        put_u32(&mut out, head_data.len() as u32);
        put_u32(&mut out, 0x22222222);
        debug_assert_eq!(out.len(), directory_len);
        out.extend_from_slice(cmap_data);
        out.extend_from_slice(&head_compressed);
        out
    }

    #[test]
    fn decodes_woff1_to_sfnt() {
        let woff = synthetic_woff();
        let sfnt = woff1_decode(&woff).expect("decode");
        // Header
        assert_eq!(&sfnt[..4], b"\x00\x01\x00\x00");
        assert_eq!(be_u16(&sfnt, 4), 2); // numTables
        assert_eq!(be_u16(&sfnt, 6), 32); // searchRange = 16 * 2^1
        assert_eq!(be_u16(&sfnt, 8), 1); // entrySelector
        assert_eq!(be_u16(&sfnt, 10), 0); // rangeShift = 2*16 - 32
        // Directory: cmap first (sorted), then head
        assert_eq!(&sfnt[12..16], b"cmap");
        assert_eq!(be_u32(&sfnt, 16), 0x11111111); // checksum preserved
        assert_eq!(be_u32(&sfnt, 24), 4); // origLength
        assert_eq!(&sfnt[28..32], b"head");
        assert_eq!(be_u32(&sfnt, 32), 0x22222222);
        assert_eq!(be_u32(&sfnt, 40), 56); // head origLength
        // Data: directory is 12 + 2*16 = 44 bytes; cmap at 44, head at 48
        assert_eq!(be_u32(&sfnt, 20), 44); // cmap offset
        assert_eq!(be_u32(&sfnt, 36), 48); // head offset (44 + 4)
        assert_eq!(&sfnt[44..48], b"CMAP");
        // The head table's bytes 8..12 hold the recomputed checkSumAdjustment,
        // so compare the regions around it.
        assert_eq!(&sfnt[48..56], b"HEAD-TAB");
        assert_eq!(&sfnt[60..76], b"ATA-0123456789ab");
        assert_eq!(sfnt.len(), 48 + 56); // 56 is already 4-aligned
        // checkSumAdjustment was written into the head table copy
        let head_at = 48;
        assert_ne!(&sfnt[head_at + 8..head_at + 12], &[0, 0, 0, 0]);
        // Whole font sums to the magic value
        let mut sum = 0u32;
        for chunk in sfnt.chunks(4) {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            sum = sum.wrapping_add(u32::from_be_bytes(word));
        }
        assert_eq!(sum, 0xB1B0_Afba);
    }

    #[test]
    fn rejects_bad_woff() {
        assert!(woff1_decode(b"wOFF").is_err());
        assert!(woff1_decode(b"not a font at all ........").is_err());
        let mut truncated = synthetic_woff();
        truncated.truncate(50);
        assert!(woff1_decode(&truncated).is_err());
    }

    #[test]
    fn dispatch_by_signature() {
        assert_eq!(decode_to_sfnt(b"\x00\x01\x00\x00rest"), Some(b"\x00\x01\x00\x00rest".to_vec()));
        assert_eq!(decode_to_sfnt(b"wOFF"), None); // too short: decode fails
        assert_eq!(decode_to_sfnt(b"garbage data here"), None);
        assert_eq!(sfnt_flavor(b"\x00\x01\x00\x00rest"), Some("ttf"));
        assert_eq!(sfnt_flavor(b"OTTO...."), Some("otf"));
        assert_eq!(sfnt_flavor(b"wOFF...."), None);
    }
}
