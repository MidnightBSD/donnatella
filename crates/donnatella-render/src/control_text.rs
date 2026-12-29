//! Pango geometry shared by form control labels, selections, and hit testing.

use cairo::Context;
use donnatella_layout::{
    BoxNode,
    box_tree::{ControlKind, Direction},
};
use pango::SCALE;

use crate::{PangoMetrics, border_px, padding_px, set_color};

const SELECTION_RGB: [u16; 3] = [0x1b1b, 0x6363, 0xcece];

/// The font and wrapping width of a laid-out textarea, independent of its
/// painted value. A keydown listener can change the value before the edit.
#[derive(Clone, Debug, PartialEq)]
pub struct TextareaGeometry {
    font: donnatella_css::FontSpec,
    wrap_width: Option<i32>,
}

impl TextareaGeometry {
    pub fn from_box(control: &BoxNode) -> Option<Self> {
        if !matches!(control.control_appearance.kind, ControlKind::Textarea { .. }) {
            return None;
        }
        let border = border_px(&control.props);
        let padding = padding_px(&control.props, control.width);
        let width = control.width - (border[3] + padding[3]) - (border[1] + padding[1]);
        Some(Self {
            font: control.props.font.clone(),
            wrap_width: wrap_width(control, width),
        })
    }

    /// Return the byte offset on the adjacent visual line and the horizontal
    /// position to reuse on subsequent vertical moves, in Pango units.
    pub fn vertical_caret(
        &self,
        metrics: &PangoMetrics,
        value: &str,
        offset: usize,
        down: bool,
        preferred_x: Option<i32>,
    ) -> (usize, i32) {
        let layout = metrics.layout_for(value, &self.font);
        wrap_layout(&layout, self.wrap_width);
        let index = value.floor_char_boundary(offset.min(value.len())) as i32;
        let (line, _) = layout.index_to_line_x(index, false);
        let x = preferred_x.unwrap_or_else(|| layout.cursor_pos(index).0.x());
        let next = line + if down { 1 } else { -1 };
        if next < 0 {
            return (0, x);
        }
        let Some(line) = layout.line_readonly(next) else {
            return (value.len(), x);
        };
        // Hit test in layout coordinates so aligned paragraphs, including RTL
        // paragraphs, share the same horizontal reference.
        let edge = layout.index_to_pos(line.start_index());
        let (_, start, trailing) = layout.xy_to_index(x, edge.y() + edge.height() / 2);
        let offset = trailing_offset(value, start, trailing);
        // A byte offset at a soft break normally paints on the next row.
        // Keep the caret on the destination row at that shared boundary.
        if layout.index_to_line_x(offset as i32, false).0 > next {
            return (trailing_offset(value, start, 0), x);
        }
        (offset, x)
    }
}

fn wrap_width(control: &BoxNode, width: f64) -> Option<i32> {
    control.props.white_space.wraps().then_some((width.max(0.0) * f64::from(SCALE)) as i32)
}

fn wrap_layout(layout: &pango::Layout, width: Option<i32>) {
    if let Some(width) = width {
        layout.set_width(width);
        layout.set_wrap(pango::WrapMode::WordChar);
    }
}

struct LabelLayout {
    layout: pango::Layout,
    origin: [f64; 2],
    clip: [f64; 4],
    selection: Option<[i32; 2]>,
}

impl LabelLayout {
    fn new(control: &BoxNode, label: &str, layout: pango::Layout) -> Self {
        let (x, y, w, h) = (control.x, control.y, control.width, control.height);
        let kind = control.control_appearance.kind;
        let dropdown = matches!(kind, ControlKind::Select { dropdown: true, .. });
        let date = matches!(kind, ControlKind::Temporal(_));
        let date_icon_left = date && control.props.direction == Direction::Rtl;
        let textarea = matches!(kind, ControlKind::Textarea { .. });
        let multiline = textarea
            || matches!(
                kind,
                ControlKind::Select {
                    dropdown: false,
                    ..
                }
            );
        let border = border_px(&control.props);
        let padding = padding_px(&control.props, w);
        let button = kind.paints_button_face();
        let start = if textarea {
            border[3] + padding[3]
        } else if date_icon_left {
            18.0
        } else if button {
            0.0
        } else {
            (border[3] + padding[3]).max(4.0)
        };
        let end = if textarea {
            border[1] + padding[1]
        } else if date && !date_icon_left {
            18.0
        } else if dropdown {
            14.0
        } else if button {
            0.0
        } else {
            (border[1] + padding[1]).max(4.0)
        };
        let width = (w - start - end).max(0.0);
        let wrap = textarea.then(|| wrap_width(control, width)).flatten();
        wrap_layout(&layout, wrap);
        let (text_width, text_height) = layout.pixel_size();
        let (clip_y, clip_height) = if textarea {
            (y + border[0] + padding[0], (h - border[0] - padding[0] - border[2] - padding[2]).max(0.0))
        } else {
            (y, h)
        };
        let text_y = if textarea {
            clip_y
        } else if multiline {
            y + 4.0
        } else {
            y + ((h - f64::from(text_height)) / 2.0).max(0.0)
        };
        let indent = if button {
            ((width - f64::from(text_width)) / 2.0).max(0.0)
        } else {
            0.0
        };
        let clip = [x + start, clip_y, width, clip_height];
        let mut origin = [x + start + indent, text_y];
        let selection = text_selection(control, label);
        if let Some([_, focus]) = selection {
            let (cursor, _) = layout.cursor_pos(focus);
            if textarea {
                // Keep the last selected line visible for long values.
                let bottom = origin[1] + pixels(cursor.y() + cursor.height());
                origin[1] -= (bottom - (clip_y + clip_height)).max(0.0);
            }
            if wrap.is_none() {
                // Leave one pixel for an insertion caret at the control edge.
                origin[0] -= (pixels(cursor.x()) - (width - 1.0).max(0.0)).max(0.0);
            }
        }
        Self {
            layout,
            origin,
            clip,
            selection,
        }
    }
}

fn pixels(units: i32) -> f64 {
    f64::from(units) / f64::from(SCALE)
}

fn text_selection(control: &BoxNode, label: &str) -> Option<[i32; 2]> {
    if !control.focused || control.control_appearance.disabled {
        return None;
    }
    let selection = control.control_text_selection?;
    if control.control_appearance.placeholder {
        return Some([0, 0]);
    }
    let [anchor, focus] = selection.map(|offset| label.floor_char_boundary(offset.min(label.len())));
    Some([i32::try_from(anchor).ok()?, i32::try_from(focus).ok()?])
}

fn highlight_selection(cr: &Context, label: &str, text: &LabelLayout, start: i32, end: i32) {
    let [r, g, b] = SELECTION_RGB;
    let attrs = pango::AttrList::new();
    let mut background = pango::AttrColor::new_background(r, g, b);
    let mut foreground = pango::AttrColor::new_foreground(u16::MAX, u16::MAX, u16::MAX);
    for attribute in [&mut background, &mut foreground] {
        attribute.set_start_index(start as u32);
        attribute.set_end_index(end as u32);
    }
    attrs.insert(background);
    attrs.insert(foreground);
    text.layout.set_attributes(Some(&attrs));

    // Pango has no visible glyph to highlight for a selected hard line break.
    let [x, y] = text.origin;
    cr.save().unwrap();
    cr.set_source_rgb(
        f64::from(r) / 65535.0,
        f64::from(g) / 65535.0,
        f64::from(b) / 65535.0,
    );
    for (offset, _) in label[start as usize..end as usize].match_indices('\n') {
        let (cursor, _) = text.layout.cursor_pos(start + offset as i32);
        let left = x + pixels(cursor.x());
        let top = y + pixels(cursor.y());
        cr.rectangle(left, top, 3.0, pixels(cursor.height()));
    }
    cr.fill().unwrap();
    cr.restore().unwrap();
}

pub(crate) fn paint_label(
    cr: &Context,
    control: &BoxNode,
    label: &str,
    layout_for: &dyn Fn(&str) -> pango::Layout,
) {
    if label.is_empty() && text_selection(control, label).is_none() {
        return;
    }
    let text = LabelLayout::new(control, label, layout_for(label));
    if let Some(style) = &control.control_placeholder_style {
        if let Some(background) = style.background {
            let attributes = text.layout.attributes().unwrap_or_else(pango::AttrList::new);
            let channel = |component: u8| u16::from(component) * 257;
            attributes.insert(pango::AttrColor::new_background(
                channel(background.r), channel(background.g), channel(background.b),
            ));
            let alpha = (background.a * style.opacity * f64::from(u16::MAX))
                .round().clamp(0.0, f64::from(u16::MAX)) as u16;
            attributes.insert(pango::AttrInt::new_background_alpha(alpha));
            text.layout.set_attributes(Some(&attributes));
        }
    }
    let [left, top, width, height] = text.clip;
    let [x, y] = text.origin;
    cr.save().unwrap();
    cr.rectangle(left, top, width, height);
    cr.clip();
    if let Some([anchor, focus]) = text.selection.filter(|[anchor, focus]| anchor != focus) {
        highlight_selection(cr, label, &text, anchor.min(focus), anchor.max(focus));
    }
    cr.move_to(x, y);
    if let Some(style) = &control.control_placeholder_style {
        set_color(cr, donnatella_css::Color { a: style.color.a * style.opacity, ..style.color });
    }
    pangocairo::functions::show_layout(cr, &text.layout);
    if let Some([start, _]) = text.selection.filter(|[start, end]| start == end) {
        let (cursor, _) = text.layout.cursor_pos(start);
        let caret_x = (x + pixels(cursor.x()))
            .floor()
            .clamp(left, left + (width - 1.0).max(0.0));
        set_color(cr, control.props.color);
        cr.rectangle(
            caret_x,
            y + pixels(cursor.y()),
            1.0,
            pixels(cursor.height()),
        );
        cr.fill().unwrap();
    }
    cr.restore().unwrap();
}

/// Map a pointer in page coordinates to a UTF-8 byte offset in a field's
/// displayed label. Placeholder text maps to the empty value's offset zero.
pub fn control_text_offset_at(
    control: &BoxNode,
    metrics: &PangoMetrics,
    [x, y]: [f64; 2],
) -> Option<usize> {
    let appearance = control.control_appearance;
    if !matches!(
        appearance.kind,
        ControlKind::Field { .. } | ControlKind::Textarea { .. }
    ) || appearance.disabled
        || control.width <= 0.0
        || control.height <= 0.0
    {
        return None;
    }
    let label = control.control_label.as_deref()?;
    if appearance.placeholder || label.is_empty() {
        return Some(0);
    }
    let text = LabelLayout::new(
        control,
        label,
        metrics.layout_for(label, &control.props.font),
    );
    let [left, top] = text.origin;
    let units = |px| (px * f64::from(SCALE)) as i32;
    // A single-line drag above or below the field still selects by x.
    let line_y = if matches!(appearance.kind, ControlKind::Field { .. }) {
        0
    } else {
        units(y - top)
    };
    let (_, index, trailing) = text.layout.xy_to_index(units(x - left), line_y);
    Some(trailing_offset(label, index, trailing))
}

fn trailing_offset(label: &str, index: i32, trailing: i32) -> usize {
    let index = label.floor_char_boundary((index.max(0) as usize).min(label.len()));
    // Pango returns a byte index followed by a count of Unicode characters.
    let offset = label[index..].char_indices().nth(trailing.max(0) as usize);
    offset.map_or(label.len(), |(bytes, _)| index + bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface};
    use donnatella_layout::{BoxKind, ResolvedProps};

    fn control(kind: ControlKind, label: &str, selection: [usize; 2]) -> BoxNode {
        let mut control = BoxNode::new(BoxKind::Replaced, None, ResolvedProps::default());
        control.width = 120.0;
        control.height = 58.0;
        control.focused = true;
        control.control_appearance.kind = kind;
        control.control_label = Some(label.into());
        control.control_text_selection = Some(selection);
        control
    }

    fn paint_pixels(control: &BoxNode, metrics: &PangoMetrics) -> Vec<u32> {
        let mut surface = ImageSurface::create(Format::ARgb32, 120, 58).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            let label = control.control_label.as_deref().unwrap();
            paint_label(&cr, control, label, &|label| {
                metrics.paint_layout(&cr, label, &control.props.font)
            });
        }
        let data = surface.data().unwrap();
        data
            .chunks_exact(4)
            .map(|bytes| u32::from_ne_bytes(bytes.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn textarea_newline_and_pointer_offsets_share_pango_lines() {
        let metrics = PangoMetrics::new();
        let label = "é\nx";
        let control = control(ControlKind::Textarea { cols: 10, rows: 2 }, label, [2, 3]);
        let text = LabelLayout::new(
            &control,
            label,
            metrics.layout_for(label, &control.props.font),
        );
        let (second_line, _) = text.layout.cursor_pos(3);
        let y = text.origin[1] + pixels(second_line.y() + second_line.height() / 2);
        assert_eq!(
            control_text_offset_at(&control, &metrics, [text.origin[0], y]),
            Some(3)
        );
        assert_eq!(
            control_text_offset_at(&control, &metrics, [100.0, y]),
            Some(4)
        );
        assert!(paint_pixels(&control, &metrics).contains(&0xff1b63ce));
    }

    #[test]
    fn vertical_caret_uses_the_same_soft_lines_as_painting() {
        let metrics = PangoMetrics::new();
        let label = "aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa aaaa";
        let control = control(ControlKind::Textarea { cols: 10, rows: 2 }, label, [1, 1]);
        let geometry = TextareaGeometry::from_box(&control).unwrap();
        let text = LabelLayout::new(&control, label, metrics.layout_for(label, &control.props.font));
        assert!(text.layout.line_count() > 2);
        let (second, x) = geometry.vertical_caret(&metrics, label, 1, true, None);
        let (third, _) = geometry.vertical_caret(&metrics, label, second, true, Some(x));
        assert_eq!(text.layout.index_to_line_x(second as i32, false).0, 1);
        assert_eq!(text.layout.index_to_line_x(third as i32, false).0, 2);
        assert_eq!(geometry.vertical_caret(&metrics, label, second, false, Some(x)).0, 1);
    }

    #[test]
    fn vertical_caret_accounts_for_a_right_aligned_rtl_line() {
        let metrics = PangoMetrics::new();
        let label = "aaaaaaa\nאבגדה\nbbbbbbb";
        let control = control(ControlKind::Textarea { cols: 10, rows: 3 }, label, [1, 1]);
        let geometry = TextareaGeometry::from_box(&control).unwrap();
        let left = 20 * SCALE;
        let second_end = label.rfind('\n').unwrap();
        assert_eq!(geometry.vertical_caret(&metrics, label, 1, true, Some(left)).0, second_end);
    }

    #[test]
    fn textarea_no_wrap_keeps_hard_breaks_and_reveals_the_caret() {
        use donnatella_layout::box_tree::WhiteSpace;

        let metrics = PangoMetrics::new();
        let label = "One long line that exceeds the control width.\nNext line";
        let end = label.find('\n').unwrap();
        let mut control = control(ControlKind::Textarea { cols: 10, rows: 2 }, label, [end, end]);
        let layout = || metrics.layout_for(label, &donnatella_css::FontSpec::default());
        let wrapping = LabelLayout::new(&control, label, layout());
        assert!(wrapping.layout.line_count() > 2);
        assert_eq!(wrapping.origin[0], 0.0);

        control.props.white_space = WhiteSpace::Pre;
        let unwrapped = LabelLayout::new(&control, label, layout());
        assert_eq!(unwrapped.layout.line_count(), 2);
        let (caret, _) = unwrapped.layout.cursor_pos(end as i32);
        let x = unwrapped.origin[0] + pixels(caret.x());
        let y = unwrapped.origin[1] + pixels(caret.y() + caret.height() / 2);
        assert!(unwrapped.origin[0] < 0.0);
        assert_eq!(x, control.width - 1.0);
        assert_eq!(control_text_offset_at(&control, &metrics, [x, y]), Some(end));
    }

    #[test]
    fn single_line_selection_uses_x_even_outside_the_fields_height() {
        let metrics = PangoMetrics::new();
        let label = "aébc";
        let control = control(ControlKind::Field { size: 10 }, label, [0, 0]);
        let text = LabelLayout::new(&control, label, metrics.layout_for(label, &control.props.font));
        let x = text.origin[0] + pixels(text.layout.cursor_pos(3).0.x());
        for y in [-100.0, 20.0, 200.0] {
            assert_eq!(control_text_offset_at(&control, &metrics, [x, y]), Some(3));
        }
    }

    #[test]
    fn focused_empty_field_paints_a_caret() {
        let metrics = PangoMetrics::new();
        let mut control = control(ControlKind::Field { size: 10 }, "", [0, 0]);
        assert_eq!(
            control_text_offset_at(&control, &metrics, [20.0, 25.0]),
            Some(0)
        );
        assert!(
            paint_pixels(&control, &metrics)
                .iter()
                .any(|pixel| pixel >> 24 != 0)
        );
        control.focused = false;
        assert!(
            paint_pixels(&control, &metrics)
                .iter()
                .all(|&pixel| pixel == 0)
        );
    }
}
