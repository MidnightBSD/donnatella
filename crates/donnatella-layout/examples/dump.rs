use donnatella_layout::*;
fn count(b: &BoxNode, n: &mut usize) {
    if b.kind == BoxKind::Line { *n += 1; }
    for c in &b.children { count(c, n); }
}
fn main() {
    let text = "word ".repeat(30);
    let html = format!("<body><p>{}</p></body>", text.trim());
    let doc = donnatella_html::parse(&html);
    let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
    let mut n = 0;
    count(&tree.root, &mut n);
    println!("lines: {} root_h: {}", n, tree.root.height);
    // same but through the test helper path
    let doc2 = donnatella_html::parse(&html);
    let t2 = build_and_layout(&doc2, "", 400.0, &MockMetrics);
    let mut n2 = 0;
    count(&t2.root, &mut n2);
    println!("lines2: {}", n2);
}
