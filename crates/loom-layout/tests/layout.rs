//! Layout tests with deterministic mock font metrics (char = size/2 wide,
//! line = size*1.2 high).

use loom_layout::{build_and_layout, BoxKind, BoxNode, MockMetrics};

fn layout(html: &str, css: &str, width: f64) -> loom_layout::BoxTree {
    let doc = loom_html::parse(html);
    build_and_layout(&doc, css, width, &MockMetrics)
}

fn find<'a>(b: &'a BoxNode, pred: &dyn Fn(&BoxNode) -> bool) -> Option<&'a BoxNode> {
    if pred(b) {
        return Some(b);
    }
    for c in &b.children {
        if let Some(f) = find(c, pred) {
            return Some(f);
        }
    }
    None
}

fn find_all<'a>(b: &'a BoxNode, pred: &dyn Fn(&BoxNode) -> bool, out: &mut Vec<&'a BoxNode>) {
    if pred(b) {
        out.push(b);
    }
    for c in &b.children {
        find_all(c, pred, out);
    }
}

/// first element block (the body)
fn body(tree: &loom_layout::BoxTree) -> &BoxNode {
    &tree.root.children[0]
}

/// first element block that directly produces text lines (skips body/html)
fn content_block<'a>(tree: &'a loom_layout::BoxTree) -> &'a BoxNode {
    let mut blocks = Vec::new();
    find_all(&tree.root, &|b| {
        b.kind == BoxKind::Block
            && b.element.is_some()
            && {
                let mut lines = Vec::new();
                find_all(b, &|c| c.kind == BoxKind::Line, &mut lines);
                !lines.is_empty()
            }
    }, &mut blocks);
    blocks.into_iter().next().expect("a content block")
}

#[test]
fn simple_block_layout() {
    // body margin 8px (UA); p margin 1em = 16px
    let tree = layout("<body><p>hello</p></body>", "", 400.0);
    let body = body(&tree);
    assert_eq!(body.kind, BoxKind::Block);
    assert_eq!(body.x, 8.0);
    assert_eq!(body.y, 8.0);
    assert_eq!(body.width, 384.0);
    // UA: p { margin: 1em 0 } -> only vertical margins
    let p = content_block(&tree);
    assert_eq!(p.x, 8.0);
    assert_eq!(p.width, 384.0);
    assert!(p.height >= 16.0 * 1.2);
}

#[test]
fn text_wraps_into_lines() {
    // content width: 400 - 16 (body) - 32 (p margins) = 352px; char = 8px
    let text = "word ".repeat(30);
    let html = format!("<body><p>{}</p></body>", text.trim());
    let tree = layout(&html, "", 400.0);
    let mut lines = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
    assert!(lines.len() >= 3, "expected wrapping, got {} lines", lines.len());
    for w in lines.windows(2) {
        assert!(w[1].y >= w[0].y + w[0].height - 0.01);
    }
    let p = content_block(&tree);
    for line in &lines {
        let mut max_x = 0.0f64;
        for c in &line.children {
            max_x = max_x.max(c.x + c.width);
        }
        assert!(
            max_x <= p.x + p.width + 0.01,
            "line overflows: {} > {}",
            max_x,
            p.x + p.width
        );
    }
}

#[test]
fn width_and_margin_auto_centering() {
    let tree = layout("<body><div>centered</div></body>", "div { width: 200px; margin: 0 auto }", 400.0);
    let div = find(&tree.root, &|b| {
        b.kind == BoxKind::Block && b.element.is_some() && (b.width - 200.0).abs() < 0.01
    })
    .unwrap();
    let body = body(&tree);
    let expected_x = body.x + (body.width - 200.0) / 2.0;
    assert!((div.x - expected_x).abs() < 0.01, "x={} expected={}", div.x, expected_x);
}

#[test]
fn padding_and_border_add_to_height() {
    let tree = layout("<body><div>x</div></body>", "div { padding: 10px; border-width: 2px; border-style: solid }", 400.0);
    let div = content_block(&tree);
    let mut lines = Vec::new();
    find_all(div, &|b| b.kind == BoxKind::Line, &mut lines);
    let line = lines[0];
    assert!((line.x - (div.x + 12.0)).abs() < 0.01, "line.x={} div.x={}", line.x, div.x);
    assert!(div.height >= line.height + 24.0);
}

#[test]
fn text_align_center() {
    let tree = layout("<body><p>hi</p></body>", "p { text-align: center }", 400.0);
    let p = content_block(&tree);
    let mut lines = Vec::new();
    find_all(p, &|b| b.kind == BoxKind::Line, &mut lines);
    let line = lines[0];
    let text = line.children.iter().find(|c| c.kind == BoxKind::TextRun).unwrap();
    let expected = p.x + (p.width - 16.0) / 2.0; // "hi" = 2 chars * 8px
    assert!((text.x - expected).abs() < 0.01, "x={} expected={}", text.x, expected);
}

#[test]
fn br_forces_line_break() {
    let tree = layout("<body><p>one<br>two</p></body>", "", 400.0);
    let mut lines = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
    assert_eq!(lines.len(), 2);
    let t1: String = lines[0].children.iter().map(|c| c.text.clone()).collect();
    let t2: String = lines[1].children.iter().map(|c| c.text.clone()).collect();
    assert!(t1.contains("one"), "line1={:?}", t1);
    assert!(t2.contains("two"), "line2={:?}", t2);
}

#[test]
fn display_none_removes_box() {
    let tree = layout("<body><p>visible</p><p style=\"display: none\">hidden</p></body>", "", 400.0);
    let text = collect_text(&tree.root);
    assert!(text.contains("visible"));
    assert!(!text.contains("hidden"));
}

#[test]
fn headings_use_ua_font_sizes() {
    let tree = layout("<body><h1>big</h1><p>small</p></body>", "", 400.0);
    let h1 = find(&tree.root, &|b| {
        b.kind == BoxKind::Block && b.element.is_some() && (b.props.font.size_px - 32.0).abs() < 0.01
    });
    assert!(h1.is_some(), "h1 with 32px font not found");
}

#[test]
fn replaced_box_gets_size() {
    let tree = layout("<body><p>a<img src=x width=\"50\" height=\"20\">b</p></body>", "img { width: 50px; height: 20px }", 400.0);
    let img = find(&tree.root, &|b| b.kind == BoxKind::Replaced);
    assert!(img.is_some());
    let img = img.unwrap();
    assert!((img.width - 50.0).abs() < 0.01 && (img.height - 20.0).abs() < 0.01);
}

fn collect_text(b: &BoxNode) -> String {
    let mut s = b.text.clone();
    for c in &b.children {
        s.push_str(&collect_text(c));
    }
    s
}
