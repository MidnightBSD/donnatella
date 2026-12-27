//! Shape ruby base and annotation pairs as indivisible inline boxes.

use std::ops::Range;

use donnatella_render::webvtt::{RubyPosition, StyledText};
use gtk4::{gdk, graphene, pango, prelude::*};

use super::paint::{attributes, direction};

pub(super) struct InlineLayout {
    pub(super) layout: pango::Layout,
    ruby: Vec<RubyBox>,
}

struct RubyBox {
    index: i32,
    base: InlineLayout,
    annotation: InlineLayout,
    base_offset: (i32, i32),
    annotation_offset: (i32, i32),
}

fn slice(text: &StyledText, range: Range<usize>) -> StyledText {
    let runs = text
        .runs
        .iter()
        .filter_map(|run| {
            let start = run.bytes.start.max(range.start);
            let end = run.bytes.end.min(range.end);
            if start >= end {
                return None;
            }
            let mut run = run.clone();
            run.bytes = start - range.start..end - range.start;
            Some(run)
        })
        .collect();
    StyledText {
        text: text.text[range].to_owned(),
        runs,
        ruby: Vec::new(),
    }
}

fn append(target: &mut StyledText, source: &StyledText, range: Range<usize>) {
    let offset = target.text.len();
    let fragment = slice(source, range);
    target.text.push_str(&fragment.text);
    target.runs.extend(fragment.runs.into_iter().map(|mut run| {
        run.bytes.start += offset;
        run.bytes.end += offset;
        run
    }));
}

impl InlineLayout {
    pub(super) fn new(
        context: &pango::Context,
        text: &StyledText,
        font_size: f32,
        vertical: bool,
    ) -> Self {
        let layout = pango::Layout::new(context);
        let mut font = pango::FontDescription::from_string("Sans");
        font.set_absolute_size(f64::from(font_size) * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        if text.ruby.is_empty() {
            layout.set_text(&text.text);
            layout.set_attributes(Some(&attributes(text)));
            return Self {
                layout,
                ruby: Vec::new(),
            };
        }

        let mut visual = StyledText::default();
        let mut ruby = Vec::new();
        let mut shapes = Vec::new();
        let mut end = 0;
        for run in &text.ruby {
            append(&mut visual, text, end..run.base.start);
            let mut base_text = slice(text, run.base.clone());
            base_text.ruby.clone_from(&run.nested_base);
            let index = visual.text.len();
            // Give the placeholder the base text's direction. Annotation text
            // must never participate in the surrounding paragraph's bidi order.
            visual.text.push(match direction(&base_text.text) {
                pango::Direction::Ltr | pango::Direction::WeakLtr => 'A',
                pango::Direction::Rtl | pango::Direction::WeakRtl => 'א',
                _ => '\u{fffc}',
            });
            end = run.base.end;

            let base = Self::new(context, &base_text, font_size, vertical);
            let annotation = Self::new(
                context,
                &run.annotation,
                (font_size * 0.5).max(1.0),
                vertical,
            );
            let (base_width, base_height) = base.layout.size();
            let (annotation_width, annotation_height) = annotation.layout.size();
            let width = base_width.max(annotation_width);
            let base_y = -base.layout.baseline();
            // East gravity is rotated clockwise at paint time: negative
            // layout Y is the right-hand side of either kind of vertical cue.
            let under = match run.position {
                RubyPosition::Under => true,
                RubyPosition::Left => vertical,
                RubyPosition::Right | RubyPosition::Over => false,
            };
            let annotation_y = if under {
                base_y + base_height
            } else {
                base_y - annotation_height
            };
            let top = base_y.min(annotation_y);
            let bottom = (base_y + base_height).max(annotation_y + annotation_height);
            let logical = pango::Rectangle::new(0, top, width, bottom - top);
            let ink = pango::Rectangle::new(0, 0, 0, 0);
            let mut shape: pango::Attribute = pango::AttrShape::new(&ink, &logical).into();
            shape.set_start_index(index as u32);
            shape.set_end_index(visual.text.len() as u32);
            shapes.push(shape);
            ruby.push(RubyBox {
                index: index as i32,
                base,
                annotation,
                base_offset: ((width - base_width) / 2, base_y),
                annotation_offset: ((width - annotation_width) / 2, annotation_y),
            });
        }
        append(&mut visual, text, end..text.text.len());
        let attrs = attributes(&visual);
        for shape in shapes {
            attrs.insert(shape);
        }
        layout.set_text(&visual.text);
        layout.set_attributes(Some(&attrs));
        Self { layout, ruby }
    }

    pub(super) fn has_ruby(&self) -> bool {
        !self.ruby.is_empty()
    }

    pub(super) fn paint(&self, snapshot: &gtk4::Snapshot) {
        snapshot.append_layout(&self.layout, &gdk::RGBA::WHITE);
        if self.ruby.is_empty() {
            return;
        }
        let mut baselines = Vec::new();
        let mut iter = self.layout.iter();
        loop {
            baselines.push(iter.baseline());
            if !iter.next_line() {
                break;
            }
        }
        for ruby in &self.ruby {
            let (line, _) = self.layout.index_to_line_x(ruby.index, false);
            let Some(&baseline) = baselines.get(line as usize) else {
                continue;
            };
            let rect = self.layout.index_to_pos(ruby.index);
            let x = rect.x().min(rect.x() + rect.width());
            let scale = pango::SCALE as f32;
            for (layout, (dx, dy)) in [
                (&ruby.base, ruby.base_offset),
                (&ruby.annotation, ruby.annotation_offset),
            ] {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    (x + dx) as f32 / scale,
                    (baseline + dy) as f32 / scale,
                ));
                layout.paint(snapshot);
                snapshot.restore();
            }
        }
    }
}
