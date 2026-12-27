//! Cue box coordinates in the displayed video viewport.

use donnatella_render::webvtt::{CueSettings, Region};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::media) struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(self) -> f32 {
        self.x + self.width
    }
    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn fits(self, area: Self) -> bool {
        const SUBPIXEL: f32 = 0.01;
        self.x >= area.x - SUBPIXEL
            && self.y >= area.y - SUBPIXEL
            && self.right() <= area.right() + SUBPIXEL
            && self.bottom() <= area.bottom() + SUBPIXEL
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WritingMode {
    Horizontal,
    VerticalRl,
    VerticalLr,
}

impl WritingMode {
    pub fn from_settings(settings: CueSettings) -> Self {
        match settings.vertical {
            "rl" => Self::VerticalRl,
            "lr" => Self::VerticalLr,
            _ => Self::Horizontal,
        }
    }
}

pub(super) struct InlinePlacement {
    pub offset: f32,
    pub size: f32,
}

pub(super) fn text_align(settings: CueSettings, rtl: bool) -> &'static str {
    match settings.align {
        "start" if rtl => "right",
        "end" if rtl => "left",
        "start" => "left",
        "end" => "right",
        value => value,
    }
}

fn position(settings: CueSettings) -> f32 {
    settings.position.unwrap_or(match settings.align {
        "left" => 0.0,
        "right" => 100.0,
        _ => 50.0,
    }) as f32
        / 100.0
}

fn position_anchor(settings: CueSettings, rtl: bool) -> f32 {
    match settings.position_align {
        "line-left" => 0.0,
        "line-right" => 1.0,
        "center" => 0.5,
        _ => match text_align(settings, rtl) {
            "left" => 0.0,
            "right" => 1.0,
            _ => 0.5,
        },
    }
}

/// Calculate the cue box's inline offset and available line length.
pub(super) fn inline_placement(settings: CueSettings, rtl: bool, extent: f32) -> InlinePlacement {
    let position = position(settings);
    let anchor = position_anchor(settings, rtl);
    let maximum = match anchor {
        0.0 => 1.0 - position,
        1.0 => position,
        _ => 2.0 * position.min(1.0 - position),
    };
    let size = (settings.size as f32 / 100.0).min(maximum);
    InlinePlacement {
        offset: (position - anchor * size) * extent,
        size: size * extent,
    }
}

pub(super) fn region_box(region: &Region, viewport: Rect) -> Rect {
    let width = region.width as f32 / 100.0 * viewport.width;
    let height = 0.06 * viewport.height * region.lines as f32;
    Rect {
        x: viewport.x + region.viewport_anchor.0 as f32 / 100.0 * viewport.width
            - region.region_anchor.0 as f32 / 100.0 * width,
        y: viewport.y + region.viewport_anchor.1 as f32 / 100.0 * viewport.height
            - region.region_anchor.1 as f32 / 100.0 * height,
        width,
        height,
    }
}

pub(super) fn region_cue_offset(settings: CueSettings, rtl: bool, width: f32) -> f32 {
    (position(settings) - position_anchor(settings, rtl)) * width
}

/// Place the measured cue box along the block axis. Snapped cues search on
/// the line grid in their preferred direction first. Percentage cues can
/// move in either axis when their specified point is obstructed.
pub(super) fn place(
    settings: CueSettings,
    viewport: Rect,
    inline: InlinePlacement,
    block: f32,
    step: f32,
    occupied: &[Rect],
) -> Option<Rect> {
    let direction = WritingMode::from_settings(settings);
    let horizontal = direction == WritingMode::Horizontal;
    let extent = if horizontal {
        viewport.height
    } else {
        viewport.width
    };
    if block <= 0.0 || block > extent || inline.size <= 0.0 {
        return None;
    }
    let build = |offset| {
        if horizontal {
            Rect {
                x: viewport.x + inline.offset,
                y: viewport.y + offset,
                width: inline.size,
                height: block,
            }
        } else {
            Rect {
                x: viewport.x + offset,
                y: viewport.y + inline.offset,
                width: block,
                height: inline.size,
            }
        }
    };
    let unobstructed = |candidate: Rect| {
        candidate.fits(viewport) && !occupied.iter().any(|&other| candidate.overlaps(other))
    };
    if !settings.snap_to_lines {
        let line = settings
            .line
            .filter(|line| (0.0..=100.0).contains(line))
            .unwrap_or(100.0) as f32;
        let anchor = match settings.line_align {
            "center" => 0.5,
            "end" => 1.0,
            _ => 0.0,
        };
        let desired = build(line / 100.0 * extent - anchor * block);
        if unobstructed(desired) {
            return Some(desired);
        }
        return Some(nearest(desired, viewport, occupied, unobstructed));
    }
    let step = step.max(1.0);
    let mut line = (settings.line.unwrap_or(-1.0) + 0.5).floor() as f32;
    if direction == WritingMode::VerticalRl {
        line = -(line + 1.0);
    }
    let backwards = line < 0.0;
    let mut start = line * step;
    if direction == WritingMode::VerticalRl {
        start += step - block;
    }
    if backwards {
        start += extent;
    }
    // Start the search at the nearest edge of the finite line grid for
    // out-of-range line numbers, including very large parsed values.
    let limit = extent - block;
    let start = start.clamp(-step, limit + step);
    for sign in if backwards { [-1.0, 1.0] } else { [1.0, -1.0] } {
        let mut offset = start;
        while offset >= -step && offset <= limit + step {
            let candidate = build(offset);
            if unobstructed(candidate) {
                return Some(candidate);
            }
            let next = offset + sign * step;
            if next == offset {
                break;
            }
            offset = next;
        }
    }
    None
}

fn nearest(desired: Rect, viewport: Rect, occupied: &[Rect], valid: impl Fn(Rect) -> bool) -> Rect {
    let left = viewport.x;
    let right = (viewport.right() - desired.width).max(left);
    let top = viewport.y;
    let bottom = (viewport.bottom() - desired.height).max(top);
    let bounded = Rect {
        x: desired.x.clamp(left, right),
        y: desired.y.clamp(top, bottom),
        ..desired
    };
    let mut xs = vec![bounded.x];
    let mut ys = vec![bounded.y];
    for obstacle in occupied.iter().copied() {
        xs.extend([
            (obstacle.x - desired.width).clamp(left, right),
            obstacle.right().clamp(left, right),
        ]);
        ys.extend([
            (obstacle.y - desired.height).clamp(top, bottom),
            obstacle.bottom().clamp(top, bottom),
        ]);
    }
    xs.sort_unstable_by(f32::total_cmp);
    xs.dedup();
    ys.sort_unstable_by(f32::total_cmp);
    ys.dedup();
    let distance = |rect: Rect| (rect.x - desired.x).powi(2) + (rect.y - desired.y).powi(2);
    xs.into_iter()
        .flat_map(|x| ys.iter().map(move |&y| Rect { x, y, ..bounded }))
        .filter(|&candidate| valid(candidate))
        .min_by(|&a, &b| {
            distance(a)
                .total_cmp(&distance(b))
                .then(a.y.total_cmp(&b.y))
                .then(a.x.total_cmp(&b.x))
        })
        .unwrap_or(bounded)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: Rect = Rect {
        x: 10.0,
        y: 20.0,
        width: 400.0,
        height: 200.0,
    };

    #[test]
    fn percentage_line_and_position_alignment_use_the_video_viewport() {
        let settings = CueSettings {
            position: Some(75.0),
            size: 80.0,
            line: Some(50.0),
            snap_to_lines: false,
            line_align: "center",
            ..CueSettings::default()
        };
        let inline = inline_placement(settings, false, VIEWPORT.width);
        assert_eq!(
            place(settings, VIEWPORT, inline, 20.0, 20.0, &[]),
            Some(Rect {
                x: 210.0,
                y: 110.0,
                width: 200.0,
                height: 20.0,
            })
        );
        let settings = CueSettings {
            align: "start",
            position: Some(60.0),
            size: 30.0,
            ..settings
        };
        let inline = inline_placement(settings, true, VIEWPORT.width);
        assert!((inline.offset - 120.0).abs() < 0.01);
        assert!((inline.size - 120.0).abs() < 0.01);
    }

    #[test]
    fn snapped_cues_avoid_the_controls_and_each_other() {
        let settings = CueSettings::default();
        let controls = Rect {
            x: 10.0,
            y: 195.0,
            width: 400.0,
            height: 25.0,
        };
        let inline = inline_placement(settings, false, VIEWPORT.width);
        let first = place(settings, VIEWPORT, inline, 20.0, 20.0, &[controls]).unwrap();
        assert_eq!(first.y, 160.0);
        let inline = inline_placement(settings, false, VIEWPORT.width);
        let second = place(settings, VIEWPORT, inline, 20.0, 20.0, &[controls, first]).unwrap();
        assert_eq!(second.y, 140.0);
    }

    #[test]
    fn vertical_lines_and_region_anchors_use_their_respective_axes() {
        for (direction, x) in [("rl", 390.0), ("lr", 10.0)] {
            let settings = CueSettings {
                vertical: direction,
                line: Some(0.0),
                ..CueSettings::default()
            };
            let inline = inline_placement(settings, false, VIEWPORT.height);
            let box_ = place(settings, VIEWPORT, inline, 20.0, 20.0, &[]).unwrap();
            assert_eq!(
                box_,
                Rect {
                    x,
                    y: 20.0,
                    width: 20.0,
                    height: 200.0
                }
            );
        }
        let region = Region {
            width: 50.0,
            region_anchor: (50.0, 100.0),
            viewport_anchor: (50.0, 85.0),
            ..Region::default()
        };
        let box_ = region_box(&region, VIEWPORT);
        assert_eq!((box_.x, box_.width), (110.0, 200.0));
        assert!((box_.y - 154.0).abs() < 0.01);
        assert!((box_.height - 36.0).abs() < 0.01);
    }
}
