//! WebVTT resources shared by the video player and the text-track DOM.

mod settings;
mod style;
pub use style::{CueStyleSheet, RegionStyle, RubyAnnotation, RubyPosition, StyledText};

use std::{collections::BTreeMap, sync::Arc, time::Duration};

pub use settings::{CueSettings, LINE_ALIGN, POSITION_ALIGN, Region, SCROLL, TEXT_ALIGN, VERTICAL};

use donnatella_dom::{Document, NodeId};
use donnatella_html::webvtt::timestamp;
use donnatella_net::{Client, CorsMode, Url};

#[derive(Debug)]
pub struct Cue {
    pub id: String,
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub settings: CueSettings,
    pub region: Option<Arc<Region>>,
}

/// Active cues and their shared regions for one frame of a caption overlay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptionFrame {
    pub cues: Vec<Caption>,
    pub regions: Vec<CaptionRegion>,
    pub document_styles: Arc<CueStyleSheet>,
    pub scroll_epoch: u64,
}

/// One live region and the stylesheet of the track resource that defines it.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionRegion {
    pub display_key: u64,
    pub settings: Region,
    pub styles: Arc<CueStyleSheet>,
}

impl CaptionRegion {
    pub fn styled(&self, document_styles: &CueStyleSheet) -> RegionStyle {
        CueStyleSheet::region(&[document_styles, &self.styles], &self.settings.id)
    }
}

/// Ordinals of the timestamps that bound the past and future cue nodes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CueTimestampPhase {
    last_past: Option<usize>,
    first_future: Option<usize>,
}

impl CueTimestampPhase {
    pub fn at(text: &str, seconds: f64) -> Self {
        let mut phase = Self::default();
        for (index, timestamp) in donnatella_html::webvtt::cue_timestamps(text).enumerate() {
            let time = timestamp as f64 / 1000.0;
            if time < seconds {
                phase.last_past = Some(index);
            } else if time > seconds && phase.first_future.is_none() {
                phase.first_future = Some(index);
            }
        }
        phase
    }
}

#[derive(Clone, Debug)]
pub struct Caption {
    pub display_key: u64,
    pub id: String,
    pub text: String,
    pub settings: CueSettings,
    pub styles: Arc<CueStyleSheet>,
    pub phase: CueTimestampPhase,
    /// Index into the frame's regions. Equal-valued but distinct regions
    /// retain separate entries.
    pub region: Option<usize>,
}

impl PartialEq for Caption {
    fn eq(&self, other: &Self) -> bool {
        self.display_key == other.display_key
            && self.id == other.id
            && self.text == other.text
            && self.settings == other.settings
            && self.phase == other.phase
            && self.region == other.region
            && (Arc::ptr_eq(&self.styles, &other.styles) || self.styles == other.styles)
    }
}

impl Caption {
    pub fn styled_text(&self, document_styles: &CueStyleSheet) -> StyledText {
        style::paint_text(&self.text, &self.id, &[document_styles, &self.styles], self.phase)
    }

    pub fn styled_text_in_region(&self, document_styles: &CueStyleSheet, region: &RegionStyle) -> StyledText {
        style::paint_text_with_defaults(
            &self.text, &self.id, &[document_styles, &self.styles], self.phase, region.inherited_text().clone(),
        )
    }

}

#[derive(Debug)]
pub struct ParsedTrack {
    pub cues: Vec<Cue>,
    pub styles: CueStyleSheet,
}

/// A track URL together with the policy of its document and media element.
#[derive(Clone, Debug)]
pub struct Source {
    pub url: Url,
    document_url: Option<Url>,
    mode: CorsMode,
    opaque_origin: bool,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        self.url == other.url
            && self.mode == other.mode
            && self.opaque_origin == other.opaque_origin
            && match (&self.document_url, &other.document_url) {
                (Some(a), Some(b)) => {
                    a.scheme() == b.scheme()
                        && a.host == b.host
                        && a.port_or_default() == b.port_or_default()
                }
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for Source {}

pub fn resolve_source(doc: &Document, track: NodeId, opaque_origin: bool) -> Option<Source> {
    let src = doc.get_attribute(track, "src")?.trim();
    if src.is_empty() {
        return None;
    }
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = crate::resolve_document_base(doc, document_url.as_ref());
    let url = Url::parse_with_base_and_encoding(src, base.as_ref(), doc.character_encoding).ok()?;
    let mode = match doc
        .text_track_parent(track)
        .and_then(|node| doc.get_attribute(node, "crossorigin"))
    {
        Some(value) if value.eq_ignore_ascii_case("use-credentials") => CorsMode::UseCredentials,
        Some(_) => CorsMode::Anonymous,
        None => CorsMode::SameOrigin,
    };
    let allowed = match url.scheme() {
        "data" => true,
        "http" | "https" => {
            url.username.is_empty()
                && url.password.is_none()
                && (mode != CorsMode::SameOrigin
                    || (!opaque_origin
                        && document_url
                            .as_ref()
                            .is_some_and(|page| page.same_http_origin(&url))))
        }
        "file" => {
            !opaque_origin
                && document_url
                    .as_ref()
                    .is_some_and(|page| page.scheme() == "file" && page.host == url.host)
        }
        _ => false,
    };
    allowed.then_some(Source {
        url,
        document_url,
        mode,
        opaque_origin,
    })
}

pub fn fetch(source: &Source, client: Client) -> Option<ParsedTrack> {
    let url = &source.url;
    // A data URL is decoded in memory by the network crate. Limit its encoded
    // size before decoding as well as the decoded size checked by parse().
    if url.scheme() == "data" && url.path.len() > 8 * 1024 * 1024 {
        return None;
    }
    let client = Client {
        timeout: Some(Duration::from_secs(10)),
        accept: Some("text/vtt,*/*;q=0.1".into()),
        referer: source.document_url.as_ref().map(ToString::to_string),
        ..client
    };
    let response = if matches!(url.scheme(), "http" | "https") {
        donnatella_net::fetch_cors_with(
            &client,
            url,
            source.document_url.as_ref(),
            source.mode,
            source.opaque_origin,
        )
    } else {
        donnatella_net::fetch_with(&client, &url.to_string())
    }
    .ok()?;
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
        .map(|cue| style::paint_text(&cue.text, &cue.id, &[], CueTimestampPhase::default()).text)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn parse(input: &[u8]) -> Option<ParsedTrack> {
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
    let mut styles = CueStyleSheet::default();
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
        if first.trim_end_matches([' ', '\t']) == "STYLE" {
            if cues.is_empty() && !block.iter().any(|line| line.contains("-->")) {
                styles.append(&block[1..].join("\n"));
            }
            continue;
        }
        if first == "NOTE" || first.starts_with("NOTE ") || first.starts_with("NOTE\t") {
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
    Some(ParsedTrack { cues, styles })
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
