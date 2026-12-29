//! Physical measurement and self-alignment for items in a vertical grid.

use super::{
    AlignItems, AlignSelf, BoxKind, BoxNode, BoxSizing, Cb, FlexAxes, JustifyItems, Layout, Length,
    Position, ResolvedProps, TableAxes, TrialSize, layout_block_f, max_content_width,
    min_content_width, relative_offset, translate, vertical_block,
};

fn explicit(value: Option<Length>) -> Option<Length> {
    value.filter(|length| *length != Length::Auto)
}

fn item_align(item: &ResolvedProps, grid: &ResolvedProps) -> AlignItems {
    match item.align_self {
        AlignSelf::Auto => grid.align_items,
        AlignSelf::Items(align) => align,
    }
}

/// A percentage margin or padding refers to the area's inline size even
/// when that axis is physical height.
fn margin(item: &ResolvedProps, inline: Option<f64>, layout: &Layout) -> [f64; 4] {
    item.margin
        .map(|side| layout.resolve_len(&side, item, inline))
}

fn line_edges(item: &ResolvedProps, inline: f64, layout: &Layout, sides: [usize; 2]) -> f64 {
    if item.box_sizing == BoxSizing::BorderBox {
        return 0.0;
    }
    sides
        .into_iter()
        .map(|side| {
            layout.resolve_len(&item.padding[side], item, Some(inline))
                + layout.resolve_len(&item.border_width[side], item, None)
        })
        .sum()
}

fn stretch(item: &BoxNode, sides: [usize; 2]) -> bool {
    item.kind != BoxKind::Replaced
        && item.props.aspect_ratio.is_none()
        && sides
            .into_iter()
            .all(|side| item.props.margin[side] != Length::Auto)
}

fn stretched_height(
    item: &BoxNode,
    grid: &ResolvedProps,
    inline: f64,
    margin: [f64; 4],
    layout: &Layout,
) -> Option<f64> {
    let p = &item.props;
    (p.justify_self.unwrap_or(grid.justify_items) == JustifyItems::Stretch
        && explicit(p.height).is_none()
        && stretch(item, [0, 2]))
    .then(|| (inline - margin[0] - margin[2] - line_edges(p, inline, layout, [0, 2])).max(0.0))
}

pub(super) fn inline_contribution(
    item: &BoxNode,
    available_width: f64,
    layout: &Layout,
    cb: Cb,
) -> (f64, f64) {
    let l = layout.with_containing_height(None);
    if item.props.writing_mode.is_vertical() {
        let minimum = vertical_block::min_outer_inline_content(item, &l);
        let preferred = l
            .measure_trial(item, available_width, cb, None)
            .outer_height;
        (minimum, preferred.max(minimum))
    } else {
        let preferred = l
            .measure_trial(
                item,
                available_width.max(max_content_width(item, &l)),
                cb,
                None,
            )
            .outer_height;
        (preferred, preferred)
    }
}

pub(super) fn block_contribution(
    item: &BoxNode,
    grid: &ResolvedProps,
    inline: f64,
    available_width: f64,
    layout: &Layout,
    cb: Cb,
) -> f64 {
    let p = &item.props;
    let margin = margin(p, Some(inline), layout);
    let edges = line_edges(p, inline, layout, [1, 3]);
    let size = |length: Option<Length>| {
        explicit(length)
            .filter(|length| !length.has_percent())
            .map(|length| layout.resolve_len(&length, p, None))
    };
    let preferred = if let Some(width) = size(p.width) {
        width + edges
    } else if item.props.writing_mode.is_vertical() {
        let l = layout.with_containing_height(Some(inline));
        let height = stretched_height(item, grid, inline, margin, &l);
        l.measure_trial(
            item,
            available_width,
            cb,
            Some(TrialSize {
                width: None,
                height,
            }),
        )
        .width
    } else {
        max_content_width(item, layout)
    };
    let preferred = preferred
        .min(size(p.max_width).map_or(f64::INFINITY, |max| max + edges))
        .max(size(p.min_width).map_or(edges, |min| min + edges));
    (preferred + margin[1] + margin[3]).max(0.0)
}

pub(super) fn place_item(
    item: &mut BoxNode,
    grid: &ResolvedProps,
    [x, y, width, height]: [f64; 4],
    layout: &Layout,
    cb: Cb,
) {
    let p = item.props.clone();
    let margin = margin(&p, Some(height), layout);
    let justify = p.justify_self.unwrap_or(grid.justify_items);
    let align = item_align(&p, grid);
    let inline_reverse = grid.writing_mode.inline_reversed(grid.direction_rtl);
    let block_reverse = grid.writing_mode.block_reversed();
    let inline_sides = if inline_reverse { [2, 0] } else { [0, 2] };
    let block_sides = if block_reverse { [1, 3] } else { [3, 1] };
    let l = layout.with_containing_height(Some(height));
    let height_override = stretched_height(item, grid, height, margin, &l).map(Length::Px);
    let width_override = (align == AlignItems::Stretch
        && explicit(p.width).is_none()
        && p.intrinsic_width.is_none()
        && stretch(item, [1, 3]))
    .then(|| {
        Length::Px((width - margin[1] - margin[3] - line_edges(&p, height, &l, [1, 3])).max(0.0))
    });
    let available = if p.writing_mode.is_vertical()
        || explicit(p.width).is_some()
        || width_override.is_some()
    {
        width
    } else {
        let available = (width - margin[1] - margin[3]).max(0.0);
        max_content_width(item, &l).min(available.max(min_content_width(item, &l)))
    };
    item.props.width = width_override.or(explicit(p.width));
    item.props.height = height_override.or(explicit(p.height));
    item.props.margin = [Length::Px(0.0); 4];
    item.props.padding = p.padding.map(|padding| {
        if padding.has_percent() {
            Length::Px(l.resolve_len(&padding, &p, Some(height)))
        } else {
            padding
        }
    });
    layout_block_f(item, 0.0, 0.0, available, &l, &mut Vec::new(), cb);
    item.props.width = p.width;
    item.props.height = p.height;
    item.props.margin = p.margin;

    let offset = |extent: f64, size: f64, [start, end]: [usize; 2], alignment: f64, safe: bool| {
        let free = extent - size - margin[start] - margin[end];
        let adjustment = match (
            p.margin[start] == Length::Auto,
            p.margin[end] == Length::Auto,
        ) {
            (true, true) => free.max(0.0) / 2.0,
            (true, false) => free.max(0.0),
            (false, true) => 0.0,
            (false, false) if safe => free.max(0.0) * alignment,
            (false, false) => free * alignment,
        };
        margin[start] + adjustment
    };
    let item_inline_reverse = FlexAxes::axis_reversed(&p, false);
    let inline_align = match justify {
        JustifyItems::End => 1.0,
        JustifyItems::Center => 0.5,
        JustifyItems::Left => u8::from(grid.direction_rtl) as f64,
        JustifyItems::Right => u8::from(!grid.direction_rtl) as f64,
        JustifyItems::SelfStart => u8::from(item_inline_reverse != inline_reverse) as f64,
        JustifyItems::SelfEnd => u8::from(item_inline_reverse == inline_reverse) as f64,
        JustifyItems::Start | JustifyItems::Stretch => 0.0,
    };
    let block_align = match align {
        AlignItems::FlexEnd => 1.0,
        AlignItems::Center => 0.5,
        _ => 0.0,
    };
    let inline_safe = p
        .justify_self
        .map_or(grid.justify_items_safe, |_| p.justify_self_safe);
    let inline_offset = offset(height, item.height, inline_sides, inline_align, inline_safe);
    let block_offset = offset(width, item.width, block_sides, block_align, true);
    let axes = TableAxes::new(grid.writing_mode, grid.direction_rtl);
    let [left, top, ..] = axes.rect(
        [x, y],
        [height, width],
        [inline_offset, block_offset, item.height, item.width],
    );
    let (dx, dy) = if p.position == Position::Relative {
        relative_offset(&p, &l, [Some(width), Some(height)])
    } else {
        (0.0, 0.0)
    };
    translate(item, left + dx - item.x, top + dy - item.y);
}
