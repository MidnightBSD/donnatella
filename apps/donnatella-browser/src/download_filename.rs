//! Filename selection for hyperlink downloads.

pub(crate) struct SelectedFilename {
    pub(crate) name: String,
    /// Only a syntactically valid `attachment` disposition authorizes a
    /// cross-origin download; the caller checks origin and redirect policy.
    pub(crate) attachment: bool,
}

pub(crate) fn select(
    content_disposition: Option<&str>,
    download_attribute: Option<&str>,
    same_origin: bool,
    url: &str,
) -> SelectedFilename {
    let disposition = content_disposition.and_then(parse_disposition);
    let attachment = disposition.as_ref().is_some_and(|value| value.attachment);
    let header_name = disposition
        .as_ref()
        .filter(|value| value.attachment || same_origin)
        .and_then(|value| value.filename.as_deref());
    let suggested = header_name
        .filter(|name| !name.is_empty())
        .or_else(|| {
            same_origin
                .then_some(download_attribute)
                .flatten()
                .filter(|name| !name.is_empty())
        })
        .map(str::to_owned)
        .or_else(|| url_basename(url))
        .unwrap_or_default();
    SelectedFilename {
        name: sanitize(&suggested),
        attachment,
    }
}

struct Disposition {
    attachment: bool,
    filename: Option<String>,
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// Reject ambiguous duplicate names and malformed parameters, including
/// unclosed quoted strings. This also keeps invalid headers from granting
/// attachment authorization.
fn parse_disposition(header: &str) -> Option<Disposition> {
    let mut fields = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in header.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if quoted && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            quoted = !quoted;
        }
        if ch == ';' && !quoted {
            fields.push(header[start..index].trim());
            start = index + 1;
        }
    }
    if quoted || escaped {
        return None;
    }
    fields.push(header[start..].trim());
    let kind = *fields.first()?;
    if !is_token(kind) {
        return None;
    }
    let mut names = std::collections::HashSet::new();
    let mut regular = None;
    let mut extended = None;
    for field in fields.iter().skip(1) {
        let (name, value) = field.split_once('=')?;
        let name = name.trim();
        if !is_token(name) || !names.insert(name.to_ascii_lowercase()) {
            return None;
        }
        let value = value.trim();
        let value = if value.starts_with('"') {
            if !value.ends_with('"') || value.len() < 2 {
                return None;
            }
            let mut out = String::new();
            let mut escaped = false;
            for ch in value[1..value.len() - 1].chars() {
                if escaped {
                    out.push(ch);
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' || ch.is_control() {
                    return None;
                } else {
                    out.push(ch);
                }
            }
            if escaped {
                return None;
            }
            out
        } else {
            if !is_token(value) {
                return None;
            }
            value.to_owned()
        };
        if name.eq_ignore_ascii_case("filename") {
            regular = Some(value);
        } else if name.eq_ignore_ascii_case("filename*") {
            extended = decode_extended(&value);
        }
    }
    Some(Disposition {
        attachment: kind.eq_ignore_ascii_case("attachment"),
        filename: extended.or(regular),
    })
}

fn decode_extended(value: &str) -> Option<String> {
    let (charset, rest) = value.split_once('\'')?;
    let (_, encoded) = rest.split_once('\'')?;
    if !charset.eq_ignore_ascii_case("utf-8") {
        return None;
    }
    String::from_utf8(percent_decode(encoded)?).ok()
}

fn percent_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = (*bytes.get(index + 1)? as char).to_digit(16)?;
            let low = (*bytes.get(index + 2)? as char).to_digit(16)?;
            result.push(((high << 4) | low) as u8);
            index += 3;
        } else {
            result.push(bytes[index]);
            index += 1;
        }
    }
    Some(result)
}

fn url_basename(url: &str) -> Option<String> {
    let url = donnatella_net::Url::parse(url).ok()?;
    if url.scheme() == "data" {
        return None;
    }
    let name = url
        .path
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())?;
    Some(String::from_utf8_lossy(&percent_decode(name)?).into_owned())
}

fn sanitize(input: &str) -> String {
    const MAX_BYTES: usize = 240;
    let mut result = String::new();
    for ch in input.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            '_'
        } else {
            ch
        };
        if result.len() + ch.len_utf8() > MAX_BYTES {
            break;
        }
        result.push(ch);
    }
    let name = result.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    if name.is_empty() {
        "download".to_owned()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_precedence_and_cross_origin_authorization() {
        let selected = select(
            Some("ATTACHMENT; filename=old.txt; filename*=UTF-8''caf%C3%A9.txt"),
            Some("attribute.txt"),
            false,
            "https://host.test/file",
        );
        assert!(selected.attachment);
        assert_eq!(selected.name, "café.txt");
        assert_eq!(
            select(
                Some("inline; filename=header.txt"),
                Some("attr.txt"),
                true,
                "https://host.test/file"
            )
            .name,
            "header.txt"
        );
        assert_eq!(
            select(
                Some("inline; filename=header.txt"),
                Some("attr.txt"),
                false,
                "https://host.test/file"
            )
            .name,
            "file"
        );
        assert_eq!(
            select(None, Some("attr.txt"), true, "https://host.test/file").name,
            "attr.txt"
        );
    }

    #[test]
    fn malformed_headers_never_grant_attachment() {
        for value in [
            "attachment; filename=x; filename=y",
            "attachment; filename=\"bad",
            "attachment; invalid",
            "attachment; filename=x; FILENAME=y",
        ] {
            let chosen = select(
                Some(value),
                None,
                false,
                "https://host.test/a%20b.txt?query=x",
            );
            assert!(!chosen.attachment, "{value}");
            assert_eq!(chosen.name, "a b.txt");
        }
        assert_eq!(
            select(
                Some("attachment; filename=plain.txt; filename*=UTF-8''%FF"),
                None,
                false,
                "https://host.test/a"
            )
            .name,
            "plain.txt"
        );
    }

    #[test]
    fn sanitizes_one_safe_name_and_limits_utf8_length() {
        assert_eq!(sanitize("../bad\\path\0.txt"), "_bad_path_.txt");
        assert_eq!(sanitize("..."), "download");
        assert_eq!(sanitize(&"é".repeat(200)).len(), 240);
        assert_eq!(
            select(None, None, true, "https://host.test/").name,
            "download"
        );
    }
}
