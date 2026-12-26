//! boxes <file.html> [--width N] [--css file] [--filter substr] — build + layout and print
//! the box tree with kind/element tag/x/y/w/h so layout bugs can be inspected.
use donnatella_layout::{BoxKind, BoxNode};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args[0].clone();
    let mut width = 1024.0f64;
    let mut css_file: Option<String> = None;
    let mut filter = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--width" => { width = args[i + 1].parse().unwrap(); i += 2; }
            "--css" => { css_file = Some(args[i + 1].clone()); i += 2; }
            "--filter" => { filter = args[i + 1].clone(); i += 2; }
            _ => i += 1,
        }
    }
    let html = std::fs::read_to_string(&file).unwrap();
    let doc = donnatella_html::parse(&html);
    let css = css_file.map(|f| std::fs::read_to_string(f).unwrap()).unwrap_or_default();
    let tree = donnatella_layout::build_and_layout(&doc, &css, width, &donnatella_layout::MockMetrics);
    fn walk(b: &BoxNode, doc: &donnatella_dom::Document, depth: usize, filter: &str) {
        let tag = b.element.and_then(|e| match doc.kind(e) {
            donnatella_dom::NodeKind::Element { name, .. } => Some(name.clone()),
            _ => None,
        }).unwrap_or_default();
        let cls = b.element.and_then(|e| doc.get_attribute(e, "class")).unwrap_or("").to_string();
        let id = b.element.and_then(|e| doc.get_attribute(e, "id")).unwrap_or("").to_string();
        let line = format!( "cl={:?} ", b.control_label).to_string() + &format!(
            "{:indent$}{:?} <{}#{}{}> ({:.0},{:.0}) {:.0}x{:.0} disp={:?}",
            "", b.kind, tag, id, cls, b.x, b.y, b.width, b.height, b.props.display, indent = depth * 2
        );
        let show = filter.is_empty() || line.contains(filter);
        if show {
            println!("{}", line);
        }
        for c in &b.children {
            walk(c, doc, depth + 1, filter);
        }
    }
    walk(&tree.root, &doc, 0, &filter);
}
