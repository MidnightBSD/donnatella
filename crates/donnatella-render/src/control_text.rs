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

    /// Return the byte offset and affinity on the adjacent visual line,
    /// along with the preferred horizontal position in Pango units.
    pub fn vertical_caret(
        &self,
        metrics: &PangoMetrics,
        value: &str,
        (offset, upstream): (usize, bool),
        down: bool,
        preferred_x: Option<i32>,
    ) -> ((usize, bool), i32) {
        let layout = metrics.layout_for(value, &self.font);
        wrap_layout(&layout, self.wrap_width);
        let index = value.floor_char_boundary(offset.min(value.len())) as i32;
        let line = caret_line(&layout, index, upstream);
        let x = preferred_x.unwrap_or_else(|| caret_rect(&layout, index, upstream).x());
        let next = line + if down { 1 } else { -1 };
        if next < 0 {
            return ((0, false), x);
        }
        let Some(line) = layout.line_readonly(next) else {
            return ((value.len(), false), x);
        };
        // Hit test in layout coordinates so aligned paragraphs, including RTL
        // paragraphs, share the same horizontal reference.
        let edge = layout.index_to_pos(line.start_index());
        // Pango's hit test stops before the final character of a wrapped
        // line when x is at or beyond its trailing edge.
        let line_x = edge.x() - line.index_to_x(line.start_index(), false);
        let (_, bounds) = line.extents();
        let (end_x, rtl) = trailing_edge(&layout, &line, line_x, bounds.width());
        let at_end = if rtl { x <= end_x } else { x >= end_x };
        let offset = if at_end {
            line_end(&line, value)
        } else {
            let (_, start, trailing) = layout.xy_to_index(x, edge.y() + edge.height() / 2);
            trailing_offset(value, start, trailing)
        };
        // A soft break shares one offset between two rows. Keep the exact
        // offset and paint it on the row the user moved to.
        let upstream = caret_line(&layout, offset as i32, false) > next;
        ((offset, upstream), x)
    }

    /// Return the byte offset and visual affinity at the selected line edge.
    pub fn line_edge(
        &self,
        metrics: &PangoMetrics,
        value: &str,
        (offset, upstream): (usize, bool),
        end: bool,
    ) -> (usize, bool) {
        let layout = metrics.layout_for(value, &self.font);
        wrap_layout(&layout, self.wrap_width);
        let index = value.floor_char_boundary(offset.min(value.len())) as i32;
        let row = caret_line(&layout, index, upstream);
        let Some(line) = layout.line_readonly(row) else { return (offset, upstream) };
        let start = line.start_index() as usize;
        if !end { return (start, false); }
        let end = line_end(&line, value);
        (end, caret_line(&layout, end as i32, false) > row)
    }
}

fn line_end(line: &pango::LayoutLine, value: &str) -> usize {
    let start = line.start_index() as usize;
    let end = start + line.length() as usize;
    end - usize::from(end > start && value.as_bytes()[end - 1] == b'\n')
}

// The strong caret at the start of a line is on its base-direction
// leading edge, even when the first glyph runs in the opposite direction.
fn trailing_edge(layout: &pango::Layout, line: &pango::LayoutLine, left: i32, width: i32) -> (i32, bool) {
    let leading = layout.cursor_pos(line.start_index()).0.x();
    let rtl = leading > left;
    (if rtl { left } else { left + width }, rtl)
}

fn caret_line(layout: &pango::Layout, index: i32, upstream: bool) -> i32 {
    let (row, _) = layout.index_to_line_x(index, false);
    if upstream && row > 0 && layout.line_readonly(row - 1)
        .is_some_and(|line| line.start_index() + line.length() == index)
    {
        return row - 1;
    }
    row
}

fn caret_rect(layout: &pango::Layout, index: i32, upstream: bool) -> pango::Rectangle {
    if !upstream { return layout.cursor_pos(index).0; }
    let (row, _) = layout.index_to_line_x(index, false);
    let line = caret_line(layout, index, upstream);
    if line == row {
        return layout.cursor_pos(index).0;
    }
    let Some(line_layout) = layout.line_readonly(line) else { return layout.cursor_pos(index).0 };
    let mut iter = layout.iter();
    for _ in 0..line {
        iter.next_line();
    }
    let (_, bounds) = iter.line_extents();
    let (x, _) = trailing_edge(layout, &line_layout, bounds.x(), bounds.width());
    pango::Rectangle::new(x, bounds.y(), 0, bounds.height())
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
    scroll_limit: [u32; 2],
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
        let scroll_limit = [
            if wrap.is_none() { (f64::from(text_width) + 1.0 - width).max(0.0).ceil() as u32 } else { 0 },
            if textarea { (f64::from(text_height) - clip_height).max(0.0).ceil() as u32 } else { 0 },
        ];
        if let Some(offset) = control.control_appearance.text_view_offset.filter(|_| selection.is_some()) {
            for axis in 0..2 {
                origin[axis] -= f64::from(offset[axis].min(scroll_limit[axis]));
            }
        } else if let Some([_, focus]) = selection {
            let cursor = caret_rect(&layout, focus, control.control_appearance.caret_upstream);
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
            scroll_limit,
        }
    }

    fn offset_at(&self, label: &str, [x, y]: [f64; 2], single_line: bool) -> usize {
        let [left, top] = self.origin;
        let units = |px| (px * f64::from(SCALE)) as i32;
        // A single-line drag above or below the field still selects by x.
        let line_y = if single_line { 0 } else { units(y - top) };
        let (_, index, trailing) = self.layout.xy_to_index(units(x - left), line_y);
        trailing_offset(label, index, trailing)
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
        let cursor = caret_rect(&text.layout, start, control.control_appearance.caret_upstream);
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
    control: &BoxNode, metrics: &PangoMetrics, point: [f64; 2],
) -> Option<usize> {
    control_text_hit(control, metrics, point, false, false).map(|hit| hit.offset)
}

#[derive(Clone, Copy)]
pub struct ControlTextDrag {
    pub offset: usize,
    pub scroll: Option<[u32; 2]>,
    pub continues: bool,
}

/// Hit test at the visible edge while a captured pointer remains outside a
/// scrollable text viewport. Only a timed sample advances the viewport.
pub fn control_text_drag_at(
    control: &BoxNode, metrics: &PangoMetrics, point: [f64; 2], advance: bool,
) -> Option<ControlTextDrag> {
    control_text_hit(control, metrics, point, true, advance)
}

fn control_text_hit(
    control: &BoxNode, metrics: &PangoMetrics, mut point: [f64; 2], drag: bool, advance: bool,
) -> Option<ControlTextDrag> {
    let appearance = control.control_appearance;
    let single_line = matches!(appearance.kind, ControlKind::Field { .. });
    if !single_line && !matches!(appearance.kind, ControlKind::Textarea { .. })
        || appearance.disabled || control.width <= 0.0 || control.height <= 0.0
    {
        return None;
    }
    let label = control.control_label.as_deref()?;
    if appearance.placeholder || label.is_empty() {
        return Some(ControlTextDrag { offset: 0, scroll: None, continues: false });
    }
    let mut text = LabelLayout::new(control, label, metrics.layout_for(label, &control.props.font));
    let mut scroll = appearance.text_view_offset;
    let mut continues = false;
    if drag {
        let mut applied = [0; 2];
        let mut changed = false;
        for axis in 0..2 {
            let limit = text.scroll_limit[axis];
            if limit == 0 { continue; }
            let edge = text.clip[axis];
            let far = edge + text.clip[axis + 2];
            let distance = point[axis] - point[axis].clamp(edge, far);
            point[axis] = point[axis].clamp(edge, (far - 0.25).max(edge));
            let current = (edge - text.origin[axis]).round() as u32;
            let next = drag_scroll_step(current, limit, distance, advance);
            continues |= (distance < 0.0 && next > 0) || (distance > 0.0 && next < limit);
            changed |= next != current;
            applied[axis] = next;
            if next != current {
                text.origin[axis] = edge - f64::from(next);
            }
        }
        if changed || scroll.is_some() {
            scroll = Some(applied);
        }
    }
    Some(ControlTextDrag { offset: text.offset_at(label, point, single_line), scroll, continues })
}

fn drag_scroll_step(offset: u32, limit: u32, distance: f64, advance: bool) -> u32 {
    if !advance || distance == 0.0 {
        return offset.min(limit);
    }
    let step = (distance.abs() / 2.0).ceil().clamp(6.0, 42.0) as u32;
    if distance < 0.0 {
        offset.saturating_sub(step)
    } else {
        offset.saturating_add(step).min(limit)
    }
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
        let (second, x) = geometry.vertical_caret(&metrics, label, (1, false), true, None);
        let (third, _) = geometry.vertical_caret(&metrics, label, second, true, Some(x));
        assert_eq!(caret_line(&text.layout, second.0 as i32, second.1), 1);
        assert_eq!(caret_line(&text.layout, third.0 as i32, third.1), 2);
        assert_eq!(geometry.vertical_caret(&metrics, label, second, false, Some(x)).0, (1, false));
    }

    #[test]
    fn vertical_caret_keeps_the_exact_offset_at_the_ends_of_wrapped_rows() {
        let metrics = PangoMetrics::new();
        for (label, x) in [
            ("abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz", 1_000 * SCALE),
            ("אבגדהוזחטיכלמנסעפצקרשתאבגדהוזחטיכלמנסעפצקרשת", -1_000 * SCALE),
        ] {
            let mut control = control(ControlKind::Textarea { cols: 10, rows: 2 }, label, [0, 0]);
            control.props.font.family = "monospace".into();
            let geometry = TextareaGeometry::from_box(&control).unwrap();
            let text = LabelLayout::new(&control, label, metrics.layout_for(label, &control.props.font));
            let first_end = text.layout.line_readonly(1).unwrap().start_index() as usize;
            let second_end = text.layout.line_readonly(2).unwrap().start_index() as usize;

            let (second, _) = geometry.vertical_caret(&metrics, label, (0, false), true, Some(x));
            assert_eq!(second, (second_end, true));
            assert_eq!(caret_line(&text.layout, second.0 as i32, second.1), 1);
            assert_eq!(geometry.vertical_caret(&metrics, label, second, false, Some(x)).0, (first_end, true));
            assert_eq!(geometry.vertical_caret(&metrics, label, (0, false), true, Some(-x)).0, (first_end, false));
        }
    }

    #[test]
    fn vertical_caret_accounts_for_a_right_aligned_rtl_line() {
        let metrics = PangoMetrics::new();
        let label = "aaaaaaa\nאבגדה\nbbbbbbb";
        let control = control(ControlKind::Textarea { cols: 10, rows: 3 }, label, [1, 1]);
        let geometry = TextareaGeometry::from_box(&control).unwrap();
        let left = 20 * SCALE;
        let second_end = label.rfind('\n').unwrap();
        assert_eq!(geometry.vertical_caret(&metrics, label, (1, false), true, Some(left)).0, (second_end, false));
    }

    #[test]
    fn visual_line_edges_keep_the_exact_shared_caret_offset() {
        let metrics = PangoMetrics::new();
        let label = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nβ\n";
        let mut control = control(ControlKind::Textarea { cols: 6, rows: 2 }, label, [0, 0]);
        let geometry = TextareaGeometry::from_box(&control).unwrap();
        let label_layout = || metrics.layout_for(label, &control.props.font);
        let text = LabelLayout::new(&control, label, label_layout());
        let boundary = text.layout.line_readonly(1).unwrap().start_index();
        assert!(boundary > 1);
        let end = geometry.line_edge(&metrics, label, (1, false), true);
        assert_eq!(end, (boundary as usize, true));
        assert_eq!(geometry.line_edge(&metrics, label, end, false), (0, false));
        assert_eq!(
            geometry.line_edge(&metrics, label, (end.0, false), false),
            (end.0, false)
        );
        let earlier = caret_rect(&text.layout, boundary, true);
        let later = caret_rect(&text.layout, boundary, false);
        assert!(earlier.y() < later.y());
        assert!(earlier.x() > later.x());
        control.control_text_selection = Some([end.0; 2]);
        control.control_appearance.caret_upstream = true;
        let upstream = paint_pixels(&control, &metrics);
        control.control_appearance.caret_upstream = false;
        assert_ne!(upstream, paint_pixels(&control, &metrics));

        control.props.white_space = donnatella_layout::box_tree::WhiteSpace::Pre;
        let unwrapped = TextareaGeometry::from_box(&control).unwrap();
        let newline = label.find('\n').unwrap();
        assert_eq!(unwrapped.line_edge(&metrics, label, (1, false), true), (newline, false));
        assert_eq!(unwrapped.line_edge(&metrics, label, (newline + 1, false), false), (newline + 1, false));
        assert_eq!(unwrapped.line_edge(&metrics, label, (label.len(), false), true), (label.len(), false));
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
    fn control_pointer_autoscroll_advances_the_visible_edge_and_reverses() {
        let metrics = PangoMetrics::new();
        let lines = "row 12345678\n".repeat(16);
        let input = "abcdefghijklmnopqrstuvwxyz".repeat(8);
        for (kind, label, axis, beyond, reverse) in [
            (ControlKind::Textarea { rows: 3, cols: 12 }, lines.as_str(), 1, [90.0, 105.0], [90.0, -35.0]),
            (ControlKind::Field { size: 12 }, input.as_str(), 0, [185.0, 28.0], [-35.0, 28.0]),
        ] {
            let mut field = control(kind, label, [0, 0]);
            let first = control_text_drag_at(&field, &metrics, beyond, false).unwrap();
            assert!(first.continues);
            assert_eq!(first.scroll, None);

            let mut last = first;
            for _ in 0..4 {
                let next = control_text_drag_at(&field, &metrics, beyond, true).unwrap();
                assert!(next.offset > last.offset);
                assert!(next.continues);
                let scroll = next.scroll.unwrap();
                assert!(scroll[axis] > last.scroll.unwrap_or_default()[axis]);
                assert_eq!(scroll[1 - axis], 0);
                field.control_text_selection = Some([0, next.offset]);
                field.control_appearance.text_view_offset = next.scroll;
                last = next;
            }

            let reversed = control_text_drag_at(&field, &metrics, reverse, true).unwrap();
            assert!(reversed.offset < last.offset);
            assert!(reversed.scroll.unwrap()[axis] < last.scroll.unwrap()[axis]);
            assert!(reversed.continues);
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
