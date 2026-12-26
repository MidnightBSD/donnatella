use crate::set_color;
use cairo::{Context, LineCap};
use donnatella_layout::{BorderStyle, BoxNode};

pub(crate) fn paint(cr: &Context, table: &BoxNode) {
    for segment in &table.collapsed_borders {
        let (along, across) = if segment.horizontal {
            (table.x, table.y)
        } else {
            (table.y, table.x)
        };
        let start = along + segment.start;
        let end = along + segment.end;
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
            _ => {
                rect(offset, thickness);
                cr.fill().unwrap();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::render_to_surface;
    use donnatella_layout::{MockMetrics, build_and_layout};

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
