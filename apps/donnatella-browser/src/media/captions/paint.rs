//! Paint measured WebVTT cue boxes on the native video snapshot.

use std::sync::Arc;

use donnatella_render::webvtt::{CueSettings, Region};
use gtk4::{gdk, graphene, pango, prelude::*};

use super::DisplayCue;
use super::placement::{self, Rect, WritingMode};

impl Rect {
    fn graphene(self) -> graphene::Rect {
        graphene::Rect::new(self.x, self.y, self.width, self.height)
    }
}

struct MeasuredCue {
    layout: pango::Layout,
    lines: Vec<Rect>,
    height: f32,
}

fn direction(text: &str) -> pango::Direction {
    #[allow(deprecated)]
    pango::find_base_dir(text)
}

fn measure(
    widget: &impl IsA<gtk4::Widget>,
    text: &str,
    settings: CueSettings,
    width: f32,
    font_size: f32,
    vertical: bool,
    rtl: bool,
) -> MeasuredCue {
    let context = widget.create_pango_context();
    context.set_base_dir(if rtl {
        pango::Direction::Rtl
    } else {
        pango::Direction::Ltr
    });
    if vertical {
        context.set_base_gravity(pango::Gravity::East);
        context.set_gravity_hint(pango::GravityHint::Natural);
    }
    let layout = pango::Layout::new(&context);
    let mut font = pango::FontDescription::from_string("Sans");
    font.set_absolute_size(f64::from(font_size) * f64::from(pango::SCALE));
    layout.set_font_description(Some(&font));
    layout.set_text(text);
    layout.set_width((width * pango::SCALE as f32) as i32);
    layout.set_wrap(pango::WrapMode::WordChar);
    layout.set_auto_dir(false);
    layout.set_alignment(match placement::text_align(settings, rtl) {
        "left" => pango::Alignment::Left,
        "right" => pango::Alignment::Right,
        _ => pango::Alignment::Center,
    });

    let mut lines = Vec::new();
    let mut iter = layout.iter();
    loop {
        let (_, rect) = iter.line_extents();
        let scale = pango::SCALE as f32;
        lines.push(Rect {
            x: rect.x() as f32 / scale,
            y: rect.y() as f32 / scale,
            width: rect.width() as f32 / scale,
            height: rect.height() as f32 / scale,
        });
        if !iter.next_line() {
            break;
        }
    }
    let height = lines.last().map_or(0.0, |line| line.bottom());
    MeasuredCue {
        layout,
        lines,
        height,
    }
}

fn draw(snapshot: &gtk4::Snapshot, cue: &MeasuredCue, bounds: Rect, writing: WritingMode) {
    if writing == WritingMode::VerticalLr {
        // Pango emits successive vertical columns toward the left. Paint the
        // columns separately so vertical-lr can advance toward the right.
        for &line in &cue.lines {
            let column = Rect {
                x: bounds.x + line.y,
                y: bounds.y,
                width: line.height,
                height: bounds.height,
            };
            snapshot.push_clip(&column.graphene());
            draw_layout(
                snapshot,
                cue,
                column.right(),
                column.y,
                line.y,
                true,
                &[line],
            );
            snapshot.pop();
        }
        return;
    }
    let vertical = writing == WritingMode::VerticalRl;
    let origin = if vertical { bounds.right() } else { bounds.x };
    draw_layout(snapshot, cue, origin, bounds.y, 0.0, vertical, &cue.lines);
}

fn draw_layout(
    snapshot: &gtk4::Snapshot,
    cue: &MeasuredCue,
    x: f32,
    y: f32,
    column_offset: f32,
    vertical: bool,
    lines: &[Rect],
) {
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    if vertical {
        snapshot.rotate(90.0);
        snapshot.translate(&graphene::Point::new(0.0, -column_offset));
    }
    let color = gdk::RGBA::new(0.0, 0.0, 0.0, 0.8);
    for &line in lines {
        if line.width > 0.0 {
            let padding = line.height * 0.12;
            let background = Rect {
                x: line.x - padding,
                width: line.width + 2.0 * padding,
                ..line
            };
            snapshot.append_color(&color, &background.graphene());
        }
    }
    snapshot.append_layout(&cue.layout, &gdk::RGBA::WHITE);
    snapshot.restore();
}

pub(super) fn captions<'a>(
    snapshot: &gtk4::Snapshot,
    widget: &impl IsA<gtk4::Widget>,
    viewport: Rect,
    controls: Rect,
    visible: impl Iterator<Item = &'a DisplayCue>,
) {
    let mut ordinary = Vec::new();
    let mut regions: Vec<(&Arc<Region>, Vec<&DisplayCue>)> = Vec::new();
    for cue in visible {
        if let Some(region) = &cue.cue.region {
            if let Some((_, group)) = regions
                .iter_mut()
                .find(|(existing, _)| Arc::ptr_eq(existing, region))
            {
                group.push(cue);
            } else {
                regions.push((region, vec![cue]));
            }
        } else {
            ordinary.push(cue);
        }
    }

    snapshot.push_clip(&viewport.graphene());
    let font_size = (viewport.height * 0.05).max(1.0);
    let mut occupied = vec![controls];
    for (region, cues) in regions {
        let bounds = placement::region_box(region, viewport);
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            continue;
        }
        let layouts: Vec<_> = cues
            .into_iter()
            .map(|cue| {
                let settings = cue.cue.settings;
                let rtl = direction(&cue.text) == pango::Direction::Rtl;
                let x = bounds.x + placement::region_cue_offset(settings, rtl, bounds.width);
                let layout = measure(
                    widget,
                    &cue.text,
                    settings,
                    bounds.width,
                    font_size,
                    false,
                    rtl,
                );
                (x, layout)
            })
            .collect();
        let height: f32 = layouts.iter().map(|(_, layout)| layout.height).sum();
        let mut y = if region.scroll == "up" || height <= bounds.height {
            bounds.bottom() - height
        } else {
            bounds.y
        };
        snapshot.push_clip(&bounds.graphene());
        for (x, layout) in layouts {
            draw(
                snapshot,
                &layout,
                Rect {
                    x,
                    y,
                    height: layout.height,
                    ..bounds
                },
                WritingMode::Horizontal,
            );
            y += layout.height;
        }
        snapshot.pop();
        occupied.push(bounds);
    }

    for cue in ordinary {
        let settings = cue.cue.settings;
        let writing = WritingMode::from_settings(settings);
        let vertical = writing != WritingMode::Horizontal;
        let rtl = direction(&cue.text) == pango::Direction::Rtl;
        let extent = if vertical {
            viewport.height
        } else {
            viewport.width
        };
        let inline = placement::inline_placement(settings, rtl, extent);
        if inline.size < 1.0 {
            continue;
        }
        let layout = measure(
            widget,
            &cue.text,
            settings,
            inline.size,
            font_size,
            vertical,
            rtl,
        );
        if let Some(step) = layout.lines.first().map(|line| line.height) {
            let bounds =
                placement::place(settings, viewport, inline, layout.height, step, &occupied);
            if let Some(bounds) = bounds {
                draw(snapshot, &layout, bounds, writing);
                if !occupied.contains(&bounds) {
                    occupied.push(bounds);
                }
            }
        }
    }
    snapshot.pop();
}
