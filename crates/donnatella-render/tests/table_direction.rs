use donnatella_css::Length;
use donnatella_dom::{Document, NodeId};
use donnatella_layout::{build_and_layout, BoxNode, MockMetrics};

fn find(node: &BoxNode, id: NodeId) -> &BoxNode {
    fn walk(node: &BoxNode, id: NodeId) -> Option<&BoxNode> {
        if node.element == Some(id) {
            return Some(node);
        }
        node.children.iter().find_map(|child| walk(child, id))
    }
    walk(node, id).unwrap_or_else(|| panic!("missing box for {id:?}"))
}

fn assert_columns(doc: &Document) {
    let css = "table { width: 100px; table-layout: fixed; border-spacing: 0 }
               col:first-child { width: 30px } col:last-child { width: 70px }";
    let tree = build_and_layout(doc, css, 320.0, &MockMetrics);
    let cell = |name| find(&tree.root, doc.get_element_by_id(name).unwrap());

    let first = cell("first");
    let second = cell("second");
    let span = cell("span");
    assert_eq!(first.width, 30.0);
    assert_eq!(second.width, 70.0);
    assert_eq!(first.x, second.x + second.width);
    assert_eq!((span.x, span.width), (second.x, 100.0));

    let first_ltr = cell("first-ltr");
    let second_ltr = cell("second-ltr");
    assert_eq!(first_ltr.x + first_ltr.width, second_ltr.x);
}

#[test]
fn table_columns_follow_html_direction_and_author_css_in_each_parser_mode() {
    let body = r#"<div dir="RTL">
        <table><colgroup><col/><col/></colgroup><tbody>
          <tr><td id="first">A</td><td id="second">B</td></tr>
          <tr><td id="span" colspan="2">Full width</td></tr>
        </tbody></table>
        <table dir="rtl" style="direction: ltr"><tbody>
          <tr><td id="first-ltr">A</td><td id="second-ltr">B</td></tr>
        </tbody></table>
    </div>"#;
    for mode in [
        donnatella_html::ParserMode::Html4,
        donnatella_html::ParserMode::Html5,
    ] {
        assert_columns(&donnatella_html::parse_with_mode(
            &format!("<!doctype html>{body}"),
            mode,
        ));
    }
    let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    assert_columns(&donnatella_xml::parse(&xhtml).unwrap());
}

#[test]
fn collapsed_bottom_border_follows_the_end_of_a_row_span() {
    let doc = donnatella_html::parse(
        "<!doctype html><table style='border-collapse:collapse'><tbody>
           <tr><td id=span rowspan=2 style='border-width:0 0 6px 0;border-style:none none solid none'>Span</td><td>A</td></tr>
           <tr><td id=middle>B</td></tr>
           <tr><td id=below>C</td><td>D</td></tr>
         </tbody></table>",
    );
    let tree = build_and_layout(&doc, "", 320.0, &MockMetrics);
    let cell = |name| find(&tree.root, doc.get_element_by_id(name).unwrap());
    assert_eq!(cell("span").props.border_width[2], Length::Px(3.0));
    assert_eq!(cell("middle").props.border_width[0], Length::Px(0.0));
    assert_eq!(cell("below").props.border_width[0], Length::Px(3.0));
}

#[test]
fn wider_collapsed_border_stems_paint_across_the_through_border() {
    let doc = donnatella_html::parse(
        "<!doctype html><table><col><col>
           <tr><td id=first><td class=near>
           <tr class=removed><td><td>
           <tr><td id=last><td class=far>
         </table>",
    );
    for (mode, block_side, inline_side) in [
        ("horizontal-tb", "bottom", "left"),
        ("vertical-lr", "right", "top"),
    ] {
        for stem_on_start in [true, false] {
            let (stem, side) = match (mode, stem_on_start) {
                (_, true) => ("first", block_side),
                ("horizontal-tb", false) => ("last", "top"),
                (_, false) => ("last", "left"),
            };
            for stem_width in [24, 4] {
                let css = format!(
                    "body {{margin:0}}
                     table {{writing-mode:{mode};border-collapse:collapse}}
                     td {{inline-size:50px;block-size:50px;padding:0}}
                     .removed {{visibility:collapse}}
                     .near {{border-{inline_side}:8px solid lime}}
                     .far {{border-{inline_side}:12px solid lime}}
                     #{stem} {{border-{side}:{stem_width}px solid red}}"
                );
                let tree = build_and_layout(&doc, &css, 180.0, &MockMetrics);
                let first = find(&tree.root, doc.get_element_by_id("first").unwrap());
                let x = (first.x + first.width) as usize;
                let y = (first.y + first.height) as usize;
                let mut surface = donnatella_render::render_to_surface(180, 180, &tree).unwrap();
                let stride = surface.stride() as usize;
                let data = surface.data().unwrap();
                let pixel = |inline, block| {
                    let (x, y) = if mode == "horizontal-tb" {
                        (x + inline, y + block)
                    } else {
                        (x + block, y + inline)
                    };
                    let offset = y * stride + x * 4;
                    u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap()) & 0x00ff_ffff
                };
                let expected = if stem_width == 24 { 0xff0000 } else { 0x00ff00 };
                assert_eq!(pixel(5, 1), expected, "{mode} {stem} {stem_width}");
                assert_eq!(pixel(3, 16), 0x00ff00, "{mode} {stem} {stem_width}");
                assert_eq!(pixel(7, 1), 0xffffff, "{mode} {stem} {stem_width}");
            }
        }
    }
}
