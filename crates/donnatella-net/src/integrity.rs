//! Checks for script and stylesheet response metadata.
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::digest;

/// Whether a response's nosniff header permits its MIME type for this destination.
pub fn nosniff_allows(content_type: Option<&str>, nosniff: bool, script: bool) -> bool {
    if !nosniff {
        return true;
    }
    let mime = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if script {
        matches!(
            mime.as_str(),
            "application/ecmascript"
                | "application/javascript"
                | "application/x-ecmascript"
                | "application/x-javascript"
                | "text/ecmascript"
                | "text/javascript"
                | "text/javascript1.0"
                | "text/javascript1.1"
                | "text/javascript1.2"
                | "text/javascript1.3"
                | "text/javascript1.4"
                | "text/javascript1.5"
                | "text/jscript"
                | "text/livescript"
                | "text/x-ecmascript"
                | "text/x-javascript"
        )
    } else {
        mime == "text/css"
    }
}

/// Validate SRI metadata against response bytes. Opaque responses cannot be
/// integrity checked. Unsupported or malformed metadata is ignored.
pub fn integrity_allows(metadata: &str, body: &[u8], opaque: bool) -> bool {
    let mut candidates = Vec::new();
    for token in metadata.split_ascii_whitespace() {
        let token = token.split('?').next().unwrap_or("");
        let Some((name, encoded)) = token.split_once('-') else {
            continue;
        };
        let (rank, algorithm) = match name {
            "sha256" => (1, &digest::SHA256),
            "sha384" => (2, &digest::SHA384),
            "sha512" => (3, &digest::SHA512),
            _ => continue,
        };
        let normalized = encoded.replace('-', "+").replace('_', "/");
        let normalized = normalized.trim_end_matches('=');
        let padded = format!(
            "{}{}",
            normalized,
            "=".repeat((4 - normalized.len() % 4) % 4)
        );
        if normalized.is_empty()
            || !normalized
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
        {
            continue;
        }
        // A supported algorithm with a truncated digest is still a candidate.
        // Dropping it could incorrectly allow fallback to a weaker digest.
        candidates.push((rank, algorithm, STANDARD.decode(padded).ok()));
    }
    let Some(strongest) = candidates.iter().map(|c| c.0).max() else {
        return true;
    };
    if opaque {
        return false;
    }
    let mut strongest_candidates = candidates
        .iter()
        .filter(|(rank, _, _)| *rank == strongest)
        .peekable();
    let hash = digest::digest(strongest_candidates.peek().unwrap().1, body);
    strongest_candidates.any(|(_, _, value)| value.as_deref() == Some(hash.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn integrity_strongest_and_opaque() {
        let valid = "sha256-LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ=";
        assert!(integrity_allows(valid, b"hello", false));
        assert!(!integrity_allows(valid, b"hello", true));
        assert!(!integrity_allows(valid, b"other", false));
        assert!(!integrity_allows(
            &format!("{valid} sha512-YQ=="),
            b"hello",
            false
        ));
        assert!(integrity_allows("unknown-abc", b"hello", false));
        assert!(!integrity_allows(
            &format!("{valid} sha384-{}", "A".repeat(64)),
            b"hello",
            false
        ));
    }
    #[test]
    fn nosniff_mime() {
        assert!(nosniff_allows(
            Some("Text/JavaScript; charset=utf-8"),
            true,
            true
        ));
        assert!(!nosniff_allows(Some("text/plain"), true, true));
        assert!(nosniff_allows(Some("text/css"), true, false));
        assert!(!nosniff_allows(None, true, false));
        assert!(nosniff_allows(None, false, true));
    }
}
