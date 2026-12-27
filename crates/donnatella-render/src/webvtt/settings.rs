//! WebVTT cue and region settings shared with the DOM bindings.

use std::collections::BTreeMap;
use std::sync::Arc;

pub const VERTICAL: &[&str] = &["", "rl", "lr"];
pub const LINE_ALIGN: &[&str] = &["start", "center", "end"];
pub const POSITION_ALIGN: &[&str] = &["auto", "line-left", "center", "line-right"];
pub const TEXT_ALIGN: &[&str] = &["start", "center", "end", "left", "right"];
pub const SCROLL: &[&str] = &["", "up"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CueSettings {
    pub vertical: &'static str,
    pub line: Option<f64>,
    pub snap_to_lines: bool,
    pub line_align: &'static str,
    pub position: Option<f64>,
    pub position_align: &'static str,
    pub size: f64,
    pub align: &'static str,
}

impl Default for CueSettings {
    fn default() -> Self {
        Self {
            vertical: "",
            line: None,
            snap_to_lines: true,
            line_align: "start",
            position: None,
            position_align: "auto",
            size: 100.0,
            align: "center",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub id: String,
    pub width: f64,
    pub lines: u32,
    pub region_anchor: (f64, f64),
    pub viewport_anchor: (f64, f64),
    pub scroll: &'static str,
}

impl Default for Region {
    fn default() -> Self {
        Self {
            id: String::new(),
            width: 100.0,
            lines: 3,
            region_anchor: (0.0, 100.0),
            viewport_anchor: (0.0, 100.0),
            scroll: "",
        }
    }
}

fn tokens(input: &str) -> impl Iterator<Item = (&str, &str)> {
    input.split_ascii_whitespace().filter_map(|token| {
        let (name, value) = token.split_once(':')?;
        (!name.is_empty() && !value.is_empty()).then_some((name, value))
    })
}

fn digits(input: &str) -> bool {
    !input.is_empty() && input.bytes().all(|byte| byte.is_ascii_digit())
}

fn number(input: &str) -> Option<f64> {
    let unsigned = input.strip_prefix('-').unwrap_or(input);
    let valid = unsigned.split_once('.').map_or_else(
        || digits(unsigned),
        |(whole, fraction)| digits(whole) && digits(fraction),
    );
    if !valid {
        return None;
    }
    input
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
        .map(|number| if number == 0.0 { 0.0 } else { number })
}

fn percentage(input: &str) -> Option<f64> {
    let input = input.strip_suffix('%')?;
    if input.starts_with('-') {
        return None;
    }
    number(input).filter(|number| (0.0..=100.0).contains(number))
}

fn anchor(input: &str) -> Option<(f64, f64)> {
    let (x, y) = input.split_once(',')?;
    Some((percentage(x)?, percentage(y)?))
}

pub(super) fn parse_region(input: &str) -> Region {
    let mut region = Region::default();
    for (name, value) in tokens(input) {
        match name {
            "id" => region.id = value.to_owned(),
            "width" => region.width = percentage(value).unwrap_or(region.width),
            "lines" if digits(value) => {
                region.lines = value.bytes().fold(0u32, |lines, byte| {
                    lines.wrapping_mul(10).wrapping_add(u32::from(byte - b'0'))
                });
            }
            "regionanchor" => region.region_anchor = anchor(value).unwrap_or(region.region_anchor),
            "viewportanchor" => {
                region.viewport_anchor = anchor(value).unwrap_or(region.viewport_anchor)
            }
            "scroll" if value == "up" => region.scroll = "up",
            _ => {}
        }
    }
    region
}

fn keyword(value: &str, accepted: &[&'static str]) -> Option<&'static str> {
    accepted.iter().copied().find(|&keyword| keyword == value)
}

fn split_align<'a>(
    value: &'a str,
    accepted: &[&'static str],
) -> Option<(&'a str, Option<&'static str>)> {
    match value.split_once(',') {
        Some((value, align)) => Some((value, Some(keyword(align, accepted)?))),
        None => Some((value, None)),
    }
}

pub(super) fn parse_cue_settings(
    input: &str,
    regions: &BTreeMap<String, Arc<Region>>,
) -> (CueSettings, Option<Arc<Region>>) {
    let mut settings = CueSettings::default();
    let mut region = None;
    for (name, value) in tokens(input) {
        match name {
            "region" => region = regions.get(value).cloned(),
            "vertical" => {
                settings.vertical = keyword(value, &VERTICAL[1..]).unwrap_or(settings.vertical)
            }
            "line" => {
                let Some((line, align)) = split_align(value, LINE_ALIGN) else {
                    continue;
                };
                let percent = line.ends_with('%');
                let parsed = if percent {
                    percentage(line)
                } else {
                    number(line)
                };
                if let Some(parsed) = parsed {
                    settings.line = Some(parsed);
                    settings.snap_to_lines = !percent;
                    settings.line_align = align.unwrap_or(settings.line_align);
                }
            }
            "position" => {
                let Some((position, align)) = split_align(value, &POSITION_ALIGN[1..]) else {
                    continue;
                };
                if let Some(position) = percentage(position) {
                    settings.position = Some(position);
                    settings.position_align = align.unwrap_or(settings.position_align);
                }
            }
            "size" => settings.size = percentage(value).unwrap_or(settings.size),
            "align" => settings.align = keyword(value, TEXT_ALIGN).unwrap_or(settings.align),
            _ => {}
        }
    }
    if !settings.vertical.is_empty() || settings.line.is_some() || settings.size != 100.0 {
        region = None;
    }
    (settings, region)
}
