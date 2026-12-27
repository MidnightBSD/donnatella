//! Default subtitle and caption tracks for HTML video.

use std::time::Duration;

use donnatella_dom::{Document, NodeId};
use donnatella_net::{Client, Url};

#[derive(Debug)]
pub(super) struct Cue {
    start: u64,
    end: u64,
    text: String,
}

pub(super) fn default_track(doc: &Document, video: NodeId, origin: &Url) -> Option<Url> {
    let base = donnatella_render::resolve_document_base(doc, Some(origin)).unwrap_or_else(|| origin.clone());
    let track = doc.showing_caption_track(video)?;
    let url = base.join(doc.get_attribute(track, "src")?).ok()?;
    let allowed = match url.scheme() {
        "http" | "https" => {
            origin.scheme() == url.scheme()
                && origin.host == url.host
                && origin.port_or_default() == url.port_or_default()
                && url.username.is_empty()
                && url.password.is_none()
        }
        "file" => origin.scheme() == "file" && origin.host == url.host,
        _ => false,
    };
    allowed.then_some(url)
}

pub(super) fn fetch(url: &Url) -> Option<Vec<Cue>> {
    let client = Client {
        max_redirects: 0,
        timeout: Some(Duration::from_secs(10)),
        cookies: Some(crate::store()),
        ..Client::default()
    };
    let response = donnatella_net::fetch_with(&client, &url.to_string()).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }
    if matches!(url.scheme(), "http" | "https")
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

pub(super) fn active_text(cues: &[Cue], position_ms: u64) -> String {
    cues.iter()
        .take_while(|cue| cue.start <= position_ms)
        .filter(|cue| position_ms < cue.end)
        .map(|cue| cue.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse(input: &[u8]) -> Option<Vec<Cue>> {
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
        let text = cue_text(&block[timing_index + 1..].join("\n"));
        if !text.is_empty() {
            cues.push(Cue { start, end, text });
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vtt_and_returns_overlapping_cues_only_within_their_times() {
        let input = "\u{feff}WEBVTT sample\r\n\r\nNOTE --> ignored\r\nignore it\r\n\r\n\
            id\r\n00:00.500 --> 00:01.500 align:start\r\n<v Ada><b>One</b> &amp; two\r\n\r\n\
            00:00:01.000 --> 00:00:02.000\r\nNext line\r\nline two\r\n\r\n\
            00:02.000 --> 00:01.000\r\nbackwards\r\n\r\n\
            00:60.000 --> 01:01.000\r\nbad seconds\r\n";
        let cues = parse(input.as_bytes()).unwrap();
        assert_eq!(cues.len(), 2);
        assert_eq!(active_text(&cues, 499), "");
        assert_eq!(active_text(&cues, 500), "One & two");
        assert_eq!(active_text(&cues, 1000), "One & two\nNext line\nline two");
        assert_eq!(active_text(&cues, 1500), "Next line\nline two");
        assert_eq!(active_text(&cues, 2000), "");
        assert!(parse(b"WEBVTT_INVALID\n\n").is_none());
    }

    #[test]
    fn selects_one_default_display_track_with_the_document_base_and_origin() {
        let doc = donnatella_html::parse(
            "<base href=/assets/>
             <video id=v><track kind=chapters default src=chapters.vtt>
               <track src=other.vtt><track kind=CAPTIONS default src=en.vtt></video>
             <video id=cross><track default src=https://other.test/cross.vtt></video>
             <video id=local><track default src=file:///tmp/local.vtt></video>",
        );
        let origin = Url::parse("https://example.test/media/page.html").unwrap();
        let select = |id| default_track(&doc, doc.get_element_by_id(id).unwrap(), &origin);
        assert_eq!(
            select("v").unwrap().to_string(),
            "https://example.test/assets/en.vtt"
        );
        assert!(select("cross").is_none());
        assert!(select("local").is_none());
    }

    #[test]
    fn text_track_mode_selects_an_alternate_caption_source_without_playback() {
        use donnatella_dom::TextTrackMode;

        let mut doc = donnatella_html::parse(
            "<video id=v><track default src=en.vtt><track kind=captions src=fr.vtt></video>",
        );
        let origin = Url::parse("https://example.test/media/page.html").unwrap();
        let video = doc.get_element_by_id("v").unwrap();
        let tracks: Vec<_> = doc.media_tracks(video).collect();
        assert_eq!(default_track(&doc, video, &origin).unwrap().to_string(),
                   "https://example.test/media/en.vtt");
        doc.set_text_track_mode(tracks[1], TextTrackMode::Showing);
        assert_eq!(default_track(&doc, video, &origin).unwrap().to_string(),
                   "https://example.test/media/fr.vtt");
        doc.set_text_track_mode(tracks[0], TextTrackMode::Disabled);
        doc.set_text_track_mode(tracks[1], TextTrackMode::Hidden);
        assert!(default_track(&doc, video, &origin).is_none());
    }

}
