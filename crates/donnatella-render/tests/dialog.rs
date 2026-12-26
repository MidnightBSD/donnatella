use donnatella_layout::{MockMetrics, build_and_layout_vh};
use donnatella_render::render_to_surface;

#[test]
fn author_backdrops_and_dialogs_paint_in_modal_opening_order() {
    let mut doc = donnatella_html::parse(
        "<dialog id=first></dialog><dialog id=second></dialog>
         <div style='position:absolute; z-index:100; width:200px; height:200px; background:red'></div>",
    );
    let first = doc.get_element_by_id("first").unwrap();
    let second = doc.get_element_by_id("second").unwrap();
    doc.show_dialog(second, true).unwrap();
    doc.show_dialog(first, true).unwrap();
    let css = "body {margin:0}
               dialog {padding:0; border:none; width:40px; height:40px}
               #second {background:blue}
               #second::backdrop {background:yellow}
               #first {background:green}
               #first::backdrop {left:50px; top:50px; width:100px; height:100px; background:black}";
    let tree = build_and_layout_vh(&doc, css, 200.0, Some(200.0), &MockMetrics);
    let mut surface = render_to_surface(200, 200, &tree).unwrap();
    let stride = surface.stride() as usize;
    let pixels = surface.data().unwrap();
    let rgb = |x: usize, y: usize| {
        let offset = y * stride + x * 4;
        u32::from_ne_bytes(pixels[offset..offset + 4].try_into().unwrap()) & 0xffffff
    };
    assert_eq!(rgb(10, 10), 0xffff00);
    assert_eq!(rgb(70, 70), 0);
    assert_eq!(rgb(100, 100), 0x008000);
}
