//! Sizes of flex and grid items, ratio boxes and buttons with markup inside.

use donnatella_layout::box_tree::{BoxKind, BoxNode};
use donnatella_layout::{build_and_layout, MockMetrics};

fn rects(body: &str) -> Vec<[f64; 4]> {
    let doc = donnatella_html::parse(&format!("<!DOCTYPE html><body style='margin:0'>{body}"));
    let tree = build_and_layout(&doc, "", 800.0, &MockMetrics);
    fn walk(b: &BoxNode, doc: &donnatella_dom::Document, out: &mut Vec<(String, [f64; 4])>) {
        if let Some(id) = b.element.filter(|_| b.kind != BoxKind::TextRun).and_then(|node| doc.get_attribute(node, "id")) {
            out.push((id.to_owned(), [b.x, b.y, b.width, b.height]));
        }
        b.children.iter().for_each(|child| walk(child, doc, out));
    }
    let mut out = Vec::new();
    walk(&tree.root, &doc, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, rect)| rect).collect()
}

#[test]
fn a_ratio_gives_an_automatic_height() {
    assert_eq!(
        rects("<div style='width:320px'><picture id=a style='display:block;aspect-ratio:16/9;width:100%'>\
               <img id=b width=3000 height=2000 style='display:block;width:100%;height:100%'></picture></div>"),
        [[0.0, 0.0, 320.0, 180.0]; 2],
    );
    // a percentage of an automatic height does not fall back to the attribute
    let image = rects("<div style='width:300px'><img id=a width=3000 height=2000 style='width:100%;height:100%'></div>");
    assert_eq!(image[0][2..], [300.0, 200.0]);
}

#[test]
fn column_items_stay_inside_the_container() {
    let text = "a long headline that has to wrap onto several lines here";
    let boxes = rects(&format!(
        "<div style='display:flex;flex-direction:column;align-items:flex-start;width:200px'><span id=a>{text}</span></div>\
         <div style='display:flex;flex-direction:column;width:200px'><span id=b>{text}</span></div>"
    ));
    assert!(boxes[0][2] <= 200.0 && boxes[0][3] > 30.0, "{boxes:?}");
    assert_eq!(boxes[1][2], 200.0);
}

#[test]
fn block_flex_width_uses_intrinsic_size_keywords() {
    let row = "display:flex;gap:8px;padding:0 4px;border:2px solid";
    let items = "<div>aaa bbb</div><div>cccc</div><i style='position:absolute;width:500px'></i>";
    let boxes = rects(&format!(
        "<div id=a style='{row};width:min-content'>{items}</div>\
         <div id=b style='{row};width:max-content;box-sizing:border-box'>{items}</div>\
         <div style='width:100px'><div id=c style='{row};width:fit-content;margin:0 5px'>{items}</div></div>\
         <div id=d style='{row};width:fit-content;max-width:90px;box-sizing:border-box;margin:auto'>{items}</div>"
    ));
    let horizontal: Vec<_> = boxes.iter().map(|rect| (rect[0], rect[2])).collect();
    assert_eq!(horizontal, [(0.0, 76.0), (0.0, 108.0), (5.0, 90.0), (355.0, 90.0)]);
}

#[test]
fn auto_flex_row_height_counts_each_items_edges_once() {
    let boxes = rects(
        "<div id=a style='display:flex;border:3px solid'>\
           <div id=b style='width:80px;margin:3px 0 5px;padding:4px;border:2px solid'>\
               <div style='height:20px'></div>\
           </div>\
           <div id=c style='width:80px;box-sizing:border-box;padding:4px;border:2px solid'></div>\
         </div>",
    );
    let vertical: Vec<_> = boxes.iter().map(|rect| (rect[1], rect[3])).collect();
    assert_eq!(vertical, [(0.0, 46.0), (6.0, 32.0), (3.0, 40.0)]);
}

#[test]
fn grid_items_follow_justify_and_align_self() {
    let boxes = rects(
        "<div style='display:grid;grid-template-columns:200px;grid-template-rows:100px'>\
         <b id=a style='display:block;place-self:end center;width:50px;height:20px'></b></div>\
         <div style='display:grid;grid-template-columns:200px;place-items:start end'><b id=b style='display:block'>xx</b></div>",
    );
    assert_eq!(boxes[0], [75.0, 80.0, 50.0, 20.0]);
    assert_eq!(boxes[1][0] + boxes[1][2], 200.0);
    assert!(boxes[1][2] < 50.0);
}

#[test]
fn inherited_box_sizing_and_auto_margins() {
    let boxes = rects(
        "<div style='width:300px;box-sizing:border-box'><div id=a style='box-sizing:inherit;width:100%;padding:0 20px'>x</div></div>\
         <div style='width:300px'><div id=b style='margin:0 auto;width:400px'>x</div></div>\
         <span id=c style='display:inline-block;width:100px;padding:0 20px'>x</span>",
    );
    assert_eq!(boxes[0][2], 300.0);
    assert_eq!(boxes[1][0], 0.0);
    assert_eq!(boxes[2][2], 140.0);
}

#[test]
fn buttons_with_markup_lay_out_their_content() {
    let boxes = rects(
        "<button id=a style='display:block;border:0;padding:0;height:40px'><span id=b style='display:inline-block;width:24px;height:20px'></span></button>\
         <button id=c style='border:0;padding:8px 20px'><b>1234</b></button>",
    );
    assert_eq!(boxes[0][2..], [24.0, 40.0]);
    assert_eq!(boxes[1], [0.0, 10.0, 24.0, 20.0]);
    assert_eq!(boxes[2][2], 72.0);
}

#[test]
fn text_is_centered_in_a_tall_line() {
    let doc = donnatella_html::parse("<!DOCTYPE html><body style='margin:0'><p style='margin:0;font-size:10px;line-height:40px'>x");
    let tree = build_and_layout(&doc, "", 800.0, &MockMetrics);
    fn text_y(b: &BoxNode) -> Option<f64> {
        (b.kind == BoxKind::TextRun).then_some(b.y).or_else(|| b.children.iter().find_map(text_y))
    }
    assert_eq!(text_y(&tree.root), Some(14.0));
}

#[test]
fn auto_margins_center_grid_items() {
    let boxes = rects(
        "<div style='display:grid;grid-template-columns:200px;grid-template-rows:100px'>\
         <b id=a style='display:block;margin:auto;height:20px'>xx</b></div>",
    );
    assert!(boxes[0][2] < 50.0);
    assert_eq!([boxes[0][0] * 2.0 + boxes[0][2], boxes[0][1]], [200.0, 40.0]);
}

#[test]
fn percentage_heights_in_flex_and_inline_block() {
    let boxes = rects(
        "<div style='display:flex;height:100px;align-items:flex-end'><div id=a style='max-height:50%'><p style='height:900px'></p></div></div>\
         <div style='height:80px'><span id=b style='display:inline-block;box-sizing:border-box;padding:10px;width:60px;height:100%'></span></div>",
    );
    assert_eq!([boxes[0][1], boxes[0][3]], [50.0, 50.0]);
    assert_eq!(boxes[1][2..], [60.0, 80.0]);
}

#[test]
fn percentage_heights_use_the_containing_block() {
    let boxes = rects(
        "<div style='height:60px'><p id=a style='margin:0;height:50%'></p></div>\
         <div style='display:grid;grid-template-rows:80px'><div><p id=b style='margin:0;height:50%'></p></div></div>\
         <div style='display:grid;grid-template-rows:80px'><p id=c style='margin:0;height:25%'></p></div>\
         <div><p id=d style='margin:0;height:50%'>x</p></div>",
    );
    assert_eq!([boxes[0][3], boxes[1][3], boxes[2][3]], [30.0, 40.0, 20.0]);
    assert!(boxes[3][3] < 30.0);
}

#[test]
fn grid_fieldset_stretches_automatic_template_rows() {
    let template = "display:grid;width:100px;height:100px;margin:0;border:0;padding:0;                    grid-template:auto / 1fr;grid-template-areas:&quot;a&quot;";
    let boxes = rects(&format!(
        "<fieldset style='{template}'><div id=a style='grid-area:a'></div></fieldset>         <fieldset style='{template};align-content:start'><div id=b style='grid-area:a'></div></fieldset>"
    ));
    assert_eq!(boxes, [[0.0, 0.0, 100.0, 100.0], [0.0, 100.0, 100.0, 0.0]]);
}

#[test]
fn flex_and_grid_fieldset_content_starts_below_the_rendered_legend() {
    for display in ["flex", "inline-flex", "grid", "inline-grid"] {
        let boxes = rects(&format!(
            "<fieldset id=a style='display:{display};width:160px;height:100px;border:4px solid;\
                                    padding:7px;margin:0;gap:10px;grid-template-columns:20px 40px'>\
               <legend id=b style='width:50px;height:40px;padding:0'></legend>\
               <div id=c style='width:20px'></div><div id=d style='width:40px'></div></fieldset>"
        ));
        assert_eq!(boxes, [
            [0.0, 0.0, 182.0, 122.0],
            [11.0, 0.0, 50.0, 40.0],
            [11.0, 47.0, 20.0, 64.0],
            [41.0, 47.0, 40.0, 64.0],
        ], "{display}");
    }
}

#[test]
fn formatted_fieldset_minimum_includes_the_content_tracks_and_gap() {
    for display in ["flex", "inline-flex", "grid", "inline-grid"] {
        let boxes = rects(&format!(
            "<fieldset id=a style='display:{display};width:60px;border:4px solid;padding:7px;\
                                    margin:0;gap:10px;grid-template-columns:20px 40px'>\
               <legend style='width:50px;height:2px;padding:0'></legend>\
               <div id=b style='width:20px;height:24px'></div>\
               <div id=c style='width:40px;height:24px'></div></fieldset>"
        ));
        assert_eq!(boxes, [[0.0, 0.0, 92.0, 46.0], [11.0, 11.0, 20.0, 24.0], [41.0, 11.0, 40.0, 24.0]], "{display}");
    }
}

#[test]
fn auto_inline_fieldset_width_is_the_wider_of_legend_and_content() {
    for display in ["inline-flex", "inline-grid"] {
        let boxes = rects(&format!(
            "<fieldset id=a style='display:{display};border:4px solid;padding:7px;margin:0;\
                                    gap:10px;grid-template-columns:20px 40px'>\
               <legend style='width:50px;height:2px;padding:0'></legend>\
               <div style='width:20px;height:24px'></div>\
               <div style='width:40px;height:24px'></div></fieldset>"
        ));
        assert_eq!(boxes, [[0.0, 0.0, 92.0, 46.0]], "{display}");
    }
}

#[test]
fn stretched_table_grid_items_size_their_cells_within_content_box_limits() {
    let style = "display:grid;width:75px;height:75px";
    let border = "box-sizing:content-box;border:3px solid;padding:5px;border-spacing:0";
    let boxes = rects(&format!(
        "<div style='{style}'><table id=a style='{border};max-height:50px'><tr><td id=b></td></tr></table></div>         <div style='{style}'><table id=c style='{border};max-width:50px'><tr><td id=d></td></tr></table></div>"
    ));
    assert_eq!(
        boxes,
        [[0.0, 0.0, 75.0, 66.0], [8.0, 8.0, 59.0, 50.0],
         [0.0, 75.0, 66.0, 75.0], [8.0, 83.0, 50.0, 59.0]],
    );
}

#[test]
fn stretched_grid_item_respects_max_height_with_padding_and_borders() {
    let style = "display:grid;width:75px;height:75px";
    let child = "box-sizing:content-box;border:3px solid;padding:5px;max-height:50px";
    let boxes = rects(&format!("<div style='{style}'><div id=a style='{child}'></div></div>"));
    assert_eq!(boxes, [[0.0, 0.0, 75.0, 66.0]]);
}

#[test]
fn grid_fieldset_default_minimum_uses_outer_item_contributions() {
    let style = "width:100px;padding:0 3px;border:2px solid;margin:0;overflow:auto";
    for display in ["grid", "inline-grid"] {
        for legend in ["", "<legend></legend>", "<legend hidden></legend>"] {
            for (columns, fieldset_width, item, expected) in [
                ("auto", "", "width:180px", 190.0),
                ("min-content", "", "width:180px;max-width:120px", 130.0),
                ("1fr", "", "width:auto;min-width:170px", 180.0),
                ("minmax(0,1fr)", "", "width:180px", 110.0),
                ("60px", "", "width:180px", 110.0),
                ("auto", "min-width:0", "width:180px", 110.0),
                ("auto", "", "width:180px;padding:0 3px;border:2px solid;margin:0 4px", 208.0),
                ("35px auto", "", "width:180px;grid-column:2", 230.0),
            ] {
                let boxes = rects(&format!(
                    "<fieldset id=a style='{style};display:{display};grid-template-columns:{columns};                                          column-gap:5px;{fieldset_width}'>                       {legend}<div style='{item}'></div></fieldset>"
                ));
                assert_eq!(boxes[0][2], expected, "{display}, {columns}, {legend:?}, {fieldset_width:?}, {item}");
            }
        }
    }
}
