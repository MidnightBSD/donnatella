use donnatella_layout::{build_and_layout, BoxKind, BoxNode, FontMetrics, MockMetrics};

#[test]
fn percentage_and_em_line_heights_are_inherited_as_lengths() {
    let doc = donnatella_html::parse("<div id=w><p>one two</p></div>");
    for (value, expected) in [("150%", 30.0), ("1.5em", 30.0), ("1.5", 15.0)] {
        let css = format!("#w {{ font-size: 20px; line-height: {value} }} p {{ font-size: 10px }}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        assert_eq!(height_of(&doc, &tree.root, "p"), Some(expected), "{value}");
    }
}

#[test]
fn line_height_uses_each_declaring_elements_own_font_size() {
    let doc = donnatella_html::parse("<div id=w><p>one two</p></div>");
    for (parent, child, expected) in [
        ("2em", "150%", 15.0),
        ("150%", "2em", 20.0),
        ("150%", "150%", 15.0),
    ] {
        let css = format!(
            "#w {{ font-size: 20px; line-height: {parent} }} \
             p {{ font-size: 10px; line-height: {child} }}"
        );
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        assert_eq!(height_of(&doc, &tree.root, "p"), Some(expected), "parent {parent}, child {child}");
    }
}

#[test]
fn sub_and_sup_shift_text_baselines_and_expand_lines_when_needed() {
    let doc = donnatella_html::parse("<p id=p>A<sub>2</sub>B<sup>2</sup>C</p>");
    let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
    let p = find_element(&doc, &tree.root, "p").unwrap();
    let runs = text_runs(p);
    let normal = runs.iter().find(|run| run.text == "A").unwrap();
    let subsup: Vec<_> = runs.iter().filter(|run| run.text == "2").collect();
    let sub = subsup[0];
    let sup = subsup[1];
    let baseline = |run: &BoxNode| run.y + MockMetrics.text_baseline(&run.text, &run.props.font);

    assert!(baseline(sub) > baseline(normal), "sub baseline should sit below surrounding text");
    assert!(baseline(sup) < baseline(normal), "sup baseline should sit above surrounding text");
    let line = p.children.iter().flat_map(|child| &child.children).find(|child| child.kind == BoxKind::Line).unwrap();
    assert!(line.height >= 19.2, "the line must retain the parent strut");
    assert!(runs.iter().all(|run| run.y >= line.y && run.y + run.height <= line.y + line.height + 0.001));
}

#[test]
fn author_vertical_align_and_font_size_override_sub_defaults() {
    let doc = donnatella_html::parse("<p id=p>A<sub>2</sub>B</p>");
    let tree = build_and_layout(
        &doc,
        "sub { vertical-align: baseline; font-size: 20px }",
        400.0,
        &MockMetrics,
    );
    let p = find_element(&doc, &tree.root, "p").unwrap();
    let runs = text_runs(p);
    let normal = runs.iter().find(|run| run.text == "A").unwrap();
    let sub = runs.iter().find(|run| run.text == "2").unwrap();
    let baseline = |run: &BoxNode| run.y + MockMetrics.text_baseline(&run.text, &run.props.font);

    assert_eq!(sub.props.font.size_px, 20.0);
    assert!((baseline(sub) - baseline(normal)).abs() < 0.001);
}

#[test]
fn nested_inline_children_keep_the_ancestor_superscript_shift() {
    let doc = donnatella_html::parse("<p>A<sup><em>2</em></sup>B</p>");
    let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
    let p = find_element(&doc, &tree.root, "p").unwrap();
    let runs = text_runs(p);
    let normal = runs.iter().find(|run| run.text == "A").unwrap();
    let sup = runs.iter().find(|run| run.text == "2").unwrap();
    let baseline = |run: &BoxNode| run.y + MockMetrics.text_baseline(&run.text, &run.props.font);

    assert!(baseline(sup) < baseline(normal));
    let line = p.children.iter().flat_map(|child| &child.children).find(|child| child.kind == BoxKind::Line).unwrap();
    assert!(sup.y >= line.y && sup.y + sup.height <= line.y + line.height + 0.001);
}

fn height_of(doc: &donnatella_dom::Document, b: &BoxNode, tag: &str) -> Option<f64> {
    if b.element.and_then(|node| doc.element_name(node)) == Some(tag) {
        return Some(b.height);
    }
    b.children.iter().find_map(|child| height_of(doc, child, tag))
}

fn find_element<'a>(doc: &donnatella_dom::Document, b: &'a BoxNode, tag: &str) -> Option<&'a BoxNode> {
    if b.element.and_then(|node| doc.element_name(node)) == Some(tag) {
        return Some(b);
    }
    b.children.iter().find_map(|child| find_element(doc, child, tag))
}

fn text_runs(b: &BoxNode) -> Vec<&BoxNode> {
    let mut runs = Vec::new();
    if b.kind == BoxKind::TextRun {
        runs.push(b);
    }
    for child in &b.children {
        runs.extend(text_runs(child));
    }
    runs
}

#[test]
fn horizontal_text_lines_use_the_block_strut_only_in_standards_mode() {
    const LIMITED_QUIRKS: &str = "<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN' 'http://www.w3.org/TR/html4/loose.dtd'>";
    let markup = "<p><span>x</span></p>
        <div><span>x</span><br style='line-height:90px'><span>x</span></div>
        <section><br></section>
        <aside><span>x\ny</span></aside>";
    let css = "body { margin:0; font:20px/40px monospace } p { margin:0 }
        span { font-size:10px; line-height:20px } aside { white-space:pre }";
    for (doctype, single, double) in [("<!doctype html>", 40.0, 80.0), (LIMITED_QUIRKS, 20.0, 40.0), ("", 20.0, 40.0)] {
        let doc = donnatella_html::parse(&format!("{doctype}{markup}"));
        let tree = build_and_layout(&doc, css, 300.0, &MockMetrics);
        for (tag, height) in [("p", single), ("div", double), ("section", 40.0), ("aside", double)] {
            assert_eq!(height_of(&doc, &tree.root, tag), Some(height), "{doctype} <{tag}>");
        }
    }
}
