//! WebVTT resources shared by the video player and the text-track DOM.

use std::time::Duration;

use donnatella_dom::Document;
use donnatella_net::{Client, Url};

#[derive(Debug)]
pub struct Cue {
    pub id: String,
    pub start: u64,
    pub end: u64,
    pub text: String,
}

/// Resolve a text track source without allowing a remote page or an opaque
/// iframe to use a base URL to read a local file or a different origin.
pub fn resolve_source(doc: &Document, src: &str, opaque_origin: bool) -> Option<Url> {
    if src.trim().is_empty() {
        return None;
    }
    let origin = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = crate::resolve_document_base(doc, origin.as_ref());
    let url = Url::parse_with_base(src.trim(), base.as_ref()).ok()?;
    let allowed = match url.scheme() {
        "data" => true,
        "http" | "https" => {
            !opaque_origin
                && origin.as_ref().is_some_and(|origin| {
                    origin.same_http_origin(&url)
                        && url.username.is_empty()
                        && url.password.is_none()
                })
        }
        "file" => {
            !opaque_origin
                && origin
                    .as_ref()
                    .is_some_and(|origin| origin.scheme() == "file" && origin.host == url.host)
        }
        _ => false,
    };
    allowed.then_some(url)
}

pub fn fetch(url: &Url, client: Client) -> Option<Vec<Cue>> {
    // A data URL is decoded in memory by the network crate. Limit its encoded
    // size before decoding as well as the decoded size checked by parse().
    if url.scheme() == "data" && url.path.len() > 8 * 1024 * 1024 {
        return None;
    }
    let client = Client {
        max_redirects: 0,
        timeout: Some(Duration::from_secs(10)),
        accept: Some("text/vtt,*/*;q=0.1".into()),
        ..client
    };
    let response = donnatella_net::fetch_with(&client, &url.to_string()).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }
    if matches!(url.scheme(), "http" | "https" | "data")
        && !response.header("content-type").is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/vtt"))
        })
    {
        return None;
    }
    parse(&response.body)
}

pub fn active_text(cues: &[Cue], position_ms: u64) -> String {
    cues.iter()
        .take_while(|cue| cue.start <= position_ms)
        .filter(|cue| position_ms < cue.end)
        .map(|cue| cue_text(&cue.text))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn parse(input: &[u8]) -> Option<Vec<Cue>> {
    if input.len() > 2 * 1024 * 1024 {
        return None;
    }
    let input = String::from_utf8_lossy(input);
    let input = input
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "\u{fffd}");
    let mut lines = input.split('\n').peekable();
    let signature = lines.next()?;
    if signature
        .strip_prefix("WEBVTT")
        .is_none_or(|tail| !tail.is_empty() && !tail.starts_with([' ', '\t']))
        || signature.contains("-->")
    {
        return None;
    }
    // The optional header runs through the first empty line.
    for line in lines.by_ref() {
        if line.is_empty() {
            break;
        }
    }

    let mut cues = Vec::new();
    while let Some(first) = lines.next() {
        if first.is_empty() {
            continue;
        }
        let block: Vec<_> = std::iter::once(first)
            .chain(lines.by_ref().take_while(|line| !line.is_empty()))
            .collect();
        if matches!(first, "STYLE" | "REGION" | "NOTE")
            || first.starts_with("NOTE ")
            || first.starts_with("NOTE\t")
        {
            continue;
        }
        let timing_index = usize::from(!first.contains("-->"));
        let Some((start, end)) = block.get(timing_index).and_then(|line| timing(line)) else {
            continue;
        };
        let text = block[timing_index + 1..].join("\n");
        let id = if timing_index == 0 {
            String::new()
        } else {
            first.to_owned()
        };
        cues.push(Cue {
            id,
            start,
            end,
            text,
        });
    }
    // Stable ordering preserves file order among cues with the same start time.
    cues.sort_by_key(|cue| cue.start);
    Some(cues)
}

fn timing(line: &str) -> Option<(u64, u64)> {
    let (start, rest) = line.split_once("-->")?;
    if !start.ends_with([' ', '\t']) || !rest.starts_with([' ', '\t']) {
        return None;
    }
    let start = timestamp(start.trim_end_matches([' ', '\t']))?;
    let end = timestamp(rest.split_ascii_whitespace().next()?)?;
    (start < end).then_some((start, end))
}

fn timestamp(input: &str) -> Option<u64> {
    let (time, ms) = input.split_once('.')?;
    let (prefix, sec) = time.rsplit_once(':')?;
    let (hrs, min) = match prefix.split_once(':') {
        Some((hrs, min)) if hrs.len() >= 2 => (decimal(hrs)?, min),
        Some(_) => return None,
        None => (0, prefix),
    };
    if min.len() != 2 || sec.len() != 2 || ms.len() != 3 {
        return None;
    }
    let (min, sec, ms) = (decimal(min)?, decimal(sec)?, decimal(ms)?);
    if min >= 60 || sec >= 60 {
        return None;
    }
    hrs.checked_mul(3_600_000)?
        .checked_add(min * 60_000 + sec * 1_000 + ms)
}

fn decimal(input: &str) -> Option<u64> {
    if input.bytes().all(|byte| byte.is_ascii_digit()) {
        input.parse().ok()
    } else {
        None
    }
}

/// Extract display text without treating cue markup as GTK markup or HTML.
fn cue_text(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            for tag in chars.by_ref() {
                if tag == '>' {
                    break;
                }
            }
        } else if ch == '&' {
            let entities = [
                ("amp;", '&'),
                ("lt;", '<'),
                ("gt;", '>'),
                ("nbsp;", '\u{a0}'),
                ("lrm;", '\u{200e}'),
                ("rlm;", '\u{200f}'),
            ];
            if let Some((entity, decoded)) = entities
                .iter()
                .find(|(entity, _)| chars.as_str().starts_with(entity))
            {
                out.push(*decoded);
                chars = chars.as_str()[entity.len()..].chars();
            } else {
                out.push('&');
            }
        } else {
            out.push(ch);
        }
    }
    out
}
