//! Ordinary block and inline flow in vertical writing modes.

use super::{
    BoxKind, BoxNode, BoxSizing, Cb, ClearSide, Display, FloatSide, Layout, Length,
    MarginStrut, Position, ResolvedProps, TableAxes, has_only_inline_children, layout_block_f,
    measure_inline_width_on_axis, measure_vertical_inline, place_vertical_inline_lines,
    relative_offset, supports_vertical_inline, translate, vertical_inline_children,
};

/// A vertical block uses the same physical box dimensions as the other
/// layout paths. Only its in-flow children advance along the block axis.
pub(super) fn supported(b: &BoxNode, l: &Layout) -> bool {
    let p = &b.props;
    if !p.writing_mode.is_vertical() || l.inside_table_cell || b.fieldset.is_some()
        || !(p.mixed_vertical_text || p.writing_mode.is_sideways())
        || !matches!(b.kind, BoxKind::Block | BoxKind::InlineBlock | BoxKind::AnonymousBlock)
        || !matches!(p.display, Display::Block | Display::InlineBlock)
        || p.float != FloatSide::None || p.clear != ClearSide::None
        || p.aspect_ratio.is_some() || p.intrinsic_width.is_some()
    {
        return false;
    }
    if has_only_inline_children(b) {
        return supports_vertical_inline(p)
            && vertical_inline_children(&b.children, p.writing_mode, l).is_some();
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
    vertical: bool,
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
        vertical: false,
    };
    let margin = layout_vertical_block(b, origin, containing, l, cb);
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

fn layout_vertical_block(
    b: &mut BoxNode,
    [x, y]: [f64; 2],
    containing: ContainingBlock,
    l: &Layout,
    cb: Cb,
) -> [f64; 4] {
    let p = b.props.clone();
    let (margin, padding, border) = edges(&p, l, containing.inline_size);
    let inset = std::array::from_fn::<_, 4, _>(|side| padding[side] + border[side]);
    let horizontal_edges = inset[1] + inset[3];
    let vertical_edges = inset[0] + inset[2];
    let border_box = p.box_sizing == BoxSizing::BorderBox;
    let height_inset = if border_box { 0.0 } else { vertical_edges };
    let available_width = containing.width.unwrap_or_else(|| l.viewport_width.get());
    let content_width = |preferred: f64| {
        let sized = preferred + if border_box { horizontal_edges } else { 0.0 };
        content_width_from_size(sized, horizontal_edges, &p, l, containing.width)
    };
    let width = resolve_size(p.width, &p, l, containing.width)
        .map(|width| content_width_from_size(width, horizontal_edges, &p, l, containing.width));
    let height = resolve_size(p.height, &p, l, containing.height)
        .map(|height| height + height_inset)
        .or_else(|| containing.height.filter(|_| containing.vertical).map(|height| height - margin[0] - margin[2]));
    let inline_only = has_only_inline_children(b);
    let mut child_context = l.with_containing_height(None);
    child_context.containing_width = width;
    let inline = height.map_or_else(
        || {
            if inline_only {
                measure_inline_width_on_axis(&b.children, l, false, true)
            } else {
                b.children.iter().map(|child| {
                    child_context.measure_trial(child, width.unwrap_or(available_width), cb, None).outer_height
                }).fold(0.0, f64::max)
            }
        },
        |height| (height - vertical_edges).max(0.0),
    );
    let inline = l.clamp_content_height(inline, &p, containing.height, vertical_edges);
    child_context.containing_height = Some(inline);

    b.x = x + margin[3];
    b.y = y + margin[0];
    b.height = inline + vertical_edges;
    let content_origin = [b.x + inset[3], b.y + inset[0]];
    let axes = TableAxes::new(p.writing_mode, p.direction_rtl);
    let block_extent = if inline_only {
        let extent = measure_vertical_inline(b, &p, inline, &child_context, cb).0;
        let content_extent = width.unwrap_or_else(|| content_width(extent));
        place_vertical_inline_lines(b, p.writing_mode, content_origin, inline, content_extent);
        // The line formatter gives its input the content rectangle. Restore
        // the principal box so paint and CSSOM retain the physical edges.
        b.x = x + margin[3];
        b.y = y + margin[0];
        b.height = inline + vertical_edges;
        extent
    } else {
        let child_containing = ContainingBlock {
            width,
            height: Some(inline),
            inline_size: Some(inline),
            vertical: true,
        };
        let border_start = usize::from(!p.writing_mode.block_reversed()) * 2 + 1;
        let border_end = 4 - border_start;
        let inline_start = usize::from(p.writing_mode.inline_reversed(p.direction_rtl)) * 2;
        let inline_end = 2 - inline_start;
        let mut cursor = 0.0;
        let mut previous_margin = None;
        let mut positions = Vec::with_capacity(b.children.len());
        for child in &mut b.children {
            // Normal-flow anonymous text wrappers share their parent's axes.
            if child.kind == BoxKind::AnonymousBlock {
                child.props.writing_mode = p.writing_mode;
                child.props.direction_rtl = p.direction_rtl;
                child.props.mixed_vertical_text = p.mixed_vertical_text;
                child.props.font = p.font.clone();
                child.props.line_height = p.line_height;
            }
            let margins = if supported(child, &child_context) {
                layout_vertical_block(child, [0.0; 2], child_containing, &child_context, cb)
            } else {
                layout_block_f(child, 0.0, 0.0, width.unwrap_or(available_width), &child_context, &mut Vec::new(), cb);
                edges(&child.props, l, Some(inline)).0
            };
            let before = MarginStrut::from_value(margins[border_start]);
            cursor += previous_margin.map_or(before.value(), |previous: MarginStrut| previous.merge(before).value());
            let free = (inline - child.height - margins[inline_start] - margins[inline_end]).max(0.0);
            let start_auto = child.props.margin[inline_start] == Length::Auto;
            let end_auto = child.props.margin[inline_end] == Length::Auto;
            let leading = margins[inline_start] + if start_auto {
                if end_auto { free / 2.0 } else { free }
            } else { 0.0 };
            positions.push([leading, cursor, child.height, child.width]);
            cursor += child.width;
            previous_margin = Some(MarginStrut::from_value(margins[border_end]));
        }
        let extent = cursor + previous_margin.map_or(0.0, MarginStrut::value);
        let content_extent = width.unwrap_or_else(|| content_width(extent));
        for (child, logical) in b.children.iter_mut().zip(positions) {
            let [left, top, ..] = axes.rect(content_origin, [inline, content_extent], logical);
            let (dx, dy) = if child.props.position == Position::Relative {
                relative_offset(&child.props, &child_context, content_extent)
            } else { (0.0, 0.0) };
            translate(child, left + dx - child.x, top + dy - child.y);
        }
        extent
    };
    b.width = width.unwrap_or_else(|| content_width(block_extent)) + horizontal_edges;
    margin
}
