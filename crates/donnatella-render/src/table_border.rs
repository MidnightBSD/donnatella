use crate::{ImageResources, paint_box_decoration, set_color};
use cairo::{Antialias, Context, LineCap};
use donnatella_css::Color;
use donnatella_layout::{BorderStyle, BoxKind, BoxNode, Display, FloatSide, Position, Visibility};

// CSS paints in-flow block backgrounds in the table's background
// phase. Relative table parts with automatic stacking share that phase.
// Atomic inline boxes, floats, and independently stacked subtrees paint
// in their ordered foreground pass.
pub(crate) fn is_background_child(parent: &BoxNode, b: &BoxNode) -> bool {
    let participates = match parent.kind {
        BoxKind::Table => b.kind == BoxKind::TableRow,
        BoxKind::InlineBlock if parent.props.display == Display::InlineTable => b.kind == BoxKind::TableRow,
        BoxKind::TableRow => b.kind == BoxKind::TableCell,
        _ => {
            matches!(b.kind, BoxKind::Block | BoxKind::AnonymousBlock)
                && !matches!(b.props.display, Display::InlineFlex | Display::InlineGrid)
        }
    };
    let in_flow = b.props.position == Position::Static
        || (matches!(b.kind, BoxKind::TableRow | BoxKind::TableCell)
            && b.props.position == Position::Relative
            && b.props.z_index.is_none());
    participates
        && in_flow
        && b.props.float == FloatSide::None
        && b.props.visibility == Visibility::Visible
        && b.props.opacity == 1.0
}

fn with_clip(cr: &Context, b: &BoxNode, draw: impl FnOnce()) {
    let clipped = crate::clip_overflow(cr, b);
    draw();
    if clipped {
        cr.restore().unwrap();
    }
}

pub(crate) fn paint_part_backgrounds(cr: &Context, part: &BoxNode, containing: f64, images: &ImageResources<'_>) {
    with_clip(cr, part, || {
        paint_box_decoration(cr, part, containing, images);
        for child in &part.children {
            if is_background_child(part, child) {
                paint_part_backgrounds(cr, child, part.width, images);
            }
        }
    });
}

pub(crate) fn paint(cr: &Context, table: &BoxNode) {
    for segment in &table.collapsed_borders {
        let (along, across) = if segment.horizontal {
            (table.x, table.y)
        } else {
            (table.y, table.x)
        };
        let start_axis = along + segment.start;
        let end_axis = along + segment.end;
        let start = start_axis - segment.start_join.abs();
        let end = end_axis + segment.end_join.abs();
        let length = end - start;
        if length <= 0.0 || segment.color.a == 0.0 {
            continue;
        }
        let center = across + segment.center;
        let thickness = segment.width;
        let rect = |offset, width| {
            if segment.horizontal {
                cr.rectangle(start, offset, length, width);
            } else {
                cr.rectangle(offset, start, width, length);
            }
        };
        let offset = center - thickness / 2.0;
        let joined = segment.start_join != 0.0 || segment.end_join != 0.0;
        if joined {
            cr.save().unwrap();
            let antialias = cr.antialias();
            cr.set_antialias(Antialias::None);
            // Clip only the diagonal, with spare room around the stripe
            // so Cairo can still antialias the long edges normally.
            let point = |along, across| {
                if segment.horizontal {
                    (along, across)
                } else {
                    (across, along)
                }
            };
            let (x, y) = point(start_axis + 2.0 * segment.start_join, center - thickness);
            cr.move_to(x, y);
            for (along, across) in [
                (end_axis + 2.0 * segment.end_join, center - thickness),
                (end_axis - 2.0 * segment.end_join, center + thickness),
                (start_axis - 2.0 * segment.start_join, center + thickness),
            ] {
                let (x, y) = point(along, across);
                cr.line_to(x, y);
            }
            cr.close_path();
            cr.clip();
            cr.set_antialias(antialias);
        }
        set_color(cr, segment.color);
        match segment.style {
            BorderStyle::Dashed | BorderStyle::Dotted => {
                cr.save().unwrap();
                rect(offset, thickness);
                cr.clip();
                cr.set_line_width(thickness);
                if segment.style == BorderStyle::Dashed {
                    cr.set_line_cap(LineCap::Butt);
                    cr.set_dash(&[3.0 * thickness, 2.0 * thickness], 0.0);
                } else {
                    cr.set_line_cap(LineCap::Round);
                    cr.set_dash(&[0.0, 2.0 * thickness], 0.0);
                }
                if segment.horizontal {
                    cr.move_to(start, center);
                    cr.line_to(end, center);
                } else {
                    cr.move_to(center, start);
                    cr.line_to(center, end);
                }
                cr.stroke().unwrap();
                cr.restore().unwrap();
            }
            BorderStyle::Double if thickness >= 3.0 => {
                rect(offset, thickness / 3.0);
                rect(offset + 2.0 * thickness / 3.0, thickness / 3.0);
                cr.fill().unwrap();
            }
            BorderStyle::Ridge | BorderStyle::Groove | BorderStyle::Inset | BorderStyle::Outset => {
                // The collapsed model paints inset as ridge and outset
                // as groove. The negative side of a ridge catches light.
                let ridge = matches!(segment.style, BorderStyle::Ridge | BorderStyle::Inset);
                let light = shade(segment.color, 255);
                let dark = shade(segment.color, 0);
                let (near, far) = if ridge { (light, dark) } else { (dark, light) };
                set_color(cr, near);
                rect(offset, thickness / 2.0);
                cr.fill().unwrap();
                set_color(cr, far);
                rect(center, thickness / 2.0);
                cr.fill().unwrap();
            }
            _ => {
                rect(offset, thickness);
                cr.fill().unwrap();
            }
        }
        if joined {
            cr.restore().unwrap();
        }
    }
}

pub(crate) fn shade(color: Color, towards: u16) -> Color {
    let blend = |channel: u8| ((2 * u16::from(channel) + towards) / 3) as u8;
    Color {
        r: blend(color.r),
        g: blend(color.g),
        b: blend(color.b),
        a: color.a,
    }
}

#[cfg(test)]
mod tests {
    use crate::render_to_surface;
    use donnatella_layout::{MockMetrics, build_and_layout};

    fn sample_pixels(html: &str, css: &str, points: &[(usize, usize)]) -> Vec<u32> {
        let doc = donnatella_html::parse(html);
        let css = format!(
            "body {{margin:0}} table {{border-collapse:collapse}}
             td {{width:36px; height:20px; padding:0}}
             {css}"
        );
        let tree = build_and_layout(&doc, &css, 80.0, &MockMetrics);
        let mut surface = render_to_surface(80, 50, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        points
            .iter()
            .map(|&(x, y)| {
                let offset = y * stride + x * 4;
                let value = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
                value & 0xffffff
            })
            .collect()
    }

    #[test]
    fn mixed_solid_and_double_borders_share_an_outer_miter() {
        let pixels = sample_pixels(
            "<table><tr><td></td></tr></table>",
            "table {border-top:12px double blue; border-left:8px solid red}",
            &[(1, 1), (1, 8), (3, 7), (10, 2), (10, 5), (10, 9)],
        );
        assert_eq!(
            pixels,
            [0x0000ff, 0xff0000, 0xff0000, 0x0000ff, 0xffffff, 0x0000ff]
        );
    }

    #[test]
    fn intersecting_cell_edges_can_form_an_internal_miter() {
        let pixels = sample_pixels(
            "<table><colgroup><col span=2 style='width:36px'></colgroup>
             <tr><td class=corner></td><td></td></tr>
             <tr><td></td><td></td></tr></table>",
            "table {table-layout:fixed; width:72px}
             .corner {border-bottom:10px solid blue; border-right:10px solid red}",
            &[(39, 26), (36, 27), (42, 27)],
        );
        assert_eq!(pixels, [0xff0000, 0x0000ff, 0xffffff]);
    }

    #[test]
    fn collapsed_inset_and_outset_paint_as_ridge_and_groove() {
        let points = [(10, 1), (10, 6), (1, 16), (6, 16)];
        for (style, colors) in [
            ("ridge", [0xb5b5b5, 0x606060, 0xb5b5b5, 0x606060]),
            ("inset", [0xb5b5b5, 0x606060, 0xb5b5b5, 0x606060]),
            ("groove", [0x606060, 0xb5b5b5, 0x606060, 0xb5b5b5]),
            ("outset", [0x606060, 0xb5b5b5, 0x606060, 0xb5b5b5]),
        ] {
            assert_eq!(
                sample_pixels(
                    "<table><tr><td></td></tr></table>",
                    &format!(
                        "table {{border-top:8px {style} #909090;
                                                  border-left:8px {style} #909090}}"
                    ),
                    &points
                ),
                colors,
                "{style}",
            );
        }
    }

    #[test]
    fn collapsed_border_layers_between_block_and_atomic_inline_backgrounds() {
        let points = [(12, 12), (30, 12), (42, 12)];
        let css = "td {width:20px; border-right:20px solid green}
                   div {width:20px}
                   span {width:40px; height:20px; background:red}";
        let html = "<table><tr><td><div><span></span></div></td></tr></table>";
        assert_eq!(
            sample_pixels(html, &format!("{css} span {{display:block}}"), &points),
            [0xff0000, 0x008000, 0xffffff],
        );
        assert_eq!(
            sample_pixels(
                html,
                &format!("{css} span {{display:inline-block}}"),
                &points
            ),
            [0xff0000, 0xff0000, 0xffffff],
        );
    }

    #[test]
    fn inline_table_collapsed_borders_paint_over_cell_backgrounds() {
        let html = "<table><tr><td></td></tr></table>";
        let css = "table { display:inline-table; vertical-align:top } td { border:2px solid blue; background:red }";
        assert_eq!(sample_pixels(html, css, &[(0, 0), (1, 1), (4, 4)]), [0x0000ff, 0x0000ff, 0xff0000]);
    }

    #[test]
    fn collapsed_borders_cover_cell_backgrounds_and_outer_corners() {
        let doc = donnatella_html::parse(
            "<table><tr><td class=red></td><td></td></tr>
             <tr><td class=blue></td><td></td></tr></table>",
        );
        let tree = build_and_layout(
            &doc,
            "body {margin:0}
             table {border-collapse:collapse; border:6px solid green;
                    table-layout:fixed; width:100px}
             td {height:20px; background:white; padding:0}
             .red, .blue {border-right-width:6px; border-right-style:solid}
             .red {border-right-color:red}
             .blue {border-right-color:blue}",
            130.0,
            &MockMetrics,
        );
        let mut surface = render_to_surface(130, 80, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rgb = |x: usize, y: usize| {
            let offset = y * stride + x * 4;
            let value = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
            value & 0xffffff
        };
        assert_eq!(rgb(0, 0), 0x008000);
        assert_eq!(rgb(49, 15), 0xff0000);
        assert_eq!(rgb(50, 15), 0xff0000);
        assert_eq!(rgb(49, 35), 0x0000ff);
        assert_eq!(rgb(50, 35), 0x0000ff);
        assert_eq!(rgb(49, 25), 0xff0000);
        assert_eq!(rgb(49, 26), 0x0000ff);
        assert_eq!(rgb(70, 26), 0xffffff);
    }
}
