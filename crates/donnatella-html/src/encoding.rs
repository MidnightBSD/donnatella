//! Byte-level charset declarations are interpreted before tree construction.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED};

pub struct DecodedMarkup {
    pub text: String,
    pub encoding: &'static str,
}

/// Decode the bytes of a fetched or local markup document. XML input accepts
/// its declaration in place of an HTML meta declaration.
pub fn decode_markup(bytes: &[u8], content_type: &str, xml: bool, inherited: Option<&str>) -> DecodedMarkup {
    decode_markup_with_scripting(bytes, content_type, xml, inherited, true)
}

pub fn decode_markup_with_scripting(
    bytes: &[u8], content_type: &str, xml: bool, inherited: Option<&str>, scripting: bool,
) -> DecodedMarkup {
    if let Some((encoding, skip)) = Encoding::for_bom(bytes) {
        return decoded(&bytes[skip..], encoding);
    }
    if let Some(encoding) = transport_charset(content_type.as_bytes()) {
        return decoded(bytes, encoding);
    }
    let xml = xml || bytes.strip_prefix(b"<?xml").and_then(|rest| rest.first()).is_some_and(|&byte| space(byte));
    if xml {
        return decoded(bytes, xml_encoding(bytes).unwrap_or(UTF_8));
    }
    let encoding = scan_meta_encoding(bytes, scripting)
        .or_else(|| inherited.and_then(|label| Encoding::for_label_no_replacement(label.as_bytes()))
            .filter(|encoding| encoding.is_ascii_compatible()))
        .unwrap_or_else(|| if std::str::from_utf8(bytes).is_ok() { UTF_8 } else { WINDOWS_1252 });
    let mut document = decoded(bytes, encoding);
    if bytes.windows(5).any(|name| name.eq_ignore_ascii_case(b"<meta")) {
        if let Some(head_encoding) = crate::tree::head_encoding(&document.text, scripting).filter(|&head_encoding| head_encoding != encoding) {
            // Only the final decoding reaches the caller's parser and scripts.
            document = decoded(bytes, head_encoding);
        }
    }
    document
}

fn decoded(bytes: &[u8], encoding: &'static Encoding) -> DecodedMarkup {
    DecodedMarkup {
        text: encoding.decode_without_bom_handling(bytes).0.into_owned(),
        encoding: encoding.name(),
    }
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn skip_space(input: &[u8]) -> &[u8] {
    input.trim_ascii_start()
}

fn transport_charset(content_type: &[u8]) -> Option<&'static Encoding> {
    Encoding::for_label_no_replacement(&content_type_charset_parameter(content_type)?)
}

/// Extract the charset parameter of a single Content-Type value.
pub fn content_type_charset_parameter(content_type: &[u8]) -> Option<Vec<u8>> {
    let mut rest = &content_type[content_type.iter().position(|&byte| byte == b';')? + 1..];
    while !rest.is_empty() {
        let end = rest.iter().position(|&byte| matches!(byte, b'=' | b';')).unwrap_or(rest.len());
        let name = rest[..end].trim_ascii();
        let Some(&separator) = rest.get(end) else { break };
        rest = &rest[end + 1..];
        if separator == b';' {
            continue;
        }
        let (value, tail) = mime_value(rest);
        if name.eq_ignore_ascii_case(b"charset") {
            return Some(value);
        }
        rest = tail.iter().position(|&byte| byte == b';').map_or(&[][..], |index| &tail[index + 1..]);
    }
    None
}

fn mime_value(input: &[u8]) -> (Vec<u8>, &[u8]) {
    let input = skip_space(input);
    let Some(rest) = input.strip_prefix(b"\"") else {
        let end = input.iter().position(|&byte| byte == b';').unwrap_or(input.len());
        return (input[..end].trim_ascii_end().to_vec(), &input[end..]);
    };
    let mut value = Vec::new();
    let mut iter = rest.iter().enumerate();
    while let Some((index, &byte)) = iter.next() {
        match byte {
            b'"' => return (value, &rest[index + 1..]),
            b'\\' => value.push(iter.next().map_or(byte, |(_, &escaped)| escaped)),
            _ => value.push(byte),
        }
    }
    (value, &[])
}

fn xml_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.starts_with(b"\0<\0?") {
        return Some(UTF_16BE);
    }
    if bytes.starts_with(b"<\0?\0") {
        return Some(UTF_16LE);
    }
    let declaration = bytes.strip_prefix(b"<?xml").filter(|rest| rest.first().is_some_and(|&byte| space(byte)))?;
    let end = declaration.windows(2).position(|pair| pair == b"?>")?;
    let mut attributes = Attributes::new(&declaration[..end]);
    while let Some((name, value)) = attributes.next() {
        if name == b"encoding" {
            return Encoding::for_label_no_replacement(value);
        }
    }
    None
}

fn scan_meta_encoding(mut bytes: &[u8], scripting: bool) -> Option<&'static Encoding> {
    let document_len = bytes.len();
    while let Some(start) = bytes.iter().position(|&byte| byte == b'<') {
        if document_len - bytes.len() + start >= 1024 {
            return None;
        }
        bytes = &bytes[start + 1..];
        if let Some(comment) = bytes.strip_prefix(b"!--") {
            let end = comment.windows(3).position(|window| window == b"-->")?;
            bytes = &comment[end + 3..];
            continue;
        }
        if let Some(section) = bytes.strip_prefix(b"![CDATA[") {
            let end = section.windows(3).position(|window| window == b"]]>")?;
            bytes = &section[end + 3..];
            continue;
        }
        let name = bytes.strip_prefix(b"/").unwrap_or(bytes);
        if !name.first().is_some_and(u8::is_ascii_alphabetic) {
            if bytes.first().is_some_and(|byte| matches!(byte, b'!' | b'?' | b'/')) {
                let end = bytes.iter().position(|&byte| byte == b'>')?;
                bytes = &bytes[end + 1..];
            }
            continue;
        }
        let end = name.iter().position(|&byte| space(byte) || matches!(byte, b'/' | b'>'))?;
        let start_tag = !bytes.starts_with(b"/");
        let tag = &name[..end];
        let meta = start_tag && tag.eq_ignore_ascii_case(b"meta");
        let mut attributes = Attributes::new(&name[end..]);
        let mut pragma = None;
        let mut charset = None;
        let mut content = None;
        while let Some((name, value)) = attributes.next() {
            if meta {
                if name.eq_ignore_ascii_case(b"http-equiv") {
                    pragma.get_or_insert(value.eq_ignore_ascii_case(b"content-type"));
                } else if name.eq_ignore_ascii_case(b"charset") {
                    charset.get_or_insert(value);
                } else if name.eq_ignore_ascii_case(b"content") {
                    content.get_or_insert(value);
                }
            }
        }
        bytes = attributes.rest.strip_prefix(b">")?;
        if start_tag && tag.eq_ignore_ascii_case(b"plaintext") {
            return None;
        }
        if start_tag && (
            scripting && tag.eq_ignore_ascii_case(b"noscript")
                || [b"script".as_slice(), b"style", b"title", b"textarea", b"xmp", b"iframe", b"noembed", b"noframes"]
                    .iter().any(|raw| tag.eq_ignore_ascii_case(raw))
        )
        {
            bytes = after_text_element(bytes, tag)?;
            continue;
        }
        if let Some(encoding) = encoding_from_meta(charset, content, pragma == Some(true)) {
            return Some(encoding);
        }
    }
    None
}

pub(crate) fn encoding_from_meta(
    charset: Option<&[u8]>, content: Option<&[u8]>, pragma: bool,
) -> Option<&'static Encoding> {
    let encoding = if let Some(charset) = charset {
        Encoding::for_label_no_replacement(charset)
    } else if pragma {
        content.and_then(content_charset)
    } else {
        None
    }?;
    Some(if encoding == UTF_16BE || encoding == UTF_16LE {
        UTF_8
    } else if encoding == X_USER_DEFINED {
        WINDOWS_1252
    } else {
        encoding
    })
}

fn after_text_element<'a>(input: &'a [u8], tag: &[u8]) -> Option<&'a [u8]> {
    for (index, opener) in input.windows(2).enumerate() {
        if opener != b"</" {
            continue;
        }
        let tail = &input[index + 2..];
        let Some((name, rest)) = tail.split_at_checked(tag.len()) else { continue };
        if name.eq_ignore_ascii_case(tag)
            && rest.first().is_some_and(|&byte| space(byte) || matches!(byte, b'/' | b'>'))
        {
            let mut attributes = Attributes::new(rest);
            attributes.by_ref().for_each(drop);
            return attributes.rest.strip_prefix(b">");
        }
    }
    None
}

fn content_charset(value: &[u8]) -> Option<&'static Encoding> {
    for (index, marker) in value.windows(7).enumerate() {
        if !marker.eq_ignore_ascii_case(b"charset") {
            continue;
        }
        let Some(rest) = skip_space(&value[index + 7..]).strip_prefix(b"=") else { continue };
        let rest = skip_space(rest);
        let first = *rest.first()?;
        let label = if matches!(first, b'"' | b'\'') {
            let end = rest[1..].iter().position(|&byte| byte == first)? + 1;
            &rest[1..end]
        } else {
            let end = rest.iter().position(|&byte| space(byte) || byte == b';').unwrap_or(rest.len());
            &rest[..end]
        };
        return Encoding::for_label_no_replacement(label);
    }
    None
}

/// Scan attribute syntax without expanding character references.
struct Attributes<'a> {
    rest: &'a [u8],
}

impl<'a> Attributes<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self { rest: input }
    }
}

impl<'a> Iterator for Attributes<'a> {
    type Item = (&'a [u8], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let start = self.rest.iter().position(|&byte| !space(byte) && byte != b'/')?;
        self.rest = &self.rest[start..];
        if self.rest[0] == b'>' { return None; }
        let end = self.rest.iter().enumerate().position(|(index, &byte)| {
            space(byte) || matches!(byte, b'/' | b'>') || (index != 0 && byte == b'=')
        }).unwrap_or(self.rest.len());
        let name = &self.rest[..end];
        self.rest = skip_space(&self.rest[end..]);
        let Some(value) = self.rest.strip_prefix(b"=") else { return Some((name, b"")) };
        self.rest = skip_space(value);
        if let Some(&quote @ (b'"' | b'\'')) = self.rest.first() {
            let value = &self.rest[1..];
            let Some(end) = value.iter().position(|&byte| byte == quote) else {
                self.rest = &[];
                return None;
            };
            self.rest = &value[end + 1..];
            return Some((name, &value[..end]));
        }
        let end = self.rest.iter().position(|&byte| space(byte) || byte == b'>').unwrap_or(self.rest.len());
        let value = &self.rest[..end];
        self.rest = &self.rest[end..];
        Some((name, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_precedes_http_and_http_precedes_html_meta() {
        let bytes = b"\xef\xbb\xbf<meta charset=windows-1252>\xc3\xa9";
        let decoded = decode_markup(bytes, "text/html; charset=windows-1251", false, None);
        assert_eq!(decoded.encoding, "UTF-8");
        assert_eq!(decoded.text, "<meta charset=windows-1252>é");

        let bytes = b"<meta charset=windows-1252>\xe0";
        let decoded = decode_markup(bytes, "text/html; x=\";charset=utf-8\"; CHARSET=\"windows-1251\"", false, None);
        assert_eq!(decoded.encoding, "windows-1251");
        assert!(decoded.text.ends_with('а'));
    }

    #[test]
    fn meta_prescan_honors_pragma_quoting_order_and_the_byte_limit() {
        let bytes = b"<!-- <meta charset=windows-1252> -->\
            <div title='<meta charset=windows-1252>'></div>\
            <meta content='text/html; charset=windows-1252'>\
            <META CONTENT='text/html; CHARSET = \"windows-1251\"' HTTP-EQUIV=content-type>\xe0";
        let decoded = decode_markup(bytes, "text/html; charset=unknown", false, Some("UTF-8"));
        assert_eq!(decoded.encoding, "windows-1251");
        assert!(decoded.text.ends_with('а'));

        let mut bytes = b"<head></head>".to_vec();
        bytes.resize(1024, b' ');
        bytes.extend_from_slice(b"<meta charset=windows-1251>\xe0");
        let decoded = decode_markup(&bytes, "", false, None);
        assert_eq!(decoded.encoding, "windows-1252");
        assert!(decoded.text.ends_with('à'));
        let decoded = decode_markup(&bytes[1..], "", false, None);
        assert_eq!(decoded.encoding, "windows-1251");
        assert!(decoded.text.ends_with('а'));
    }

    #[test]
    fn the_html_head_can_change_a_tentative_decoding_once() {
        let mut bytes = b"<head>".to_vec();
        bytes.resize(1200, b' ');
        bytes.extend_from_slice(b"<meta charset='&#119;indows-1251'>\
            <meta charset=windows-1252></head><p>\xe0");
        let decoded = decode_markup(&bytes, "", false, None);
        assert_eq!(decoded.encoding, "windows-1251");
        assert!(decoded.text.ends_with('а'));

        let certain = decode_markup(&bytes, "text/html; charset=windows-1252", false, None);
        assert_eq!(certain.encoding, "windows-1252");
        assert!(certain.text.ends_with('à'));
    }

    #[test]
    fn the_head_probe_observes_the_noscript_parsing_mode() {
        let bytes = b"<head><noscript><meta charset='&#119;indows-1251'></noscript></head><p>\xe0";
        let enabled = decode_markup_with_scripting(bytes, "", false, None, true);
        assert_eq!(enabled.encoding, "windows-1252");
        let disabled = decode_markup_with_scripting(bytes, "", false, None, false);
        assert_eq!(disabled.encoding, "windows-1251");
        assert!(disabled.text.ends_with('а'));
    }

    #[test]
    fn raw_text_and_cdata_cannot_supply_meta_declarations() {
        let bytes = b"<title><meta charset=windows-1251></title>\
            <script>var s = '<meta charset=windows-1251>';</script>\
            <svg><![CDATA[> <meta charset=windows-1251>]]></svg>\
            <meta charset=windows-1252>\xe0";
        let decoded = decode_markup(bytes, "", false, None);
        assert_eq!(decoded.encoding, "windows-1252");
        assert!(decoded.text.ends_with('à'));
    }

    #[test]
    fn html_meta_normalizes_special_labels_and_uses_valid_inheritance() {
        let decoded = decode_markup(b"<meta charset=utf-16be>\xc3\xa9", "", false, None);
        assert_eq!(decoded.encoding, "UTF-8");
        assert!(decoded.text.ends_with('é'));
        let decoded = decode_markup(b"<meta charset=x-user-defined>\x80", "", false, None);
        assert_eq!(decoded.encoding, "windows-1252");
        assert!(decoded.text.ends_with('€'));

        let decoded = decode_markup(b"<meta charset=bogus>\xa2", "", false, Some("windows-1253"));
        assert_eq!(decoded.encoding, "windows-1253");
        assert!(decoded.text.ends_with('Ά'));
        let decoded = decode_markup(b"\xa2", "", false, Some("UTF-16LE"));
        assert_eq!(decoded.encoding, "windows-1252");
        assert_eq!(decoded.text, "¢");
    }

    #[test]
    fn xml_uses_its_declaration_or_utf16_signature() {
        let bytes = b"<?xml version='1.0' encoding='windows-1251'?><html>\xe0</html>";
        let decoded = decode_markup(bytes, "application/xhtml+xml", true, None);
        assert_eq!(decoded.encoding, "windows-1251");
        assert!(decoded.text.ends_with("<html>а</html>"));
        let xml = "<?xml version='1.0' encoding='UTF-16LE'?><html>é</html>";
        let bytes: Vec<_> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let decoded = decode_markup(&bytes, "", true, None);
        assert_eq!(decoded.encoding, "UTF-16LE");
        assert_eq!(decoded.text, xml);
    }
}
