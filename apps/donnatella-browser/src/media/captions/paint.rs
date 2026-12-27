//! Paint measured WebVTT cue boxes on the native video snapshot.

use std::{collections::HashMap, time::Instant};

use donnatella_render::webvtt::{CaptionRegion, CueSettings, RegionStyle, StyledText};
use gtk4::{gdk, graphene, pango, prelude::*};

use super::placement::{self, Rect, WritingMode};
use super::scroll::{RegionMotion, Row};
use super::DisplayCue;

impl Rect {
    fn graphene(self) -> graphene::Rect {
        graphene::Rect::new(self.x, self.y, self.width, self.height)
    }
}

struct MeasuredCue {
    layout: pango::Layout,
    lines: Vec<Rect>,
    height: f32,
    top_inset: f32,
}

fn direction(text: &str) -> pango::Direction {
    #[allow(deprecated)]
    pango::find_base_dir(text)
}

fn attributes(text: &StyledText) -> pango::AttrList {
    let list = pango::AttrList::new();
    for run in &text.runs {
        let (Ok(start), Ok(end)) = (u32::try_from(run.bytes.start), u32::try_from(run.bytes.end))
        else {
            continue;
        };
        let style = &run.style;
        let insert = |mut attribute: pango::Attribute| {
            attribute.set_start_index(start);
            attribute.set_end_index(end);
            list.insert(attribute);
        };
        let rgb = |component| u16::from(component) * 257;
        let alpha = |value: f64| (value * f64::from(u16::MAX)).round() as u16;
        let foreground = style.foreground;
        insert(
            pango::AttrColor::new_foreground(
                rgb(foreground.r),
                rgb(foreground.g),
                rgb(foreground.b),
            )
            .into(),
        );
        if foreground.a != 1.0 {
            insert(pango::AttrInt::new_foreground_alpha(alpha(foreground.a)).into());
        }
        let background = style.background;
        if background.a > 0.0 {
            insert(
                pango::AttrColor::new_background(
                    rgb(background.r),
                    rgb(background.g),
                    rgb(background.b),
                )
                .into(),
            );
            if background.a != 1.0 {
                insert(pango::AttrInt::new_background_alpha(alpha(background.a)).into());
            }
        }
        if style.bold {
            insert(pango::AttrInt::new_weight(pango::Weight::Bold).into());
        }
        if style.italic {
            insert(pango::AttrInt::new_style(pango::Style::Italic).into());
        }
        if style.small_caps {
            insert(pango::AttrInt::new_variant(pango::Variant::SmallCaps).into());
        }
        if style.underline {
            insert(pango::AttrInt::new_underline(pango::Underline::Single).into());
        }
        if style.strike {
            insert(pango::AttrInt::new_strikethrough(true).into());
        }
        if style.overline {
            insert(pango::AttrInt::new_overline(pango::Overline::Single).into());
        }
        if let Some(family) = &style.family {
            insert(pango::AttrString::new_family(family).into());
        }
        if let Some(language) = style.language.as_ref().filter(|tag| {
            !tag.is_empty()
                && tag
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        }) {
            insert(pango::AttrLanguage::new(&pango::Language::from_string(language)).into());
        }
    }
    list
}

fn measure(
    widget: &impl IsA<gtk4::Widget>,
    text: &StyledText,
    settings: CueSettings,
    width: f32,
    font_size: f32,
    line_height: Option<f32>,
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
    layout.set_text(&text.text);
    layout.set_attributes(Some(&attributes(text)));
    layout.set_width((width * pango::SCALE as f32) as i32);
    layout.set_wrap(pango::WrapMode::WordChar);
    layout.set_auto_dir(false);
    layout.set_alignment(match placement::text_align(settings, rtl) {
        "left" => pango::Alignment::Left,
        "right" => pango::Alignment::Right,
        _ => pango::Alignment::Center,
    });

    let scale = pango::SCALE as f32;
    let top_inset = line_height.map_or(0.0, |height| {
        let (_, first_line) = layout.iter().line_extents();
        let extra = height - first_line.height() as f32 / scale;
        layout.set_spacing((extra * scale).round() as i32);
        extra / 2.0
    });
    let mut lines = Vec::new();
    let mut iter = layout.iter();
    loop {
        let (_, rect) = iter.line_extents();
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
    let height = (lines.last().map_or(0.0, |line| line.bottom()) + 2.0 * top_inset).max(0.0);
    MeasuredCue {
        layout,
        lines,
        height,
        top_inset,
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
            draw_layout(snapshot, cue, column.right(), column.y, line.y, true);
            snapshot.pop();
        }
        return;
    }
    let vertical = writing == WritingMode::VerticalRl;
    let origin = if vertical { bounds.right() } else { bounds.x };
    draw_layout(
        snapshot,
        cue,
        origin,
        bounds.y + cue.top_inset,
        0.0,
        vertical,
    );
}

fn draw_layout(
    snapshot: &gtk4::Snapshot,
    cue: &MeasuredCue,
    x: f32,
    y: f32,
    column_offset: f32,
    vertical: bool,
) {
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    if vertical {
        snapshot.rotate(90.0);
        snapshot.translate(&graphene::Point::new(0.0, -column_offset));
    }
    snapshot.append_layout(&cue.layout, &gdk::RGBA::WHITE);
    snapshot.restore();
}

pub(super) fn captions(
    snapshot: &gtk4::Snapshot,
    widget: &impl IsA<gtk4::Widget>,
    viewport: Rect,
    controls: Rect,
    visible: &[DisplayCue],
    region_settings: &[CaptionRegion],
    region_styles: &[RegionStyle],
    motions: &mut HashMap<u64, RegionMotion>,
) {
    let mut ordinary = Vec::new();
    let mut regions = vec![Vec::new(); region_settings.len()];
    for cue in visible {
        if let Some(group) = cue.region.and_then(|index| regions.get_mut(index)) {
            group.push(cue);
        } else {
            ordinary.push(cue);
        }
    }

    snapshot.push_clip(&viewport.graphene());
    let font_size = (viewport.height * 0.05).max(1.0);
    let mut occupied = vec![controls];
    let now = Instant::now();
    for ((region, appearance), cues) in region_settings
        .iter()
        .zip(region_styles)
        .zip(regions)
        .filter(|(_, cues)| !cues.is_empty())
    {
        let key = region.display_key;
        let region = &region.settings;
        let bounds = placement::region_box(region, viewport);
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            motions.remove(&key);
            continue;
        }
        occupied.push(bounds);
        if !appearance.visible || appearance.opacity == 0.0 {
            motions.remove(&key);
            continue;
        }
        let (region_font, line_height) = appearance.font_metrics(viewport.width, viewport.height);
        let layouts: Vec<_> = cues
            .into_iter()
            .map(|cue| {
                let settings = cue.settings;
                let rtl = direction(&cue.text.text) == pango::Direction::Rtl;
                let x = bounds.x + placement::region_cue_offset(settings, rtl, bounds.width);
                let layout = measure(
                    widget,
                    &cue.text,
                    settings,
                    bounds.width,
                    region_font,
                    line_height,
                    false,
                    rtl,
                );
                (cue.key, x, layout)
            })
            .collect();
        let height: f32 = layouts.iter().map(|(_, _, layout)| layout.height).sum();
        let mut y = if region.scroll == "up" || height <= bounds.height {
            bounds.bottom() - height
        } else {
            bounds.y
        };
        if region.scroll == "up" {
            let rows = layouts
                .iter()
                .map(|&(key, _, ref layout)| Row {
                    key,
                    height: layout.height,
                })
                .collect();
            y += motions.entry(key).or_default().offset(bounds, rows, now);
        }
        if appearance.opacity < 1.0 {
            snapshot.push_opacity(appearance.opacity);
        }
        snapshot.push_clip(&bounds.graphene());
        let color = appearance.background;
        if color.a > 0.0 {
            let unit = |channel: u8| f32::from(channel) / 255.0;
            snapshot.append_color(
                &gdk::RGBA::new(unit(color.r), unit(color.g), unit(color.b), color.a as f32),
                &bounds.graphene(),
            );
        }
        for (_, x, layout) in layouts {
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
        if appearance.opacity < 1.0 {
            snapshot.pop();
        }
    }

    for cue in ordinary {
        let settings = cue.settings;
        let writing = WritingMode::from_settings(settings);
        let vertical = writing != WritingMode::Horizontal;
        let rtl = direction(&cue.text.text) == pango::Direction::Rtl;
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
            None,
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
