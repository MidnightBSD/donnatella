//! WebVTT resources shared by the video player and the text-track DOM.

mod settings;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

pub use settings::{CueSettings, LINE_ALIGN, POSITION_ALIGN, Region, SCROLL, TEXT_ALIGN, VERTICAL};

use donnatella_dom::Document;
use donnatella_html::webvtt::timestamp;
use donnatella_net::{Client, Url};

#[derive(Debug)]
pub struct Cue {
    pub id: String,
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub settings: CueSettings,
    pub region: Option<Arc<Region>>,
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
    let mut regions = BTreeMap::new();
    while let Some(first) = lines.next() {
        if first.is_empty() {
            continue;
        }
        let block: Vec<_> = std::iter::once(first)
            .chain(lines.by_ref().take_while(|line| !line.is_empty()))
            .collect();
        if first.trim_end_matches([' ', '\t']) == "REGION" {
            if cues.is_empty() && !block.iter().any(|line| line.contains("-->")) {
                let region = settings::parse_region(&block[1..].join("\n"));
                if !region.id.is_empty() {
                    regions.insert(region.id.clone(), Arc::new(region));
                }
            }
            continue;
        }
        if matches!(first, "STYLE" | "NOTE")
            || first.starts_with("NOTE ")
            || first.starts_with("NOTE\t")
        {
            continue;
        }
        let timing_index = usize::from(!first.contains("-->"));
        let Some((start, end, settings_text)) =
            block.get(timing_index).and_then(|line| timing(line))
        else {
            continue;
        };
        let text = block[timing_index + 1..].join("\n");
        let id = if timing_index == 0 {
            String::new()
        } else {
            first.to_owned()
        };
        let (settings, region) = settings::parse_cue_settings(settings_text, &regions);
        cues.push(Cue {
            id,
            start,
            end,
            text,
            settings,
            region,
        });
    }
    // Stable ordering preserves file order among cues with the same start time.
    cues.sort_by_key(|cue| cue.start);
    Some(cues)
}

fn timing(line: &str) -> Option<(u64, u64, &str)> {
    let (start, rest) = line.split_once("-->")?;
    if !start.ends_with([' ', '\t']) || !rest.starts_with([' ', '\t']) {
        return None;
    }
    let start = timestamp(start.trim_end_matches([' ', '\t']))?;
    let rest = rest.trim_start_matches([' ', '\t']);
    let boundary = rest
        .find(|ch: char| ch.is_ascii_whitespace())
        .unwrap_or(rest.len());
    let (end, settings) = rest.split_at(boundary);
    let end = timestamp(end)?;
    (start < end).then_some((start, end, settings))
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
