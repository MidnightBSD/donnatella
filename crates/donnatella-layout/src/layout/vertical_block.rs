//! Ordinary block and inline flow in vertical writing modes.

use crate::box_tree::IntrinsicSize;

use super::{
    BoxKind, BoxNode, BoxSizing, Cb, ClearSide, Display, FlexAxes, FlexWrap, FloatSide, Layout, Length,
    GridIntrinsicWidth, MarginStrut, Position, ResolvedProps, TableAxes, grid_intrinsic_width,
    has_only_inline_children, is_vertical_flex, is_vertical_grid, layout_block_f, layout_flex_f,
    layout_grid_f_with_inline_size, legend_block_placement,
    measure_inline_width_on_axis, measure_vertical_inline, place_vertical_inline_lines,
    relative_offset, supports_vertical_inline, translate, vertical_inline_children,
};

/// A vertical block uses the same physical box dimensions as the other
/// layout paths. Only its in-flow children advance along the block axis.
pub(super) fn supported(b: &BoxNode, l: &Layout) -> bool {
    let p = &b.props;
    let legacy_legend = b.fieldset.as_ref().is_some_and(|fieldset| {
        fieldset.legend_at_bottom || fieldset.legend_side.is_some()
    });
    let formatted_fieldset = b.fieldset.is_some() && (is_vertical_flex(b) || is_vertical_grid(b));
    if !p.writing_mode.is_vertical() || l.inside_table_cell || legacy_legend
        || !(p.mixed_vertical_text || p.writing_mode.is_sideways())
        || !matches!(b.kind, BoxKind::Block | BoxKind::InlineBlock | BoxKind::AnonymousBlock)
        || !(matches!(p.display, Display::Block | Display::InlineBlock | Display::TableCaption) || formatted_fieldset)
        || p.float != FloatSide::None || p.clear != ClearSide::None
        || p.aspect_ratio.is_some() || p.intrinsic_width.is_some()
    {
        return false;
    }
    if has_only_inline_children(b) {
        return supports_vertical_inline(p)
            && vertical_inline_children(&b.children, p.writing_mode, l, true).is_some();
    }
    b.children.iter().all(|child| {
        child.props.float == FloatSide::None && child.props.clear == ClearSide::None
            && matches!(child.props.position, Position::Static | Position::Relative)
            && matches!(child.kind, BoxKind::Block | BoxKind::AnonymousBlock | BoxKind::Table)
    })
}

#[derive(Clone, Copy)]
struct ContainingBlock {
    width: Option<f64>,
    height: Option<f64>,
    inline_size: Option<f64>,
    inline_sizing: InlineSizing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InlineSizing {
    Intrinsic,
    Fill,
    FitContent,
}

pub(super) fn layout(
    b: &mut BoxNode,
    origin: [f64; 2],
    width: f64,
    margin_top: Option<f64>,
    margin_bottom: Option<f64>,
    l: &Layout,
    cb: Cb,
) -> f64 {
    let containing = ContainingBlock {
        width: Some(width),
        height: l.containing_height,
        inline_size: Some(width),
        inline_sizing: InlineSizing::Intrinsic,
    };
    let (margin, _) = layout_vertical_block(b, origin, containing, l, cb);
    if let Some(top) = margin_top {
        translate(b, 0.0, top - margin[0]);
    }
    margin_top.unwrap_or(margin[0]) + b.height + margin_bottom.unwrap_or(margin[2])
}

fn edges(p: &ResolvedProps, l: &Layout, basis: Option<f64>) -> ([f64; 4], [f64; 4], [f64; 4]) {
    (
        p.margin.map(|length| l.resolve_len(&length, p, basis)),
        p.padding.map(|length| l.resolve_len(&length, p, basis)),
        p.border_width.map(|length| l.resolve_len(&length, p, None)),
    )
}

fn resolve_size(length: Option<Length>, p: &ResolvedProps, l: &Layout, basis: Option<f64>) -> Option<f64> {
    length.filter(|length| *length != Length::Auto && (basis.is_some() || !length.has_percent()))
        .map(|length| l.resolve_len(&length, p, basis))
}

fn used_width(preferred: f64, p: &ResolvedProps, l: &Layout, basis: Option<f64>) -> f64 {
    let maximum = resolve_size(p.max_width, p, l, basis).unwrap_or(f64::INFINITY);
    let minimum = resolve_size(p.min_width, p, l, basis).unwrap_or(0.0);
    preferred.min(maximum).max(minimum)
}

fn content_width_from_size(size: f64, inset: f64, p: &ResolvedProps, l: &Layout, basis: Option<f64>) -> f64 {
    let used = used_width(size, p, l, basis);
    if p.box_sizing == BoxSizing::BorderBox {
        (used - inset).max(0.0)
    } else {
        used.max(0.0)
    }
}

/// Avoid formatting the contents twice when both dimensions are known.
pub(super) fn definite_border_box(b: &BoxNode, available: f64, l: &Layout) -> Option<[f64; 2]> {
    if b.fieldset.is_some() {
        return None;
    }
    let p = &b.props;
    let width = resolve_size(p.width, p, l, Some(available))?;
    let height = resolve_size(p.height, p, l, l.containing_height)?;
    let (_, padding, border) = edges(p, l, Some(available));
    let horizontal = (padding[1] + border[1]) + (padding[3] + border[3]);
    let vertical = (padding[0] + border[0]) + (padding[2] + border[2]);
    let width = content_width_from_size(width, horizontal, p, l, Some(available));
    let height = if p.box_sizing == BoxSizing::BorderBox {
        (height - vertical).max(0.0)
    } else {
        height.max(0.0)
    };
    let height = l.clamp_content_height(height, p, l.containing_height, vertical);
    Some([width + horizontal, height + vertical])
}

fn min_inline_content(b: &BoxNode, l: &Layout) -> f64 {
    if b.fieldset.is_none() && is_vertical_grid(b) {
        return grid_intrinsic_width(b, &l.with_containing_height(None), GridIntrinsicWidth::FieldsetMinContent);
    }
    if has_only_inline_children(b) {
        return measure_inline_width_on_axis(&b.children, l, true, true);
    }
    let mut sizes = b.children.iter()
        .filter(|child| !matches!(child.props.position, Position::Absolute | Position::Fixed))
        .map(|child| min_outer_inline_content(child, l));
    if is_vertical_flex(b) && FlexAxes::new(&b.props).row && b.props.flex_wrap == FlexWrap::Nowrap {
        // All in-flow items contribute to a single row's inline minimum.
        // Gaps on that axis form part of the minimum as well.
        let gap = l.resolve_len(&b.props.gap[1], &b.props, None).max(0.0);
        sizes.next().map_or(0.0, |first| first + sizes.map(|size| size + gap).sum::<f64>())
    } else {
        sizes.fold(0.0, f64::max)
    }
}

pub(super) fn min_outer_inline_content(b: &BoxNode, l: &Layout) -> f64 {
    let (margin, padding, border) = edges(&b.props, l, None);
    let insets = padding[0] + padding[2] + border[0] + border[2];
    let offset = if b.props.box_sizing == BoxSizing::BorderBox { 0.0 } else { insets };
    let size = resolve_size(b.props.height, &b.props, l, None)
        .map_or_else(|| min_inline_content(b, l) + insets, |height| height + offset);
    size.max(insets) + margin[0] + margin[2]
}

/// Format the ordinary, parallel block children of a vertical table cell once
/// the grid has assigned its inline size. The caller checks the subtree first
/// so it cannot enter the horizontal fallback during this pass.
pub(super) fn layout_table_cell_blocks(cell: &mut BoxNode, inline: f64, l: &Layout, cb: Cb) -> (f64, Option<f64>) {
    let mut context = l.with_containing_height(Some(inline));
    context.inside_table_cell = false;
    context.containing_width = None;
    let containing = ContainingBlock {
        width: None,
        height: Some(inline),
        inline_size: Some(inline),
        inline_sizing: InlineSizing::Fill,
    };
    let (extent, first_baseline, positions) = measure_block_children(
        &mut cell.children, &cell.props, containing, l.viewport_width.get(), &context, cb,
    );
    let extent = extent.max(0.0);
    let axes = TableAxes::new(cell.props.writing_mode, cell.props.direction_rtl);
    place_block_children(&mut cell.children, positions, axes, [0.0; 2], [inline, extent], &context);
    (extent, first_baseline)
}

fn measure_block_children(
    children: &mut [BoxNode],
    p: &ResolvedProps,
    containing: ContainingBlock,
    available_width: f64,
    l: &Layout,
    cb: Cb,
) -> (f64, Option<f64>, Vec<[f64; 4]>) {
    let block_start = if p.writing_mode.block_reversed() { 1 } else { 3 };
    let block_end = 4 - block_start;
    let inline_start = usize::from(p.writing_mode.inline_reversed(p.direction_rtl)) * 2;
    let inline_end = 2 - inline_start;
    let inline = containing.height.unwrap_or_default();
    let mut cursor = 0.0;
    let mut previous_margin = None;
    let mut positions = Vec::with_capacity(children.len());
    let mut first_baseline = None;
    for child in children {
        let (margins, child_baseline) = if supported(child, l) {
            layout_vertical_block(child, [0.0; 2], containing, l, cb)
        } else {
            layout_block_f(child, 0.0, 0.0, containing.width.unwrap_or(available_width), l, &mut Vec::new(), cb);
            (edges(&child.props, l, Some(inline)).0, None)
        };
        let before = MarginStrut::from_value(margins[block_start]);
        cursor += previous_margin.map_or(before.value(), |previous: MarginStrut| previous.merge(before).value());
        if first_baseline.is_none() && child.props.writing_mode == p.writing_mode {
            first_baseline = child_baseline.map(|baseline| cursor + baseline);
        }
        let free = (inline - child.height - margins[inline_start] - margins[inline_end]).max(0.0);
        let start_auto = child.props.margin[inline_start] == Length::Auto;
        let end_auto = child.props.margin[inline_end] == Length::Auto;
        let leading = margins[inline_start] + if start_auto {
            if end_auto { free / 2.0 } else { free }
        } else { 0.0 };
        positions.push([leading, cursor, child.height, child.width]);
        cursor += child.width;
        previous_margin = Some(MarginStrut::from_value(margins[block_end]));
    }
    (cursor + previous_margin.map_or(0.0, MarginStrut::value), first_baseline, positions)
}

fn place_block_children(
    children: &mut [BoxNode],
    positions: Vec<[f64; 4]>,
    axes: TableAxes,
    origin: [f64; 2],
    extents: [f64; 2],
    l: &Layout,
) {
    for (child, logical) in children.iter_mut().zip(positions) {
        let [left, top, ..] = axes.rect(origin, extents, logical);
        let (dx, dy) = if child.props.position == Position::Relative {
            relative_offset(&child.props, l, [l.containing_width, Some(extents[0])])
        } else { (0.0, 0.0) };
        translate(child, left + dx - child.x, top + dy - child.y);
    }
}

fn layout_vertical_block(
    b: &mut BoxNode,
    [x, y]: [f64; 2],
    containing: ContainingBlock,
    l: &Layout,
    cb: Cb,
) -> ([f64; 4], Option<f64>) {
    let p = b.props.clone();
    let (margin, padding, border) = edges(&p, l, containing.inline_size);
    let inset = std::array::from_fn::<_, 4, _>(|side| padding[side] + border[side]);
    let horizontal_edges = inset[1] + inset[3];
    let vertical_edges = inset[0] + inset[2];
    let border_box = p.box_sizing == BoxSizing::BorderBox;
    let height_inset = if border_box { 0.0 } else { vertical_edges };
    let available_width = containing.width.unwrap_or_else(|| l.viewport_width.get());
    let mut legend = b.fieldset.as_ref()
        .and_then(|fieldset| fieldset.legend_alignment)
        .map(|align| (align, b.children.remove(0)));
    let minimum = if b.fieldset.as_ref().is_some_and(|fieldset| fieldset.min_content) {
        let legend_min = legend.as_ref().map_or(0.0, |(_, legend)| {
            if is_vertical_flex(b) || is_vertical_grid(b) {
                min_outer_inline_content(legend, l)
            } else {
                min_inline_content(legend, l)
            }
        });
        min_inline_content(b, l).max(legend_min)
    } else { 0.0 };
    let content_width = |preferred: f64| {
        let sized = preferred + if border_box { horizontal_edges } else { 0.0 };
        content_width_from_size(sized, horizontal_edges, &p, l, containing.width)
    };
    let width = resolve_size(p.width, &p, l, containing.width)
        .map(|width| content_width_from_size(width, horizontal_edges, &p, l, containing.width));
    let height = resolve_size(p.height, &p, l, containing.height)
        .map(|height| height + height_inset)
        .or_else(|| containing.height.filter(|_| {
            p.intrinsic_height.is_none() && containing.inline_sizing == InlineSizing::Fill
        }).map(|height| height - margin[0] - margin[2]));
    let inline_only = has_only_inline_children(b);
    let mut child_context = l.with_containing_height(None);
    child_context.containing_width = width;
    let inline = height.map_or_else(
        || {
            if p.intrinsic_height == Some(IntrinsicSize::MinContent) {
                return min_inline_content(b, l);
            }
            let preferred = if inline_only {
                measure_inline_width_on_axis(&b.children, l, false, true)
            } else {
                b.children.iter().map(|child| {
                    child_context.measure_trial(child, width.unwrap_or(available_width), cb, None).outer_height
                }).fold(0.0, f64::max)
            };
            legend.as_ref().map_or(preferred, |(_, legend)| {
                let legend_size = child_context.measure_trial(legend, width.unwrap_or(available_width), cb, None);
                preferred.max(legend_size.outer_height)
            })
        },
        |height| (height - vertical_edges).max(0.0),
    );
    let fit = p.intrinsic_height == Some(IntrinsicSize::FitContent)
        || p.intrinsic_height.is_none() && containing.inline_sizing == InlineSizing::FitContent;
    let inline = if height.is_none() && fit {
        let available = containing.height.unwrap_or(inline + vertical_edges)
            - margin[0] - margin[2] - vertical_edges;
        inline.min(available.max(min_inline_content(b, l)))
    } else { inline };
    let inline = l.clamp_content_height(inline, &p, containing.height, vertical_edges).max(minimum);
    child_context.containing_height = Some(inline);

    let block_start = if p.writing_mode.block_reversed() { 1 } else { 3 };
    let legend_placement = legend.as_mut().map(|(_, legend)| {
        let containing = ContainingBlock {
            width,
            height: Some(inline),
            inline_size: Some(inline),
            inline_sizing: InlineSizing::FitContent,
        };
        let margins = if supported(legend, &child_context) {
            layout_vertical_block(legend, [0.0; 2], containing, &child_context, cb).0
        } else {
            layout_block_f(legend, 0.0, 0.0, width.unwrap_or(available_width), &child_context, &mut Vec::new(), cb);
            edges(&legend.props, l, Some(inline)).0
        };
        let placement = legend_block_placement(border[block_start], legend.width,
            margins[block_start], margins[4 - block_start]);
        (placement, margins)
    });
    let reserve = legend_placement.as_ref().map_or(0.0, |(placement, _)| placement.reserve);
    let content_width = |preferred: f64| (content_width(preferred + reserve) - reserve).max(0.0);
    let width = width.map(|width| (width - reserve).max(0.0));
    child_context.containing_width = width;

    b.x = x + margin[3];
    b.y = y + margin[0];
    b.height = inline + vertical_edges;
    let start_reserve = if block_start == 3 { reserve } else { 0.0 };
    let content_origin = [b.x + inset[3] + start_reserve, b.y + inset[0]];
    let axes = TableAxes::new(p.writing_mode, p.direction_rtl);
    let (block_extent, first_baseline) = if b.fieldset.is_some() && (is_vertical_flex(b) || is_vertical_grid(b)) {
        let content = &mut b.children[0];
        content.props.width = width.map(Length::Px);
        let content_limit = |constraint| {
            let edges = if border_box { horizontal_edges } else { 0.0 };
            resolve_size(constraint, &p, l, containing.width)
                .map(|size| Length::Px((size - edges - reserve).max(0.0)))
        };
        content.props.min_width = content_limit(p.min_width);
        content.props.max_width = content_limit(p.max_width);
        // The anonymous box fills the used inline size even if it is
        // automatic. Only a definite size resolves children's percentages.
        let mut context = child_context.with_containing_height(height.map(|_| inline));
        context.inside_fieldset = true;
        if is_vertical_flex(content) {
            layout_flex_f(content, content_origin[0], content_origin[1],
                width.unwrap_or(available_width), &context, &mut Vec::new(), cb, Some(inline));
        } else {
            layout_grid_f_with_inline_size(content, content_origin[0], content_origin[1],
                width.unwrap_or(available_width), &context, &mut Vec::new(), cb, None, None, Some(inline));
        }
        (content.width, None)
    } else if inline_only {
        let (extent, first_baseline) = measure_vertical_inline(b, &p, inline, &child_context, cb);
        let content_extent = width.unwrap_or_else(|| content_width(extent));
        place_vertical_inline_lines(b, p.writing_mode, content_origin, inline, content_extent);
        // The line formatter gives its input the content rectangle. Restore
        // the principal box so paint and CSSOM retain the physical edges.
        b.x = x + margin[3];
        b.y = y + margin[0];
        b.height = inline + vertical_edges;
        (extent, first_baseline)
    } else {
        let child_containing = ContainingBlock {
            width,
            height: Some(inline),
            inline_size: Some(inline),
            inline_sizing: InlineSizing::Fill,
        };
        let (extent, first_baseline, positions) = measure_block_children(
            &mut b.children, &p, child_containing, available_width, &child_context, cb,
        );
        let content_extent = width.unwrap_or_else(|| content_width(extent));
        place_block_children(&mut b.children, positions, axes, content_origin, [inline, content_extent], &child_context);
        (extent, first_baseline)
    };
    b.width = width.unwrap_or_else(|| content_width(block_extent)) + horizontal_edges + reserve;
    if let Some(fieldset) = &mut b.fieldset {
        fieldset.content_border = border;
        fieldset.content_end_padding = [padding[1], padding[2]];
        fieldset.border_offset = 0.0;
        fieldset.border_bottom_offset = 0.0;
        fieldset.border_left_offset = 0.0;
        fieldset.border_right_offset = 0.0;
        fieldset.legend_reserve = [0.0; 4];
        fieldset.legend_gap = None;
        if let (Some((align, mut legend)), Some((placement, margins))) = (legend, legend_placement) {
            use crate::box_tree::LegendAlignment;
            let free = (inline - margins[0] - margins[2] - legend.height).max(0.0);
            let alignment = match (legend.props.margin[0] == Length::Auto, legend.props.margin[2] == Length::Auto) {
                (true, true) => free / 2.0,
                (true, false) => free,
                (false, true) => 0.0,
                _ => match align {
                    LegendAlignment::Center => free / 2.0,
                    LegendAlignment::Right => free,
                    _ => 0.0,
                },
            };
            let [start, size] = placement.gap;
            let (left, gap_left) = if block_start == 3 {
                fieldset.border_left_offset = placement.border_offset;
                (placement.start, start)
            } else {
                fieldset.border_right_offset = placement.border_offset;
                (b.width - placement.start - legend.width, b.width - start - size)
            };
            let top = inset[0] + margins[0] + alignment;
            fieldset.legend_gap = Some([gap_left, top, size, legend.height]);
            fieldset.legend_reserve[block_start] = reserve;
            let (dx, dy) = if legend.props.position == Position::Relative {
                relative_offset(&legend.props, &child_context, [Some(b.width - horizontal_edges - reserve), None])
            } else { (0.0, 0.0) };
            let x = b.x + left + dx;
            let y = b.y + top + dy;
            let (x, y) = (x - legend.x, y - legend.y);
            translate(&mut legend, x, y);
            b.children.insert(0, legend);
        }
    }
    (margin, first_baseline.map(|baseline| baseline + inset[block_start] + reserve))
}
