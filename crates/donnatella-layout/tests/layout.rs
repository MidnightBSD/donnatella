//! Layout tests with deterministic mock font metrics (char = size/2 wide,
//! line = size*1.2 high).

use donnatella_css::Length;
use donnatella_layout::{build_and_layout, BoxKind, BoxNode, FontMetrics, MockMetrics};

fn layout(html: &str, css: &str, width: f64) -> donnatella_layout::BoxTree {
    let doc = donnatella_html::parse(html);
    build_and_layout(&doc, css, width, &MockMetrics)
}

#[test]
fn overflowing_inline_text_aligns_to_inline_start() {
    for direction in ["ltr", "rtl"] {
        for align in ["left", "right", "center", "start", "end"] {
            let html = format!("<div dir='{direction}'>abcdef</div>");
            let css = format!(
                "body {{ margin: 0 }} div {{ margin-left: 60px; width: 24px;
                    white-space: nowrap; text-align: {align} }}"
            );
            let tree = layout(&html, &css, 200.0);
            let text = find(&tree.root, &|b| b.kind == BoxKind::TextRun).unwrap();
            assert!(text.width > 24.0, "{direction}, {align}");
            if direction == "rtl" {
                assert_eq!(text.x + text.width, 84.0, "{direction}, {align}");
            } else {
                assert_eq!(text.x, 60.0, "{direction}, {align}");
            }
        }
    }
}

#[test]
fn layout_includes_renderable_children_before_and_after_body() {
    use donnatella_dom::Namespace;

    for mut doc in [
        donnatella_html::parse("<!doctype html><body><div id=content></div></body>"),
        donnatella_xml::parse(
            "<html xmlns='http://www.w3.org/1999/xhtml'><body><div id='content'/></body></html>",
        ).unwrap(),
    ] {
        let html = doc.document_element().unwrap();
        let body = doc.body().unwrap();
        let content = doc.get_element_by_id("content").unwrap();
        let before = doc.create_element("img", Namespace::Html);
        let after = doc.create_element("img", Namespace::Html);
        doc.insert_before(html, before, Some(body));
        doc.append_child(html, after);
        let css = "body { margin: 0 } #content { height: 30px }
                   html > img { display: block; width: 20px; height: 10px }";
        let tree = build_and_layout(&doc, css, 500.0, &MockMetrics);
        let box_for = |element| find(&tree.root, &|b| b.element == Some(element)).unwrap();
        let before = box_for(before);
        let content = box_for(content);
        let after = box_for(after);
        assert!(before.y + before.height <= content.y);
        assert!(content.y + content.height <= after.y);
        for image in [before, after] {
            assert_eq!(image.kind, BoxKind::Replaced);
            assert_eq!((image.width, image.height), (20.0, 10.0));
        }

        let hidden = build_and_layout(
            &doc, "html > img { display: none }", 500.0, &MockMetrics,
        );
        assert_eq!(hidden.root.children[0].element, Some(body));
    }
}

#[test]
fn search_and_hgroup_are_blocks_with_overridable_ua_styles() {
    let markup = "<body><search id='query'>Query</search><hgroup id='heading'>Heading</hgroup></body>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>");
    for doc in [donnatella_html::parse(markup), donnatella_xml::parse(&xhtml).unwrap()] {
        let styles = donnatella_layout::style_document(&doc, "");
        let tree = build_and_layout(&doc, "", 500.0, &MockMetrics);
        let author = donnatella_layout::style_document(
            &doc, "search, hgroup { display: inline; unicode-bidi: normal }",
        );
        for id in ["query", "heading"] {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(styles[&node].get("display"), Some("block"));
            assert_eq!(styles[&node].get("unicode-bidi"), Some("isolate"));
            assert!(find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).is_some());
            assert_eq!(author[&node].get("display"), Some("inline"));
            assert_eq!(author[&node].get("unicode-bidi"), Some("normal"));
        }
    }
}

#[test]
fn flow_element_defaults_follow_the_writing_mode() {
    let markup = "<body><address id='address'>Address</address><p id='p'>Paragraph</p>\
        <blockquote id='quote'>Quote</blockquote><pre id='pre'>Pre</pre><hr id='rule'/>\
        <h1 id='h1'>One</h1><h2 id='h2'>Two</h2><h3 id='h3'>Three</h3>\
        <h4 id='h4'>Four</h4><h5 id='h5'>Five</h5><h6 id='h6'>Six</h6></body>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>");
    for doc in [
        donnatella_html::parse(markup),
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        for writing_mode in ["vertical-rl", "vertical-lr"] {
            let css = format!("body {{ writing-mode: {writing_mode} }} #p {{ margin-left: 3px }}");
            let reference = format!(
                "{css}
                 address {{ margin: 0 }}
                 p, pre {{ margin: 0 1em }}
                 blockquote {{ margin: 40px 1em }}
                 hr {{ margin: auto 0.5em }}
                 h1 {{ margin: 0 0.67em }} h2 {{ margin: 0 0.83em }}
                 h3 {{ margin: 0 1em }} h4 {{ margin: 0 1.33em }}
                 h5 {{ margin: 0 1.67em }} h6 {{ margin: 0 2.33em }}"
            );
            let actual = build_and_layout(&doc, &css, 500.0, &MockMetrics);
            let expected = build_and_layout(&doc, &reference, 500.0, &MockMetrics);
            for id in ["address", "p", "quote", "pre", "rule", "h1", "h2", "h3", "h4", "h5", "h6"] {
                let node = doc.get_element_by_id(id).unwrap();
                let actual_box = find(&actual.root, &|b| b.element == Some(node)).unwrap();
                let expected_box = find(&expected.root, &|b| b.element == Some(node)).unwrap();
                assert_eq!(actual_box.props.margin, expected_box.props.margin, "{writing_mode}: {id}");
                assert_eq!(
                    (actual_box.x, actual_box.y, actual_box.width, actual_box.height),
                    (expected_box.x, expected_box.y, expected_box.width, expected_box.height),
                    "{writing_mode}: {id}"
                );
            }
        }
    }
}

#[test]
fn descriptions_indent_by_default_in_html4_html5_and_xhtml() {
    let markup = "<body><dl><dt id='term'>Term</dt><dd id='description'>Description</dd></dl></body>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>");
    let docs = [
        donnatella_html::parse(markup),
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ];
    for doc in docs {
        let term_id = doc.get_element_by_id("term").unwrap();
        let description_id = doc.get_element_by_id("description").unwrap();
        let tree = build_and_layout(&doc, "body, dl { margin:0 }", 300.0, &MockMetrics);
        let term = find(&tree.root, &|b| b.element == Some(term_id)).unwrap();
        let description = find(&tree.root, &|b| b.element == Some(description_id)).unwrap();
        assert_eq!(term.x, 0.0);
        assert_eq!(description.x, 40.0);

        let overridden = build_and_layout(
            &doc,
            "body, dl { margin:0 } dd { margin-inline-start:0 }",
            300.0,
            &MockMetrics,
        );
        let description = find(&overridden.root, &|b| b.element == Some(description_id)).unwrap();
        assert_eq!(description.x, 0.0);
    }

    let rtl = donnatella_html::parse(
        "<body dir='rtl'><dl><dt id='term'>Term</dt><dd id='description'>Description</dd></dl></body>",
    );
    let tree = build_and_layout(&rtl, "body, dl { margin:0 }", 300.0, &MockMetrics);
    let description_id = rtl.get_element_by_id("description").unwrap();
    let description = find(&tree.root, &|b| b.element == Some(description_id)).unwrap();
    assert_eq!(description.props.margin[1], Length::Px(40.0));
    assert_eq!(description.props.margin[3], Length::Px(0.0));
}

#[test]
fn pre_wrap_attribute_soft_wraps_preserved_text_and_respects_author_css() {
    let markup = "<body><pre id='sample' wrap='false'>alpha  beta gamma\nend</pre></body>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>");
    for doc in [
        donnatella_html::parse(markup),
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        let node = doc.get_element_by_id("sample").unwrap();
        let css = "body, pre { margin: 0 } pre { width: 70px }";
        let wrapped = build_and_layout(&doc, css, 180.0, &MockMetrics);
        let unwrapped = build_and_layout(&doc, &format!("{css} * {{ white-space: pre }}"), 180.0, &MockMetrics);
        let wrapped = find(&wrapped.root, &|b| b.element == Some(node)).unwrap();
        let unwrapped = find(&unwrapped.root, &|b| b.element == Some(node)).unwrap();
        assert!(wrapped.height > unwrapped.height);
        assert_eq!(wrapped.props.white_space, donnatella_layout::box_tree::WhiteSpace::PreWrap);
        assert_eq!(unwrapped.props.white_space, donnatella_layout::box_tree::WhiteSpace::Pre);
    }
}

#[test]
fn dormant_object_declarations_hide_fallback_and_skip_counters_in_legacy_modes() {
    let content = concat!(
        "<body><object id='preview' declare='declare'><span>fallback</span></object>",
        "<p id='count'></p></body>",
    );
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{content}</html>");
    let css = concat!(
        "body { counter-reset: visible } object { display: block; counter-increment: visible }",
        "#count::before { content: counter(visible) }",
    );
    for (mut doc, dormant) in [
        (donnatella_html::parse_with_mode(content, donnatella_html::ParserMode::Html4), true),
        (donnatella_xml::parse(&xhtml).unwrap(), true),
        (donnatella_html::parse(content), false),
    ] {
        let declaration = doc.get_element_by_id("preview").unwrap();
        let tree = build_and_layout(&doc, css, 500.0, &MockMetrics);
        assert_eq!(find(&tree.root, &|node| node.text == "fallback").is_none(), dormant);
        let count = if dormant { "0" } else { "1" };
        assert!(find(&tree.root, &|node| node.text == count).is_some());
        assert_eq!(doc.activate_object_declaration(declaration), dormant);
        let tree = build_and_layout(&doc, css, 500.0, &MockMetrics);
        assert!(find(&tree.root, &|node| node.text == "fallback").is_some());
        assert!(find(&tree.root, &|node| node.text == "1").is_some());
    }
}

#[test]
fn applet_renders_authored_fallback_then_alternate_text_in_legacy_modes() {
    let html = "<body><applet alt=hidden><param name=p value=v><a href='/help'>help</a></applet>\
        <applet alt=description> <!-- comment --><param name=p value=v></applet></body>";
    for (mode, alternate_text) in [
        (donnatella_html::ParserMode::Html4, true),
        (donnatella_html::ParserMode::Html5, false),
    ] {
        let doc = donnatella_html::parse_with_mode(html, mode);
        let tree = build_and_layout(&doc, "", 500.0, &MockMetrics);
        assert!(find(&tree.root, &|node| node.text == "help").is_some());
        assert!(find(&tree.root, &|node| node.text == "hidden").is_none());
        assert_eq!(find(&tree.root, &|node| node.text == "description").is_some(), alternate_text);
    }
    let xhtml = donnatella_xml::parse(
        "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'>\
        <html xmlns='http://www.w3.org/1999/xhtml'><body><applet alt='description'><param name='p' value='v'/></applet></body></html>",
    ).unwrap();
    let tree = build_and_layout(&xhtml, "", 500.0, &MockMetrics);
    assert!(find(&tree.root, &|node| node.text == "description").is_some());
}

#[test]
fn legacy_applet_fallback_hints_are_overridable_and_positioned() {
    let markup = "<body><iframe id=frame></iframe><applet id=alt align=absbottom hspace=4 vspace=3 alt=ALT><param name=x></applet><applet id=fallback align=left hspace=6 vspace=2><a href='/help'>HELP</a></applet></body>";
    let xhtml_body = "<body><iframe id='frame'></iframe><applet id='alt' align='absbottom' hspace='4' vspace='3' alt='ALT'><param name='x'/></applet><applet id='fallback' align='left' hspace='6' vspace='2'><a href='/help'>HELP</a></applet></body>";
    let xhtml = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><html xmlns='http://www.w3.org/1999/xhtml'>{xhtml_body}</html>");
    let frameset = xhtml.replace("XHTML 1.0 Transitional", "XHTML 1.0 Frameset");
    for doc in [
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
        donnatella_xml::parse(&frameset).unwrap(),
    ] {
        let css = "body { margin:0 } iframe { width:40px; height:40px; border:0 } applet { line-height:10px }";
        let styles = donnatella_layout::style_document(&doc, css);
        let alt_id = doc.get_element_by_id("alt").unwrap();
        let fallback_id = doc.get_element_by_id("fallback").unwrap();
        assert_eq!(styles[&alt_id].get("vertical-align"), Some("bottom"));
        assert_eq!(styles[&alt_id].get("margin-left"), Some("4px"));
        assert_eq!(styles[&alt_id].get("margin-top"), Some("3px"));
        assert_eq!(styles[&fallback_id].get("float"), Some("left"));
        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        let frame = find(&tree.root, &|b| b.element == doc.get_element_by_id("frame")).unwrap();
        let alt = find(&tree.root, &|b| b.element == Some(alt_id) && b.kind == BoxKind::InlineBlock).unwrap();
        let fallback = find(&tree.root, &|b| b.element == Some(fallback_id) && b.kind == BoxKind::InlineBlock).unwrap();
        assert_eq!(alt.x, frame.x + frame.width + 4.0);
        assert_eq!(alt.y + alt.height + 3.0, frame.y + frame.height);
        assert!(find(alt, &|b| b.text == "ALT").is_some());
        assert!(find(fallback, &|b| b.text == "HELP").is_some());
        assert_eq!(fallback.x, 6.0, "the left float includes its hspace");
        let overrides = donnatella_layout::style_document(&doc, "applet { float:none; vertical-align:top; margin-left:1px; margin-bottom:0 }");
        assert_eq!(overrides[&fallback_id].get("float"), Some("none"));
        assert_eq!(overrides[&alt_id].get("vertical-align"), Some("top"));
        assert_eq!(overrides[&alt_id].get("margin-left"), Some("1px"));
        assert_eq!(overrides[&alt_id].get("margin-right"), Some("4px"));
        assert_eq!(overrides[&alt_id].get("margin-bottom"), Some("0"));
        let styled_tree = build_and_layout(&doc, "#fallback { display:block; float:none; margin:0 }", 400.0, &MockMetrics);
        let styled_fallback = find(&styled_tree.root, &|b| b.element == Some(fallback_id)).unwrap();
        assert_eq!(styled_fallback.kind, BoxKind::Block, "author display overrides the legacy fallback default");
    }
    let strict = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Strict//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd'><html xmlns='http://www.w3.org/1999/xhtml'>{xhtml_body}</html>");
    for modern in [donnatella_html::parse(markup), donnatella_xml::parse(&strict).unwrap()] {
        let styles = donnatella_layout::style_document(&modern, "");
        for id in ["alt", "fallback"] {
            let style = &styles[&modern.get_element_by_id(id).unwrap()];
            assert_eq!(style.get("margin-left"), None);
            assert_ne!(style.get("float"), Some("left"));
        }
    }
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
fn body(tree: &donnatella_layout::BoxTree) -> &BoxNode {
    &tree.root.children[0]
}

/// first element block that directly produces text lines (skips body/html)
fn content_block<'a>(tree: &'a donnatella_layout::BoxTree) -> &'a BoxNode {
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
fn block_text_alignment_hints_work_in_html_and_xhtml() {
    use donnatella_layout::box_tree::TextAlign;

    let body = "<div align='center'>Div</div><p align='RIGHT'>P</p><h1 align='center'>H1</h1><h2 align='justify'>H2</h2>
        <h3 align='left' dir='rtl'>H3</h3><h4 align='invalid'>H4</h4>
        <h5 align='right' class='override'>H5</h5><h6 align='right'>H6</h6>";
    let html = format!("<!doctype html>{body}");
    let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    for doc in [
        donnatella_html::parse(&html),
        donnatella_html::parse_with_mode(&html, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        let tree = build_and_layout(&doc, ":where(.override) { text-align: center }", 300.0, &MockMetrics);
        for (tag, expected) in [
            ("div", TextAlign::Center),
            ("p", TextAlign::Right),
            ("h1", TextAlign::Center),
            ("h2", TextAlign::Justify),
            ("h3", TextAlign::Left),
            ("h4", TextAlign::Start),
            ("h5", TextAlign::Center),
            ("h6", TextAlign::Right),
        ] {
            let id = doc.get_elements_by_tag_name(tag)[0];
            let node = find(&tree.root, &|node| node.element == Some(id)).unwrap();
            assert_eq!(node.props.text_align, expected, "{tag}");
        }
    }
}

#[test]
fn horizontal_rule_hints_apply_across_modes_and_yield_to_author_css() {
    let rule = r##"<hr id="rule" align="right" size="6" width="50%ignored" color="#0a0" />"##;
    let html = format!("<!doctype html>{rule}");
    let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{rule}</body></html>"#);
    for doc in [
        donnatella_html::parse(&html),
        donnatella_html::parse_with_mode(&html, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        let id = doc.get_element_by_id("rule").unwrap();
        let tree = build_and_layout(&doc, "body { margin: 0 }", 200.0, &MockMetrics);
        let rule = find(&tree.root, &|node| node.element == Some(id)).unwrap();
        assert_eq!((rule.x, rule.width, rule.height), (94.0, 106.0, 6.0));
        let color = rule.props.border_color[0];
        assert_eq!((color.r, color.g, color.b), (0, 170, 0));

        let author = ":where(hr) { width: 40px; margin-left: 0; border: 2px solid blue }";
        let tree = build_and_layout(&doc, author, 200.0, &MockMetrics);
        let rule = find(&tree.root, &|node| node.element == Some(id)).unwrap();
        assert_eq!((rule.x, rule.width, rule.height), (8.0, 44.0, 4.0));
        assert_eq!(rule.props.border_color[0].b, 255);
    }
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
fn html_list_items_align_with_their_parents_direction() {
    let markup = "<body><ul dir='rtl'><li id='right' dir='ltr'>Right</li></ul>\
                  <ul dir='ltr'><li id='left' dir='rtl'>Left</li></ul></body>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>");
    for doc in [
        donnatella_html::parse(markup),
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        let tree = build_and_layout(&doc, "ul { list-style: none }", 400.0, &MockMetrics);
        let item = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap()
        };
        let right = item("right");
        let right_text = find(right, &|b| b.kind == BoxKind::TextRun).unwrap();
        assert_eq!(right_text.x + right_text.width, right.x + right.width);
        let left = item("left");
        let left_text = find(left, &|b| b.kind == BoxKind::TextRun).unwrap();
        assert_eq!(left_text.x, left.x);
    }
}

#[test]
fn html4_list_item_alignment_follows_its_table_column() {
    let doc = donnatella_html::parse_with_mode(
        "<table><col align=right><tr><td><ul><li id=entry>Right</li></ul></td></tr></table>",
        donnatella_html::ParserMode::Html4,
    );
    let tree = build_and_layout(&doc, "table { width: 300px } ul { list-style: none }", 400.0, &MockMetrics);
    let entry = doc.get_element_by_id("entry").unwrap();
    let item = find(&tree.root, &|b| b.element == Some(entry)).unwrap();
    let text = find(item, &|b| b.kind == BoxKind::TextRun).unwrap();
    assert_eq!(text.x + text.width, item.x + item.width);
}

#[test]
fn html_counter_attributes_participate_in_the_cascade() {
    let markup = "<body><ol id='start' start='10items'><li id='value' value='-2nd'>One</li></ol>\
        <ol id='reverse' reversed='reversed' start='-3'><li>Two</li></ol>\
        <ol id='calculated' reversed='reversed'><li>Three</li></ol>\
        <ol id='invalid' start='no'><li id='reverted' value='12'>Four</li></ol>\
        <ol id='overridden' start='6'><li>Five</li></ol>\
        <ol id='revert' start='20'><li>Six</li></ol></body>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>");
    for doc in [
        donnatella_html::parse(markup),
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        let styles = donnatella_layout::style_document(&doc, "
            #overridden { counter-reset: chapter }
            #revert { counter-reset: revert }
            #reverted { counter-set: revert }");
        let value = |id, property| styles[&doc.get_element_by_id(id).unwrap()].get(property);
        for (id, expected) in [
            ("start", "list-item 9"),
            ("reverse", "reversed(list-item) -2"),
            ("calculated", "reversed(list-item)"),
            ("invalid", "list-item 0"),
            ("overridden", "chapter 0"),
            ("revert", "list-item 0"),
        ] {
            assert_eq!(value(id, "counter-reset"), Some(expected), "{id}");
        }
        assert_eq!(value("value", "counter-set"), Some("list-item -2"));
        assert_eq!(value("reverted", "counter-set"), Some("none"));
    }
}

#[test]
fn reusable_page_styler_distinguishes_list_marker_quirks() {
    let markup = "<li id='loose'>Loose<ul><li id='under-loose'>Nested</li></ul></li>\
                  <ul><li id='grouped'>Grouped</li></ul>";
    let standards = donnatella_html::parse(&format!("<!doctype html>{markup}"));
    let quirks = donnatella_html::parse(markup);
    let mut styler = donnatella_layout::PageStyler::default();
    let css = "li { list-style-position: revert }";
    for (doc, loose_position) in [(&quirks, "inside"), (&standards, "outside"), (&quirks, "inside")] {
        let styles = styler.style(doc, css, 400.0, None, &MockMetrics);
        let position = |id| {
            styles.elements[&doc.get_element_by_id(id).unwrap()]
                .get("list-style-position").unwrap_or("outside")
        };
        assert_eq!(position("loose"), loose_position);
        assert_eq!(position("under-loose"), "outside");
        assert_eq!(position("grouped"), "outside");
    }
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
fn html_directional_elements_supply_overridable_bidi_defaults() {
    let markup = "<span id='isolated' dir='rTL'>א</span><bdo id='override' dir='ltr'>ב</bdo>                  <bdi id='auto'>ג</bdi><pre id='pre' dir='auto'>ד</pre>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>");
    for doc in [donnatella_html::parse(markup), donnatella_xml::parse(&xhtml).unwrap()] {
        let bidi_value = |styles: &std::collections::BTreeMap<_, donnatella_css::ComputedStyle>, id| {
            styles[&doc.get_element_by_id(id).unwrap()].get("unicode-bidi").map(str::to_owned)
        };
        let defaults = donnatella_layout::style_document(&doc, "");
        for (id, expected) in [
            ("isolated", "isolate"),
            ("override", "isolate-override"),
            ("auto", "isolate"),
            ("pre", "plaintext"),
        ] {
            assert_eq!(bidi_value(&defaults, id).as_deref(), Some(expected));
        }
        let overridden = donnatella_layout::style_document(&doc, "span, bdo { unicode-bidi: normal }");
        assert_eq!(bidi_value(&overridden, "isolated").as_deref(), Some("normal"));
        assert_eq!(bidi_value(&overridden, "override").as_deref(), Some("normal"));
    }
}

#[test]
fn plaintext_bidi_uses_each_forced_paragraphs_first_unisolated_character() {
    let tree = layout(
        "<div dir=rtl>First<br><span>אב</span>\n<bdi dir=rtl>א</bdi> Last</div>",
        "body { margin: 0 } div { unicode-bidi: plaintext; white-space: pre-line; width: 200px }",
        250.0,
    );
    let mut lines = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].children.first().unwrap().x, 0.0);
    let second = lines[1].children.last().unwrap();
    assert_eq!(second.x + second.width, 200.0);
    assert_eq!(lines[2].children.first().unwrap().x, 0.0);
}

#[test]
fn display_none_removes_box() {
    let tree = layout("<body><p>visible</p><p style=\"display: none\">hidden</p></body>", "", 400.0);
    let text = collect_text(&tree.root);
    assert!(text.contains("visible"));
    assert!(!text.contains("hidden"));
}

#[test]
fn noframes_is_hidden_by_default_in_html_and_xhtml() {
    let html = "<html xmlns='http://www.w3.org/1999/xhtml'><head></head><body>
        <div><noframes id='fallback'>Alternate content</noframes></div><p>Page content</p>
        </body></html>";
    for doc in [
        donnatella_html::parse(html),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(html).unwrap(),
    ] {
        let fallback = doc.get_element_by_id("fallback").unwrap();
        let hidden = build_and_layout(&doc, "", 400.0, &MockMetrics);
        assert!(find(&hidden.root, &|node| node.element == Some(fallback)).is_none());
        assert!(collect_text(&hidden.root).contains("Page content"));
        let shown = build_and_layout(&doc, "noframes { display: block }", 400.0, &MockMetrics);
        assert!(collect_text(&shown.root).contains("Alternate content"));
    }
}

#[test]
fn datalist_options_are_not_rendered_as_fallback_content() {
    let doc = donnatella_html::parse(
        "<body><input list='hints'><datalist id='hints'><option value='alpha'>alpha fallback</option><option>beta fallback</option></datalist><p>visible</p></body>",
    );
    let list = doc.get_element_by_id("hints").unwrap();
    let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
    assert!(find(&tree.root, &|node| node.element == Some(list)).is_none());
    assert!(find(&tree.root, &|node| {
        node.text.contains("alpha fallback") || node.text.contains("beta fallback")
    })
    .is_none());
    assert!(find(&tree.root, &|node| node.text == "visible").is_some());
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
fn html4_basefont_sets_normal_and_relative_font_sizes() {
    let html = "<html><body><p>early</p><basefont size='5'><p>ordinary</p><font size='+1'>larger</font><font size='-8'>clamped</font><font size='2'>absolute</font><basefont size='3'><h1>heading</h1><h1><font size='+1'>heading-font</font></h1></body></html>";
    let legacy = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
    let modern = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html5);
    for (doc, expected) in [
        (&legacy, [16.0, 24.0, 32.0, 10.0, 13.0, 32.0, 18.0]),
        (&modern, [16.0, 16.0, 18.0, 10.0, 13.0, 32.0, 18.0]),
    ] {
        let tree = build_and_layout(doc, "", 500.0, &MockMetrics);
        let text = |value: &str| {
            find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == value).unwrap()
        };
        for (value, size) in ["early", "ordinary", "larger", "clamped", "absolute", "heading", "heading-font"].into_iter().zip(expected) {
            assert_eq!(text(value).props.font.size_px, size, "{value}");
        }
    }

    let xhtml = donnatella_xml::parse(
        "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body><basefont size='5'/><font size='+1'>larger</font></body></html>",
    ).unwrap();
    let tree = build_and_layout(&xhtml, "", 500.0, &MockMetrics);
    let larger = find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == "larger").unwrap();
    assert_eq!(larger.props.font.size_px, 32.0);

    let doc = donnatella_html::parse_with_mode(
        "<basefont size=5><small>smaller</small><big>bigger</big><font size=+32767>clamped</font>",
        donnatella_html::ParserMode::Html4,
    );
    let tree = build_and_layout(&doc, "", 500.0, &MockMetrics);
    let size = |label| find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == label)
        .unwrap().props.font.size_px;
    assert!(size("smaller") < 24.0);
    assert!(size("bigger") > 24.0);
    assert_eq!(size("clamped"), 48.0);

    let strict_xhtml = donnatella_xml::parse(
        "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Strict//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body><basefont size='5'/><font size='+1'>ordinary</font></body></html>",
    ).unwrap();
    let tree = build_and_layout(&strict_xhtml, "", 500.0, &MockMetrics);
    let ordinary = find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == "ordinary").unwrap();
    assert_eq!(ordinary.props.font.size_px, 18.0);
}

#[test]
fn legacy_basefont_face_and_color_follow_document_order() {
    let html = "<body><p>early<basefont color=red face='DejaVu Serif, monospace'>after<span>nested</span></p>\
        <p class=override><basefont color=blue face=sans-serif><span>author</span></p>\
        <p>changed<font color=lime face=monospace>local</font></p>\
        <basefont color=transparent face=' '><p>retained</p>";
    let css = ".override { color: #123456; font-family: serif }";
    let doc = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    for (text, (r, g, b), family) in [
        ("early", (0, 0, 0), "sans-serif"),
        ("after", (255, 0, 0), "DejaVu Serif, monospace"),
        ("nested", (255, 0, 0), "DejaVu Serif, monospace"),
        ("author", (18, 52, 86), "serif"),
        ("changed", (0, 0, 255), "sans-serif"),
        ("local", (0, 255, 0), "monospace"),
        ("retained", (0, 0, 255), "sans-serif"),
    ] {
        let node = find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == text).unwrap();
        assert_eq!(node.props.color, donnatella_css::Color { r, g, b, a: 1.0 }, "{text}");
        assert_eq!(node.props.font.family, family, "{text}");
    }

    let xhtml = donnatella_xml::parse(
        "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Frameset//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-frameset.dtd'>\
        <html xmlns='http://www.w3.org/1999/xhtml'><body><basefont color='red' face='monospace'/><p>legacy</p></body></html>",
    ).unwrap();
    let tree = build_and_layout(&xhtml, "", 500.0, &MockMetrics);
    let text = find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == "legacy").unwrap();
    assert_eq!(text.props.color.r, 255);
    assert_eq!(text.props.font.family, "monospace");
}

#[test]
fn author_font_size_overrides_html4_font_size_hints() {
    let html = "<html><body><basefont size='5'><div style='font-size:20px'><font size='+1'>ancestor</font></div><font size='+1' style='font-size:22px'>local</font></body></html>";
    let doc = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "", 500.0, &MockMetrics);
    let text = |value: &str| find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == value).unwrap();
    assert_eq!(text("ancestor").props.font.size_px, 20.0);
    assert_eq!(text("local").props.font.size_px, 22.0);

    let author_rule = build_and_layout(&doc, "font { font-size: 24px }", 500.0, &MockMetrics);
    let external = find(&author_rule.root, &|node| node.kind == BoxKind::TextRun && node.text == "ancestor").unwrap();
    assert_eq!(external.props.font.size_px, 24.0);

    let doc = donnatella_html::parse_with_mode(
        "<basefont size=5><h1><font size=+1>heading</font></h1><p>paragraph</p>",
        donnatella_html::ParserMode::Html4,
    );
    let tree = build_and_layout(&doc, "h1 { font-size: 32px } p { font-size: 16px }", 500.0, &MockMetrics);
    for (value, expected) in [("heading", 32.0), ("paragraph", 16.0)] {
        let text = find(&tree.root, &|node| node.kind == BoxKind::TextRun && node.text == value).unwrap();
        assert_eq!(text.props.font.size_px, expected);
    }
}

#[test]
fn body_page_margins_follow_attribute_precedence_and_author_css() {
    let document = donnatella_html::parse(
        "<body marginwidth='20' marginheight='20' topmargin='10' leftmargin='10' rightmargin='10' bottommargin='10'>text</body>",
    );
    let tree = build_and_layout(&document, "", 400.0, &MockMetrics);
    assert_eq!(body(&tree).props.margin, [donnatella_css::Length::Px(20.0); 4]);

    let mut left_top = donnatella_html::parse("<body topmargin='20' leftmargin='20'>text</body>");
    left_top.container_frame_margin_width = Some("10".into());
    left_top.container_frame_margin_height = Some("10".into());
    let tree = build_and_layout(&left_top, "", 400.0, &MockMetrics);
    assert_eq!(body(&tree).props.margin, [donnatella_css::Length::Px(20.0); 4]);

    let mut frame_fallback = donnatella_html::parse("<body>text</body>");
    frame_fallback.container_frame_margin_width = Some("11".into());
    frame_fallback.container_frame_margin_height = Some("13".into());
    let tree = build_and_layout(&frame_fallback, "", 400.0, &MockMetrics);
    assert_eq!(body(&tree).props.margin, [
        donnatella_css::Length::Px(13.0),
        donnatella_css::Length::Px(11.0),
        donnatella_css::Length::Px(13.0),
        donnatella_css::Length::Px(11.0),
    ]);

    let mut invalid_wins = donnatella_html::parse("<body marginwidth='invalid' leftmargin='22'>text</body>");
    invalid_wins.container_frame_margin_width = Some("10".into());
    let tree = build_and_layout(&invalid_wins, "", 400.0, &MockMetrics);
    assert_eq!(body(&tree).props.margin, [
        donnatella_css::Length::Px(8.0),
        donnatella_css::Length::Px(8.0),
        donnatella_css::Length::Px(8.0),
        donnatella_css::Length::Px(8.0),
    ]);

    let css = "body { margin-left: 3px; margin-top: 4px }";
    let tree = build_and_layout(&document, css, 400.0, &MockMetrics);
    assert_eq!(body(&tree).props.margin, [
        donnatella_css::Length::Px(4.0),
        donnatella_css::Length::Px(20.0),
        donnatella_css::Length::Px(20.0),
        donnatella_css::Length::Px(3.0),
    ]);
}

#[test]
fn html4_inline_text_elements_have_ua_presentation() {
    let html = "<html><body><p><b>bold</b><strong>strong</strong><i>italic</i><em>emphasis</em><cite>cite</cite><dfn>definition</dfn><var>variable</var><code>code</code><kbd>key</kbd><samp>sample</samp><tt>typewriter</tt><small>tiny</small><big>large</big><del>removed</del><s>strike</s><strike>struck</strike><ins>added</ins><u>underlined</u></p></body></html>";
    let docs = [
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html5),
        donnatella_xml::parse(html).expect("well-formed XHTML"),
    ];
    for doc in docs {
        let tree = build_and_layout(&doc, "", 900.0, &MockMetrics);
        let text = |value: &str| {
            find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value)
                .unwrap_or_else(|| panic!("text run {value:?} not found"))
        };
        assert_eq!(text("bold").props.font.weight, 700);
        assert_eq!(text("strong").props.font.weight, 700);
        for value in ["italic", "emphasis", "cite", "definition", "variable"] {
            assert!(text(value).props.font.italic, "{value} should be italic");
        }
        for value in ["code", "key", "sample", "typewriter"] {
            assert_eq!(text(value).props.font.family, "monospace", "{value} should be monospace");
        }
        assert!(text("tiny").props.font.size_px < 16.0);
        assert!(text("large").props.font.size_px > 16.0);
        for value in ["removed", "strike", "struck"] {
            assert!(text(value).props.text_decoration.line_through, "{value} should be struck through");
        }
        for value in ["added", "underlined"] {
            assert!(text(value).props.text_decoration.underline, "{value} should be underlined");
        }
    }
}

#[test]
fn inline_quotations_follow_nesting_language_and_author_styles() {
    let html = r#"<html lang="en"><body><q lang="ja">one <q>two</q></q>
        <q lang="ja">wrap <span><q>inside</q></span></q>
        <div lang="FR-latn-CH"><q>three <q>four</q></q></div></body></html>"#;
    let docs = [
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html5),
        donnatella_xml::parse(
            r#"<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en"><body>
                <q xml:lang="ja">one <q>two</q></q>
                <q xml:lang="ja">wrap <span><q>inside</q></span></q>
                <div lang="de" xml:lang="FR-latn-CH"><q>three <q>four</q></q></div>
            </body></html>"#,
        ).unwrap(),
    ];
    for doc in docs {
        let text = |css| collect_text(&build_and_layout(&doc, css, 800.0, &MockMetrics).root);
        let default = text("");
        assert!(default.contains("“one ‘two’”"), "{default}");
        assert!(default.contains("“wrap 『inside』”"), "{default}");
        assert!(default.contains("«three ‹four›»"), "{default}");

        let automatic = text("q { quotes: auto }");
        assert!(automatic.contains("“one 『two』”"), "{automatic}");

        let inherited = text(r#"body { quotes: "[" "]" "(" ")" }"#);
        assert!(inherited.contains("[one (two)]"), "{inherited}");

        let override_text = text(r#"q { quotes: "[" "]" } div q { quotes: none }"#);
        assert!(override_text.contains("[one [two]]"), "{override_text}");
        assert!(override_text.contains("three four"), "{override_text}");
        assert!(!override_text.contains('«'), "{override_text}");

        let suppressed = text("q::before, q::after { content: none }");
        assert!(!suppressed.contains(['“', '«']), "{suppressed}");
    }
}

#[test]
fn inline_quotations_use_locale_delimiters_and_bcp47_fallbacks() {
    let doc = donnatella_html::parse(r#"<html lang="en"><body>
        <p lang="pl-PL"><q lang="en">Poland <q>inside</q></q></p>
        <p lang="RU"><q>Russia <q>inside</q></q></p>
        <p lang="fr-Latn-CA-u-nu-latn"><q>Canada <q>inside</q></q></p>
        <p lang="fr-x-ca"><q>France <q>inside</q></q></p>
        <p lang="de-CH"><q>Switzerland <q>inside</q></q></p>
        <p lang="zh-TW"><q>Taiwan <q>inside</q></q></p>
        <p lang="zh-Hans-TW"><q>Simplified <q>inside</q></q></p>
        <p lang="x-ru"><q>Fallback <q>inside</q></q></p>
    </body></html>"#);
    let text = collect_text(&build_and_layout(&doc, "", 800.0, &MockMetrics).root);
    for expected in [
        "„Poland «inside»”",
        "«Russia „inside“»",
        "«Canada ”inside“»",
        "«France «inside»»",
        "«Switzerland ‹inside›»",
        "「Taiwan 『inside』」",
        "“Simplified ‘inside’”",
        "“Fallback ‘inside’”",
    ] {
        assert!(text.contains(expected), "missing {expected} in {text}");
    }
}

#[test]
fn automatic_quote_language_follows_shadow_and_slot_parentage() {
    let html = r#"<html lang="en"><body>
        <div lang="ja"><template shadowrootmode="open"><q>shadow <q>nested</q></q></template></div>
        <div lang="en"><template shadowrootmode="open"><section lang="ja"><slot name="quote"></slot></section></template>
            <q slot="quote">slotted <q>nested</q></q>
        </div>
        <div lang="en"><template shadowrootmode="open"><section lang="ja" style="display:contents"><q>contents</q></section></template></div>
        <div lang="en"><template shadowrootmode="open"><section lang="ja" style="display:contents"><div><q>inherited contents</q></div></section></template></div>
        <div lang="en"><template shadowrootmode="open"><section lang="en"><slot name="boxed" lang="ja" style="display:block"></slot></section></template>
            <q slot="boxed">boxed slot <q>nested</q></q>
        </div>
    </body></html>"#;
    let doc = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html5);
    let rendered = collect_text(&build_and_layout(&doc, "", 800.0, &MockMetrics).root);
    assert!(rendered.contains("「shadow 『nested』」"), "{rendered}");
    assert!(rendered.contains("「slotted 『nested』」"), "{rendered}");
    assert!(rendered.contains("“contents”"), "{rendered}");
    assert!(rendered.contains("「inherited contents」"), "{rendered}");
    assert!(rendered.contains("「boxed slot 『nested』」"), "{rendered}");
}

#[test]
fn html4_block_text_elements_have_ua_presentation_in_all_parser_modes() {
    let html = "<html><body><center>centered</center><listing>first\n second</listing><xmp>literal text</xmp><menu><li>item</li></menu><dir><li>item</li></dir><address>contact</address></body></html>";
    let docs = [
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html5),
        donnatella_xml::parse(html).expect("well-formed XHTML"),
    ];
    for doc in docs {
        let center_id = doc.get_elements_by_tag_name("center")[0];
        let listing_id = doc.get_elements_by_tag_name("listing")[0];
        let xmp_id = doc.get_elements_by_tag_name("xmp")[0];
        let menu_id = doc.get_elements_by_tag_name("menu")[0];
        let dir_id = doc.get_elements_by_tag_name("dir")[0];
        let address_id = doc.get_elements_by_tag_name("address")[0];
        let tree = build_and_layout(&doc, "", 500.0, &MockMetrics);
        let centered = find(&tree.root, &|b| b.element == Some(center_id))
            .expect("center element is centered");
        assert_eq!(centered.kind, BoxKind::Block);
        assert_eq!(centered.props.text_align, donnatella_layout::TextAlign::Center);
        assert!(centered.height > 0.0);
        let listing = find(&tree.root, &|b| b.element == Some(listing_id))
            .expect("listing uses preformatted monospace text");
        assert_eq!(listing.kind, BoxKind::Block);
        assert_eq!(listing.props.font.family, "monospace");
        assert!(listing.props.white_space_pre);
        assert!(listing.height > 0.0);
        let xmp = find(&tree.root, &|b| b.element == Some(xmp_id))
            .expect("xmp element has a box");
        assert_eq!(xmp.kind, BoxKind::Block);
        assert_eq!(xmp.props.font.family, "monospace");
        assert!(xmp.props.white_space_pre);
        let menu = find(&tree.root, &|b| b.element == Some(menu_id))
            .expect("menu element has a box");
        assert_eq!(menu.kind, BoxKind::Block);
        assert!(!menu.props.is_list_item, "menu is a container, not a list item");
        assert!(menu.props.padding[3] != donnatella_css::Length::Px(0.0));
        let dir = find(&tree.root, &|b| b.element == Some(dir_id))
            .expect("dir element has a box");
        assert_eq!(dir.kind, BoxKind::Block);
        assert!(!dir.props.is_list_item, "dir is a container, not a list item");
        assert!(dir.props.padding[3] != donnatella_css::Length::Px(0.0));
        let address = find(&tree.root, &|b| b.element == Some(address_id))
            .expect("address is italic");
        assert_eq!(address.kind, BoxKind::Block);
        assert!(address.props.font.italic);
        assert!(address.height > 0.0);
    }
}

#[test]
fn plaintext_has_preformatted_block_presentation_in_html_and_xhtml() {
    let html = donnatella_html::parse_with_mode(
        "<!doctype html><plaintext id='plain'>first\n  second <b>literal</b>",
        donnatella_html::ParserMode::Html5,
    );
    let xhtml = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'>\
            <body><plaintext id='plain'>first\n  second <b>markup</b></plaintext></body>\
         </html>",
    )
    .unwrap();
    assert!(html.get_elements_by_tag_name("b").is_empty());
    let html_plain = html.get_element_by_id("plain").unwrap();
    assert!(html.text_content(html_plain).contains("<b>literal</b>"));
    let xhtml_plain = xhtml.get_element_by_id("plain").unwrap();
    assert_eq!(xhtml.text_content(xhtml_plain), "first\n  second markup");

    for doc in [html, xhtml] {
        let plain = doc.get_element_by_id("plain").unwrap();
        let tree = build_and_layout(&doc, "", 800.0, &MockMetrics);
        let node = find(&tree.root, &|b| b.element == Some(plain)).expect("plaintext box");
        assert_eq!(node.props.display, donnatella_layout::Display::Block);
        assert_eq!(node.props.font.family, "monospace");
        assert!(node.props.white_space_pre);
        assert_eq!(node.props.margin[0], donnatella_css::Length::Em(1.0));
        assert_eq!(node.props.margin[2], donnatella_css::Length::Em(1.0));
    }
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

// ---- images, floats, alt (image support) ----------------------------------

fn img_element(doc: &donnatella_dom::Document) -> donnatella_dom::NodeId {
    doc.get_elements_by_tag_name("img")[0]
}

#[test]
fn img_attr_width_height_used() {
    let doc = donnatella_html::parse("<body><img src=\"x.png\" width=\"80\" height=\"40\"></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let img = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Replaced).unwrap();
    assert_eq!(img.width, 80.0);
    assert_eq!(img.height, 40.0);
    assert!(img.element.is_some());
}

#[test]
fn image_legacy_spacing_and_border_preserve_the_content_dimensions() {
    let html = "<!doctype html><body><img src='x.png' width=80 height=40 hspace=7 vspace=3 border=2>X</body>";
    let tree = layout(html, "body { margin: 0 } img { padding: 1px }", 400.0);
    let image = find(&tree.root, &|b| b.kind == BoxKind::Replaced).unwrap();
    let line = find(&tree.root, &|b| b.kind == BoxKind::Line).unwrap();
    let text = find(&tree.root, &|b| b.text == "X").unwrap();
    assert_eq!((image.x, image.y, image.width, image.height), (7.0, 3.0, 86.0, 46.0));
    assert_eq!(image.image_content_rect(), Some([10.0, 6.0, 80.0, 40.0]));
    assert_eq!(line.height, 55.84);
    assert_eq!(text.x, 100.0);
}

#[test]
fn inline_image_and_text_share_the_parent_baseline_in_a_tall_line() {
    let tree = layout(
        "<!doctype html><body><div id=p>before<img src='x.png' width=30 height=30>after</div>",
        "body { margin:0 } #p { line-height:200px }",
        400.0,
    );
    let image = find(&tree.root, &|b| b.kind == BoxKind::Replaced).unwrap();
    let text = find(&tree.root, &|b| b.text == "before").unwrap();
    let line = find(&tree.root, &|b| b.kind == BoxKind::Line).unwrap();
    let text_baseline = MockMetrics.text_baseline(&text.text, &text.props.font);
    assert_eq!(image.y + image.height, text.y + text_baseline);
    assert_eq!(line.height, 200.0, "{line:#?}");
}

#[test]
fn image_only_lines_use_the_container_strut_in_standards_mode() {
    let limited_quirks = "<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN' 'http://www.w3.org/TR/html4/loose.dtd'>";
    for (doctype, height) in [("<!doctype html>", 160.0), (limited_quirks, 30.0), ("", 30.0)] {
        let html = format!("{doctype}<div><img src='' width='30' height='30'></div>");
        let tree = layout(
            &html,
            "body{margin:0} div{font:20px/160px monospace} img{font:10px/10px monospace}",
            400.0,
        );
        let img = find(&tree.root, &|b| b.kind == BoxKind::Replaced).unwrap();
        let line = find(&tree.root, &|b| b.kind == BoxKind::Line).unwrap();
        assert_eq!(line.height, height, "{doctype}");
        if height == 160.0 {
            assert!(img.y > line.y && img.y + img.height < line.y + line.height);
        } else {
            assert_eq!(img.y, line.y, "{doctype}");
        }
    }
}

#[test]
fn image_legacy_float_yields_to_an_explicit_none() {
    let html = "<!doctype html><body><img src='x.png' width=20 height=30 align=left>X</body>";
    let tree = layout(html, "body { margin: 0 } img { float: none }", 400.0);
    let image = find(&tree.root, &|b| b.kind == BoxKind::Replaced).unwrap();
    let line = find(&tree.root, &|b| b.kind == BoxKind::Line).unwrap();
    assert_eq!(image.props.float, donnatella_layout::FloatSide::None);
    assert!(line.children.iter().any(|child| child.element == image.element));
}

#[test]
fn image_legacy_absolute_bottom_aligns_margin_box_to_line_bottom() {
    let html = "<!doctype html><body><img width=20 height=40 src='big.png' align=top>\
        <img width=20 height=10 src='small.png' align=absbottom vspace=2></body>";
    let tree = layout(html, "body { margin: 0 }", 400.0);
    let line = find(&tree.root, &|b| b.kind == BoxKind::Line).unwrap();
    let small = find(&line, &|b| b.kind == BoxKind::Replaced && b.height == 10.0).unwrap();
    assert_eq!((line.height, small.y + small.height + 2.0), (40.0, 40.0));
}

#[test]
fn embedded_alignment_and_spacing_place_the_margin_box_on_the_line() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><body><iframe id=frame width=40 height=40 align=top></iframe>",
        "<embed id=embedded src='empty.png' width=20 height=10 align=absbottom hspace=5 vspace=2>",
        "<object id=fallback align=absbottom hspace=4 vspace=3 border=2>X</object></body>",
    ));
    let tree = build_and_layout(
        &doc,
        "body { margin: 0 } iframe { border: 0 } object { line-height: 10px }",
        400.0,
        &MockMetrics,
    );
    let by_id = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(element)).unwrap()
    };
    let frame = by_id("frame");
    let embedded = by_id("embedded");
    let fallback = by_id("fallback");
    assert_eq!((frame.x, frame.y, frame.width, frame.height), (0.0, 0.0, 40.0, 40.0));
    assert_eq!((embedded.x, embedded.y, embedded.width, embedded.height), (45.0, 28.0, 20.0, 10.0));
    assert_eq!(fallback.x, 74.0);
    assert_eq!(fallback.y + fallback.height + 3.0, 40.0);
    let fallback_line = find(fallback, &|b| b.kind == BoxKind::Line).unwrap();
    assert_eq!(fallback_line.y, fallback.y + 2.0);
}

#[test]
fn embedded_presentational_hints_are_overridden_by_author_css() {
    let doc = donnatella_html::parse(
        "<!doctype html><body><iframe id=frame align=right></iframe><object id=obj align=middle border=5>Fallback</object>",
    );
    let styles = donnatella_layout::style_document(&doc, "iframe { float: none } object { border: 0 }");
    let frame = &styles[&doc.get_element_by_id("frame").unwrap()];
    let object = &styles[&doc.get_element_by_id("obj").unwrap()];
    assert_eq!(frame.get("float"), Some("none"));
    assert_eq!(object.get("vertical-align"), Some("-webkit-baseline-middle"));
    assert_eq!(object.get("border-left-width"), Some("0"));
}

#[test]
fn img_natural_size_and_aspect() {
    let doc = donnatella_html::parse("<body><img src=\"x.png\"></body>");
    let el = img_element(&doc);
    let mut natural = std::collections::HashMap::new();
    natural.insert(el, (200u32, 100u32));
    let tree = donnatella_layout::build_and_layout_with_images(&doc, "", 400.0, &donnatella_layout::MockMetrics, &natural);
    let img = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Replaced).unwrap();
    assert_eq!(img.width, 200.0);
    assert_eq!(img.height, 100.0);

    // only CSS width given -> height derived from aspect ratio
    let doc = donnatella_html::parse("<body><img src=\"x.png\"></body>");
    let el = img_element(&doc);
    let mut natural = std::collections::HashMap::new();
    natural.insert(el, (200u32, 100u32));
    let tree = donnatella_layout::build_and_layout_with_images(
        &doc,
        "img { width: 50px }",
        400.0,
        &donnatella_layout::MockMetrics,
        &natural,
    );
    let img = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Replaced).unwrap();
    assert_eq!(img.width, 50.0);
    assert_eq!(img.height, 25.0);
}

#[test]
fn img_default_placeholder_size() {
    let doc = donnatella_html::parse("<body><img src=\"missing.png\"></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let img = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Replaced).unwrap();
    assert_eq!((img.width, img.height), (300.0, 150.0));
}

#[test]
fn source_less_images_without_alternate_text_have_zero_intrinsic_size() {
    let doc = donnatella_html::parse("<!doctype html><img id=empty><img id=sized width=50 height=60>
        <picture><img id=empty-picture><source srcset=after.jpg></picture>
        <picture><source srcset=before.jpg><img id=with-source></picture>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 800.0, &donnatella_layout::MockMetrics);
    let image_box = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind == donnatella_layout::BoxKind::Replaced).unwrap()
    };
    for id in ["empty", "empty-picture"] {
        let image = image_box(id);
        assert_eq!((image.width, image.height), (0.0, 0.0), "{id}");
        assert_eq!(image.alt_text.as_deref(), Some(""));
    }
    let image = image_box("sized");
    assert_eq!((image.width, image.height), (50.0, 60.0));
    let image = image_box("with-source");
    assert_eq!((image.width, image.height), (300.0, 150.0));
}

#[test]
fn img_alt_text_carried_to_box() {
    let doc = donnatella_html::parse("<body><img src=\"x.png\" alt=\"a red square\" title=\"tooltip\"></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let img = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Replaced).unwrap();
    assert_eq!(img.alt_text.as_deref(), Some("a red square"));
    let el = img.element.unwrap();
    assert_eq!(doc.get_attribute(el, "title"), Some("tooltip"));
}

#[test]
fn float_left_pushes_text_right() {
    let doc = donnatella_html::parse(
        "<body><img src=\"x.png\" width=\"60\" height=\"60\" align=\"left\"><p>hello world this wraps around</p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let img = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Replaced).unwrap();
    // floated to the left content edge (body margin 8px)
    assert!((img.x - 8.0).abs() < 0.01, "img.x={}", img.x);
    assert_eq!(img.y, 8.0);
    // first text line starts right of the float
    let line = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Line).unwrap();
    assert!(line.x >= img.x + img.width - 0.01, "line.x={} img right={}", line.x, img.x + img.width);
}

#[test]
fn float_right_via_css() {
    let doc = donnatella_html::parse(
        "<body><div style=\"float: right; width: 60px; height: 60px; background-color: red\"></div><p>text</p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let fl = find(&tree.root, &|b| b.props.float == donnatella_layout::FloatSide::Right).unwrap();
    // floated to the right content edge: body content width = 400 - 16 = 384
    assert!((fl.x + fl.width - (8.0 + 384.0)).abs() < 0.01, "fl.x={} w={}", fl.x, fl.width);
    let line = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Line).unwrap();
    assert!(line.x + line.width <= fl.x + 0.01, "line should end before right float");
}

#[test]
fn text_align_right() {
    let doc = donnatella_html::parse("<body><p style=\"text-align: right\">hi</p></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let line = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Line).unwrap();
    let run = &line.children[0];
    // right-aligned: run's right edge at content right edge (400 - 8 margin)
    assert!((run.x + run.width - (400.0 - 8.0)).abs() < 0.01, "run right={}", run.x + run.width);
}

#[test]
fn position_absolute_uses_viewport_containing_block() {
    let doc = donnatella_html::parse(
        "<body><p>flow text</p><div style=\"position: absolute; top: 40px; left: 100px; width: 50px; height: 30px; background-color: blue\"></div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let abs = find(&tree.root, &|b| b.props.position == donnatella_layout::Position::Absolute).unwrap();
    // no positioned ancestor -> initial containing block (the viewport at
    // document origin), so offsets are relative to (0, 0), not body's box
    assert!((abs.x - 100.0).abs() < 0.01, "abs.x={}", abs.x);
    assert!((abs.y - 40.0).abs() < 0.01, "abs.y={}", abs.y);
    assert_eq!(abs.width, 50.0);
    assert_eq!(abs.height, 30.0);
    // out of flow: the paragraph keeps its normal flow position
    let body_id = tree.root.children[0].element;
    let p = find(&tree.root, &|b| {
        b.element.is_some() && b.element != body_id && b.kind == BoxKind::Block
    }).unwrap();
    assert!(p.y < abs.y, "p.y={} abs.y={}", p.y, abs.y);
}

#[test]
fn position_absolute_right_bottom_offsets() {
    let doc = donnatella_html::parse(
        "<body><div style=\"position: absolute; right: 10px; bottom: 20px; width: 40px; height: 20px\"></div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let abs = find(&tree.root, &|b| b.props.position == donnatella_layout::Position::Absolute).unwrap();
    // no positioned ancestor -> viewport containing block; body margin 8
    // right: 10 relative to viewport width 400, minus body margin offset
    assert!((abs.x + abs.width - (400.0 - 10.0)).abs() < 0.01, "abs right={}", abs.x + abs.width);
}

#[test]
fn position_relative_shifts_whole_box_without_affecting_flow() {
    let doc = donnatella_html::parse(
        "<body><p>first</p><p style=\"position: relative; left: 20px; top: 10px\">second</p><p>third</p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let run_of = |word: &str| {
        find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text.contains(word)).unwrap()
    };
    let second = run_of("second");
    let third = run_of("third");
    let first = run_of("first");
    // the whole box (text included) is shifted right 20 / down 10 from its
    // flow position (flow x = 8; flow y = 8 + 16 + 19.2 + 16 = 59.2).
    // The adjoining paragraph margins collapse to 16px.
    assert!((second.x - 28.0).abs() < 0.01, "second.x={}", second.x);
    assert!((second.y - (59.2 + 10.0)).abs() < 0.01, "second.y={}", second.y);
    // the following paragraph's flow position is unaffected by the shift
    assert!(third.y > first.y && (third.x - first.x).abs() < 0.01, "third=({},{}))", third.x, third.y);
}

#[test]
fn relative_percentage_insets_use_the_definite_containing_dimensions() {
    let block = "<div id=parent><div></div><div id=target></div></div>";
    let cell = "<table id=table><tr id=row><td id=parent><div></div><div id=target></div></td></tr></table>";
    let flex_child = "<div id=outer><div id=parent><div></div><div id=target></div></div></div>";
    for (markup, rule, expected) in [
        (block, "", (110.0, 0.0)),
        (block, "#parent {min-height:120px}", (110.0, 0.0)),
        (block, "#parent {height:120px;box-sizing:border-box;padding:6px;border:2px solid}", (102.0, 62.0)),
        (block, "#parent {aspect-ratio:2}", (110.0, 60.0)),
        (block, "#parent {position:absolute;top:0;left:0}", (110.0, 0.0)),
        (block, "#parent {display:flex;height:120px}", (110.0, 70.0)),
        (block, "#parent {display:flex}", (110.0, 0.0)),
        (flex_child, "#outer {width:200px;height:auto;display:flex;flex-direction:column}
            #parent {flex-grow:1}", (110.0, 0.0)),
        (flex_child, "#outer {width:200px;height:auto;display:flex;flex-direction:column}
            #parent {flex:0 0 120px}", (110.0, 70.0)),
        (flex_child, "#outer {width:200px;height:120px;display:flex;flex-direction:column}
            #parent {flex-grow:1}", (110.0, 70.0)),
        (block, "#parent {display:grid;grid-template:50px 70px / 80px}", (50.0, 45.0)),
        (block, "#parent {display:grid}", (110.0, 20.0)),
        (block, "#parent {writing-mode:vertical-lr;width:auto;height:100px}", (0.0, 60.0)),
        (block, "#parent {writing-mode:vertical-rl;width:120px;height:100px}", (70.0, 60.0)),
        (cell, "", (110.0, 0.0)),
        (cell, "#row {height:120px}", (110.0, 0.0)),
        (cell, "#parent {height:120px;padding:0 6px;border:2px solid}", (102.0, 70.0)),
        (cell, "#table {height:120px}", (110.0, 70.0)),
    ] {
        let doc = donnatella_html::parse(&format!("<!doctype html>{markup}"));
        let styles = format!("body {{margin:0}}
            div {{width:20px;height:20px}}
            #parent, #table {{width:200px;height:auto}}
            table {{border-spacing:0}}
            td {{padding:0;vertical-align:top}}
            {rule}");
        let baseline = donnatella_layout::build_and_layout_vh(&doc, &styles, 800.0, Some(600.0), &MockMetrics);
        let target = doc.get_element_by_id("target").unwrap();
        let position = |tree: &donnatella_layout::BoxTree| {
            let p = find(&tree.root, &|b| b.element == Some(target)).unwrap();
            (p.x, p.y)
        };
        let (x, y) = position(&baseline);
        for (declarations, expected) in [
            ("left:calc(50% + 10px);top:calc(50% + 10px)", expected),
            ("left:12px;bottom:12px", (12.0, -12.0)),
        ] {
            let move_css = format!("{styles} #target {{position:relative;{declarations}}}");
            let moved = donnatella_layout::build_and_layout_vh(&doc, &move_css, 800.0, Some(600.0), &MockMetrics);
            let (moved_x, moved_y) = position(&moved);
            assert_eq!((moved_x - x, moved_y - y), expected, "{rule} {declarations}");
        }
    }
}

#[test]
fn clear_both_pushes_block_below_floats() {
    let doc = donnatella_html::parse(
        "<body><div style=\"float: left; width: 50px; height: 100px; background-color: red\"></div><p style=\"clear: both\">below</p></body>",
    );
    let p_id = doc.get_elements_by_tag_name("p")[0];
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let p = find(&tree.root, &|b| b.element == Some(p_id)).unwrap();
    // float occupies y in [8, 108]; the cleared p must start at or below 108
    assert!(p.y >= 108.0 - 0.01, "p.y={}", p.y);
    // and its text line sits inside it
    let run = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text.contains("below")).unwrap();
    assert!(run.y >= p.y - 0.01, "run.y={} p.y={}", run.y, p.y);
}

#[test]
fn root_background_propagates_from_html_element() {
    let doc = donnatella_html::parse("<html style=\"background-color: blue\"><body><p>hi</p></body></html>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let bg = tree.root.props.background.expect("canvas background");
    assert_eq!(bg, donnatella_css::Color { r: 0, g: 0, b: 255, a: 1.0 });
}

#[test]
fn margin_longhand_auto_centers() {
    let doc = donnatella_html::parse(
        "<body><div style=\"width: 200px; margin-left: auto; margin-right: auto; height: 10px\">x</div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let d = find(&tree.root, &|b| b.element.is_some() && b.kind == BoxKind::Block && b.width == 200.0).unwrap();
    assert!((d.x - 100.0).abs() < 0.01, "x={} (400-200)/2=100", d.x);
}

#[test]
fn border_shorthand_sets_width_style_color() {
    let doc = donnatella_html::parse("<body><div style=\"border: 2px solid red; width: 50px; height: 10px\">x</div></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let d = find(&tree.root, &|b| b.element.is_some() && b.props.border_color[0].r == 255).unwrap();
    assert_eq!(d.props.border_width[0], donnatella_css::Length::Px(2.0));
    // border-style: none removes the border
    let doc2 = donnatella_html::parse("<body><div style=\"border: 2px none red; width: 50px; height: 10px\">x</div></body>");
    let tree2 = donnatella_layout::build_and_layout(&doc2, "", 400.0, &donnatella_layout::MockMetrics);
    let d2 = find(&tree2.root, &|b| b.element.is_some() && b.kind == BoxKind::Block && b.width == 50.0).unwrap();
    assert_eq!(d2.props.border_width[0], donnatella_css::Length::Px(0.0));
}

#[test]
fn background_image_url_parsed_with_repeat() {
    let doc = donnatella_html::parse(
        "<body><div style=\"background: transparent url(/img/bg.gif) repeat-x; width: 50px; height: 10px\">x</div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let d = find(&tree.root, &|b| b.element.is_some() && b.kind == BoxKind::Block && b.width == 50.0).unwrap();
    let (url, repeat) = d.props.background_image.as_ref().expect("bg image");
    assert_eq!(url, "/img/bg.gif");
    assert_eq!(*repeat, donnatella_layout::BgRepeat::RepeatX);
}

#[test]
fn pseudo_after_clearfix_contains_floats() {
    // bootstrap pattern: .row:after { content: " "; display: table; clear: both }
    let css = ".row:after { content: \" \"; display: table; clear: both } .f { float: left; width: 50px; height: 100px }";
    let doc = donnatella_html::parse("<body><div class=\"row\"><div class=\"f\"></div></div><p>after</p></body>");
    let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &donnatella_layout::MockMetrics);
    let row = find(&tree.root, &|b| b.element.is_some() && b.children.iter().any(|c| c.props.float == donnatella_layout::FloatSide::Left)).unwrap();
    assert!(row.height >= 100.0, "row height {} should contain the 100px float", row.height);
}

#[test]
fn float_percentage_width_not_double_resolved() {
    let doc = donnatella_html::parse(
        "<body><div style=\"float: left; width: 50%; height: 20px\"></div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let f = find(&tree.root, &|b| b.props.float == donnatella_layout::FloatSide::Left).unwrap();
    assert!((f.width - 192.0).abs() < 0.01, "50% of 384 content width = 192, got {}", f.width);
}

#[test]
fn background_shorthand_keeps_color_when_url_present() {
    let doc = donnatella_html::parse(
        "<body><div style=\"background: #14202f url(/img/x.jpg) center no-repeat; width: 50px; height: 10px\">x</div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let d = find(&tree.root, &|b| b.element.is_some() && b.kind == BoxKind::Block && b.width == 50.0).unwrap();
    let bg = d.props.background.expect("color from shorthand");
    assert_eq!((bg.r, bg.g, bg.b), (0x14, 0x20, 0x2f));
    assert!(d.props.background_image.is_some(), "url kept too");
}

#[test]
fn percent_height_resolves_against_viewport_height() {
    // html, body { height: 100% } with a 600px viewport: body must be 600px,
    // not 100% of the *width* (the old bug) nor the content height.
    let css = "html, body { height: 100%; margin: 0 }";
    let doc = donnatella_html::parse("<body><p>hi</p></body>");
    let tree = donnatella_layout::build_and_layout_vh(&doc, css, 400.0, Some(600.0), &MockMetrics);
    let body = find(&tree.root, &|b| {
        b.element.is_some() && b.kind == BoxKind::Block && b.width > 0.0 && b.children.iter().any(|c| c.element.is_some())
    })
    .unwrap();
    assert!(
        (body.height - 600.0).abs() < 0.01,
        "body height should be 600 (100% of viewport height), got {}",
        body.height
    );
}

#[test]
fn percent_height_without_viewport_height_is_auto() {
    // No viewport height (headless dump): % height behaves as auto, so the
    // body is only as tall as its content.
    let css = "html, body { height: 100%; margin: 0 }";
    let doc = donnatella_html::parse("<body><p>hi</p></body>");
    let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &MockMetrics);
    let body = find(&tree.root, &|b| {
        b.element.is_some() && b.kind == BoxKind::Block && b.width > 0.0 && b.children.iter().any(|c| c.element.is_some())
    })
    .unwrap();
    assert!(
        body.height < 100.0,
        "without a viewport height, 100% height must collapse to content height, got {}",
        body.height
    );
}

#[test]
fn min_max_height_percent_uses_viewport_height() {
    let css = "body { margin: 0; height: auto; min-height: 50% }";
    let doc = donnatella_html::parse("<body><p>hi</p></body>");
    let tree = donnatella_layout::build_and_layout_vh(&doc, css, 400.0, Some(800.0), &MockMetrics);
    let body = find(&tree.root, &|b| b.element.is_some() && b.children.iter().any(|c| c.element.is_some())).unwrap();
    assert!(
        (body.height - 400.0).abs() < 0.01,
        "min-height: 50% of 800 = 400, got {}",
        body.height
    );
}

fn collect<'a>(b: &'a BoxNode, pred: &dyn Fn(&BoxNode) -> bool, out: &mut Vec<&'a BoxNode>) {
    if pred(b) {
        out.push(b);
    }
    for c in &b.children {
        collect(c, pred, out);
    }
}

#[test]
fn html_tables_suppress_direct_forms_without_changing_form_ownership() {
    let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
        <table><form id="table-form"></form><tbody><tr><td>
            <input id="control" form="table-form"/>
            <form id="cell-form">Visible form</form>
        </td></tr></tbody></table></body></html>"#;
    for doc in [
        donnatella_html::parse(source),
        donnatella_xml::parse(source).unwrap(),
    ] {
        let table_form = doc.get_element_by_id("table-form").unwrap();
        let cell_form = doc.get_element_by_id("cell-form").unwrap();
        let control = doc.get_element_by_id("control").unwrap();
        let css = "form { display: block !important; height: 20px }";
        let expected_display = if doc.is_xml { "block" } else { "none" };
        let styles = donnatella_layout::style_document(&doc, css);
        assert_eq!(styles[&table_form].get("display"), Some(expected_display));
        assert_eq!(styles[&cell_form].get("display"), Some("block"));
        assert_eq!(doc.form_owner(control), Some(table_form));

        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        assert_eq!(find(&tree.root, &|b| b.element == Some(table_form)).is_some(), doc.is_xml);
        assert!(find(&tree.root, &|b| b.element == Some(cell_form)).is_some());
        assert!(find(&tree.root, &|b| b.element == Some(control)).is_some());
    }
}

#[test]
fn table_cells_side_by_side_same_row() {
    let doc = donnatella_html::parse("<body><table><tr><td>aa</td><td>bb</td></tr></table></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 2, "two cells");
    assert!(cells[1].x > cells[0].x, "cell 2 right of cell 1: {} vs {}", cells[0].x, cells[1].x);
    assert!((cells[0].y - cells[1].y).abs() < 0.01, "same row y: {} vs {}", cells[0].y, cells[1].y);
    // MockMetrics: 8px/char at 16px; "aa" = 16px + td padding 2 = 18 per column
    assert!((cells[0].width - 18.0).abs() < 0.01, "col width 18, got {}", cells[0].width);
}

#[test]
fn table_fixed_width_distributes_columns() {
    let doc = donnatella_html::parse(
        "<body><table style=\"width: 400px\"><tr><td>aa</td><td>bbbb</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
    let mut table = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table, &mut table);
    assert_eq!(table.len(), 1);
    assert!((table[0].width - 400.0).abs() < 0.01, "table width 400, got {}", table[0].width);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    let total: f64 = cells.iter().map(|c| c.width).sum();
    assert!((total - (400.0 - 3.0 * 2.0)).abs() < 0.01, "columns and three gutters fill 400, got {}", total);
    // wider content gets more width: "bbbb" col > "aa" col
    assert!(cells[1].width > cells[0].width, "col2 {} > col1 {}", cells[1].width, cells[0].width);
}

#[test]
fn table_rows_stack_vertically() {
    let doc = donnatella_html::parse(
        "<body><table><tr><td>r1</td></tr><tr><td>r2</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].y > rows[0].y, "row 2 below row 1");
    let mut table = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table, &mut table);
    assert!(table[0].height >= rows[0].height + rows[1].height - 0.01, "table contains both rows");
}

#[test]
fn table_colspan_spans_columns() {
    let doc = donnatella_html::parse(
        "<body><table><tr><td colspan=\"2\">wide</td></tr><tr><td>a</td><td>b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 3);
    // The spanning cell covers both columns and their internal gutter.
    assert!((cells[0].width - (cells[1].width + cells[2].width + 2.0)).abs() < 0.01,
        "colspan cell spans both columns and the gutter: {} vs {} + {} + 2", cells[0].width, cells[1].width, cells[2].width);
}

#[test]
fn table_display_on_divs_and_anonymous_wrapping() {
    // CSS display:table/row/cell on divs; text directly in a row -> anonymous cell
    let doc = donnatella_html::parse(
        "<body><div style=\"display: table\"><div style=\"display: table-row\"><div style=\"display: table-cell\">x</div>stray</div></div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 2, "real cell + anonymous cell for stray text, got {}", cells.len());
    assert!(cells[1].x > cells[0].x);
}

#[test]
fn table_tbody_rowgroup_and_cell_borders_paint_props() {
    let doc = donnatella_html::parse(
        "<body><table><tbody><tr><td style=\"border: 2px solid red; padding: 4px\">cell</td></tr></tbody></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 1);
    assert_eq!(cells[0].props.border_width[0], donnatella_css::Length::Px(2.0), "cell border 2px");
    assert_eq!(cells[0].props.padding[0], donnatella_css::Length::Px(4.0), "cell padding 4px");
    // cell width includes padding+border: "cell"=32 + 8 pad + 4 border = 44
    assert!((cells[0].width - 44.0).abs() < 0.01, "cell width 44, got {}", cells[0].width);
}

#[test]
fn table_border_collapse_halves_shared_edges() {
    let doc = donnatella_html::parse(
        "<body><table style=\"border-collapse: collapse\"><tr><td style=\"border: 4px solid\">a</td><td style=\"border: 2px solid\">b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    // shared vertical line: max(4, 2) = 4, halved onto each cell
    assert_eq!(cells[0].props.border_width[1], donnatella_css::Length::Px(2.0), "left cell right = half of 4");
    assert_eq!(cells[1].props.border_width[3], donnatella_css::Length::Px(2.0), "right cell left = half of 4");
    // The outer edge straddles the cell and table boundaries.
    assert_eq!(cells[0].props.border_width[3], donnatella_css::Length::Px(2.0), "cell reserves the inner half");
    let mut table = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table, &mut table);
    assert_eq!(table[0].props.border_width[3], donnatella_css::Length::Px(2.0), "table reserves the outer half");
}

#[test]
fn table_border_spacing_separates_cells() {
    let doc = donnatella_html::parse(
        "<body><table style=\"border-spacing: 10px\"><tr><td>a</td><td>b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    // col width 10 (8px char + 2px td padding) + 10px spacing
    assert!((cells[1].x - cells[0].x - 20.0).abs() < 0.01, "pitch = col + spacing: {}", cells[1].x - cells[0].x);
}

#[test]
fn table_cellspacing_attr_sets_spacing() {
    let doc = donnatella_html::parse("<body><table cellspacing=\"8\"><tr><td>a</td><td>b</td></tr></table></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert!((cells[1].x - cells[0].x - 18.0).abs() < 0.01, "pitch = 10 + 8: {}", cells[1].x - cells[0].x);
}

#[test]
fn spanning_minimum_uses_definite_column_room_before_automatic_tracks() {
    for (span, gap, hints, widths) in [
        (90, 0, [0, 50, 90], [10.0, 30.0, 50.0]),
        (210, 0, [0, 50, 90], [70.0, 50.0, 90.0]),
        (90, 8, [0, 50, 90], [10.0, 24.6666666667, 39.3333333333]),
        (210, 0, [0, 0, 0], [70.0, 70.0, 70.0]),
    ] {
        for direction in ["ltr", "rtl"] {
            let row = hints.into_iter().enumerate().map(|(index, preferred)| {
                let width = if preferred > 0 { format!(" width='{preferred}'") } else { String::new() };
                format!("<td id=c{index}{width}><div style='width:10px'></div></td>")
            }).collect::<String>();
            let html = format!("<!doctype html><table id=t dir={direction}><tr><td colspan=3><div style='width:{span}px'></div></td></tr><tr>{row}</tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("table {{width:1px;border-spacing:{gap}px}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let width = |id| {
                let node = doc.get_element_by_id(id).unwrap();
                find(&tree.root, &|b| b.element == Some(node)).unwrap().width
            };
            assert!((width("t") - f64::from(span + 2 * gap)).abs() < 0.01);
            for (id, expected) in ["c0", "c1", "c2"].into_iter().zip(widths) {
                assert!((width(id) - expected).abs() < 0.01, "{direction} {span} {id}: {}", width(id));
            }
        }
    }
}

#[test]
fn table_rowspan_stretches_cell_over_rows() {
    let doc = donnatella_html::parse(
        "<body><table><tr><td rowspan=\"2\">x</td><td>a</td></tr><tr><td>b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 3);
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
    assert_eq!(rows.len(), 2);
    let span_h = rows[0].height + rows[1].height + 2.0;
    assert!((cells[0].height - span_h).abs() < 0.01, "rowspan cell height {} == rows plus gutter {}", cells[0].height, span_h);
    // row 1's only cell lands in column 1 (col 0 occupied by the rowspan cell)
    assert!((cells[2].x - cells[1].x).abs() < 0.01, "row1 cell under col1: {} vs {}", cells[2].x, cells[1].x);
    assert!(cells[2].y > cells[1].y, "row 2 below row 1");
}

#[test]
fn table_col_width_attribute() {
    let doc = donnatella_html::parse(
        "<body><table style=\"width: 400px\"><col style=\"width: 100px\"><col><tr><td>a</td><td>bb</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert!((cells[0].width - 100.0).abs() < 0.01, "col0 = 100px, got {}", cells[0].width);
    assert!((cells[1].width - 294.0).abs() < 0.01, "col1 gets the rest after three gutters, got {}", cells[1].width);
}

#[test]
fn table_col_width_attr_and_span() {
    let doc = donnatella_html::parse(
        "<body><table style=\"width: 300px\"><colgroup span=\"2\" width=\"50\"></colgroup><tr><td>a</td><td>b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    // Both columns receive the same hint and split the remaining 294px evenly.
    assert!((cells[0].width - 147.0).abs() < 0.01, "col0 = 147, got {}", cells[0].width);
    assert!((cells[1].width - 147.0).abs() < 0.01, "col1 = 147, got {}", cells[1].width);
}

#[test]
fn table_layout_fixed_uses_col_and_first_row_widths() {
    // fixed layout: <col> width + first-row cell width fix columns; long
    // content in an unspecified column must NOT grow it
    let doc = donnatella_html::parse(
        "<body><table style=\"table-layout: fixed; width: 400px\"><col style=\"width: 100px\"><tr><td>a</td><td>bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 2);
    assert!((cells[0].width - 100.0).abs() < 0.01, "col0 = 100 (col), got {}", cells[0].width);
    // col1 uses the available width after the first column and three gutters.
    assert!((cells[1].width - 294.0).abs() < 0.01, "col1 = 294, content ignored, got {}", cells[1].width);
}

#[test]
fn fixed_inline_blocks_contribute_their_outer_width_to_table_intrinsics() {
    let doc = donnatella_html::parse(
        "<!doctype html><table id='table'><tr><td><span></span></td></tr></table>",
    );
    for (properties, expected) in [
        ("", 78.0),
        ("box-sizing:border-box", 68.0),
        ("max-width:24px", 42.0),
        ("min-width:77px", 95.0),
    ] {
        for table_width in ["1px", "max-content"] {
            let css = format!(
                "table {{ width:{table_width}; border-spacing:0 }} td {{ padding:0 }}
                 span {{ display:inline-block; width:60px; height:10px;
                         padding:0 3px; border:2px solid; margin:0 4px; {properties} }}"
            );
            let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("table")).unwrap();
            assert_eq!(table.width, expected, "{table_width}, {properties}");
        }
    }
}

#[test]
fn fixed_table_content_width_excludes_outer_edges_but_includes_spacing() {
    let doc = donnatella_html::parse("<!doctype html><table id='table'><tr><td id='cell'></td><td></td></tr></table>");
    for (collapse, sizing, table_width, cell_width) in [
        ("separate", "content-box", 144.0, 51.0),
        ("separate", "border-box", 120.0, 39.0),
        ("collapse", "content-box", 128.0, 60.0),
        ("collapse", "border-box", 120.0, 56.0),
    ] {
        let css = format!(
            "table {{ table-layout:fixed; width:120px; border:8px solid; padding:4px;
                      border-spacing:6px; border-collapse:{collapse}; box-sizing:{sizing} }}
             td {{ padding:0 }}"
        );
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("table")).unwrap();
        let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("cell")).unwrap();
        assert_eq!(table.width, table_width, "{collapse}, {sizing}");
        assert_eq!(cell.width, cell_width, "{collapse}, {sizing}");
    }
}

#[test]
fn table_layout_fixed_ignores_content_width() {
    // The two unspecified columns split the remaining width equally after
    // reserving the first column and four gutters.
    let doc = donnatella_html::parse(
        "<body><table style=\"table-layout: fixed; width: 400px\"><col style=\"width: 100px\"><tr><td style=\"width: 150px\">a</td><td>b</td><td>cccccccccccccccccccccccccccc</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 3);
    assert!((cells[0].width - 100.0).abs() < 0.01, "col0 = 100, got {}", cells[0].width);
    assert!((cells[1].width - 146.0).abs() < 0.01, "col1 = 146 (even split), got {}", cells[1].width);
    assert!((cells[2].width - 146.0).abs() < 0.01, "col2 = 146 (even split, content ignored), got {}", cells[2].width);
}

#[test]
fn table_layout_fixed_splits_first_row_spans_into_column_hints() {
    let cases = [
        ("", "240px", "", "80px", 0, 400.0, [150.0, 150.0, 100.0]),
        ("<col style='width:60px'>", "240px", "", "auto", 0, 400.0, [60.0, 120.0, 220.0]),
        ("<col style='width:260px'>", "240px", "", "auto", 0, 400.0, [260.0, 120.0, 20.0]),
        ("", "210px", "padding:8px;border:2px solid", "auto", 10, 400.0, [110.0, 110.0, 140.0]),
        ("", "50%", "padding:8px", "100px", 10, 400.0, [93.0, 93.0, 174.0]),
        ("", "0px", "", "auto", 0, 400.0, [0.0, 0.0, 400.0]),
        ("", "500px", "", "auto", 0, 500.0, [250.0, 250.0, 0.0]),
    ];
    for (cols, span, edges, trailing, gap, table_width, expected) in cases {
        let html = format!(concat!(
            "<!doctype html><table id=table style='table-layout:fixed;width:400px;border-spacing:{4}px'>",
            "{0}<tr><td colspan=2 style='width:{1};{2}'></td><td style='width:{3}'></td></tr>",
            "<tr><td id=a style='width:300px'></td><td id=b></td><td id=c></td></tr></table>",
        ), cols, span, edges, trailing, gap);
        let doc = donnatella_html::parse(&html);
        let tree = build_and_layout(&doc, "td { padding:0 }", 800.0, &MockMetrics);
        let width = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap().width
        };
        assert_eq!(width("table"), table_width, "{cols} {span}");
        assert_eq!([width("a"), width("b"), width("c")], expected, "{cols} {span} {edges}");
    }
}

#[test]
fn table_layout_fixed_excess_goes_to_absolute_widths_before_percentages() {
    let tree = layout(concat!(
        "<!doctype html><table style='table-layout:fixed;width:300px;border-collapse:collapse'>",
        "<tr><td style='width:20px'></td><td style='width:10px'></td>",
        "<td style='width:10%'></td></tr></table>",
    ), "td { padding: 0 }", 800.0);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::TableCell, &mut cells);
    let widths: Vec<_> = cells.iter().map(|b| b.width).collect();
    assert_eq!(widths, [180.0, 90.0, 30.0]);
}

#[test]
fn fixed_percentage_cells_include_edges_for_content_box_only() {
    for direction in ["ltr", "rtl"] {
        for (collapse, sizing, percent, first, second) in [
            ("separate", "content-box", "50%", 130.0, 70.0),
            ("separate", "content-box", "1%", 32.0, 168.0),
            ("separate", "border-box", "50%", 100.0, 100.0),
            ("separate", "border-box", "1%", 2.0, 198.0),
            ("collapse", "content-box", "50%", 123.75, 73.75),
            ("collapse", "content-box", "1%", 26.975, 170.525),
            ("collapse", "border-box", "50%", 98.75, 98.75),
            ("collapse", "border-box", "1%", 1.975, 195.525),
        ] {
            let html = format!("<!doctype html><table dir={direction}><tr><td id=a style='box-sizing:{sizing};width:{percent};padding:0 10px;border-left:5px solid;border-right:5px solid'></td><td id=b></td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("body,table {{margin:0}} table {{table-layout:fixed;width:200px;border-spacing:0;border-collapse:{collapse}}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let a = find(&tree.root, &|b| b.element == doc.get_element_by_id("a")).unwrap();
            let b = find(&tree.root, &|b| b.element == doc.get_element_by_id("b")).unwrap();
            assert!((a.width - first).abs() < 0.01, "{direction} {collapse} {sizing} {percent}: {}", a.width);
            assert!((b.width - second).abs() < 0.01, "{direction} {collapse} {sizing} {percent}: {}", b.width);
        }
    }
}

#[test]
fn table_layout_fixed_uses_the_algorithm_for_its_width() {
    let cases = [
        ("", 800.0, 324.0, [200.0, 100.0]),
        ("width:auto", 800.0, 324.0, [200.0, 100.0]),
        ("width:max-content", 160.0, 324.0, [200.0, 100.0]),
        ("width:min-content", 800.0, 224.0, [200.0, 0.0]),
        ("width:min-content;min-width:350px", 800.0, 350.0, [200.0, 126.0]),
    ];
    for display in ["table", "inline-table"] {
        for (width, viewport, expected_table, expected_cells) in cases {
            let html = format!(
                concat!(
                    "<!doctype html><table style='display:{};table-layout:fixed;border-spacing:8px;{}'>",
                    "<tr><td style='width:200px'></td><td><div style='width:100px'></div></td></tr></table>",
                ),
                display,
                width,
            );
            let tree = layout(&html, "body { margin:0 } td { padding:0 }", viewport);
            let table = find(&tree.root, &|b| {
                use donnatella_layout::Display;
                matches!(b.props.display, Display::Table | Display::InlineTable)
            }).unwrap();
            let mut cells = Vec::new();
            collect(table, &|b| b.kind == BoxKind::TableCell, &mut cells);
            assert_eq!(table.width, expected_table, "{display} {width}");
            assert_eq!([cells[0].width, cells[1].width], expected_cells, "{display} {width}");
        }
    }
}

#[test]
fn table_intrinsic_width_includes_column_hints_and_definite_cell_contents() {
    let tree = layout(concat!(
        "<!doctype html><table id=cols style='table-layout:fixed;border-collapse:collapse'>",
        "<col style='width:50px'><tr><td colspan=2></td></tr></table>",
        "<table id=minimum style='width:min-content;border-spacing:8px'>",
        "<tr><td style='width:200px'></td><td><div style='width:100px'></div></td></tr></table>",
    ), "td { padding:0 } #cols td { border:10px solid green }", 800.0);
    let mut tables = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::Table, &mut tables);
    assert_eq!(tables[0].width, 60.0);
    assert_eq!(tables[1].width, 124.0);
}

#[test]
fn table_cell_vertical_align_top_middle_bottom() {
    let doc = donnatella_html::parse(
        "<body><table><tr><td style=\"height: 60px\">tall</td><td style=\"vertical-align: top\">top</td><td>mid</td><td style=\"vertical-align: bottom\">bot</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 4);
    // every cell stretches to the row height (60px content + 2px padding)
    for c in &cells {
        assert!((c.height - 62.0).abs() < 0.01, "cell height 62, got {}", c.height);
    }
    let text_y = |t: &str| -> f64 {
        let mut v = Vec::new();
        collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TextRun && b.text == t, &mut v);
        assert_eq!(v.len(), 1, "text {}", t);
        v[0].y
    };
    let top = text_y("top");
    let mid = text_y("mid"); // UA default for td is middle
    let bot = text_y("bot");
    // MockMetrics line height 19.2; avail content = 60; dy middle = 20.4, bottom = 40.8
    assert!((mid - top - 20.4).abs() < 0.01, "middle offset 20.4, got {}", mid - top);
    assert!((bot - top - 40.8).abs() < 0.01, "bottom offset 40.8, got {}", bot - top);
}

#[test]
fn html4_character_alignment_shares_column_axis_and_handles_missing_characters() {
    let markup = "<table><col align=char char='.'><tr><td id=a>1.2</td></tr><tr><td id=b>100.30</td></tr><tr><td id=c>9</td></tr></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let a = run("1.2");
    let b = run("100.30");
    let c = run("9");
    assert!((a.x + 8.0 - b.x - 24.0).abs() < 0.01, "decimal points share an axis");
    assert!((c.x + c.width - (b.x + 24.0)).abs() < 0.01, "missing character aligns the line end");
}

#[test]
fn html4_character_offsets_and_css_override_are_applied_per_cell() {
    let markup = "<table><col align=char char='.'><tr><td id=a charoff='25%'>1.2</td></tr><tr><td id=b charoff='40'>12.3</td></tr><tr><td id=c style='text-align:right'>9.9</td></tr></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
    let cell = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let (a,b,c) = (cell("a"),cell("b"),cell("c"));
    assert!((run("1.2").x + 8.0 - (a.x + a.width * 0.25)).abs() < 0.01);
    assert!((run("12.3").x + 16.0 - (b.x + 40.0)).abs() < 0.01);
    assert!((run("9.9").x + run("9.9").width - (c.x + c.width)).abs() < 0.01, "author text-align wins");
}

#[test]
fn html4_character_hints_follow_cell_column_row_and_table_precedence() {
    let markup = "<table align=char char='?' charoff=90><colgroup align=char char=':' charoff=60><col align=char char='.' charoff=40></colgroup><tbody align=char char=';' charoff=25><tr align=char char=',' charoff=30><td id=a>1.2</td></tr><tr><td id=b char=':' charoff=20>2:3</td></tr><tr><td id=c align=right>4.5</td></tr></tbody></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
    let cell = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    assert!((run("1.2").x + 8.0 - (cell("a").x + 40.0)).abs() < 0.01, "column overrides group and row");
    assert!((run("2:3").x + 8.0 - (cell("b").x + 20.0)).abs() < 0.01, "cell overrides column");
    assert!((run("4.5").x + run("4.5").width - (cell("c").x + cell("c").width)).abs() < 0.01, "cell align overrides column char");
}

#[test]
fn html4_character_alignment_uses_group_hints_and_per_line_fallback() {
    let markup = "<table align=char char='?' charoff=90><colgroup align=char char=':' charoff=50><col></colgroup><tbody align=char char=';' charoff=30><tr align=char char=',' charoff=20><td id=a><span>12</span><b>:3</b><br>4</td></tr></tbody></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
    let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("a")).unwrap();
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    assert!((run(":3").x - (cell.x + 50.0)).abs() < 0.01, "column group character and offset override row hints");
    assert!((run("4").x + run("4").width - (cell.x + 50.0)).abs() < 0.01, "each line without the character ends at the axis");
}

#[test]
fn html4_character_alignment_preserves_descendant_css_alignment() {
    let markup = "<table align=char><tr><td><p id=p style='text-align:right'>1.2</p></td></tr><tr><td>100.3</td></tr></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body,p {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
    let p = find(&tree.root, &|b| b.element == doc.get_element_by_id("p")).unwrap();
    let run = find(p, &|b| b.kind == BoxKind::TextRun && b.text == "1.2").unwrap();
    assert!((run.x + run.width - (p.x + p.width)).abs() < 0.01, "descendant author CSS wins");
}

#[test]
fn html4_character_alignment_uses_language_decimal_and_legacy_modes() {
    let markup = "<table lang=fr align=char><tr><td>1,2</td></tr><tr><td>12,3</td></tr></table>";
    let xhtml = "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body><table lang='fr' align='char'><tr><td>1,2</td></tr><tr><td>12,3</td></tr></table></body></html>";
    for (doc, aligned) in [
        (donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4), true),
        (donnatella_xml::parse(xhtml).unwrap(), true),
        (donnatella_html::parse(markup), false),
    ] {
        let tree = build_and_layout(&doc, "body {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
        let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
        let delta = (run("1,2").x + 8.0) - (run("12,3").x + 16.0);
        assert_eq!(delta.abs() < 0.01, aligned);
    }
}

#[test]
fn table_caption_top_and_bottom() {
    let doc = donnatella_html::parse(
        "<body><table><caption>cap</caption><tr><td>a</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut caps = Vec::new();
    collect(&tree.root, &|b| b.props.display == donnatella_layout::Display::TableCaption, &mut caps);
    assert_eq!(caps.len(), 1, "caption is a direct child of the table box");
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
    let mut table = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table, &mut table);
    assert!(caps[0].y < rows[0].y, "default caption-side top: {} < {}", caps[0].y, rows[0].y);
    assert!((caps[0].width - table[0].width).abs() < 0.01, "caption as wide as the table");

    let doc = donnatella_html::parse(
        "<body><table><caption style=\"caption-side: bottom\">cap</caption><tr><td>a</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut caps = Vec::new();
    collect(&tree.root, &|b| b.props.display == donnatella_layout::Display::TableCaption, &mut caps);
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
    assert!(caps[0].y >= rows[0].y + rows[0].height - 0.01, "caption-side bottom: {} >= {}", caps[0].y, rows[0].y + rows[0].height);
}

#[test]
fn table_caption_minimum_grows_auto_and_fixed_grids() {
    let doc = donnatella_html::parse(
        "<table id=t><caption id=c><div></div></caption><tr><td id=cell></td></tr></table>",
    );
    for mode in ["auto", "fixed"] {
        let css = format!("body {{ margin:0 }}
            table {{ table-layout:{mode}; width:65px; box-sizing:content-box;
                     border:3px solid; padding:0 11px; border-spacing:5px }}
            caption {{ padding:0 8px; margin:0 6px; border:2px solid }}
            caption div {{ width:140px; height:18px }}
            td {{ padding:0 }}");
        let tree = build_and_layout(&doc, &css, 240.0, &MockMetrics);
        let locate = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
        let (table, caption, cell) = (locate("t"), locate("c"), locate("cell"));
        assert_eq!((table.width, caption.width, cell.width), (172.0, 160.0, 134.0), "{mode}");
        assert_eq!((caption.x - table.x, cell.x - table.x), (6.0, 19.0), "{mode}");
    }
}

#[test]
fn orthogonal_table_caption_uses_its_vertical_min_content_height() {
    let doc = donnatella_html::parse(
        "<table id=t><caption id=c><div>inside</div> more caption words</caption>
         <tr><td id=cell>cell</td></tr></table>",
    );
    for (mode, side) in [("vertical-rl", "top"), ("vertical-lr", "bottom")] {
        let css = format!("body {{ margin:0 }} table {{ width:180px; border-spacing:0 }}
            caption {{ writing-mode:{mode}; caption-side:{side}; height:min-content }}
            caption div {{ display:inline-block; height:100px }}
            td {{ padding:0 }}");
        let tree = build_and_layout(&doc, &css, 260.0, &MockMetrics);
        let locate = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
        let (table, caption, cell) = (locate("t"), locate("c"), locate("cell"));
        assert_eq!((caption.width, caption.height), (180.0, 100.0), "{mode}");
        if side == "top" {
            assert_eq!(cell.y, table.y + caption.height, "{mode}");
        } else {
            assert_eq!(caption.y, cell.y + cell.height, "{mode}");
        }
        assert!(find(caption, &|b| b.text == "inside").unwrap().vertical_text, "{mode}");
    }
}

#[test]
fn legacy_side_captions_share_a_wrapper_and_respect_css_override() {
    for (side, dir) in [("left", "ltr"), ("left", "rtl"), ("right", "ltr"), ("right", "rtl")] {
        let markup = format!("<table id='t' dir='{dir}'><caption id='cap' align='{side}'>CAP</caption><tr><td id='cell'>X</td></tr></table><p id='after'>after</p>");
        let xhtml = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>");
        let frameset = xhtml.replace("XHTML 1.0 Transitional", "XHTML 1.0 Frameset");
        for (doc, legacy) in [
            (donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4), true),
            (donnatella_xml::parse(&xhtml).unwrap(), true),
            (donnatella_xml::parse(&frameset).unwrap(), true),
            (donnatella_html::parse(&markup), false),
        ] {
            let css = "body,table,p { margin:0 } table { width:100px; border:2px solid; border-spacing:0 } caption { width:40px; height:30px; padding:0 } td { height:20px; padding:0 }";
            let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
            let element = |name| find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap();
            let (table, cap, cell, after) = (element("t"), element("cap"), element("cell"), element("after"));
            let [gx, gy, gw, gh] = table.table_grid_rect.unwrap();
            if legacy {
                assert_eq!(cap.width, 40.0, "{side} {dir}");
                if side == "left" { assert_eq!(cap.x + cap.width, table.x + gx); }
                else { assert_eq!(cap.x, table.x + gx + gw); }
                assert_eq!(cap.y, table.y + gy);
                assert!(cell.x >= table.x + gx && cell.x + cell.width <= table.x + gx + gw);
                assert!(table.width >= gw + cap.width);
                assert!(table.height >= gh.max(cap.height));
                assert!(after.y >= table.y + table.height);
            } else {
                assert!(cap.y + cap.height <= table.y + gy, "modern hint remains a top caption");
                assert_eq!(gx, 0.0);
            }
            let override_tree = build_and_layout(&doc, &format!("{css} caption {{ caption-side:bottom }}"), 400.0, &MockMetrics);
            let table = find(&override_tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            let cap = find(&override_tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
            let [gx, gy, _, gh] = table.table_grid_rect.unwrap();
            assert_eq!(gx, 0.0, "author caption-side overrides the hint");
            assert!(cap.y >= table.y + gy + gh);
        }
    }
}

#[test]
fn legacy_side_captions_contribute_to_inline_centered_and_empty_tables() {
    for markup in [
        "<table id=t><caption id=cap align=left>CAP</caption><tr><td>X</td></tr></table>",
        "<table id=t><caption id=cap align=right>CAP</caption></table>",
    ] {
        let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
        let css = "body,table { margin:0 } table { width:100px; margin-left:auto; margin-right:auto; border:2px solid; border-spacing:0 } caption { width:40px; height:30px; padding:0 } td { padding:0 }";
        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        let caption = find(&tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
        assert!((table.x - (400.0 - table.width) / 2.0).abs() < 0.01);
        assert!(table.width >= 140.0);
        assert!(table.height >= caption.height);
    }
    let doc = donnatella_html::parse_with_mode("A<table id=t><caption align=left>CAP</caption><tr><td>X</td></tr></table><span id=after>B</span>", donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body { margin:0 } table { display:inline-table; width:100px; border-spacing:0 } caption { width:40px; height:20px; padding:0 } td { padding:0 }", 400.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let after = find(&tree.root, &|b| b.text == "B").unwrap();
    assert!(table.width >= 140.0);
    assert!(after.x >= table.x + table.width, "following inline text does not overlap the caption wrapper");
}

#[test]
fn legacy_auto_width_inline_table_reserves_side_caption_intrinsically() {
    let doc = donnatella_html::parse_with_mode("A<table id=t><caption align=left>CAPTION</caption><tr><td>GRID TEXT</td></tr></table>B", donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body { margin:0 } table { display:inline-table; width:auto; border-spacing:0 } caption,td { padding:0 }", 400.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let after = find(&tree.root, &|b| b.text == "B").unwrap();
    let [gx, _, gw, _] = table.table_grid_rect.unwrap();
    assert!(gx > 0.0 && gw > 0.0);
    assert!(after.x >= table.x + table.width - 0.01, "inline allocation must include the whole side-caption wrapper");
}

#[test]
fn legacy_side_caption_auto_width_margins_and_float_do_not_overlap_content() {
    for extra in ["", "table { float:left }"] {
        let markup = "<table id=t><caption id=cap align=left>Caption text</caption><tr><td>GRID</td></tr></table><span id=after>AFTER</span>";
        let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
        let css = format!("body,table {{ margin:0 }} table {{ border-spacing:0 }} caption {{ margin:0 7px 0 5px; padding:0 }} td {{ padding:0 }} {extra}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let element = |name| find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap();
        let (table, cap) = (element("t"), element("cap"));
        let [grid_x, _, grid_width, _] = table.table_grid_rect.unwrap();
        assert!(cap.width > 0.0);
        assert_eq!(cap.x, table.x + 5.0);
        assert!((cap.x + cap.width + 7.0 - (table.x + grid_x)).abs() < 0.01, "extra={extra} cap=({}, {}) table=({}, {})", cap.x, cap.width, table.x, grid_x);
        assert!((table.width - grid_x - grid_width).abs() < 0.01);
        if !extra.is_empty() {
            let after = find(&tree.root, &|b| b.text == "AFTER").unwrap();
            if after.y < table.y + table.height {
                assert!(after.x >= table.x + table.width, "float includes its side caption");
            }
        }
    }
}

#[test]
fn legacy_side_caption_wraps_to_space_left_by_a_fixed_grid() {
    let doc = donnatella_html::parse_with_mode("<table id=t><caption id=cap align=left>Long caption words wrap beside table</caption><tr><td>GRID</td></tr></table>", donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body,table { margin:0 } table { width:300px; border-spacing:0 } caption,td { padding:0 }", 400.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let cap = find(&tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
    assert!(cap.width <= 100.0);
    assert!(table.width <= 400.0);
    assert!(cap.height > 20.0, "caption wraps instead of overflowing a fixed grid");
}

#[test]
fn legacy_side_caption_respects_minimum_and_maximum_width() {
    for (rule, expected) in [("max-width:40px", 40.0), ("min-width:120px", 120.0), ("width:100px;max-width:20px", 20.0)] {
        let doc = donnatella_html::parse_with_mode("<table id=t><caption id=cap align=left>CAPTION WORDS</caption><tr><td>X</td></tr></table>", donnatella_html::ParserMode::Html4);
        let css = format!("body,table {{ margin:0 }} table {{ width:100px; border-spacing:0 }} caption {{ padding:0; {rule} }} td {{ padding:0 }}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        let cap = find(&tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
        let [gx, _, _, _] = table.table_grid_rect.unwrap();
        assert!((cap.width - expected).abs() < 0.01, "{rule}: {}", cap.width);
        assert!((gx - expected).abs() < 0.01, "{rule}: grid begins at {gx}");
    }
}

#[test]
fn legacy_side_caption_percentage_spacing_has_one_layout_basis() {
    let doc = donnatella_html::parse_with_mode("<table id=t><caption id=cap align=left>CAP</caption><tr><td>X</td></tr></table>", donnatella_html::ParserMode::Html4);
    let css = "body,table { margin:0 } table { width:100px; border-spacing:0 } caption { width:40px; padding:1% 0 0 2%; margin:0 0 0 5%; text-align:left } td { padding:0 }";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let cap = find(&tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
    let text = find(cap, &|b| b.text == "CAP").unwrap();
    let [gx, _, _, _] = table.table_grid_rect.unwrap();
    assert!((cap.x - table.x - 20.0).abs() < 0.01);
    assert!((cap.width - 48.0).abs() < 0.01);
    assert!((text.x - cap.x - 8.0).abs() < 0.01, "text.x={} cap.x={} cap.width={}", text.x, cap.x, cap.width);
    assert!((text.y - cap.y - 4.0).abs() < 0.01);
    assert!((gx - 68.0).abs() < 0.01, "grid follows the used margin and padding");
}

#[test]
fn legacy_side_caption_grid_overflow_is_not_hit_through_caption() {
    let doc = donnatella_html::parse_with_mode("<table id=t><caption id=cap align=right></caption><tr><td><div id=overflow></div></td></tr></table>", donnatella_html::ParserMode::Html4);
    let css = "body,table { margin:0 } table { width:100px; table-layout:fixed; border-spacing:0; overflow:hidden } caption { width:40px; height:30px; padding:0; visibility:hidden } td { height:30px; padding:0 } td div { width:200px; height:30px }";
    let tree = build_and_layout(&doc, css, 300.0, &MockMetrics);
    let cap = find(&tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
    let hit = donnatella_layout::hit_test_visible_overflow(&tree.root, cap.x + 5.0, cap.y + 10.0);
    assert_ne!(hit, doc.get_element_by_id("overflow"), "clipped grid overflow must not receive caption-area hits");
}

#[test]
fn vertical_table_cell_places_multiple_blocks_along_the_block_axis() {
    let doc = donnatella_html::parse(
        "<!doctype html><table id=table><tr><td id=cell><div id=first></div><div id=second></div></td>
         <td><div class=small></div></td></tr><tr><td><div class=small></div></td>
         <td><div class=small></div></td></tr></table>",
    );
    let css = "
        body { margin:0 }
        table { writing-mode:vertical-rl; border-spacing:3px 5px; border:2px solid }
        td { padding:3px 4px 5px 6px; border:1px solid; vertical-align:middle }
        #first { width:18px; height:30px }
        #second { width:27px }
        .small { width:11px; height:35px }
    ";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let rect = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        let item = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        (item.x, item.y, item.width, item.height)
    };
    assert_eq!(rect("table"), (0.0, 0.0, 99.0, 103.0));
    assert_eq!(rect("cell"), (35.0, 5.0, 57.0, 45.0));
    assert_eq!(rect("first"), (69.0, 9.0, 18.0, 30.0));
    assert_eq!(rect("second"), (42.0, 9.0, 27.0, 35.0));
}

#[test]
fn vertical_table_inline_blocks_lay_out_their_children_in_physical_coordinates() {
    let doc = donnatella_html::parse(
        "<!doctype html><table><tr>
         <td><span id=fixed><div id=fixed_first></div><div id=fixed_second></div></span></td>
         <td class=peer></td></tr></table>
         <table><tr><td><span id=auto><div id=auto_first></div><div id=auto_second></div></span></td>
         <td class=peer></td></tr></table>",
    );
    let css = "
        body { margin:0; line-height:0 }
        table { writing-mode:vertical-rl; border-spacing:0; margin:0 }
        td { padding:0 }
        td.peer { width:44px; height:28px }
        span { display:inline-block; vertical-align:baseline }
        #fixed { width:40px; height:50px }
        span div { width:10px; height:15px }
        span div + div { width:20px; height:25px }
    ";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let item = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap()
    };
    let relative_to = |child, atom| {
        let child = item(child);
        let atom = item(atom);
        (child.x - atom.x, child.y - atom.y, child.width, child.height)
    };
    assert_eq!((item("fixed").width, item("fixed").height), (40.0, 50.0));
    assert_eq!(relative_to("fixed_first", "fixed"), (30.0, 0.0, 10.0, 15.0));
    assert_eq!(relative_to("fixed_second", "fixed"), (10.0, 0.0, 20.0, 25.0));
    assert_eq!((item("auto").width, item("auto").height), (30.0, 25.0));
    assert_eq!(relative_to("auto_first", "auto"), (20.0, 0.0, 10.0, 15.0));
    assert_eq!(relative_to("auto_second", "auto"), (0.0, 0.0, 20.0, 25.0));
}

#[test]
fn vertical_table_cell_wraps_text_inside_block_children_before_sizing_rows() {
    let doc = donnatella_html::parse(
        "<!doctype html><table id=table><tr><td><div id=first>AA AA</div><div id=second>BB</div></td>
         <td><div class=small></div></td></tr><tr><td><div class=small></div></td>
         <td><div class=small></div></td></tr></table>",
    );
    let css = "
        body { margin:0; font:16px/20px monospace }
        table { writing-mode:vertical-lr; height:95px; border-spacing:3px 5px; border:2px solid }
        td { padding:3px 4px 5px 6px; border:1px solid; vertical-align:middle }
        .small { width:11px; height:35px }
    ";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let rect = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        let item = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        (item.x, item.y, item.width, item.height)
    };
    let (first_x, first_y, first_width, first_height) = rect("first");
    let (second_x, second_y, second_width, second_height) = rect("second");
    assert_eq!((first_width, second_width), (40.0, 20.0));
    assert_eq!(second_x, first_x + first_width);
    assert_eq!((first_y, first_height), (second_y, second_height));
    assert_eq!(rect("table").2, 114.0);
}

#[test]
fn table_caption_boxes_stay_outside_grid_decoration() {
    for (markup, css) in [
        ("<table id=t><caption id=c></caption><tr><td></td></tr></table>", "caption { margin-bottom:5px }"),
        ("<table id=t><caption id=c></caption><tr><td></td></tr></table>", "caption { caption-side:bottom; margin-top:5px }"),
        ("<table id=t><caption id=c></caption></table>", "caption { caption-side:bottom; margin-top:5px }"),
        ("<table id=t><caption id=c></caption><tr><td></td></tr></table>", "table { display:inline-table } caption { margin-bottom:5px }"),
        ("<table id=t><caption id=c></caption><tr><td></td></tr></table>", "table { border-collapse:collapse } caption { margin-bottom:5px }"),
        ("<table id=t><caption id=c></caption><tr><td></td></tr></table>", "table { border-collapse:collapse } caption { caption-side:bottom; margin-top:5px }"),
    ] {
        let doc = donnatella_html::parse(markup);
        let css = format!("body,table {{ margin:0 }} table {{ width:100px; height:30px; border:4px solid red; border-spacing:0; padding:2px }} caption {{ height:20px; padding:0 }} td {{ padding:0; height:30px }} {css}");
        let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        let caption = find(&tree.root, &|b| b.element == doc.get_element_by_id("c")).unwrap();
        let [x, y, width, height] = table.table_grid_rect.expect("caption has distinct table grid");
        assert_eq!((x, width), (0.0, table.width));
        if css.contains("caption-side:bottom") {
            assert!(caption.y >= table.y + y + height, "bottom caption outside grid");
        } else {
            assert!(caption.y + caption.height <= table.y + y, "top caption outside grid");
        }
        assert!(table.height >= y + height);
        if css.contains("border-collapse:collapse") {
            assert!(!table.collapsed_borders.is_empty());
            assert!(table.collapsed_borders.iter().filter(|edge| edge.horizontal)
                .all(|edge| edge.center >= y - edge.width));
        }
    }
}

#[test]
fn table_cellpadding_attr_and_css_wins() {
    let doc = donnatella_html::parse(
        "<table cellpadding='10'><tr><td>a</td><td style='padding: 4px'>b</td>
         <td style='padding-inline-start: 3px'>c</td>
         <td style='--cell-padding: 2px 5px; padding: var(--cell-padding)'>d</td></tr></table>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    // cellpadding applies where no CSS padding: 8px char + 20px padding
    assert!((cells[0].width - 28.0).abs() < 0.01, "cell0 width 28, got {}", cells[0].width);
    // CSS padding beats the attribute: 8 + 8
    assert!((cells[1].width - 16.0).abs() < 0.01, "cell1 width 16, got {}", cells[1].width);
    assert_eq!(cells[2].props.padding, [Length::Px(10.0), Length::Px(10.0), Length::Px(10.0), Length::Px(3.0)]);
    assert_eq!(cells[3].props.padding, [Length::Px(2.0), Length::Px(5.0), Length::Px(2.0), Length::Px(5.0)]);
}

#[test]
fn table_rules_all_rows_cols_and_border_attr() {
    use donnatella_css::Length;
    let one = Length::Px(1.0);
    // The outer hidden border suppresses the rules at the grid perimeter;
    // only the internal winning segments are painted.
    for (rules, rows, columns, horizontal, vertical) in [
        ("all", 2, 2, 1, 1), ("rows", 2, 2, 1, 0), ("cols", 2, 2, 0, 1),
    ] {
        let row = format!("<tr>{}</tr>", "<td>a</td>".repeat(columns));
        let html = format!("<table rules='{rules}'>{}</table>", row.repeat(rows));
        let doc = donnatella_html::parse(&html);
        let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
        let table = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table).unwrap();
        assert!(table.props.border_collapse, "{rules} uses collapsed borders");
        let h = table.collapsed_borders.iter().filter(|edge| edge.horizontal).count();
        let v = table.collapsed_borders.iter().filter(|edge| !edge.horizontal).count();
        assert_eq!((h, v), (horizontal, vertical), "{rules} internal segments");
    }
    // A positive border attribute supplies inset cell edges.
    let doc = donnatella_html::parse("<body><table border=\"1\"><tr><td>a</td></tr></table></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells[0].props.border_width, [one; 4], "border=1 supplies cell edges");
    assert_eq!(cells[0].props.border_style, [donnatella_layout::BorderStyle::Inset; 4]);
    // Author CSS wins at an internal edge even when the rules hint is present.
    let doc = donnatella_html::parse("<table rules='all'><tr><td>a</td><td>b</td></tr></table>");
    let tree = donnatella_layout::build_and_layout(&doc, "td {border-right:3px solid}", 400.0, &donnatella_layout::MockMetrics);
    let table = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table).unwrap();
    assert!(table.collapsed_borders.iter().any(|edge| !edge.horizontal && edge.width == 3.0));

    let doc = donnatella_html::parse("<table rules='all' border='0'><tr><td>a</td><td>b</td></tr></table>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let table = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table).unwrap();
    assert_eq!(table.collapsed_borders.iter().filter(|edge| !edge.horizontal).count(), 1,
        "a zero border suppresses outer edges");

    let doc = donnatella_html::parse("<table rules='all' style='border:4px solid; border-collapse:separate'><tr><td>a</td></tr></table>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let table = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table).unwrap();
    assert!(!table.props.border_collapse, "author border-collapse overrides the rules hint");
    assert_eq!(table.props.border_width, [Length::Px(4.0); 4], "author table border wins");

}

#[test]
fn table_rules_separate_borders_use_cascaded_cell_styles() {
    use donnatella_css::Length;
    use donnatella_layout::BorderStyle;
    for (rules, expected) in [
        ("none", [BorderStyle::None; 4]),
        ("rows", [BorderStyle::None; 4]),
        ("groups", [BorderStyle::None; 4]),
        ("cols", [BorderStyle::None, BorderStyle::Solid, BorderStyle::None, BorderStyle::Solid]),
        ("all", [BorderStyle::Solid; 4]),
    ] {
        let html = format!("<table rules='{rules}'><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>");
        let doc = donnatella_html::parse(&html);
        let tree = donnatella_layout::build_and_layout(&doc, "table { border-collapse: separate } tr { border: 3px solid }", 400.0, &donnatella_layout::MockMetrics);
        let mut cells = Vec::new();
        collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
        assert_eq!(cells.len(), 4);
        for cell in cells { assert_eq!(cell.props.border_style, expected, "{rules}"); }
        let mut rows = Vec::new();
        collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.suppress_border_paint), "{rules}: row borders must not paint in separate mode");
    }
    let doc = donnatella_html::parse("<table rules='all'><tr><td>a</td></tr></table>");
    let tree = donnatella_layout::build_and_layout(&doc, "table { border-collapse:separate } td { border-left: 3px dashed; border-top: none }", 400.0, &donnatella_layout::MockMetrics);
    let cell = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell).unwrap();
    assert_eq!(cell.props.border_style, [BorderStyle::None, BorderStyle::Solid, BorderStyle::Solid, BorderStyle::Dashed]);
    assert_eq!(cell.props.border_width[3], Length::Px(3.0));
}

#[test]
fn table_rules_mutation_rebuilds_collapsed_edges() {
    let mut doc = donnatella_html::parse("<table id=t rules='none'><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>");
    let node = doc.get_element_by_id("t").unwrap();
    for (rules, horizontal, vertical) in [("none", 0, 0), ("rows", 1, 0), ("cols", 0, 1), ("all", 1, 1), ("none", 0, 0)] {
        doc.set_attribute(node, "rules", rules);
        let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
        let table = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        let h = table.collapsed_borders.iter().filter(|edge| edge.horizontal).count();
        let v = table.collapsed_borders.iter().filter(|edge| !edge.horizontal).count();
        assert_eq!((h, v), (horizontal, vertical), "{rules}");
    }
}

#[test]
fn table_vertical_alignment_uses_cell_row_and_group_precedence() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><table><thead valign='bottom'><tr><th id=head>Heading</th></tr></thead>",
        "<tbody valign='bottom'><tr style='vertical-align:top'><td id=row>Row</td></tr>",
        "<tr><td id=group>Group</td></tr><tr><td id=cell valign='ToP'>Cell</td></tr>",
        "<tr><td id=css valign='bottom'>CSS</td></tr></tbody>",
        "<tbody valign='bottom' style='vertical-align:inherit'><tr><td id=inherit>Inherit</td></tr></tbody>",
        "<tfoot><tr><td id=invalid valign='baſeline'>Default</td></tr></tfoot></table>",
    ));
    let tree = build_and_layout(&doc, "td, th {height:60px;padding:0} #css {vertical-align:middle}", 400.0, &MockMetrics);
    use donnatella_layout::VAlign::{Baseline, Bottom, Middle, Top};
    for (id, expected) in [
        ("head", Bottom), ("row", Top), ("group", Bottom),
        ("cell", Top), ("css", Middle), ("inherit", Baseline), ("invalid", Middle),
    ] {
        let node = doc.get_element_by_id(id).unwrap();
        let cell = find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::TableCell).unwrap();
        assert_eq!(cell.props.vertical_align, expected, "{id}");
        let line = find(cell, &|b| b.kind == BoxKind::Line).unwrap();
        let free = cell.height - line.height;
        let offset = match expected {
            Top | Baseline => 0.0,
            Middle => free / 2.0,
            Bottom => free,
            _ => unreachable!(),
        };
        assert!((line.y - cell.y - offset).abs() < 0.01, "{id}");
    }
}

#[test]
fn table_alignment_positions_block_descendants_and_respects_auto_margins() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><table><tbody align='middle'>",
        "<tr><th id='header'><div id='empty'></div><div id='centered'>Header</div></th></tr>",
        "<tr align='right'><td id='row'><div id='right'>Right</div><div id='auto'>Auto</div></td></tr>",
        "<tr><td id='cell' align='left'><div id='own' align='right'><div id='descendant'>Nested</div></div></td></tr>",
        "</tbody></table>",
    ));
    let css = "td, th {width:100px;padding:0} div {width:40px} \
               #auto {margin-right:auto} #own {width:60px} #centered {text-align:left}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let node = |id| {
        let id = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(id)).unwrap()
    };
    assert_eq!(node("empty").x - node("header").x, 30.0);
    assert_eq!(node("centered").x - node("header").x, 30.0);
    assert_eq!(node("centered").props.text_align, donnatella_layout::TextAlign::Left);
    assert_eq!(node("right").x - node("row").x, 60.0);
    assert_eq!(node("auto").x, node("row").x);
    assert_eq!(node("own").x, node("cell").x);
    assert_eq!(node("descendant").x - node("own").x, 20.0);
}

#[test]
fn table_cell_nowrap_respects_author_styles_and_the_fixed_width_quirk() {
    let markup = "<table><tr><td id=hint width=10 nowrap>Text</td><th id=css nowrap>Text</th></tr></table>";
    let standards = donnatella_html::parse(&format!("<!doctype html>{markup}"));
    let quirks = donnatella_html::parse(markup);
    for (doc, expected) in [(&standards, "nowrap"), (&quirks, "normal")] {
        let styles = donnatella_layout::style_document(doc, "#css { white-space: normal }");
        let style = |id| &styles[&doc.get_element_by_id(id).unwrap()];
        assert_eq!(style("hint").get("white-space"), Some(expected));
        assert_eq!(style("css").get("white-space"), Some("normal"));
    }
}

#[test]
fn textarea_wrap_off_supplies_pre_hint_but_author_css_wins() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><textarea id=off wrap=off>one two</textarea>",
        "<textarea id=mixed wrap=OFF>one two</textarea>",
        "<textarea id=soft wrap=soft>one two</textarea>",
        "<textarea id=invalid wrap=other>one two</textarea>",
        "<textarea id=author wrap=off>one two</textarea>",
    ));
    let styles = donnatella_layout::style_document(&doc, "#author { white-space: normal }");
    let white_space = |id| styles[&doc.get_element_by_id(id).unwrap()].get("white-space");
    assert_eq!(white_space("off"), Some("pre"));
    assert_eq!(white_space("mixed"), Some("pre"));
    assert_eq!(white_space("soft"), Some("pre-wrap"));
    assert_eq!(white_space("invalid"), Some("pre-wrap"));
    assert_eq!(white_space("author"), Some("normal"));
}

#[test]
fn legacy_horizontal_alignment_follows_the_first_column_of_a_span() {
    let html = concat!(
        "<table dir='rtl'><colgroup align='right'><col align='center'/><col /></colgroup>",
        "<tbody align='left'><tr><td rowspan='2'>Occupied</td>",
        "<td id='spanned' colspan='2'><div id='inner'>Spanned</div></td></tr>",
        "<tr><td id='cell' align='center'>Cell</td><td>Other</td></tr>",
        "<tr><td id='column'>Column</td><td id='row'>Group</td><td>Other</td></tr></tbody></table>",
    );
    let xhtml = format!(
        "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' \
         'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'>\
         <html xmlns='http://www.w3.org/1999/xhtml'><body>{html}</body></html>",
    );
    use donnatella_layout::TextAlign::{Center, Left, Right};
    for (doc, legacy) in [
        (donnatella_html::parse(html), false),
        (donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4), true),
        (donnatella_xml::parse(&xhtml).unwrap(), true),
    ] {
        let css = "td {width:100px;padding:0} #inner {width:40px;text-align:left}";
        let tree = build_and_layout(&doc, css, 600.0, &MockMetrics);
        let node = |id| {
            let id = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(id)).unwrap()
        };
        assert_eq!(node("spanned").props.text_align, if legacy { Right } else { Left });
        assert_eq!(node("cell").props.text_align, Center);
        assert_eq!(node("column").props.text_align, if legacy { Center } else { Left });
        assert_eq!(node("row").props.text_align, if legacy { Right } else { Left });
        assert_eq!(node("inner").props.text_align, Left);
        let spanned = node("spanned");
        let inner = node("inner");
        assert_eq!(inner.x - spanned.x, if legacy { spanned.width - inner.width } else { 0.0 });
    }
}

#[test]
fn legacy_table_vertical_alignment_uses_the_first_column_of_the_cell() {
    let html = concat!(
        "<table dir='rtl' valign='bottom'><colgroup valign='top'><col valign='middle' /><col /></colgroup>",
        "<colgroup span='1' valign='bottom'></colgroup><tbody>",
        "<tr><td rowspan='2'>Occupied</td><td id='spanned' colspan='2'>Spanned</td><td id='table'>Table</td></tr>",
        "<tr><td id='group'>Group</td><td id='column'>Column</td><td>Other</td></tr>",
        "<tr valign='top'><td>First</td><td>Second</td><td id='row'>Row</td></tr></tbody></table>",
    );
    let xhtml = format!(
        "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' \
         'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'>\
         <html xmlns='http://www.w3.org/1999/xhtml'><body>{html}</body></html>",
    );
    use donnatella_layout::VAlign::{Bottom, Middle, Top};
    for (doc, legacy) in [
        (donnatella_html::parse(html), false),
        (donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4), true),
        (donnatella_xml::parse(&xhtml).unwrap(), true),
    ] {
        let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
        for (id, expected) in [("spanned", Top), ("table", Bottom), ("group", Top), ("column", Bottom), ("row", Top)] {
            let node = doc.get_element_by_id(id).unwrap();
            let cell = find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::TableCell).unwrap();
            let expected = if legacy || id == "row" { expected } else { Middle };
            assert_eq!(cell.props.vertical_align, expected, "{id}, legacy={legacy}");
        }
    }
}

#[test]
fn table_collapse_conflict_hidden_wins() {
    use donnatella_css::Length;
    let doc = donnatella_html::parse(
        "<body><table style=\"border-collapse: collapse\"><tr><td style=\"border: 5px hidden\">a</td><td style=\"border: 2px solid\">b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    // hidden beats the wider 2px solid on the shared line
    assert_eq!(cells[0].props.border_width[1], Length::Px(0.0), "hidden wins over width");
    assert_eq!(cells[1].props.border_width[3], Length::Px(0.0));
}

#[test]
fn table_collapse_conflict_style_rank_and_color() {
    use donnatella_css::Length;
    // same width: double (rank 8) beats solid (rank 7); the winning color
    // (red) is used on both halves of the shared line
    let doc = donnatella_html::parse(
        "<body><table style=\"border-collapse: collapse\"><tr><td style=\"border: 2px double red\">a</td><td style=\"border: 2px solid blue\">b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells[0].props.border_width[1], Length::Px(1.0), "2px line halved");
    assert_eq!(cells[1].props.border_width[3], Length::Px(1.0));
    assert_eq!(cells[0].props.border_style[1], donnatella_layout::BorderStyle::Double, "double wins");
    assert_eq!(cells[0].props.border_color[1].r, 255, "winner color red on left half");
    assert_eq!(cells[1].props.border_color[3].r, 255, "winner color red on right half");
    // wider still beats style rank: 4px solid vs 2px double -> 4 wins
    let doc = donnatella_html::parse(
        "<body><table style=\"border-collapse: collapse\"><tr><td style=\"border: 4px solid blue\">a</td><td style=\"border: 2px double red\">b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells[0].props.border_width[1], Length::Px(2.0), "wider 4px wins over double 2px");
    assert_eq!(cells[0].props.border_color[1].b, 255, "winner color blue");
}

#[test]
fn table_html_attributes_without_css() {
    use donnatella_css::Length;
    // pure HTML4 presentational attributes, no author CSS at all
    let doc = donnatella_html::parse(
        "<body><table border=\"2\" cellpadding=\"10\" cellspacing=\"6\" width=\"400\" align=\"center\" bgcolor=\"#dddddd\"><tr align=\"center\" valign=\"bottom\" bgcolor=\"#cccccc\"><td width=\"100\" height=\"40\" align=\"right\" valign=\"top\" bgcolor=\"#ffcccc\">a</td><td>b</td></tr></table></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
    let mut table = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table, &mut table);
    let t = table[0];
    assert_eq!(t.props.border_width, [Length::Px(2.0); 4], "border attr -> 2px");
    assert_eq!(t.props.border_style, [donnatella_layout::BorderStyle::Outset; 4], "border attr paints outset");
    assert_eq!(t.props.width, Some(Length::Px(400.0)), "width attr");
    assert_eq!(t.props.background.map(|c| c.r), Some(0xdd), "bgcolor attr");
    // align=center: (600 - 16 body margin - 400) / 2 + 8 = 100
    assert!((t.x - 100.0).abs() < 0.01, "centered at x=100, got {}", t.x);
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableRow, &mut rows);
    assert_eq!(rows[0].props.background.map(|c| c.r), Some(0xcc), "tr bgcolor");
    let mut cells = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TableCell, &mut cells);
    assert_eq!(cells.len(), 2);
    // cell0: own attrs win
    assert_eq!(cells[0].props.vertical_align, donnatella_layout::VAlign::Top, "td valign=top");
    assert_eq!(cells[0].props.text_align, donnatella_layout::TextAlign::Right, "td align=right");
    assert_eq!(cells[0].props.width, Some(Length::Px(100.0)), "td width attr");
    assert_eq!(cells[0].props.height, Some(Length::Px(40.0)), "td height attr");
    assert_eq!(cells[0].props.background.map(|c| c.r), Some(0xff), "td bgcolor");
    assert_eq!(cells[0].props.padding, [Length::Px(10.0); 4], "cellpadding=10");
    // cell1: inherits row align/valign
    assert_eq!(cells[1].props.vertical_align, donnatella_layout::VAlign::Bottom, "inherits tr valign=bottom");
    assert_eq!(cells[1].props.text_align, donnatella_layout::TextAlign::Center, "inherits tr align=center");
    // cellspacing=6: pitch = col width + 6
    assert!((cells[1].x - cells[0].x - cells[0].width - 6.0).abs() < 0.01, "cellspacing pitch");
}

#[test]
fn table_frame_attribute_limits_outer_border() {
    use donnatella_css::Length;
    let doc = donnatella_html::parse("<body><table border=\"3\" frame=\"above\"><tr><td>a</td></tr></table></body>");
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut table = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Table, &mut table);
    assert_eq!(table[0].props.border_width[0], Length::Px(3.0), "frame=above keeps top");
    assert_eq!(table[0].props.border_width[1], Length::Px(0.0));
    assert_eq!(table[0].props.border_width[2], Length::Px(0.0));
    assert_eq!(table[0].props.border_width[3], Length::Px(0.0));
}

#[test]
fn html_and_xhtml_table_border_mutations_update_presentational_hints() {
    let html = donnatella_html::parse("<!doctype html><table id=t border=0><tr><td id=c>x</td></tr></table>");
    let xhtml = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><table id='t' border='0'><tr><td id='c'>x</td></tr></table></body></html>").unwrap();
    for mut doc in [html, xhtml] {
        let table_id = doc.get_element_by_id("t").unwrap();
        let cell_id = doc.get_element_by_id("c").unwrap();
        for (value, width, cell_style) in [
            ("0", 0.0, donnatella_layout::BorderStyle::None),
            ("invalid", 1.0, donnatella_layout::BorderStyle::Inset),
            ("2junk", 2.0, donnatella_layout::BorderStyle::Inset),
            ("0", 0.0, donnatella_layout::BorderStyle::None),
        ] {
            doc.set_attribute(table_id, "border", value);
            let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == Some(table_id)).unwrap();
            let cell = find(&tree.root, &|b| b.element == Some(cell_id)).unwrap();
            assert_eq!(table.props.border_width[0], Length::Px(width), "border={value}");
            assert_eq!(cell.props.border_style[0], cell_style, "border={value}");
        }
    }
}

#[test]
fn row_and_group_height_attributes_survive_display_changes_and_mutations() {
    let html = donnatella_html::parse("<!doctype html><table><tbody id=g style='display:block' height=100><tr id=r style='display:block' height=0><td>x</td></tr></tbody></table>");
    let xhtml = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><table><tbody id='g' style='display:block' height='100'><tr id='r' style='display:block' height='0'><td>x</td></tr></tbody></table></body></html>").unwrap();
    for mut doc in [html, xhtml] {
        let group = doc.get_element_by_id("g").unwrap();
        let row = doc.get_element_by_id("r").unwrap();
        for (height, expected) in [("100", 100.0), ("40px", 40.0), ("0", 0.0)] {
            doc.set_attribute(group, "height", height);
            let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
            let group_box = find(&tree.root, &|b| b.element == Some(group)).unwrap();
            let row_box = find(&tree.root, &|b| b.element == Some(row)).unwrap();
            assert_eq!(group_box.props.height, Some(Length::Px(expected)), "group height={height}");
            assert_eq!(group_box.height, expected, "used group height={height}");
            assert_eq!(row_box.props.height, Some(Length::Px(0.0)), "row zero is honored");
        }
        let tree = build_and_layout(&doc, "#g {height:37px}", 400.0, &MockMetrics);
        let group_box = find(&tree.root, &|b| b.element == Some(group)).unwrap();
        assert_eq!(group_box.height, 37.0, "author CSS overrides the attribute");
    }
}

#[test]
fn table_row_group_height_attribute_contributes_to_row_sizing() {
    for tag in ["thead", "tbody", "tfoot"] {
        let html = format!("<!doctype html><table><{tag} height=100><tr id=r><td>x</td></tr></{tag}></table>");
        let doc = donnatella_html::parse(&html);
        let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
        let row = find(&tree.root, &|b| b.element == doc.get_element_by_id("r")).unwrap();
        assert_eq!(row.height, 100.0, "{tag} contributes its minimum height");
    }
}

#[test]
fn html_and_xhtml_table_dimensions_handle_zero_mutation_and_css_override() {
    let html = donnatella_html::parse("<!doctype html><table id=t width=0 height=0><tr><td id=c width=0 height=0>abc</td></tr></table>");
    let xhtml = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><table id='t' width='0' height='0'><tr><td id='c' width='0' height='0'>abc</td></tr></table></body></html>").unwrap();
    for mut doc in [html, xhtml] {
        let table_id = doc.get_element_by_id("t").unwrap();
        let cell_id = doc.get_element_by_id("c").unwrap();
        let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == Some(table_id)).unwrap();
        let cell = find(&tree.root, &|b| b.element == Some(cell_id)).unwrap();
        assert_eq!(table.props.width, None);
        assert_eq!(table.props.height, Some(Length::Px(0.0)));
        assert_eq!(cell.props.width, None);
        assert_eq!(cell.props.height, None);
        assert!(table.width > 0.0, "zero width attribute does not collapse content");

        doc.set_attribute(table_id, "width", "200junk");
        doc.set_attribute(cell_id, "width", "100");
        doc.set_attribute(cell_id, "height", "25");
        let tree = build_and_layout(&doc, "#c {width:37px}", 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == Some(table_id)).unwrap();
        let cell = find(&tree.root, &|b| b.element == Some(cell_id)).unwrap();
        assert_eq!(table.props.width, Some(Length::Px(200.0)));
        assert_eq!(cell.props.width, Some(Length::Px(37.0)), "author CSS wins");
        assert_eq!(cell.props.height, Some(Length::Px(25.0)));
    }
}

#[test]
fn text_indent_shifts_first_line_only() {
    let doc = donnatella_html::parse(
        "<body><p style=\"text-indent: 20px; width: 100px\">aaaa bbbb cccc dddd eeee ffff gggg</p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut lines = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Line, &mut lines);
    assert!(lines.len() >= 2, "wraps to multiple lines, got {}", lines.len());
    let first_text = find(&lines[0], &|b| b.kind == donnatella_layout::BoxKind::TextRun).unwrap();
    let second_text = find(&lines[1], &|b| b.kind == donnatella_layout::BoxKind::TextRun).unwrap();
    // body x=8, p margin 16px vertical only; p content x = 8; first line indented 20
    assert!((first_text.x - 28.0).abs() < 0.01, "first line x=28, got {}", first_text.x);
    assert!((second_text.x - 8.0).abs() < 0.01, "second line x=8, got {}", second_text.x);
}

#[test]
fn letter_and_word_spacing_widen_text() {
    let doc = donnatella_html::parse(
        "<body><p><span style=\"letter-spacing: 2px\">abcd</span><span style=\"word-spacing: 5px\">a b</span></p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut runs = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TextRun, &mut runs);
    // "abcd": 4 chars * 8 + 2 * 3 = 38
    assert!((runs[0].width - 38.0).abs() < 0.01, "letter-spacing width 38, got {}", runs[0].width);
    // "a b" is split at the space into runs "a" (8) and " b" (2*8 + 5 = 21); total 29
    let rest: f64 = runs[1..].iter().map(|r| r.width).sum();
    assert!((rest - 29.0).abs() < 0.01, "word-spacing total 29, got {}", rest);
}

#[test]
fn text_transform_changes_text_content() {
    let doc = donnatella_html::parse(
        "<body><p style=\"text-transform: uppercase\">hello</p><p style=\"text-transform: capitalize\">hi there</p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let p1 = &body(&tree).children[0];
    let p2 = &body(&tree).children[1];
    let text_of = |b: &BoxNode| -> String {
        let mut runs = Vec::new();
        collect(b, &|c| c.kind == donnatella_layout::BoxKind::TextRun && !c.text.is_empty(), &mut runs);
        runs.iter().map(|r| r.text.as_str()).collect()
    };
    assert_eq!(text_of(p1), "HELLO");
    assert_eq!(text_of(p2), "Hi There");
}

#[test]
fn visibility_and_z_index_props() {
    let doc = donnatella_html::parse(
        "<body><div style=\"visibility: hidden\">a</div><div style=\"position: absolute; z-index: 5\">b</div><div style=\"visibility: visible\">c</div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    // innermost block containing a given text (deepest ancestor = last match in pre-order)
    let block_with = |s: &str| {
        let mut found = Vec::new();
        collect(&tree.root, &|b| {
            if b.kind != donnatella_layout::BoxKind::Block || b.element.is_none() {
                return false;
            }
            let mut runs = Vec::new();
            collect(b, &|c| c.kind == donnatella_layout::BoxKind::TextRun && c.text == s, &mut runs);
            !runs.is_empty()
        }, &mut found);
        *found.last().expect("block found")
    };
    assert_eq!(block_with("a").props.visibility, donnatella_layout::Visibility::Hidden);
    assert_eq!(block_with("b").props.z_index, Some(5));
    assert_eq!(block_with("c").props.visibility, donnatella_layout::Visibility::Visible);
    // visibility inherits: a child of the hidden div is hidden too
    let mut texts = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TextRun, &mut texts);
    assert_eq!(texts[0].props.visibility, donnatella_layout::Visibility::Hidden, "inherited");
}

#[test]
fn box_sizing_border_box_vs_content_box() {
    let mk = |css: &str| {
        let doc = donnatella_html::parse(&format!(
            "<body><div style=\"width: 100px; padding: 10px; border: 5px solid black; {}\">x</div></body>",
            css
        ));
        donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics)
    };
    let t1 = mk("box-sizing: border-box");
    let d1 = &body(&t1).children[0];
    assert!((d1.width - 100.0).abs() < 0.01, "border-box: total width 100, got {}", d1.width);
    let t2 = mk("");
    let d2 = &body(&t2).children[0];
    assert!((d2.width - 130.0).abs() < 0.01, "content-box: 100 + 20 pad + 10 border = 130, got {}", d2.width);
}

#[test]
fn misc_props_parse() {
    let doc = donnatella_html::parse(
        "<body><ul><li style=\"list-style-type: decimal\">a</li></ul><div style=\"border-radius: 8px; overflow: hidden; opacity: 0.5; text-decoration: underline line-through\">x</div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let li = find(&tree.root, &|b| b.props.display == donnatella_layout::Display::ListItem).unwrap();
    assert_eq!(li.props.list_style_type, donnatella_layout::ListStyleType::Decimal);
    let d = find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::Block && b.element.is_some() && b.props.overflow == [donnatella_layout::Overflow::Hidden; 2]).unwrap();
    assert_eq!(d.props.border_radius[0], donnatella_css::Length::Px(8.0));
    assert!((d.props.opacity - 0.5).abs() < 0.001);
    assert!(d.props.text_decoration.underline && d.props.text_decoration.line_through && !d.props.text_decoration.overline);
}

#[test]
fn nested_scrollports_clamp_offsets_and_move_visible_hit_targets() {
    let doc = donnatella_html::parse(
        "<div id=outer><div style='height:200px'></div><div id=inner>
         <div style='height:300px'></div><div id=target></div>
         </div></div>",
    );
    let mut tree = donnatella_layout::build_and_layout(
        &doc,
        "body {margin:0} #outer {width:120px;height:100px;overflow:auto}
         #inner {width:100px;height:60px;overflow:auto} #target {width:150px;height:20px}",
        400.0,
        &donnatella_layout::MockMetrics,
    );
    let outer = doc.get_element_by_id("outer").unwrap();
    let inner = doc.get_element_by_id("inner").unwrap();
    let target = doc.get_element_by_id("target").unwrap();
    let ports = donnatella_layout::apply_scroll_offsets(
        &mut tree,
        &std::collections::HashMap::from([(outer, [1000.0; 2]), (inner, [0.0, 1000.0])]),
    );
    assert_eq!(ports[&outer].offset, [0.0, 160.0]);
    assert_eq!(ports[&inner].offset, [0.0, 260.0]);
    let hit = |x, y| donnatella_layout::hit_test_visible_overflow(&tree.root, x, y);
    assert_eq!(hit(10.0, 90.0), Some(target));
    assert_ne!(hit(110.0, 90.0), Some(target));
    assert_ne!(hit(10.0, 105.0), Some(target));
}

#[test]
fn html_lists_use_logical_indents_and_nested_ua_defaults() {
    use donnatella_layout::ListStyleType;

    let doc = donnatella_html::parse("<!doctype html><ul dir=rtl id=outer><li id=disc>First
        <menu id=middle><li id=circle>Second<dir><li id=square>Third</li></dir></li></menu>
        <dl id=nested-definition><dt>Term</dt><dd>Description</dd></dl></li></ul>
        <dl id=definition><dt>Another term</dt><dd>Description</dd></dl>");
    let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
    let props = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        &find(&tree.root, &|b| b.element == Some(element)).unwrap().props
    };
    assert_eq!(props("outer").padding[1], Length::Px(40.0));
    assert_eq!(props("outer").padding[3], Length::Px(0.0));
    for id in ["middle", "nested-definition"] {
        assert_eq!(props(id).margin[0], Length::Px(0.0));
        assert_eq!(props(id).margin[2], Length::Px(0.0));
    }
    assert_eq!(props("definition").margin[0], Length::Em(1.0));
    assert_eq!(props("disc").list_style_type, ListStyleType::Disc);
    assert_eq!(props("circle").list_style_type, ListStyleType::Circle);
    assert_eq!(props("square").list_style_type, ListStyleType::Square);
}

#[test]
fn block_align_content_moves_the_first_line_and_its_outside_marker() {
    let doc = donnatella_html::parse("<!doctype html><ul><li id=item><div id=aligned>Text</div></li></ul>");
    let css = "body, ul { margin:0 } #aligned { height:100px; line-height:20px; align-content:center }";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let item = find(&tree.root, &|b| b.element == doc.get_element_by_id("item")).unwrap();
    let aligned = find(&tree.root, &|b| b.element == doc.get_element_by_id("aligned")).unwrap();
    let text = find(aligned, &|b| b.kind == BoxKind::TextRun && b.text == "Text").unwrap();
    assert_eq!(aligned.height, 100.0);
    let line = find(aligned, &|b| b.kind == BoxKind::Line).unwrap();
    assert_eq!(line.y - aligned.y, 40.0);
    assert_eq!(item.outside_marker.as_ref().unwrap().y, text.y);
}

#[test]
fn block_align_content_respects_overflow_safety_and_contains_floats() {
    let doc = donnatella_html::parse("<!doctype html><div id=block><div id=float></div></div>");
    for (alignment, overflow, expected) in [
        ("center", "visible", 0.0),
        ("center", "hidden", -10.0),
        ("safe end", "hidden", 0.0),
        ("unsafe end", "visible", -20.0),
        ("space-evenly", "hidden", 0.0),
    ] {
        let css = format!("body {{ margin:0 }} #block {{ height:20px; align-content:{alignment}; overflow:{overflow} }}
            #float {{ float:left; width:10px; height:40px }}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let block = find(&tree.root, &|b| b.element == doc.get_element_by_id("block")).unwrap();
        let float = find(block, &|b| b.element == doc.get_element_by_id("float")).unwrap();
        assert_eq!(float.y - block.y, expected, "{alignment}, overflow {overflow}");
    }
}

#[test]
fn inside_list_marker_participates_in_inline_layout() {
    let tree = layout(
        "<ol><li><span>one</span></li><li class=custom>two</li><li class=outside>three</li><li>four</li></ol>",
        r#"li { list-style: decimal inside }
           .custom { list-style-type: "  *  " }
           .custom::before { content: "prefix" }
           .outside { list-style-position: outside }"#,
        400.0,
    );
    let mut markers = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Marker, &mut markers);
    let text = |value| {
        find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap()
    };
    assert_eq!(markers.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["1. ", "  *  ", "4. "]);
    assert_eq!(markers[0].x + markers[0].width, text("one").x);
    assert_eq!(markers[1].x + markers[1].width, text("prefix").x);
    assert_eq!(text("prefix").x + text("prefix").width, text("two").x);
    assert_eq!(markers[1].y, text("two").y);
    assert_eq!(markers[0].x, text("three").x, "outside marker reserves no inline space");
}

#[test]
fn inline_list_item_keeps_an_outside_marker_inline() {
    let tree = layout(
        "<div>before<span>item</span>after</div>",
        r#"span { display: inline list-item; list-style-type: "marker"; list-style-position: outside }"#,
        400.0,
    );
    let run = |value| find(&tree.root, &|b| b.text == value).unwrap();
    let before = run("before");
    let marker = run("marker");
    let item = run("item");
    let after = run("after");
    assert_eq!(marker.kind, BoxKind::Marker);
    assert_eq!(before.y, after.y);
    assert_eq!(before.x + before.width, marker.x);
    assert_eq!(marker.x + marker.width, item.x);
    assert_eq!(item.x + item.width, after.x);
}

#[test]
fn marker_pseudo_element_styles_only_the_marker() {
    let tree = layout(
        "<ul><li class=inside>inside</li><li class=outside>outside</li><li class=none>none</li></ul>",
        r#"li { font-size: 20px; color: blue; list-style-type: none }
           .inside { list-style-position: inside }
           li::marker { content: "[" "X" "]"; color: red; font-size: 150%; font-weight: bold; display: none }
           .outside::marker { content: "+" }
           .none::marker { content: none }"#,
        400.0,
    );
    let text = |value| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap();
    let inside_marker = find(&tree.root, &|b| b.kind == BoxKind::Marker).unwrap();
    let outside_item = find(&tree.root, &|b| b.outside_marker.is_some()).unwrap();
    let outside_marker = outside_item.outside_marker.as_ref().unwrap();
    let red = donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize("red")).unwrap();
    let blue = donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize("blue")).unwrap();
    assert_eq!(inside_marker.text, "[X]");
    assert_eq!(inside_marker.props.font.size_px, 30.0);
    assert_eq!(inside_marker.props.font.weight, 700);
    assert_eq!(inside_marker.props.color, red);
    assert_eq!(inside_marker.x + inside_marker.width, text("inside").x);
    assert_eq!(text("inside").props.font.size_px, 20.0);
    assert_eq!(text("inside").props.color, blue);
    assert_eq!(outside_marker.text, "+");
    assert_eq!(outside_marker.props.color, red);
    assert!(outside_marker.x + outside_marker.width < outside_item.x);
    let mut outside_items = Vec::new();
    find_all(&tree.root, &|b| b.outside_marker.is_some(), &mut outside_items);
    assert_eq!(outside_items.len(), 1);
}

#[test]
fn hit_test_finds_deepest_element() {
    let doc = donnatella_html::parse(
        "<body><p>plain</p><p><a href=\"/x\">linktext</a></p><div style=\"visibility: hidden\">gone</div></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    // find the <a> box position via its text run
    let mut runs = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TextRun && b.text == "linktext", &mut runs);
    let r = runs[0];
    let hit = donnatella_layout::hit_test(&tree.root, r.x + 1.0, r.y + 1.0).expect("hit");
    // the hit element is <a> or <b>; walk up via the DOM to confirm an <a> ancestor
    let mut n = hit;
    let mut saw_a = false;
    loop {
        if let donnatella_dom::NodeKind::Element { name, .. } = doc.kind(n) {
            if name == "a" {
                saw_a = true;
                break;
            }
        }
        match doc.parent(n) {
            Some(p) if p != 0 || n != 0 => n = p,
            _ => break,
        }
    }
    assert!(saw_a, "hit inside <a>");
    // outside the root box: no hit
    assert!(donnatella_layout::hit_test(&tree.root, -5.0, -5.0).is_none());
    // hidden div is not hit: find its text position
    let mut gone = Vec::new();
    collect(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TextRun && b.text == "gone", &mut gone);
    if let Some(g) = gone.first() {
        assert!(donnatella_layout::hit_test(&tree.root, g.x + 1.0, g.y + 1.0).map(|n| n != g.element.unwrap_or(0)).unwrap_or(true));
    }
}

#[test]
fn hit_test_reaches_control_inside_zero_width_line() {
    // regression: Line boxes are laid out with width 0, so hit_test must not
    // reject on a zero-width container's bounds (otherwise clicks never reach
    // text/controls inside lines, e.g. a form control in a table cell)
    let doc = donnatella_html::parse(
        "<body><form><table><tr><td><div><input name=\"q\" value=\"hi\"></div></td></tr></table></form></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let mut ctrls = Vec::new();
    collect(&tree.root, &|b| b.control_label.is_some(), &mut ctrls);
    assert!(!ctrls.is_empty(), "expected a control box");
    let c = ctrls[0];
    assert!(c.width > 0.0 && c.height > 0.0);
    let hit = donnatella_layout::hit_test(&tree.root, c.x + c.width / 2.0, c.y + c.height / 2.0)
        .expect("click on the control must hit");
    let input = doc.get_elements_by_tag_name("input")[0];
    assert_eq!(Some(input), Some(hit), "hit should be the <input> element");
}

#[test]
fn abs_bottom_with_indefinite_cb_height_is_finite() {
    // regression: position:absolute with `bottom:` and no positioned ancestor
    // used to compute y = cbh(inf) - ... = inf, making content_height inf and
    // the cairo surface creation fail ("Invalid Size") — yahoo.com hit this
    let doc = donnatella_html::parse(
        "<body><div style=\"position:absolute; bottom:12px; left:8px; width:40px; height:40px\">x</div><p>hi</p></body>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    fn all_finite(b: &BoxNode) -> bool {
        b.x.is_finite()
            && b.y.is_finite()
            && b.width.is_finite()
            && b.height.is_finite()
            && b.children.iter().all(all_finite)
    }
    assert!(all_finite(&tree.root), "all box geometry must be finite");
    let ch = donnatella_layout::BoxTree { root: tree.root.clone() };
    let _ = ch;
    // content height must be finite too (recompute like the renderer does)
    fn max_bottom(b: &BoxNode, acc: &mut f64) {
        *acc = acc.max(b.y + b.height);
        for c in &b.children {
            max_bottom(c, acc);
        }
    }
    let mut acc = tree.root.height;
    max_bottom(&tree.root, &mut acc);
    assert!(acc.is_finite(), "content height must be finite, got {}", acc);
}

// ---------------------------------------------------------------- phase 8: flexbox

use donnatella_layout::Display;

fn flex_container(tree: &donnatella_layout::BoxTree) -> &BoxNode {
    find(&tree.root, &|b| {
        b.props.display == Display::Flex || b.props.display == Display::InlineFlex
    })
    .expect("a flex container")
}

#[test]
fn flex_row_basic_positions() {
    let tree = layout(
        "<body><div class=f><div style=\"width:100px\">a</div><div style=\"width:100px\">b</div></div></body>",
        "div.f { display: flex }",
        400.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.children.len(), 2);
    // body x=8 width=384; items at content_x=8, sequential 100px each
    assert!((f.children[0].x - 8.0).abs() < 0.01, "item0 x={}", f.children[0].x);
    assert!((f.children[1].x - 108.0).abs() < 0.01, "item1 x={}", f.children[1].x);
    assert!((f.children[0].width - 100.0).abs() < 0.01);
    assert!((f.children[1].width - 100.0).abs() < 0.01);
    // single line, both stretched to the line cross (one 19.2px text line)
    assert!((f.children[0].y - 8.0).abs() < 0.01);
    assert!((f.children[0].height - 19.2).abs() < 0.01, "h={}", f.children[0].height);
    assert!((f.height - 19.2).abs() < 0.01, "container h={}", f.height);
}

#[test]
fn flex_grow_distributes_free_space() {
    let tree = layout(
        "<body><div class=f><div style=\"width:100px\">a</div><div class=gr>b</div></div></body>",
        "div.f { display: flex } div.gr { flex: 1 }",
        400.0,
    );
    let f = flex_container(&tree);
    // free = 384 - 100 - 8 (max-content of "b" = 1 char * 8px) = 276
    assert!((f.children[1].width - 284.0).abs() < 0.01, "w={}", f.children[1].width);
    assert!((f.children[0].width - 100.0).abs() < 0.01);
}

#[test]
fn flex_shrink_overflow() {
    let tree = layout(
        "<body><div class=f><div style=\"width:300px\">a</div><div style=\"width:300px\">b</div></div></body>",
        "div.f { display: flex }",
        400.0,
    );
    let f = flex_container(&tree);
    // overflow 600-384=216, shrink weighted by base: each loses 108
    assert!((f.children[0].width - 192.0).abs() < 0.01, "w0={}", f.children[0].width);
    assert!((f.children[1].width - 192.0).abs() < 0.01, "w1={}", f.children[1].width);
}

#[test]
fn flex_justify_content() {
    for (jc, x0, x1) in [
        ("center", 100.0, 200.0),
        ("flex-end", 192.0, 292.0),
        ("space-between", 8.0, 292.0), // 3 items below; recompute with 2
    ] {
        let tree = layout(
            "<body><div class=f><div style=\"width:100px\">a</div><div style=\"width:100px\">b</div></div></body>",
            &format!("div.f {{ display: flex; justify-content: {} }}", jc),
            400.0,
        );
        let f = flex_container(&tree);
        if jc == "space-between" {
            // 2 items: first at start, second at the end (gap = free = 184)
            assert!((f.children[0].x - 8.0).abs() < 0.01);
            assert!((f.children[1].x - 292.0).abs() < 0.01, "x1={}", f.children[1].x);
        } else {
            assert!((f.children[0].x - x0).abs() < 0.01, "{} x0={}", jc, f.children[0].x);
            assert!((f.children[1].x - x1).abs() < 0.01, "{} x1={}", jc, f.children[1].x);
        }
    }
}

#[test]
fn flex_wrap_multiple_lines() {
    let tree = layout(
        "<body><div class=f style=\"width:200px\"><div style=\"width:100px\">a</div><div style=\"width:100px\">b</div><div style=\"width:100px\">c</div></div></body>",
        "div.f { display: flex; flex-wrap: wrap }",
        400.0,
    );
    let f = flex_container(&tree);
    // line 1: a,b at y=8; line 2: c at y = 8 + 19.2
    assert!((f.children[0].y - 8.0).abs() < 0.01);
    assert!((f.children[1].y - 8.0).abs() < 0.01);
    assert!((f.children[2].y - 27.2).abs() < 0.01, "c y={}", f.children[2].y);
    assert!((f.children[2].x - 8.0).abs() < 0.01);
    assert!((f.height - 38.4).abs() < 0.01, "h={}", f.height);
}

#[test]
fn flex_column_direction() {
    let tree = layout(
        "<body><div class=f><div>a</div><div>b</div></div></body>",
        "div.f { display: flex; flex-direction: column }",
        400.0,
    );
    let f = flex_container(&tree);
    assert!((f.children[0].y - 8.0).abs() < 0.01, "y0={}", f.children[0].y);
    assert!((f.children[1].y - 27.2).abs() < 0.01, "y1={}", f.children[1].y);
    // align-items: stretch (default) → full container width
    assert!((f.children[0].width - 384.0).abs() < 0.01, "w={}", f.children[0].width);
    assert!((f.children[0].height - 19.2).abs() < 0.01);
}

#[test]
fn flex_row_reverse() {
    let tree = layout(
        "<body><div class=f><div style=\"width:100px\">a</div><div style=\"width:100px\">b</div></div></body>",
        "div.f { display: flex; flex-direction: row-reverse }",
        400.0,
    );
    let f = flex_container(&tree);
    // DOM-first item goes to the right edge: x = 8 + 384 - 100 = 292
    assert!((f.children[0].x - 292.0).abs() < 0.01, "x0={}", f.children[0].x);
    assert!((f.children[1].x - 192.0).abs() < 0.01, "x1={}", f.children[1].x);
}

#[test]
fn flex_order_reorders_items() {
    let tree = layout(
        "<body><div class=f><div style=\"width:50px;order:2\">a</div><div style=\"width:50px;order:1\">b</div></div></body>",
        "div.f { display: flex }",
        400.0,
    );
    let f = flex_container(&tree);
    assert!((f.children[0].x - 8.0).abs() < 0.01, "first x={}", f.children[0].x);
    assert!((f.children[1].x - 58.0).abs() < 0.01);
    // the order:1 item ("b") is laid out first
    let mut runs = Vec::new();
    collect(&f.children[0], &|b| b.kind == BoxKind::TextRun, &mut runs);
    assert_eq!(runs[0].text, "b");
}

#[test]
fn flex_align_items_center() {
    let tree = layout(
        "<body><div class=f><div style=\"height:40px\">a</div><div style=\"height:20px\">b</div></div></body>",
        "div.f { display: flex; align-items: center }",
        400.0,
    );
    let f = flex_container(&tree);
    assert!((f.children[0].y - 8.0).abs() < 0.01);
    // line cross 40, item cross 20 → offset 10
    assert!((f.children[1].y - 18.0).abs() < 0.01, "y1={}", f.children[1].y);
    assert!((f.height - 40.0).abs() < 0.01, "h={}", f.height);
}

#[test]
fn flex_basis_and_shorthand() {
    let tree = layout(
        "<body><div class=f><div style=\"flex: 0 0 120px\">a</div><div style=\"flex-basis: 60px; flex-grow: 1\">b</div></div></body>",
        "div.f { display: flex }",
        400.0,
    );
    let f = flex_container(&tree);
    assert!((f.children[0].width - 120.0).abs() < 0.01, "w0={}", f.children[0].width);
    // b: base 60, free = 384 - 180 = 204 → 264
    assert!((f.children[1].width - 264.0).abs() < 0.01, "w1={}", f.children[1].width);
}

#[test]
fn flex_shorthand_numeric_basis_defaults_and_unitless_zero() {
    use donnatella_layout::FlexBasis;
    use donnatella_css::Length;

    let tree = layout(
        "<body><div class=f>\
         <div style=\"flex: 2\">a</div>\
         <div style=\"flex: 2 3\">b</div>\
         <div style=\"flex: 2 3 0\">c</div>\
         <div style=\"flex: 40px\">d</div>\
         <div style=\"flex: none\">e</div>\
         </div></body>",
        "div.f { display: flex }",
        800.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.children[0].props.flex_grow, 2.0);
    assert_eq!(f.children[0].props.flex_shrink, 1.0);
    assert_eq!(f.children[0].props.flex_basis, FlexBasis::Length(Length::Percent(0.0)));
    assert_eq!(f.children[1].props.flex_grow, 2.0);
    assert_eq!(f.children[1].props.flex_shrink, 3.0);
    assert_eq!(f.children[1].props.flex_basis, FlexBasis::Length(Length::Percent(0.0)));
    assert_eq!(f.children[2].props.flex_basis, FlexBasis::Length(Length::Px(0.0)));
    assert_eq!(f.children[3].props.flex_grow, 1.0);
    assert_eq!(f.children[3].props.flex_shrink, 1.0);
    assert_eq!(f.children[3].props.flex_basis, FlexBasis::Length(Length::Px(40.0)));
    assert_eq!(f.children[4].props.flex_grow, 0.0);
    assert_eq!(f.children[4].props.flex_shrink, 0.0);
    assert_eq!(f.children[4].props.flex_basis, FlexBasis::Auto);
}

#[test]
fn flex_inline_block_children_are_independent_items() {
    let tree = layout(
        "<body><div class=f><span style=\"display:inline-block;flex:1 1 0\">a</span><span style=\"display:inline-block;flex:1 1 0\">b</span></div></body>",
        "div.f { display: flex }",
        400.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.children.len(), 2, "each span must be a flex item");
    assert!((f.children[0].width - 192.0).abs() < 0.01, "w0={}", f.children[0].width);
    assert!((f.children[1].width - 192.0).abs() < 0.01, "w1={}", f.children[1].width);
    assert!((f.children[1].x - f.children[0].x - 192.0).abs() < 0.01);
}

#[test]
fn inherited_line_height_controls_flex_item_wrapping() {
    use donnatella_css::Length;
    use donnatella_layout::LineHeight;

    let tree = layout(
        "<body><div class=f><div>a</div><div>b</div><div>c</div><div>d</div></div></body>",
        ".f { display: flex; flex-direction: column; flex-wrap: wrap; width: 200px; \
         height: 76px; line-height: 18px; gap: 10px }",
        400.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.children.len(), 4);
    for item in &f.children {
        assert_eq!(item.props.line_height, LineHeight::Length(Length::Px(18.0)));
        assert!((item.height - 18.0).abs() < 0.01, "item height={}", item.height);
    }
    assert_eq!(f.children[0].x, f.children[1].x);
    assert_eq!(f.children[1].x, f.children[2].x);
    assert_ne!(f.children[2].x, f.children[3].x);
    assert!((f.children[2].y - f.children[0].y - 56.0).abs() < 0.01);
}

#[test]
fn flex_text_run_anonymous_item() {
    // bare text inside a flex container becomes an anonymous flex item
    let tree = layout(
        "<body><div class=f>hello<div style=\"width:100px\">b</div></div></body>",
        "div.f { display: flex }",
        400.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.children.len(), 2);
    // anonymous item wraps the text run: width = 5 chars * 8px = 40
    assert!((f.children[0].width - 40.0).abs() < 0.01, "w0={}", f.children[0].width);
    assert!((f.children[1].x - 48.0).abs() < 0.01, "x1={}", f.children[1].x);
}

#[test]
fn block_inside_inline_element_is_laid_out() {
    // <center> used to default to inline, dropping its block children in
    // inline flattening (google.com rendered almost empty because of this)
    let tree = layout(
        "<body><center><div>inside</div></center></body>",
        "",
        400.0,
    );
    let mut runs = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text.contains("inside"), &mut runs);
    assert!(!runs.is_empty(), "text inside <center><div> must be laid out");
    assert!(runs[0].y >= 8.0 && runs[0].x >= 8.0);
}

#[test]
fn hidden_inputs_and_hidden_attr_not_rendered() {
    let tree = layout(
        "<body><input type=\"hidden\" name=\"a\"><input type=\"text\" name=\"q\"><div hidden>secret</div></body>",
        "",
        400.0,
    );
    // no replaced box for the hidden input, no text run for [hidden]
    let mut repl = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::Replaced, &mut repl);
    assert_eq!(repl.len(), 1, "only the visible text input renders");
    let mut runs = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text.contains("secret"), &mut runs);
    assert!(runs.is_empty(), "[hidden] content must not be laid out");
}

#[test]
fn inline_block_shrink_to_fit() {
    // display:inline-block on a non-replaced element must size to content,
    // not render as a 300x150 replaced placeholder (google.com regression)
    let tree = layout(
        "<body><p>before <span style=\"display:inline-block\">hello</span> after</p></body>",
        "",
        400.0,
    );
    let mut ibs = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::InlineBlock, &mut ibs);
    assert_eq!(ibs.len(), 1);
    // "hello" = 5 chars * 8px = 40 wide, one 19.2px line tall
    assert!((ibs[0].width - 40.0).abs() < 0.01, "w={}", ibs[0].width);
    assert!((ibs[0].height - 19.2).abs() < 0.01, "h={}", ibs[0].height);
    // inline flow: text after it continues on the same line
    let mut runs = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text.contains("after"), &mut runs);
    assert!(!runs.is_empty());
    assert!((runs[0].y - ibs[0].y).abs() < 0.01, "same line expected");
}

#[test]
fn inline_block_can_overflow_a_narrow_line_by_its_specified_width() {
    let doc = donnatella_html::parse(
        "<div style='width:50px'><span style='display:inline-block;width:100px'>x</span></div>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &donnatella_layout::MockMetrics);
    let inline = find(&tree.root, &|b| b.kind == BoxKind::InlineBlock).unwrap();
    assert_eq!(inline.width, 100.0);
}

#[test]
fn inline_block_with_specified_width() {
    let tree = layout(
        "<body><div style=\"display:inline-block;width:120px;height:40px\">x</div></body>",
        "",
        400.0,
    );
    let mut ibs = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::InlineBlock, &mut ibs);
    assert_eq!(ibs.len(), 1);
    assert!((ibs[0].width - 120.0).abs() < 0.01, "w={}", ibs[0].width);
    assert!((ibs[0].height - 40.0).abs() < 0.01, "h={}", ibs[0].height);
}

#[test]
fn form_control_label_captured() {
    let doc = donnatella_html::parse(
        "<body><input type=\"submit\" value=\"Google Search\"><input type=\"text\" name=\"q\"></body>",
    );
    let styles = donnatella_layout::style_document(&doc, "");
    let tree = donnatella_layout::box_tree::build_box_tree(&doc, &styles);
    let mut repl = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::Replaced, &mut repl);
    assert_eq!(repl.len(), 2);
    assert_eq!(repl[0].control_label.as_deref(), Some("Google Search"));
    assert_eq!(repl[1].control_label.as_deref(), Some(""));
}

// ---------------------------------------------------------------- phase 9: CSS grid

#[test]
fn grid_track_list_parsing() {
    use donnatella_layout::{parse_track_list, GridTrack};
    use donnatella_css::Length;
    let t = parse_track_list("100px 1fr 2fr");
    assert_eq!(t, vec![GridTrack::Length(Length::Px(100.0)), GridTrack::Fr(1.0), GridTrack::Fr(2.0)]);
    let t = parse_track_list("repeat(2, 50px 1fr) auto");
    assert_eq!(
        t,
        vec![
            GridTrack::Repeat(2, vec![GridTrack::Length(Length::Px(50.0)), GridTrack::Fr(1.0)]),
            GridTrack::Auto
        ]
    );
    let t = parse_track_list("minmax(100px, 1fr) [a] max-content 25%");
    assert_eq!(
        t,
        vec![
            GridTrack::MinMax(Box::new(GridTrack::Length(Length::Px(100.0))), Box::new(GridTrack::Fr(1.0))),
            GridTrack::MaxContent,
            GridTrack::Length(Length::Percent(25.0))
        ]
    );
    let t = parse_track_list("repeat(auto-fill, minmax(80px, 1fr))");
    assert!(matches!(&t[0], GridTrack::RepeatAuto(false, inner) if inner.len() == 1));
    let t = parse_track_list("repeat(2, [a] 50px [b]) [c] none");
    assert_eq!(
        t,
        vec![
            GridTrack::Repeat(2, vec![GridTrack::Length(Length::Px(50.0))]),
            GridTrack::Auto,
        ]
    );
}

#[test]
fn grid_var_shorthands_supply_unspecified_longhands() {
    use donnatella_layout::{box_tree::resolve_props, GridLine};

    let doc = donnatella_html::parse(
        "<body><div id=column></div><div id=row></div><div id=area></div></body>",
    );
    let styles = donnatella_css::compute_styles(&doc, r#"
        #column { --value: 1 / 4; grid-column: var(--value); grid-column-start: 2; }
        #row { --value: 1 / 4; grid-row: var(--value); grid-row-end: 3; }
        #area { --value: 1 / 2 / 3 / 4; grid-area: var(--value); grid-column-start: 3; }
    "#);
    let props = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        resolve_props(
            &styles[&element],
            &donnatella_css::FontSpec::default(),
            donnatella_css::Color::BLACK,
        )
    };

    let column = props("column");
    assert_eq!(column.grid_column_start, GridLine::Line(2));
    assert_eq!(column.grid_column_end, GridLine::Line(4));
    let row = props("row");
    assert_eq!(row.grid_row_start, GridLine::Line(1));
    assert_eq!(row.grid_row_end, GridLine::Line(3));
    let area = props("area");
    assert_eq!(area.grid_row_start, GridLine::Line(1));
    assert_eq!(area.grid_row_end, GridLine::Line(3));
    assert_eq!(area.grid_column_start, GridLine::Line(3));
    assert_eq!(area.grid_column_end, GridLine::Line(4));
}

#[test]
fn grid_basic_2x2_positions_and_fr() {
    let doc = donnatella_html::parse(
        "<body><div id=g><div id=a>A</div><div id=b>B</div><div id=c>C</div><div id=d>D</div></div></body>",
    );
    let css = "#g { display: grid; grid-template-columns: 100px 1fr; grid-template-rows: 40px 30px; gap: 10px; width: 500px; }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let g = find(&tree.root, &|b| b.element.is_some() && b.props.display == donnatella_layout::Display::Grid).unwrap();
    assert_eq!((g.width, g.height), (500.0, 80.0)); // 40 + 10 + 30
    let pos = |id: &str| {
        let el = doc.get_elements_by_tag_name("div").into_iter().find(|&e| doc.get_attribute(e, "id") == Some(id)).unwrap();
        let b = find(&tree.root, &|b| b.element == Some(el)).unwrap();
        (b.x, b.y, b.width, b.height)
    };
    // MockMetrics: char = size/2 = 8px at 16px font; body margin 8
    assert_eq!(pos("a"), (8.0, 8.0, 100.0, 40.0));
    assert_eq!(pos("b"), (118.0, 8.0, 390.0, 40.0));
    assert_eq!(pos("c"), (8.0, 58.0, 100.0, 30.0));
    assert_eq!(pos("d"), (118.0, 58.0, 390.0, 30.0));
}

#[test]
fn vertical_grid_places_items_on_logical_tracks_in_both_directions() {
    let items = "<i></i><i></i><i></i>";
    let cases = [
        ("vertical-lr", "ltr", [(16.0, 10.0), (16.0, 59.0), (59.0, 10.0)]),
        ("vertical-rl", "rtl", [(114.0, 140.0), (111.0, 86.0), (65.0, 130.0)]),
        ("sideways-lr", "ltr", [(16.0, 140.0), (16.0, 86.0), (59.0, 130.0)]),
        ("sideways-rl", "ltr", [(114.0, 10.0), (111.0, 59.0), (65.0, 10.0)]),
    ];
    for (mode, direction, expected) in cases {
        let doc = donnatella_html::parse(&format!("<!doctype html><div id=grid>{items}</div>"));
        let css = format!(
            "#grid {{ display:grid; writing-mode:{mode}; direction:{direction}; width:120px; height:160px;
                      border:4px solid; padding:6px 8px 10px 12px; gap:7px 9px;
                      align-content:start; justify-content:start; align-items:start; justify-items:start;
                      grid-template-columns:40px 50px; grid-template-rows:36px 44px }}
             i {{ display:block; width:22px; height:30px }}
             i + i {{ width:25px; height:35px }}
             i + i + i {{ width:28px; height:40px }}",
        );
        let tree = build_and_layout(&doc, &css, 480.0, &MockMetrics);
        let grid = find(&tree.root, &|b| b.element == doc.get_element_by_id("grid")).unwrap();
        assert_eq!((grid.width, grid.height), (148.0, 184.0));
        let positions: Vec<_> = grid.children.iter()
            .map(|item| (item.x - grid.x, item.y - grid.y)).collect();
        assert_eq!(positions, expected, "{mode} {direction}");
    }
}

#[test]
fn vertical_grid_justification_respects_line_edges_self_direction_and_overflow() {
    let cases = [
        ("vertical-rl", "ltr", "rtl", "self-start", 20, 30.0),
        ("vertical-rl", "rtl", "ltr", "self-start", 20, 80.0),
        ("vertical-rl", "rtl", "ltr", "left", 20, 80.0),
        ("sideways-lr", "ltr", "rtl", "right", 20, 80.0),
        ("vertical-rl", "ltr", "ltr", "safe center", 70, 5.0),
        ("vertical-rl", "ltr", "ltr", "unsafe center", 70, -7.5),
        ("vertical-rl", "rtl", "rtl", "safe end", 70, 55.0),
        ("vertical-rl", "rtl", "rtl", "unsafe end", 70, 80.0),
    ];
    for (mode, direction, item_direction, alignment, height, expected) in cases {
        let doc = donnatella_html::parse("<!doctype html><div id=grid><i id=item></i></div>");
        let css = format!(
            "#grid {{ display:grid; writing-mode:{mode}; direction:{direction};
                      width:90px; height:120px; border:2px solid; padding:3px 5px;
                      grid-template-columns:45px; grid-template-rows:70px; align-items:start }}
             #item {{ display:block; width:25px; height:{height}px;
                      direction:{item_direction}; justify-self:{alignment} }}",
        );
        let tree = build_and_layout(&doc, &css, 480.0, &MockMetrics);
        let element = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap()
        };
        assert_eq!(element("item").y - element("grid").y, expected, "{mode} {direction} {alignment}");
    }
}

#[test]
fn vertical_grid_fieldset_reserves_the_legend_and_keeps_grid_inline_minimum() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field>
         <legend id=legend></legend><i id=first></i><i id=second></i><i id=third></i></fieldset>",
    );
    let css = "
        fieldset { display:inline-grid; writing-mode:vertical-rl; width:140px; height:30px;
                   margin:0; border:4px solid; padding:6px 8px 10px 12px; gap:7px 9px;
                   grid-template-columns:40px 50px; grid-template-rows:36px 44px;
                   align-content:start; justify-content:start; align-items:start; justify-items:start }
        legend { width:16px; height:40px; margin:0; padding:0 }
        i { display:block; width:22px; height:30px }
        i + i { width:25px; height:35px }
        i + i + i { width:28px; height:40px }
    ";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let element = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap()
    };
    let fieldset = element("field");
    let offset = |id| {
        let child = element(id);
        (child.x - fieldset.x, child.y - fieldset.y)
    };
    assert_eq!((fieldset.width, fieldset.height), (168.0, 123.0));
    assert_eq!(offset("legend"), (152.0, 10.0));
    assert_eq!(offset("first"), (122.0, 10.0));
    assert_eq!(offset("second"), (119.0, 59.0));
    assert_eq!(offset("third"), (73.0, 10.0));
}

#[test]
fn grid_span_and_auto_placement() {
    let doc = donnatella_html::parse(
        "<body><div id=g><div id=a>A</div><div id=b>B</div><div id=c>C</div><div id=d>D</div><div id=e>E</div></div></body>",
    );
    let css = "#g { display: grid; grid-template-columns: 100px 1fr 2fr; gap: 10px; width: 600px; } #d { grid-column: 1 / 3; }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let pos = |id: &str| {
        let el = doc.get_elements_by_tag_name("div").into_iter().find(|&e| doc.get_attribute(e, "id") == Some(id)).unwrap();
        let b = find(&tree.root, &|b| b.element == Some(el)).unwrap();
        (b.x, b.y)
    };
    assert_eq!(pos("a"), (8.0, 8.0));
    assert_eq!(pos("b"), (118.0, 8.0));
    assert_eq!(pos("c"), (288.0, 8.0)); // 8 + 100+10+160+10 = 288
    // d spans cols 1-2 on row 2; e lands at col 3 row 2
    assert_eq!(pos("d"), (8.0, pos("d").1));
    assert!(pos("d").1 > 8.0, "d must be on the second row");
    assert_eq!(pos("e").1, pos("d").1, "e shares d's row");
    assert_eq!(pos("e").0, pos("c").0, "e is in the third column (same x as c)");
}

#[test]
fn grid_negative_line_and_span_shorthand() {
    use donnatella_layout::resolve_grid_line;
    // explicit grid with 3 tracks has 4 lines; -1 = last line
    assert_eq!(resolve_grid_line(donnatella_layout::GridLine::Line(-1), 3), Some(4));
    assert_eq!(resolve_grid_line(donnatella_layout::GridLine::Line(2), 3), Some(2));
}

#[test]
fn grid_justify_items_center() {
    let doc = donnatella_html::parse("<body><div id=g><div id=a style=\"width:50px\">A</div></div></body>");
    let css = "#g { display: grid; grid-template-columns: 200px; width: 200px; justify-items: center; }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let el = doc.get_elements_by_tag_name("div").into_iter().find(|&e| doc.get_attribute(e, "id") == Some("a")).unwrap();
    let b = find(&tree.root, &|b| b.element == Some(el)).unwrap();
    assert_eq!(b.width, 50.0);
    assert_eq!(b.x, 8.0 + (200.0 - 50.0) / 2.0, "centered in its 200px track");
}

#[test]
fn grid_anonymous_text_item() {
    let doc = donnatella_html::parse("<body><div id=g>hello<div id=a>A</div></div></body>");
    let css = "#g { display: grid; grid-template-columns: 100px 100px; width: 300px; }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let g = find(&tree.root, &|b| b.element.is_some() && b.props.display == donnatella_layout::Display::Grid).unwrap();
    assert_eq!(g.children.len(), 2, "text run + div = two grid items");
    assert_eq!(g.children[0].kind, BoxKind::AnonymousBlock);
    assert_eq!(g.children[0].x, 8.0);
    assert_eq!(g.children[1].x, 108.0);
}

#[test]
fn generated_grid_item_shares_an_implicit_named_area_with_a_textarea() {
    let doc = donnatella_html::parse(
        "<!doctype html><div id=row><div id=grid><textarea id=field rows=1></textarea></div></div>",
    );
    let css = r#"
        body { margin: 0 }
        #row { display: flex; width: 700px }
        #grid { display: grid; padding-top: 14px; font: 16px/22px sans-serif }
        #grid::after {
            content: " ";
            white-space: pre-wrap;
            visibility: hidden;
            grid-area: content;
        }
        #field {
            grid-area: content;
            min-width: 200px;
            height: 22px;
            padding: 0;
            border: 0;
        }
    "#;
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let element_box = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind != BoxKind::TextRun).unwrap()
    };
    let row = element_box("row");
    let field = element_box("field");
    assert_eq!(field.y - row.y, 14.0);
    assert_eq!(row.height, 36.0);

    let grid = element_box("grid");
    let generated = grid.children.iter().find(|child| child.generated_pseudo().is_some()).unwrap();
    assert_eq!(generated.y, field.y);
}

#[test]
fn grid_named_areas_place_and_size_items() {
    let doc = donnatella_html::parse(
        "<body><div id=g><div id=head>H</div><div id=nav>N</div><div id=main>M</div><div id=foot>F</div></div></body>",
    );
    let css = r#"
        #g { display: grid; width: 300px; grid-template-columns: 100px 200px;
             grid-template-rows: 20px 30px 40px;
             grid-template-areas: "head head" "nav main" "foot foot"; }
        #head { grid-area: head; } #nav { grid-area: nav; }
        #main { grid-area: main; } #foot { grid-area: foot; }
    "#;
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let pos = |id: &str| {
        let el = doc.get_elements_by_tag_name("div").into_iter().find(|&e| doc.get_attribute(e, "id") == Some(id)).unwrap();
        let b = find(&tree.root, &|b| b.element == Some(el)).unwrap();
        (b.x, b.y, b.width, b.height)
    };
    assert_eq!(pos("head"), (8.0, 8.0, 300.0, 20.0));
    assert_eq!(pos("nav"), (8.0, 28.0, 100.0, 30.0));
    assert_eq!(pos("main"), (108.0, 28.0, 200.0, 30.0));
    assert_eq!(pos("foot"), (8.0, 58.0, 300.0, 40.0));
}

#[test]
fn grid_template_areas_rejects_non_rectangular_names() {
    let tree = layout(
        "<body><div id=g><div>A</div></div></body>",
        "#g { display: grid; grid-template-areas: \"a b\" \"b a\"; }",
        400.0,
    );
    let g = find(&tree.root, &|b| b.props.display == donnatella_layout::Display::Grid).unwrap();
    assert!(g.props.grid_template_areas.is_empty());
}

#[test]
fn inline_flex_uses_an_atomic_inline_box() {
    let tree = layout(
        "<body><span id=before>A</span><div id=f><div style=\"width:40px\">a</div><div style=\"width:60px\">b</div></div><span id=after>B</span></body>",
        "#f { display: inline-flex }",
        800.0,
    );
    let f = find(&tree.root, &|b| b.props.display == donnatella_layout::Display::InlineFlex).unwrap();
    assert_eq!(f.kind, BoxKind::InlineBlock);
    assert!((f.width - 100.0).abs() < 0.01, "inline-flex width={}", f.width);
}

#[test]
fn html_ordinals_reach_marker_boxes_before_paint_sorting() {
    use donnatella_layout::{build_and_layout, MockMetrics};

    let doc = donnatella_html::parse(
        "<ol reversed><li style='position:relative;z-index:2'>seven<li value=6>six<li>five</ol>",
    );
    let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
    let mut items = Vec::new();
    collect(&tree.root, &|b| b.props.is_list_item, &mut items);
    let markers: Vec<_> = items
        .iter()
        .map(|item| item.outside_marker.as_ref().unwrap().text.trim_end())
        .collect();
    assert_eq!(markers, ["7.", "6.", "5."]);
}

#[test]

fn inline_whitespace_collapses_across_generated_and_dom_runs() {
    let tree = layout(
        "<p> <span>A</span><em> \n </em><span class=count></span> \t <span>B</span> </p>",
        r#"p { counter-reset: item 1 } .count::before { content: counter(item) " " }"#,
        400.0,
    );
    let line = find(&tree.root, &|b| b.kind == BoxKind::Line).unwrap();
    let text: String = line.children.iter().map(|child| child.text.as_str()).collect();
    assert_eq!(text, "A 1 B");
}

#[test]
fn collapsible_space_does_not_create_lines_or_survive_line_edges() {
    let tree = layout(
        "<body>\n<div><span>A</span> <span>B</span><br> \n <span>C</span></div>\n <div>D</div> \n</body>",
        "div { width: 20px }",
        400.0,
    );
    assert_eq!(body(&tree).children.len(), 2);
    let mut lines = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
    let text: Vec<String> = lines.iter().map(|line| {
        line.children.iter().map(|child| child.text.as_str()).collect()
    }).collect();
    assert_eq!(text, ["A", "B", "C", "D"]);
}

#[test]
fn preformatted_text_preserves_spaces_and_blank_lines() {
    let tree = layout("<pre>A  B\n\n  C</pre><p>A&nbsp;B</p>", "", 400.0);
    let mut lines = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
    let text: Vec<String> = lines.iter().map(|line| {
        line.children.iter().map(|child| child.text.as_str()).collect()
    }).collect();
    assert_eq!(text, ["A  B", "", "  C", "A\u{00A0}B"]);
    assert!(lines[1].height > 0.0);
}

#[test]
fn generated_inline_content_shares_the_originating_blocks_line() {
    let tree = layout(
        "<ol><li>item</li></ol>",
        r#"li::before { content: "before " } li::after { content: " after" }"#,
        400.0,
    );
    let mut lines = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
    assert_eq!(lines.len(), 1);
    let text: String = lines[0].children.iter().map(|child| child.text.as_str()).collect();
    assert_eq!(text, "before item after");
}

#[test]
fn inline_block_preferred_width_counts_collapsed_spaces_between_runs() {
    let tree = layout(
        r#"<p><span style="display:inline-block"> <b>A</b> <b> B </b> </span></p>"#,
        "",
        400.0,
    );
    let inline_block = find(&tree.root, &|b| b.kind == BoxKind::InlineBlock).unwrap();
    assert_eq!(inline_block.width, 24.0);
    let mut lines = Vec::new();
    find_all(inline_block, &|b| b.kind == BoxKind::Line, &mut lines);
    assert_eq!(lines.len(), 1);
    let text: String = lines[0].children.iter().map(|child| child.text.as_str()).collect();
    assert_eq!(text, "A B");
}

#[test]
fn grid_repeat_template_auto_places_across_columns() {
    // repeat() must count as N explicit tracks for auto-placement;
    // otherwise every item wraps to its own row
    let doc = donnatella_html::parse(
        "<body><div id=g><div id=a>A</div><div id=b>B</div><div id=c>C</div><div id=d>D</div></div></body>",
    );
    let css = "#g { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); width: 400px; } #g > div { height: 50px; }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let pos = |id: &str| {
        let el = doc.get_elements_by_tag_name("div").into_iter().find(|&e| doc.get_attribute(e, "id") == Some(id)).unwrap();
        let b = find(&tree.root, &|b| b.element == Some(el)).unwrap();
        (b.x, b.y, b.width)
    };
    // two 200px columns: a=(8,8) b=(208,8) c=(8,58) d=(208,58)
    assert_eq!(pos("a"), (8.0, 8.0, 200.0));
    assert_eq!(pos("b"), (208.0, 8.0, 200.0));
    assert_eq!(pos("c"), (8.0, 58.0, 200.0));
    assert_eq!(pos("d"), (208.0, 58.0, 200.0));
    let g = find(&tree.root, &|b| b.element.is_some() && b.props.display == donnatella_layout::Display::Grid).unwrap();
    assert_eq!(g.height, 100.0); // 2 rows of 50px, not 4
}

#[test]
fn grid_minmax_fr_max_participates_in_leftover() {
    // minmax(0, 1fr) must receive a share of the leftover space, not 0
    let doc = donnatella_html::parse(
        "<body><div id=g><div id=a>A</div><div id=b>B</div></div></body>",
    );
    let css = "#g { display: grid; grid-template-columns: 100px minmax(0, 1fr); width: 500px; } #g > div { height: 20px; }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &donnatella_layout::MockMetrics);
    let w = |id: &str| {
        let el = doc.get_elements_by_tag_name("div").into_iter().find(|&e| doc.get_attribute(e, "id") == Some(id)).unwrap();
        find(&tree.root, &|b| b.element == Some(el)).unwrap().width
    };
    assert_eq!(w("a"), 100.0);
    assert_eq!(w("b"), 400.0);
}

#[test]
fn details_hide_closed_content_and_supply_a_fallback_summary() {
    let doc = donnatella_html::parse(
        "<details id=closed><p id=secret>Hidden</p><summary id=summary>Summary</summary>
         <summary id=extra>Second summary</summary></details>
         <details open><p id=shown>Shown</p><summary id=other>Second</summary></details>
         <details><p>Hidden default content</p></details>",
    );
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &MockMetrics);
    let node = |id| {
        let dom = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(dom))
    };
    assert!(node("secret").is_none());
    assert!(node("extra").is_none());
    assert!(node("summary").is_some());
    assert!(node("other").unwrap().y < node("shown").unwrap().y);
    for label in ["▸", "▾", "Details"] {
        assert!(find(&tree.root, &|b| b.text.contains(label)).is_some(), "{label}");
    }
    assert!(find(&tree.root, &|b| b.text.contains("Hidden default")).is_none());
}

#[test]
fn canvas_uses_bitmap_size_and_retains_fallback_without_scripting() {
    let html = "<canvas id=draw width=18 height=12><span id=fallback>Fallback</span></canvas>
                <canvas id=empty width=0 height=10></canvas>";
    let mut doc = donnatella_html::parse(html);
    let canvas = doc.get_element_by_id("draw").unwrap();
    let empty = doc.get_element_by_id("empty").unwrap();
    let fallback = doc.get_element_by_id("fallback").unwrap();
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &MockMetrics);
    let node = find(&tree.root, &|b| b.element == Some(canvas) && b.kind == BoxKind::Replaced).unwrap();
    assert_eq!((node.width, node.height), (18.0, 12.0));
    let node = find(&tree.root, &|b| b.element == Some(empty) && b.kind == BoxKind::Replaced).unwrap();
    assert_eq!((node.width, node.height), (0.0, 10.0));
    assert!(find(&tree.root, &|b| b.element == Some(fallback)).is_none());

    doc.scripting_enabled = false;
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &MockMetrics);
    assert!(find(&tree.root, &|b| b.text == "Fallback").is_some());
}

#[test]
fn object_preserves_fallback_children_and_embed_dimensions() {
    let doc = donnatella_html::parse("<object id='o' type='application/pdf' width='180' height='80'><a href='fallback'>Fallback link</a></object><embed id='e' type='video/webm' width='160' height='90' src='movie.webm'>");
    let tree = build_and_layout(&doc, "", 500.0, &MockMetrics);
    let object = doc.get_element_by_id("o").unwrap();
    let embed = doc.get_element_by_id("e").unwrap();
    let object_box = find(&tree.root, &|b| b.element == Some(object) && b.kind == BoxKind::InlineBlock).unwrap();
    assert_eq!((object_box.width, object_box.height), (180.0, 80.0));
    assert!(find(object_box, &|b| b.text.contains("Fallback")).is_some());
    let embed_box = find(&tree.root, &|b| b.element == Some(embed) && b.kind == BoxKind::Replaced).unwrap();
    assert_eq!((embed_box.width, embed_box.height), (160.0, 90.0));
}

#[test]
fn hidden_embeds_default_to_zero_dimensions() {
    let doc = donnatella_html::parse(
        "<embed id='zero' src='first.png' hidden><embed id='shown' src='second.png' hidden>",
    );
    let css = "embed { display: block } #shown { width: 30px; height: 10px }";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    for (id, expected) in [("zero", (0.0, 0.0)), ("shown", (30.0, 10.0))] {
        let element = doc.get_element_by_id(id).unwrap();
        let embed = find(&tree.root, &|b| b.element == Some(element) && b.kind == BoxKind::Replaced).unwrap();
        assert_eq!((embed.width, embed.height), expected);
    }
}

#[test]
fn media_and_picture_resource_metadata_stays_out_of_fallback_boxes() {
    let doc = donnatella_html::parse(
        "<picture><source id=picture-source><img id=image width=30 height=20></picture>
         <video id=video controls width=40 height=30><source id=video-source><track id=track></video>",
    );
    let tree = build_and_layout(&doc, "source, track { display: block }", 400.0, &MockMetrics);
    for id in ["picture-source", "video-source", "track"] {
        let node = doc.get_element_by_id(id).unwrap();
        assert!(find(&tree.root, &|b| b.element == Some(node)).is_none(), "{id}");
    }
    for id in ["image", "video"] {
        let node = doc.get_element_by_id(id).unwrap();
        assert!(find(&tree.root, &|b| b.element == Some(node)).is_some(), "{id}");
    }
}

#[test]
fn only_successfully_loaded_objects_replace_their_fallback() {
    use std::collections::{HashMap, HashSet};
    let doc = donnatella_html::parse(
        "<object id='image' width='80' height='40'>image fallback</object>\
         <object id='document' width='80' height='40'>document fallback</object>\
         <object id='bad'>visible fallback</object>",
    );
    let image = doc.get_element_by_id("image").unwrap();
    let document = doc.get_element_by_id("document").unwrap();
    let bad = doc.get_element_by_id("bad").unwrap();
    let natural = HashMap::from([(image, (160, 80)), (document, (160, 80)), (bad, (1, 1))]);
    let objects = HashSet::from([image, document]);
    let markers = HashMap::new();
    let css = "#image { border: 2px solid; padding: 3px 4px }";
    let page = donnatella_layout::style_page(&doc, css, Some(400.0), None);
    let mut tree = page.build_box_tree(&doc, donnatella_layout::box_tree::ImageSizes {
        replaced: &natural,
        markers: &markers,
        unavailable: &Default::default(),
        objects: &objects,
        object_images: &HashSet::from([image]),
    });
    donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 400.0, None);
    let image_box = find(&tree.root, &|b| b.element == Some(image) && b.kind == BoxKind::Replaced).unwrap();
    assert_eq!((image_box.width, image_box.height), (92.0, 50.0));
    assert_eq!(image_box.image_content_rect(), Some([image_box.x + 6.0, image_box.y + 5.0, 80.0, 40.0]));
    let document_box = find(&tree.root, &|b| b.element == Some(document) && b.kind == BoxKind::Replaced).unwrap();
    assert_eq!((document_box.width, document_box.height), (80.0, 40.0));
    assert_eq!(document_box.image_content_rect(), None);
    let failure = find(&tree.root, &|b| b.element == Some(bad) && b.kind == BoxKind::InlineBlock).unwrap();
    assert_eq!(failure.image_content_rect(), None);
    assert!(find(failure, &|b| b.text.contains("fallback")).is_some());
}

#[test]
fn block_replaced_objects_start_separate_lines() {
    use std::collections::{HashMap, HashSet};
    let doc = donnatella_html::parse("<object id='one' width='80' height='40'></object><object id='two' width='80' height='40'></object>");
    let one = doc.get_element_by_id("one").unwrap();
    let two = doc.get_element_by_id("two").unwrap();
    let sizes = HashMap::from([(one, (80, 40)), (two, (80, 40))]);
    let objects = HashSet::from([one, two]);
    let markers = HashMap::new();
    let page = donnatella_layout::style_page(&doc, "object { display:block }", Some(400.0), None);
    let mut tree = page.build_box_tree(&doc, donnatella_layout::box_tree::ImageSizes { replaced: &sizes, markers: &markers, unavailable: &Default::default(), objects: &objects, object_images: &Default::default() });
    donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 400.0, None);
    let first = find(&tree.root, &|b| b.element == Some(one) && b.kind == BoxKind::Replaced).unwrap();
    let second = find(&tree.root, &|b| b.element == Some(two) && b.kind == BoxKind::Replaced).unwrap();
    assert!(second.y >= first.y + first.height);
}

#[test]
fn block_ruby_keeps_block_edges_and_wraps_inline_ruby_columns() {
    let doc = donnatella_html::parse(
        "<span>before</span><ruby id=r><rb>AB</rb><rt>one</rt><rb>CD</rb><rt>two</rt></ruby><span>after</span>",
    );
    let ruby = doc.get_element_by_id("r").unwrap();
    let tree = build_and_layout(
        &doc,
        "body { margin: 0 } #r { display: block ruby; width: 30px; padding: 4px; border: 2px solid }",
        300.0,
        &MockMetrics,
    );
    let b = find(&tree.root, &|b| b.element == Some(ruby) && b.kind == BoxKind::Block).unwrap();
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let (one, first, two, second) = (text("one"), text("AB"), text("two"), text("CD"));
    assert!((b.width - 42.0).abs() < 0.01);
    assert!(b.y >= text("before").y + text("before").height);
    assert!(text("after").y >= b.y + b.height);
    assert!(one.y < first.y && first.y < two.y && two.y < second.y);
    assert!((first.x - second.x).abs() < 0.01 && first.x >= b.x + 6.0);
}

#[test]
fn ruby_inlinifies_a_block_descendant_without_losing_its_dimensions() {
    let doc = donnatella_html::parse("<ruby><rb>AB</rb><rt><span><div id=annotation>note</div></span></rt></ruby>");
    let annotation = doc.get_element_by_id("annotation").unwrap();
    let tree = build_and_layout(
        &doc, "body { margin: 0 } #annotation { width: 44px; height: 20px; background: green }",
        200.0, &MockMetrics,
    );
    let cell = find(&tree.root, &|b| b.element == Some(annotation) && b.kind == BoxKind::InlineBlock).unwrap();
    let base = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "AB").unwrap();
    assert!((cell.width - 44.0).abs() < 0.01);
    assert!((cell.height - 20.0).abs() < 0.01);
    assert!(cell.y + cell.height <= base.y + 0.01);
    assert!((base.x + base.width / 2.0 - cell.x - cell.width / 2.0).abs() < 0.01);
}

#[test]
fn orphan_ruby_bases_and_annotations_form_an_anonymous_ruby_container() {
    let tree = layout(
        "<div> <rb>A</rb><rb>B</rb> <rt>a</rt><rt>b</rt> <!-- --> </div>",
        "body { margin:0 } div { width:200px; text-align-last:justify; ruby-position:under }",
        300.0,
    );
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    assert!(text("A").y < text("a").y && text("B").y < text("b").y);
    assert!(text("B").x < 24.0);
    for (base, annotation) in [("A", "a"), ("B", "b")] {
        let base = text(base);
        let annotation = text(annotation);
        assert!((base.x + base.width / 2.0 - annotation.x - annotation.width / 2.0).abs() < 0.01);
    }
}

#[test]
fn ruby_align_distributes_base_and_annotation_space_in_their_own_rows() {
    let tree = layout(
        "<p><ruby><rb style='ruby-align:space-between'>A B C</rb><rt><span class=wide></span></rt></ruby></p>
         <p><ruby><rb style='ruby-align:space-around'>D E F</rb><rt><span class=wide></span></rt></ruby></p>
         <p><ruby><rb style='ruby-align:center'>G H I</rb><rt><span class=wide></span></rt></ruby></p>
         <p><ruby><rb style='ruby-align:start;direction:rtl'>J</rb><rt><span class=wide></span></rt></ruby></p>
         <p><ruby><rb><span class=wide></span></rb>
            <rt style='ruby-align:space-between;text-justify:inter-word'>K L M</rt></ruby></p>
         <p><ruby><rb><span class=wide></span></rb>
            <rt style='ruby-align:space-between'>N O P</rt></ruby></p>",
        "body,p { margin:0 } .wide { width:160px; display:inline-block }",
        300.0,
    );
    let x = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap().x;
    assert_eq!([x("A"), x("B"), x("C")], [0.0, 76.0, 152.0]);
    assert_eq!([x("D"), x("E"), x("F")], [20.0, 76.0, 132.0]);
    assert_eq!([x("G"), x("H"), x("I")], [60.0, 76.0, 92.0]);
    assert_eq!(x("J"), 152.0);
    assert_eq!([x("K"), x("L"), x("M")], [0.0, 78.0, 156.0]);
    assert_eq!([x("N"), x("O"), x("P")], [70.0, 78.0, 86.0]);
}

#[test]
fn ruby_overhang_spaces_uses_adjacent_whitespace_without_resizing_annotations() {
    let markup = "<p>A <ruby id=r><rb>B</rb><rt>CCCCCCCC</rt></ruby> D</p>";
    let automatic = build_and_layout(&donnatella_html::parse(markup), "body,p{margin:0}", 300.0, &MockMetrics);
    let spaced = build_and_layout(
        &donnatella_html::parse(markup),
        "body,p{margin:0} ruby{ruby-overhang:spaces}",
        300.0,
        &MockMetrics,
    );
    let annotation_scoped = build_and_layout(
        &donnatella_html::parse(markup),
        "body,p{margin:0} rt{ruby-overhang:spaces}",
        300.0,
        &MockMetrics,
    );
    let position = |tree: &donnatella_layout::BoxTree, value| {
        let run = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap();
        (run.x, run.width)
    };
    let auto_annotation = position(&automatic, "CCCCCCCC");
    let spaced_annotation = position(&spaced, "CCCCCCCC");
    let annotation_scoped_annotation = position(&annotation_scoped, "CCCCCCCC");
    let auto_after = position(&automatic, "D");
    let spaced_after = position(&spaced, "D");
    assert_eq!(auto_annotation.1, spaced_annotation.1);
    assert!((auto_annotation.0 - spaced_annotation.0 - 8.0).abs() < 0.01);
    assert_eq!(spaced_annotation, annotation_scoped_annotation);
    assert!((auto_after.0 - spaced_after.0 - 16.0).abs() < 0.01);

    let one_sided_markup = "<p>A <ruby><rb>B</rb><rt>CCCCCCCC</rt></ruby>D</p>";
    let one_sided_auto = build_and_layout(&donnatella_html::parse(one_sided_markup), "body,p{margin:0}", 300.0, &MockMetrics);
    let one_sided_spaces = build_and_layout(
        &donnatella_html::parse(one_sided_markup),
        "body,p{margin:0} ruby{ruby-overhang:spaces}",
        300.0,
        &MockMetrics,
    );
    let auto_note = position(&one_sided_auto, "CCCCCCCC");
    let spaces_note = position(&one_sided_spaces, "CCCCCCCC");
    let auto_letter = position(&one_sided_auto, "D");
    let spaces_letter = position(&one_sided_spaces, "D");
    assert!((auto_note.0 - spaces_note.0 - 8.0).abs() < 0.01);
    assert!((auto_letter.0 - spaces_letter.0 - 8.0).abs() < 0.01);
    assert!(spaces_letter.0 + 0.01 >= spaces_note.0 + spaces_note.1);
}

#[test]
fn ruby_overhang_shares_an_intervening_space_between_adjacent_ruby_columns() {
    let markup = "<p><ruby><rb>A</rb><rt>CCCC</rt></ruby> <ruby><rb>B</rb><rt>DDDD</rt></ruby></p>";
    let tree = build_and_layout(
        &donnatella_html::parse(markup),
        "body,p{margin:0} ruby{ruby-overhang:spaces}",
        300.0,
        &MockMetrics,
    );
    let first = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "CCCC").unwrap();
    let second = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "DDDD").unwrap();
    assert!(first.x + first.width <= second.x + 0.01,
        "adjacent ruby annotations overlap: first=({}, {}), second=({}, {})",
        first.x, first.width, second.x, second.width);
}

#[test]
fn ruby_overhang_max_content_uses_the_widest_adjusted_forced_line() {
    let measure = |content: &str, overhang: bool| {
        let markup = format!("<div id=box>{content}</div>");
        let css = if overhang {
            "body,div{margin:0} #box{width:max-content} ruby{ruby-overhang:spaces}"
        } else {
            "body,div{margin:0} #box{width:max-content}"
        };
        let doc = donnatella_html::parse(&markup);
        let box_element = doc.get_element_by_id("box").unwrap();
        let tree = build_and_layout(&doc, css, 500.0, &MockMetrics);
        find(&tree.root, &|b| b.element == Some(box_element))
            .unwrap().width
    };
    let first = measure("A <ruby><rb>B</rb><rt>CCCC</rt></ruby> Z", true);
    let second = measure("E <ruby><rb>F</rb><rt>GGGG</rt></ruby> H", true);
    let both = measure("A <ruby><rb>B</rb><rt>CCCC</rt></ruby> Z<br>E <ruby><rb>F</rb><rt>GGGG</rt></ruby> H", true);
    assert!((both - first.max(second)).abs() < 0.01,
        "multi-line max-content {} should equal the widest independently adjusted line {}",
        both, first.max(second));

}

#[test]
fn ruby_align_distributes_around_atomic_inline_boxes_without_resizing_them() {
    let doc = donnatella_html::parse(
        "<ruby><rb><i id=a></i><i id=b></i><i id=c></i></rb><rt><span></span></rt></ruby>",
    );
    let tree = build_and_layout(
        &doc,
        "body{margin:0} i,rt span{display:inline-block;height:10px} i{width:10px} rt span{width:90px}
         rb{ruby-align:space-around;text-justify:inter-character}",
        200.0,
        &MockMetrics,
    );
    for (id, x) in [("a", 10.0), ("b", 40.0), ("c", 70.0)] {
        let node = doc.get_element_by_id(id).unwrap();
        let item = find(&tree.root, &|item| item.kind == BoxKind::InlineBlock && item.element == Some(node)).unwrap();
        assert_eq!((item.x, item.width), (x, 10.0));
    }
}

#[test]
fn ruby_auto_and_inter_character_alignment_preserve_graphemes() {
    let tree = layout(
        "<p><ruby><rb>漢字</rb><rt><span class=wide></span></rt></ruby></p>
         <p><ruby><rb><span class=wide></span></rb>
           <rt style='ruby-align:space-between;text-justify:inter-character'>a\u{301}👩\u{200d}💻</rt>
         </ruby></p>",
        "body,p { margin:0 } .wide { width:112px; display:inline-block }",
        300.0,
    );
    let text = |value| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap();
    assert_eq!([text("漢").x, text("字").x], [24.0, 80.0]);
    assert_eq!(text("a\u{301}").x, 0.0);
    let last = text("👩\u{200d}💻");
    assert_eq!(last.x + last.width, 112.0);
}

#[test]
fn ruby_autohides_identical_text_before_transformation_without_changing_pairing() {
    let tree = layout(
        "<ruby><rb>same</rb><rb>X</rb><rb>end</rb>
         <rt style='text-transform:uppercase;line-height:500px'>same</rt>
         <rt style='text-transform:uppercase'>x</rt><rt>note</rt></ruby>",
        "body { margin:0 }", 300.0,
    );
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let upper = |b: &BoxNode| b.kind == BoxKind::TextRun && b.text == "X" && b.props.font.size_px < text("same").props.font.size_px;
    let note = text("note");
    let base = text("end");
    assert!(find(&tree.root, &|b| b.text == "SAME").is_none());
    assert!(find(&tree.root, &upper).is_some());
    assert!(note.y < base.y && (note.x + note.width / 2.0 - base.x - base.width / 2.0).abs() < 0.01);
    assert!(tree.root.height < 100.0);
}

#[test]
fn ruby_annotation_collapse_removes_width_but_keeps_the_original_column() {
    let tree = layout(
        "<ruby><rb>A</rb><rb>B</rb><rb>C</rb><rt style='visibility:collapse'>wideAA</rt>
         <rt style='visibility:hidden'>wideBB</rt><rt>next</rt></ruby>",
        "body { margin:0 } rt { font-size:100% }", 300.0,
    );
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    assert!(find(&tree.root, &|b| b.text == "wideAA").is_none());
    assert_eq!(text("wideBB").props.visibility, donnatella_layout::box_tree::Visibility::Hidden);
    assert_eq!(text("wideBB").x, text("A").width);
    assert!(text("next").x >= text("wideBB").x + text("wideBB").width);
    let next = text("next");
    let base = text("C");
    assert!((next.x + next.width / 2.0 - base.x - base.width / 2.0).abs() < 0.01);
}

#[test]
fn ruby_hides_identical_spanning_annotations() {
    let tree = layout(
        "<ruby><rb>AB</rb><rb>CD</rb><rtc style='text-transform:lowercase'>ABCD</rtc>
         <rtc><rt>first</rt><rt>second</rt></rtc></ruby>",
        "body { margin:0 }", 300.0,
    );
    assert!(find(&tree.root, &|b| b.text == "abcd").is_none());
    assert!(find(&tree.root, &|b| b.text == "first").is_some());
    assert!(find(&tree.root, &|b| b.text == "second").is_some());
}

#[test]
fn ruby_suppresses_break_markup_and_collapses_annotation_segment_breaks() {
    let tree = layout(
        "<ruby><br><rb>A</rb><wbr><rt><span>one
two</span><br>three</rt><br><rb>B</rb><rt>four</rt></ruby><br>after",
        "body { margin:0 } rt span { white-space:pre }",
        300.0,
    );
    let joined = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "one two").unwrap();
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    assert_eq!(joined.y, text("three").y);
    assert_eq!(text("A").y, text("B").y);
    assert!(text("after").y > text("B").y);
}

#[test]
fn ruby_pairs_annotations_and_aligns_bases_with_neighboring_text() {
    let tree = layout(
        "<p>Lead <ruby>AB<rp>(<rt>read<rp>) <rb>CD<rt>say</ruby> tail</p>",
        "p { margin: 0 }",
        400.0,
    );
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let (lead, base, first, second, last, tail) =
        (text("Lead"), text("AB"), text("read"), text("CD"), text("say"), text("tail"));
    assert!(first.y < base.y && last.y < second.y);
    assert!((lead.y - base.y).abs() < 0.01 && (tail.y - second.y).abs() < 0.01);
    assert!((first.props.font.size_px * 2.0 - base.props.font.size_px).abs() < 0.01);
    assert!((first.x + first.width / 2.0 - base.x - base.width / 2.0).abs() < 0.01);
    assert!(last.x > first.x);
    assert!(find(&tree.root, &|b| b.text == "(" || b.text == ")").is_none());
}

#[test]
fn vertical_ruby_places_over_right_and_under_left_in_both_modes() {
    for (mode, position, right) in [
        ("vertical-rl", "over", true),
        ("vertical-rl", "under", false),
        ("vertical-lr", "over", true),
        ("vertical-lr", "under", false),
    ] {
        let tree = layout(
            &format!("<div><ruby style='ruby-position: {position}'><span>AB</span><rt>xyz</rt></ruby><ruby style='ruby-position: {position}'><span>CD</span><rt>uvw</rt></ruby></div>"),
            &format!("div {{ writing-mode: {mode}; height: 200px; font: 20px/1.2 sans-serif }} rt {{ font-size: 12px }}"),
            200.0,
        );
        let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
        let (base, annotation) = (text("AB"), text("xyz"));
        assert!(base.vertical_text && annotation.vertical_text, "{mode} {position}: both rows use vertical text placement");
        assert!(base.y < annotation.y + annotation.height && annotation.y < base.y + base.height,
            "{mode} {position}: annotation shares the base's vertical inline range");
        assert_eq!(annotation.x > base.x, right, "{mode} {position}: annotation block side");
        let next = text("CD");
        assert_eq!(next.x, base.x, "{mode} {position}: successive bases share their block position");
        assert!(next.y + 0.01 >= base.y + base.height, "{mode} {position}: bases advance along the inline axis");
    }
}

#[test]
fn vertical_ruby_annotation_margins_use_inline_edges_in_both_modes() {
    for mode in ["vertical-rl", "vertical-lr"] {
        let plain = layout(
            "<div><ruby><span>AB</span><rt>xy</rt></ruby></div>",
            &format!("body {{ margin: 0 }} div {{ writing-mode: {mode}; font: 20px/1 sans-serif }} rt {{ font-size: 20px }}"),
            200.0,
        );
        let tree = layout(
            "<div><ruby><span>AB</span><rt style='margin-top:10px'>xy</rt></ruby></div>",
            &format!("body {{ margin: 0 }} div {{ writing-mode: {mode}; font: 20px/1 sans-serif }} rt {{ font-size: 20px }}"),
            200.0,
        );
        let bottom = layout(
            "<div><ruby><span>AB</span><rt style='margin-bottom:10px'>xy</rt></ruby></div>",
            &format!("body {{ margin: 0 }} div {{ writing-mode: {mode}; font: 20px/1 sans-serif }} rt {{ font-size: 20px }}"),
            200.0,
        );
        let negative = layout(
            "<div><ruby><span>AB</span><rt style='margin-top:-10px'>xy</rt></ruby></div>",
            &format!("body {{ margin: 0 }} div {{ writing-mode: {mode}; font: 20px/1 sans-serif }} rt {{ font-size: 20px }}"),
            200.0,
        );
        let base = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "AB").unwrap();
        let annotation = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "xy").unwrap();
        let plain_annotation = find(&plain.root, &|b| b.kind == BoxKind::TextRun && b.text == "xy").unwrap();
        let bottom_annotation = find(&bottom.root, &|b| b.kind == BoxKind::TextRun && b.text == "xy").unwrap();
        let negative_annotation = find(&negative.root, &|b| b.kind == BoxKind::TextRun && b.text == "xy").unwrap();
        assert!(annotation.y > plain_annotation.y + 1.0,
            "{mode}: annotation top margin advances its inline-start edge: plain {}, margined {}", plain_annotation.y, annotation.y);
        assert!((bottom_annotation.y - plain_annotation.y).abs() < 0.01,
            "{mode}: annotation bottom margin stays after the glyph: plain {}, margined {}", plain_annotation.y, bottom_annotation.y);
        assert!(negative_annotation.y < plain_annotation.y - 1.0,
            "{mode}: negative annotation top margin pulls its inline-start edge backward: plain {}, margined {}", plain_annotation.y, negative_annotation.y);
        assert!(base.vertical_text && annotation.vertical_text, "{mode}: ruby rows stay vertical");
    }
}

#[test]
fn ruby_inter_character_annotation_attaches_inline_and_is_vertical() {
    for (align, expected_offset) in [("center", 5.0), ("start", 0.0)] {
        let tree = layout(
            "<p>before <ruby style='ruby-position:inter-character'><rb>漢</rb><rt>ㄏㄢ</rt></ruby> after</p>",
            &format!("p {{ margin:0; font:20px/1 sans-serif }} rt {{ font-size:10px; ruby-align:{align} }}"),
            300.0,
        );
        let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
        let (base, annotation, after) = (text("漢"), text("ㄏㄢ"), text("after"));
        assert!(annotation.vertical_text, "{align}: inter-character annotation uses vertical text layout");
        assert!(annotation.x >= base.x + base.width, "{align}: annotation follows its base horizontally");
        assert!(
            (annotation.y - base.y - expected_offset).abs() < 0.01,
            "{align}: annotation follows ruby-align along the base: base y={}, annotation y={}",
            base.y,
            annotation.y
        );
        assert!(after.x >= annotation.x + annotation.width,
            "{align}: following inline text follows the attached annotation");
    }
}

#[test]
fn ruby_inter_character_intrinsic_width_uses_vertical_annotation_content() {
    let tree = layout(
        "<p>before <ruby><rb>漢</rb><rt><span>ㄏ<em>ㄢ</em></span></rt><rb>字</rb><rt>ㄗ</rt></ruby> after</p>",
        "body { margin:0 } p { margin:0; font:20px/1 sans-serif } ruby { ruby-position:inter-character } rt { font-size:10px; line-height:1 }",
        300.0,
    );
    let text = |value| {
        let mut found = Vec::new();
        find_all(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value, &mut found);
        found
    };
    let base = text("漢")[0];
    let first_annotation = text("ㄏ")[0];
    let nested_annotation = text("ㄢ")[0];
    let next_base = text("字")[0];
    let last_annotation = text("ㄗ")[0];
    let after = text("after")[0];

    assert!(
        first_annotation.vertical_text && nested_annotation.vertical_text && last_annotation.vertical_text,
        "vertical flags: {:?} {:?} {:?}",
        first_annotation.vertical_text,
        nested_annotation.vertical_text,
        last_annotation.vertical_text
    );
    assert_eq!(base.x, 70.0, "annotation width must not center its base away from the text run");
    assert_eq!(first_annotation.x, base.x + base.width);
    assert_eq!(nested_annotation.x, first_annotation.x);
    assert!(nested_annotation.y > first_annotation.y);
    assert_eq!(next_base.x, nested_annotation.x + nested_annotation.width);
    assert_eq!(last_annotation.x, next_base.x + next_base.width);
    assert!(after.x >= last_annotation.x + last_annotation.width);
}

#[test]
fn ruby_inter_character_multichar_annotation_does_not_center_its_base() {
    let tree = layout(
        "<p>before <ruby><rb>A</rb><rt>abcd</rt><rb>B</rb><rt>c</rt></ruby> after</p>",
        "body { margin:0 } p { margin:0; font:20px/1 sans-serif } ruby { ruby-position:inter-character } rt { font-size:10px; line-height:1 }",
        300.0,
    );
    let text = |value| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap();
    let base = text("A");
    let annotation = text("abcd");
    let next_base = text("B");
    let after = text("after");

    assert_eq!(base.x, 70.0, "the base stays at the inline start after preceding text");
    assert!(annotation.vertical_text);
    assert_eq!(annotation.x, base.x + base.width);
    assert_eq!(next_base.x, annotation.x + annotation.width);
    assert!(after.x >= next_base.x + next_base.width);
}

#[test]
fn ruby_inter_character_falls_back_to_over_in_vertical_writing() {
    for mode in ["vertical-rl", "vertical-lr"] {
        let render = |position: &str| layout(
            "<div><ruby><rb>甲</rb><rt>あ</rt></ruby></div>",
            &format!("body {{ margin:0 }} div {{ writing-mode:{mode}; font:20px/1 sans-serif }} ruby {{ ruby-position:{position} }} rt {{ font-size:10px }}"),
            100.0,
        );
        let inter = render("inter-character");
        let over = render("over");
        let text_geometry = |tree: &donnatella_layout::BoxTree, value| {
            let b = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap();
            (b.x, b.y, b.width, b.height, b.vertical_text)
        };
        for value in ["甲", "あ"] {
            assert_eq!(
                text_geometry(&inter, value),
                text_geometry(&over, value),
                "{mode}: inter-character falls back to over"
            );
        }
    }
}

#[test]
fn ruby_supports_legacy_annotation_levels_and_under_position() {
    let tree = layout(
        "<p><ruby><rb>AA<rb>BB<rtc><rt>one<rt>two<rtc class=under><rt>red<rt>blue</ruby></p>",
        "p { margin: 0 } .under { ruby-position: under }",
        400.0,
    );
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let (base, over, under) = (text("BB"), text("two"), text("blue"));
    assert!(over.y < base.y && base.y < under.y);
    assert!((over.x + over.width / 2.0 - base.x - base.width / 2.0).abs() < 0.01);
    assert!((under.x + under.width / 2.0 - base.x - base.width / 2.0).abs() < 0.01);
    assert!(text("one").x < over.x);
}

#[test]
fn ruby_anonymous_annotation_spans_all_columns_with_separate_levels() {
    let tree = layout(
        "<p><ruby><rb>A</rb><rb>BC</rb><rtc><rt>x</rt><rt>y</rt></rtc>         <rtc>longspan</rtc><rtc class=under>below</rtc></ruby> tail</p>",
        "p { margin: 0 } ruby { ruby-position: over } .under { ruby-position: under }",
        52.0,
    );
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let center = |word| { let b = text(word); b.x + b.width / 2.0 };
    assert!((text("A").y - text("BC").y).abs() < 0.01);
    assert!((center("A") - center("x")).abs() < 0.01);
    assert!((center("BC") - center("y")).abs() < 0.01);
    assert!(text("longspan").y < text("x").y && text("x").y < text("A").y);
    assert!(text("A").y < text("below").y && text("below").y < text("tail").y);
    let midpoint = (text("A").x + text("BC").x + text("BC").width) / 2.0;
    assert!((midpoint - center("longspan")).abs() < 0.01);
    assert!((midpoint - center("below")).abs() < 0.01);
    assert!(text("BC").x > text("A").x + text("A").width);
}

#[test]
fn xhtml_ruby_span_keeps_base_columns_together() {
    let doc = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body><ruby><rb>one</rb> <rb>two</rb>         <rtc><span>both</span></rtc></ruby></body></html>",
    ).unwrap();
    let tree = build_and_layout(&doc, "body { margin: 0 }", 30.0, &MockMetrics);
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let (first, second, span) = (text("one"), text("two"), text("both"));
    assert!(span.y < first.y);
    assert!((first.y - second.y).abs() < 0.01);
    assert!(second.x >= first.x + first.width + 7.9);
    assert!((span.x + span.width / 2.0 - (first.x + second.x + second.width) / 2.0).abs() < 0.01);
}

#[test]
fn xhtml_complex_ruby_positions_partial_spans_on_shared_base_tracks() {
    let doc = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body><ruby>
         <rbc><rb>A</rb><rb>B</rb><rb>C</rb><rb>D</rb></rbc>
         <rtc><rt rbspan='2'>xy</rt><rt>q</rt><rt>r</rt></rtc>
         <rtc class='under'><rt>p</rt><rt rbspan='2'>yz</rt><rt>s</rt></rtc>
         </ruby></body></html>",
    ).unwrap();
    let tree = build_and_layout(&doc, "body { margin: 0 } ruby { ruby-align: center } .under { ruby-position: under }", 26.0, &MockMetrics);
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let center = |word| { let run = text(word); run.x + run.width / 2.0 };
    let span_center = |first, last| (center(first) + center(last)) / 2.0;
    assert!((center("xy") - span_center("A", "B")).abs() < 0.01);
    assert!((center("yz") - span_center("B", "C")).abs() < 0.01);
    assert!((center("q") - center("C")).abs() < 0.01);
    assert!((center("p") - center("A")).abs() < 0.01);
    assert!((center("s") - center("D")).abs() < 0.01);
    assert!(text("xy").y < text("A").y && text("A").y < text("yz").y);
    assert!((text("A").y - text("C").y).abs() < 0.01);
    assert!(text("D").y > text("C").y);
}

#[test]
fn xhtml_complex_ruby_expands_only_its_covered_tracks() {
    let doc = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body><ruby>
         <rbc><rb>A</rb><rb>B</rb><rb>C</rb></rbc>
         <rtc><rt rbspan='1000'>annotation</rt><rt rbspan='0'>c</rt></rtc>
         </ruby></body></html>",
    ).unwrap();
    let tree = build_and_layout(&doc, "body { margin: 0 } ruby { ruby-align: center }", 200.0, &MockMetrics);
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    let center = |word| { let run = text(word); run.x + run.width / 2.0 };
    let first = text("annotation");
    assert!((center("annotation") - (center("A") + center("B")) / 2.0).abs() < 0.01);
    assert!((center("c") - center("C")).abs() < 0.01);
    assert!((text("C").x - first.x - first.width).abs() < 0.01);
}

#[test]
fn xhtml_ruby_lays_out_and_wraps_paired_columns() {
    let doc = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body><p><ruby>AB<rt>one</rt>CD<rt>two</rt></ruby></p></body></html>",
    ).unwrap();
    let tree = build_and_layout(&doc, "body, p { margin: 0 }", 24.0, &MockMetrics);
    let text = |word| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap();
    assert!(text("one").y < text("AB").y);
    assert!(text("AB").y < text("two").y);
    assert!(text("two").y < text("CD").y);
    assert!((text("one").x - text("two").x).abs() < 0.01);
}

#[test]
fn fieldset_moves_only_the_first_eligible_direct_legend_to_the_border() {
    let doc = donnatella_html::parse(
        "<fieldset id=field><div id=before><legend id=nested>Nested</legend></div>
         <legend id=hidden hidden>Hidden</legend><legend id=chosen align=right></legend>
         <legend id=later>Later</legend></fieldset>",
    );
    let tree = build_and_layout(
        &doc,
        "fieldset { width: 200px; border: 4px solid; padding: 4px 12px 6px; }
         #chosen { width: 60px; height: 20px; padding: 0; position: relative; left: 11px; top: 3px; }",
        400.0,
        &MockMetrics,
    );
    let element = |name| {
        let node = doc.get_element_by_id(name).unwrap();
        find(&tree.root, &|b| b.element == Some(node))
    };
    let field = element("field").unwrap();
    let legend = element("chosen").unwrap();
    let before = element("before").unwrap();
    let later = element("later").unwrap();
    assert!(element("hidden").is_none());
    assert_eq!(field.children[0].element, legend.element);
    assert_eq!(before.children[0].element, element("nested").unwrap().element);
    assert_eq!((legend.x - field.x, legend.y - field.y), (167.0, 3.0));
    let decoration = field.fieldset.as_ref().unwrap();
    assert_eq!(decoration.border_offset, 8.0);
    assert_eq!(decoration.legend_gap, Some([156.0, 0.0, 60.0, 20.0]));
    assert_eq!(before.y - field.y, 24.0);
    assert!(later.y > before.y);
    assert_eq!(later.width, 200.0);
}

#[test]
fn positioned_fieldset_reserves_legend_space_for_absolute_content() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field><legend><span id=caption></span></legend>
         <span id=direct></span><article><span id=nested></span></article>
         <span id=fixed></span></fieldset>",
    );
    let tree = donnatella_layout::build_and_layout_vh(&doc,
        "body, fieldset { margin: 0 }
         fieldset { position: relative; box-sizing: border-box; width: 200px; height: 120px;
                    padding: 7px; border: 4px solid }
         legend { width: 100px; height: 40px; padding: 0 }
         span { display: block; position: absolute; top: 0; left: 0; width: 50%; height: 50% }
         #fixed { position: fixed }",
        400.0, Some(300.0), &MockMetrics,
    );
    let rect = |name| {
        let node = doc.get_element_by_id(name).unwrap();
        let b = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        (b.x, b.y, b.width, b.height)
    };
    assert_eq!(rect("caption"), (4.0, 4.0, 96.0, 56.0));
    assert_eq!(rect("direct"), (4.0, 40.0, 96.0, 38.0));
    assert_eq!(rect("nested"), rect("direct"));
    assert_eq!(rect("fixed"), (0.0, 0.0, 200.0, 150.0));
}

#[test]
fn contained_fieldset_resolves_fixed_and_absolute_descendants() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset><legend><span id=caption class=fixed></span></legend>
         <span id=content class=fixed></span><div><span id=absolute></span></div>
         </fieldset><span id=viewport class=fixed></span>",
    );
    let tree = donnatella_layout::build_and_layout_vh(&doc,
        "body { margin:0 }
         fieldset { contain:paint; margin:15px; width:120px; height:100px; border:4px solid; padding:6px }
         legend { padding:0; width:25px; height:30px }
         span { display:block; position:absolute; top:0; left:0; width:50%; height:50% }
         .fixed { position:fixed }
         fieldset div { position:relative; margin-left:10px }",
        200.0, Some(150.0), &MockMetrics,
    );
    let rect = |id| {
        let b = find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
        (b.x, b.y, b.width, b.height)
    };
    assert_eq!(rect("caption"), (19.0, 19.0, 66.0, 56.0));
    assert_eq!(rect("content"), (19.0, 45.0, 66.0, 43.0));
    assert_eq!(rect("absolute"), (35.0, 51.0, 55.0, 0.0));
    assert_eq!(rect("viewport"), (0.0, 0.0, 100.0, 75.0));
}

#[test]
fn rendered_legend_blockifies_table_parts_before_building_children() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field><legend hidden>Hidden</legend>
         <legend id=contents>Contents</legend><legend id=column>Column</legend>
         <legend id=body>Body</legend></fieldset>",
    );
    let tree = build_and_layout(
        &doc,
        "fieldset { width: 200px; border: 4px solid; padding: 0; }
         #contents { display: contents; }
         #column { display: table-column; width: 48px; padding: 0 12px; }
         #body { display: block; }",
        400.0,
        &MockMetrics,
    );
    let field = find(&tree.root, &|b| b.element == doc.get_element_by_id("field")).unwrap();
    let legend = &field.children[0];
    assert_eq!(legend.element, doc.get_element_by_id("column"));
    assert_eq!(legend.width, 72.0);
    let label = find(legend, &|b| b.kind == BoxKind::TextRun && b.text.contains("Column")).unwrap();
    assert_eq!(label.x - legend.x, 12.0);
    assert_eq!(field.fieldset.as_ref().unwrap().legend_gap.unwrap()[2], 72.0);
    let body = find(field, &|b| b.element == doc.get_element_by_id("body")).unwrap();
    assert!(body.y >= legend.y + legend.height);
}

#[test]
fn blockified_internal_ruby_legends_group_their_base_and_annotation() {
    for display in ["ruby-base", "ruby-text", "ruby-base-container", "ruby-text-container"] {
        let doc = donnatella_html::parse(&format!(
            "<!doctype html><fieldset id=field><legend id=label style='display:{display}'>
             <span class=base>AAAA</span><span class=note>BBBB</span></legend><div id=content></div></fieldset>",
        ));
        let css = "
            body, fieldset { margin: 0 }
            fieldset { border: 4px solid; padding: 6px; width: 280px }
            legend { width: 170px; box-sizing: border-box; border: 2px solid; padding: 4px; line-height: 20px }
            .base { display: ruby-base }
            .note { display: ruby-text }
            #content { height: 6px }
        ";
        let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
        let element = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap()
        };
        let fieldset = element("field");
        let legend = element("label");
        let text = |word| {
            find(legend, &|b| b.kind == BoxKind::TextRun && b.text == word).unwrap()
        };
        assert_eq!(legend.width, 170.0);
        assert_eq!(fieldset.fieldset.as_ref().unwrap().legend_gap.unwrap()[2], legend.width);
        assert!(text("BBBB").y < text("AAAA").y, "{display}");
        assert!(element("content").y >= legend.y + legend.height, "{display}");
        let styles = donnatella_layout::style_document(&doc, css);
        assert_eq!(styles[&doc.get_element_by_id("label").unwrap()].get("display"), Some(display));
    }
}

#[test]
fn legacy_bottom_legend_reserves_space_at_the_bottom_border() {
    let markup = "<fieldset id='field'><legend id='cap' align='bottom'></legend><div id='inside'></div></fieldset>";
    let xhtml = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>");
    for (doc, bottom) in [
        (donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4), true),
        (donnatella_xml::parse(&xhtml).unwrap(), true),
        (donnatella_html::parse(markup), false),
    ] {
        let tree = build_and_layout(&doc, "body, fieldset { margin: 0 } fieldset { width:100px; border:4px solid; padding:0 } legend { width:20px; height:20px; padding:0 } #inside { height:30px }", 200.0, &MockMetrics);
        let element = |name| find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap();
        let (field, cap, inside) = (element("field"), element("cap"), element("inside"));
        assert_eq!(field.height, 54.0);
        let decoration = field.fieldset.as_ref().unwrap();
        if bottom {
            assert_eq!(inside.y - field.y, 4.0);
            assert_eq!(cap.y - field.y, 34.0);
            assert_eq!(decoration.border_offset, 0.0);
            assert_eq!(decoration.border_bottom_offset, 8.0);
            assert_eq!(decoration.legend_gap, Some([4.0, 34.0, 20.0, 20.0]));
        } else {
            assert_eq!(inside.y - field.y, 20.0);
            assert_eq!(cap.y - field.y, 0.0);
            assert_eq!(decoration.border_offset, 8.0);
            assert_eq!(decoration.border_bottom_offset, 0.0);
        }
    }
}

#[test]
fn legacy_bottom_legend_relative_offset_does_not_move_the_cutout() {
    let doc = donnatella_html::parse_with_mode(
        "<fieldset id=field><legend id=cap align=BOTTOM></legend><div></div></fieldset>",
        donnatella_html::ParserMode::Html4,
    );
    let css = "body,fieldset { margin:0 } fieldset { width:100px; border:4px solid; border-bottom-width:8px; padding:0 } legend { width:20px; height:20px; padding:0; margin:3px 0 5px } div { height:30px }";
    let plain = build_and_layout(&doc, css, 200.0, &MockMetrics);
    let shifted = build_and_layout(&doc, &format!("{css} legend {{ position:relative; top:7px }}"), 200.0, &MockMetrics);
    let elem = |tree: &donnatella_layout::BoxTree, name| {
        find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap().clone()
    };
    let (field, moved_field) = (elem(&plain, "field"), elem(&shifted, "field"));
    assert_eq!(elem(&shifted, "cap").y - elem(&plain, "cap").y, 7.0);
    assert_eq!(field.height, moved_field.height);
    assert_eq!(field.fieldset.unwrap().legend_gap, moved_field.fieldset.unwrap().legend_gap);
}

#[test]
fn legacy_side_legends_use_side_borders_without_changing_modern_alignment() {
    for side in ["left", "right"] {
        let markup = format!("<fieldset id='field'><legend id='cap' align='{side}'></legend><div id='inside'></div></fieldset>");
        let xhtml = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>");
        let frameset = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Frameset//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-frameset.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>");
        for (doc, legacy) in [
            (donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4), true),
            (donnatella_xml::parse(&xhtml).unwrap(), true),
            (donnatella_xml::parse(&frameset).unwrap(), true),
            (donnatella_html::parse(&markup), false),
        ] {
            let tree = build_and_layout(&doc, "body,fieldset { margin:0 } fieldset { width:100px; border:4px solid; padding:0 } legend { width:20px; height:20px; padding:0 } #inside { height:30px }", 200.0, &MockMetrics);
            let element = |name| find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap();
            let (field, cap, inside) = (element("field"), element("cap"), element("inside"));
            let decoration = field.fieldset.as_ref().unwrap();
            if legacy {
                assert_eq!(field.height, 38.0);
                assert_eq!(cap.y - field.y, 4.0);
                assert_eq!(inside.y - field.y, 4.0);
                assert_eq!(inside.width, 84.0);
                if side == "left" {
                    assert_eq!(cap.x - field.x, 0.0);
                    assert_eq!(inside.x - field.x, 20.0);
                    assert_eq!(decoration.border_left_offset, 8.0);
                    assert_eq!(decoration.legend_gap, Some([0.0, 4.0, 20.0, 20.0]));
                } else {
                    assert_eq!(cap.x - field.x, 88.0);
                    assert_eq!(inside.x - field.x, 4.0);
                    assert_eq!(decoration.border_right_offset, 8.0);
                    assert_eq!(decoration.legend_gap, Some([88.0, 4.0, 20.0, 20.0]));
                }
            } else {
                assert_eq!(cap.y - field.y, 0.0);
                assert_eq!(inside.y - field.y, 20.0);
                assert_eq!(cap.x - field.x, if side == "left" { 4.0 } else { 84.0 });
                assert_eq!(decoration.border_left_offset, 0.0);
                assert_eq!(decoration.border_right_offset, 0.0);
            }
        }
    }
}

#[test]
fn legacy_side_legend_margins_reserve_both_edges() {
    for (side, expected_x, expected_inset) in [("left", 5.0, 13.0), ("right", 79.0, 17.0)] {
        let doc = donnatella_html::parse_with_mode(&format!("<fieldset id=field><legend id=cap align={side}></legend><div id=inside></div></fieldset>"), donnatella_html::ParserMode::Html4);
        let tree = build_and_layout(&doc, "body,fieldset { margin:0 } fieldset { width:100px; border:4px solid; padding:0 } legend { width:20px; height:20px; padding:0; margin:0 9px 0 5px } div { height:30px }", 200.0, &MockMetrics);
        let element = |name| find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap();
        let (field, cap, inside) = (element("field"), element("cap"), element("inside"));
        let decoration = field.fieldset.as_ref().unwrap();
        assert_eq!(cap.x - field.x, expected_x);
        assert_eq!(inside.width, 70.0);
        assert_eq!(if side == "left" { decoration.border_left_offset } else { decoration.border_right_offset }, expected_inset);
    }
}

#[test]
fn legacy_side_legend_reserves_height_and_relative_offset_keeps_static_gap() {
    let doc = donnatella_html::parse_with_mode("<fieldset id=field><legend id=cap align=LEFT></legend><div></div></fieldset>", donnatella_html::ParserMode::Html4);
    let css = "body,fieldset { margin:0 } fieldset { width:100px; border:4px solid; padding:0 } legend { width:20px; height:20px; padding:0 } div { height:5px }";
    let plain = build_and_layout(&doc, css, 200.0, &MockMetrics);
    let shifted = build_and_layout(&doc, &format!("{css} legend {{ position:relative; left:6px; top:7px }}"), 200.0, &MockMetrics);
    let elem = |tree: &donnatella_layout::BoxTree, name| find(&tree.root, &|b| b.element == doc.get_element_by_id(name)).unwrap().clone();
    let (field, moved_field) = (elem(&plain, "field"), elem(&shifted, "field"));
    assert_eq!(field.height, 28.0);
    assert_eq!(elem(&shifted, "cap").x - elem(&plain, "cap").x, 6.0);
    assert_eq!(elem(&shifted, "cap").y - elem(&plain, "cap").y, 7.0);
    assert_eq!(field.fieldset.unwrap().legend_gap, moved_field.fieldset.unwrap().legend_gap);
    let percent = build_and_layout(&doc, &format!("{css} legend {{ position:relative; left:10% }}"), 200.0, &MockMetrics);
    assert!((elem(&percent, "cap").x - elem(&plain, "cap").x - 8.4).abs() < 0.001);
}

#[test]
fn fieldset_fits_legend_content_and_isolates_floats() {
    let doc = donnatella_html::parse(
        "<fieldset id=field dir=rtl><legend id=cap align=left>ABC</legend>
         <div id=float></div><div id=inside></div></fieldset><div id=after>After</div>",
    );
    let tree = build_and_layout(
        &doc,
        "fieldset { width: 160px; border: 4px solid; padding: 8px; }
         legend { justify-self: right; height: 24px; }
         #float { float: left; width: 20px; height: 40px; } #inside { height: 4px; }",
        400.0,
        &MockMetrics,
    );
    let element = |name| {
        let node = doc.get_element_by_id(name).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap()
    };
    let field = element("field");
    let cap = element("cap");
    let floated = element("float");
    let after = element("after");
    assert_eq!(cap.width, 28.0);
    assert_eq!(cap.x + cap.width, field.x + field.width - 12.0);
    assert_eq!(after.y, field.y + field.height);
    assert_eq!(after.y, floated.y + floated.height + 12.0);
}

#[test]
fn fieldset_definite_height_reserves_legend_space_before_percentage_contents() {
    let doc = donnatella_html::parse(
        "<fieldset id=field><legend></legend><div id=content></div></fieldset>",
    );
    let tree = build_and_layout(
        &doc,
        "fieldset { height: 80px; margin: 0; border: 4px solid; padding: 4px; }
         legend { height: 30px; } #content { height: 100%; }",
        400.0,
        &MockMetrics,
    );
    let fieldset = find(&tree.root, &|b| b.element == doc.get_element_by_id("field")).unwrap();
    let content = find(fieldset, &|b| b.element == doc.get_element_by_id("content")).unwrap();
    assert_eq!(fieldset.height, 96.0);
    assert_eq!(content.y - fieldset.y, 34.0);
    assert_eq!(content.height, 54.0);
}

#[test]
fn fieldset_author_box_reset_clears_ua_decoration_before_later_properties() {
    let tree = layout(
        "<fieldset style='all:initial; display:block; width:100px; height:100px; background:blue'></fieldset>",
        "",
        400.0,
    );
    let field = find(&tree.root, &|b| b.fieldset.is_some()).unwrap();
    assert_eq!((field.x, field.width, field.height), (8.0, 100.0, 100.0));
}

#[test]
fn bdo_override_reorders_words_and_nested_formatting_in_each_parser_mode() {
    let html = "<p>before <bdo dir='rtl'>one <b>two three</b> four</bdo> after</p>";
    let docs = [
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_html::parse(html),
        donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><p>before <bdo dir='rtl'>one <b>two three</b> four</bdo> after</p></body></html>").unwrap(),
    ];
    for doc in docs {
        let tree = donnatella_layout::build_and_layout(&doc, "", 1000.0, &MockMetrics);
        let mut runs = Vec::new();
        find_all(&tree.root, &|b| b.kind == BoxKind::TextRun && !b.text.trim().is_empty(), &mut runs);
        runs.sort_by(|a,b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        assert_eq!(runs.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["before", "four", "three", "two", "one", "after"]);
        assert!(runs[1..5].iter().all(|b| b.props.bidi_overrides.last().is_some_and(|scope| scope.1 == donnatella_layout::box_tree::Direction::Rtl)));
        assert!(runs[0].props.bidi_overrides.is_empty());
        assert!(runs[5].props.bidi_overrides.is_empty());
    }
}

#[test]
fn bdo_nested_ltr_override_keeps_its_own_word_order() {
    let tree = layout("<p><bdo dir=rtl>one <bdo dir=ltr>two three</bdo> four</bdo></p>", "", 600.0);
    let mut runs = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::TextRun && !b.text.trim().is_empty(), &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    assert_eq!(runs.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["four", "two", "three", "one"]);
}

#[test]
fn bdo_override_wraps_per_line_and_author_normal_can_disable_it() {
    let tree = layout("<p><bdo dir=rtl>one two three four</bdo></p>", "", 100.0);
    let mut runs = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::TextRun && !b.text.trim().is_empty(), &mut runs);
    runs.sort_by(|a,b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    assert_eq!(runs.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["two", "one", "four", "three"]);
    let tree = layout("<p><bdo dir=rtl>one two</bdo></p>", "bdo { unicode-bidi: normal }", 500.0);
    let mut runs = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::TextRun && !b.text.trim().is_empty(), &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    assert_eq!(runs.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["one", "two"]);
    assert!(runs.iter().all(|b| b.props.bidi_overrides.is_empty()));
}

#[test]
fn bdo_direction_follows_author_css_and_css_override_applies_to_inline_spans() {
    let tree = layout("<p><bdo dir=rtl style='direction: LTR'>one two</bdo> <span>three four</span></p>", "span {direction: RTL; unicode-bidi: bidi-override}", 500.0);
    let mut runs = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::TextRun && !b.text.trim().is_empty(), &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    assert_eq!(runs.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["one", "two", "four", "three"]);
    assert_eq!(runs[0].props.bidi_overrides.last().unwrap().1, donnatella_layout::box_tree::Direction::Ltr);
    assert_eq!(runs[2].props.bidi_overrides.last().unwrap().1, donnatella_layout::box_tree::Direction::Rtl);
}

#[test]
fn wbr_wraps_only_at_a_real_opportunity_and_has_no_glyph() {
    let line_text = |markup, css| {
        let tree = layout(markup, css, 240.0);
        let mut lines = Vec::new();
        find_all(&tree.root, &|b| b.kind == BoxKind::Line, &mut lines);
        lines.iter().map(|line| {
            line.children.iter().map(|run| run.text.as_str()).collect::<String>()
        }).collect::<Vec<_>>()
    };
    let narrow = "p {width: 36px}";
    assert_eq!(line_text("<p><wbr>ab<wbr><span>cd</span><wbr>ef<wbr></p>", narrow), ["abcd", "ef"]);
    assert_eq!(line_text("<p>ab<span></span><b>cd</b>ef</p>", narrow), ["abcdef"]);
    assert_eq!(line_text("<p>ab<wbr>cd<wbr>ef</p>", "p {width: 0}"), ["ab", "cd", "ef"]);
    assert_eq!(line_text("<p>ab <wbr> cd</p>", ""), ["ab cd"]);
    assert_eq!(line_text("<p>ab <wbr> cd</p>", narrow), ["ab", "cd"]);
    assert_eq!(line_text("<p>abc<wbr>def</p>", "p {width: 36px;white-space:nowrap}"), ["abcdef"]);
    assert_eq!(line_text("<pre>abc<wbr>def</pre>", "pre {width: 36px}"), ["abcdef"]);
    assert_eq!(line_text("<pre>abc<wbr>def</pre>", "pre {width: 36px;white-space:pre-wrap}"), ["abc", "def"]);
    assert_eq!(line_text("<p>abc<wbr>def</p>", "p {width: 36px} wbr {display:none}"), ["abcdef"]);
    assert_eq!(line_text("<p>abc<wbr>def</p>", "p {width: 36px} wbr {display:block;float:left}"), ["abc", "def"]);
}

#[test]
fn break_spaces_keeps_spaces_and_newlines_through_display_contents() {
    let css = "section {width:24px} div {white-space:break-spaces} .contents {display:contents}";
    for class in ["", "contents"] {
        let html = format!("<section><div class='{class}'>abc  d\n ef<br>xx\u{2007}ああ\u{2007}あ</div></section>");
        let tree = layout(&html, css, 240.0);
        let mut lines = Vec::new();
        find_all(&tree.root, &|node| node.kind == BoxKind::Line, &mut lines);
        let texts: Vec<String> = lines.iter().map(|line| {
            line.children.iter().map(|item| item.text.as_str()).collect()
        }).collect();
        assert_eq!(texts, ["abc ", " d", " ef", "xx\u{2007}あ", "あ\u{2007}あ"], "{class}");
        assert_eq!(lines[0].children.iter().map(|run| run.width).sum::<f64>(), 32.0);
    }
}

#[test]
fn wbr_limits_min_content_width_in_html_and_xhtml() {
    let html = "<html xmlns='http://www.w3.org/1999/xhtml'><body><p id='a'>ab<wbr/>cde</p><p id='b'>ab<span/>cde</p><p id='c'>ab<wbr/>cde</p><p id='d'>ab<wbr/>cde</p></body></html>";
    let css = "body {display:grid;grid-template-columns:min-content min-content min-content max-content} p {margin:0} #c {white-space:nowrap}";
    // HTML's span is not void, so give the HTML version an explicit end tag.
    let html_document = donnatella_html::parse(&html.replace("<span/>", "<span></span>"));
    let xhtml_document = donnatella_xml::parse(html).unwrap();
    for document in [html_document, xhtml_document] {
        let tree = build_and_layout(&document, css, 240.0, &MockMetrics);
        let widths: Vec<_> = document.get_elements_by_tag_name("p").into_iter()
            .map(|id| find(&tree.root, &|b| b.element == Some(id)).unwrap().width)
            .collect();
        assert_eq!(widths, [24.0, 40.0, 40.0, 40.0]);
    }
}

#[test]
fn nobr_prevents_soft_wrap_in_html_and_xhtml_and_author_css_can_override() {
    let content = "<div id='normal' class='sample'>aa bb cc</div>\
                   <div id='nobr' class='sample'><nobr>aa <em>bb</em> cc</nobr></div>\
                   <div id='override' class='sample'><nobr>aa bb cc</nobr></div>\
                   <div id='spacing' class='sample'>aa <span> bb </span><nobr> cc </nobr><span> dd</span></div>";
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'><body>{content}</body></html>");
    let docs = [
        donnatella_html::parse(content),
        donnatella_html::parse_with_mode(content, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ];
    let css = ".sample { width:36px; font-size:16px; margin:0 } #override nobr { white-space:normal } #spacing { width:300px }";

    for doc in docs {
        let no_break = doc.get_elements_by_tag_name("nobr")[0];
        let override_node = doc.get_elements_by_tag_name("nobr")[1];
        let styles = donnatella_layout::style_document(&doc, css);
        assert_eq!(styles[&no_break].get("white-space"), Some("nowrap"));
        assert_eq!(styles[&override_node].get("white-space"), Some("normal"));

        let tree = build_and_layout(&doc, css, 240.0, &MockMetrics);
        let line_count = |id: &str| {
            let node = doc.get_element_by_id(id).unwrap();
            let block = find(&tree.root, &|b| b.element == Some(node)).unwrap();
            let mut lines = Vec::new();
            find_all(block, &|b| b.kind == BoxKind::Line, &mut lines);
            lines.len()
        };
        assert!(line_count("normal") > 1);
        assert_eq!(line_count("nobr"), 1);
        assert!(line_count("override") > 1);
        let spacing_node = doc.get_element_by_id("spacing").unwrap();
        let spacing = find(&tree.root, &|b| b.element == Some(spacing_node)).unwrap();
        let mut lines = Vec::new();
        find_all(spacing, &|b| b.kind == BoxKind::Line, &mut lines);
        let text: String = lines.iter().flat_map(|line| line.children.iter().map(|run| run.text.as_str())).collect();
        assert_eq!(text, "aa bb cc dd");
    }
}

#[test]
fn auto_block_width_honors_content_box_min_and_max() {
    let doc = donnatella_html::parse("<p>A</p><p>B</p><p>C</p>");
    let css = "body,p {margin:0} p {max-width:60px;padding:0 5px} p:nth-child(2) {min-width:80px} p:nth-child(3) {box-sizing:border-box; width:auto}";
    let tree = build_and_layout(&doc, css, 240.0, &MockMetrics);
    let widths: Vec<_> = doc.get_elements_by_tag_name("p").into_iter()
        .map(|id| find(&tree.root, &|node| node.element == Some(id)).unwrap().width)
        .collect();
    assert_eq!(widths, [70.0, 90.0, 60.0]);
}

#[test]
fn xhtml_transitional_isindex_head_and_body_render_without_dom_expansion() {
    for inside in ["head", "body"] {
        let head = if inside == "head" { "<isindex prompt='Search: '/>" } else { "" };
        let body = if inside == "body" { "<isindex prompt='Search: '/>" } else { "" };
        let source = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'x'><html xmlns='http://www.w3.org/1999/xhtml'><head>{head}</head><body>{body}</body></html>");
        let doc = donnatella_xml::parse(&source).unwrap();
        let node = doc.get_elements_by_tag_name("isindex")[0];
        let tree = build_and_layout(&doc, "", 400.0, &MockMetrics);
        assert!(find(&tree.root, &|b| b.text.contains("Search:")).is_some());
        let field = find(&tree.root, &|b| b.element == Some(node) && b.control_label.is_some()).unwrap();
        assert!(field.width > 0.0 && field.height > 0.0);
    }
}

#[test]
fn flex_fieldset_constraints_apply_when_wrapping_and_in_auto_height_columns() {
    let doc = donnatella_html::parse(
        "<div class='row'><fieldset id='wide'></fieldset><fieldset id='wrap'></fieldset></div>         <div class='column'><fieldset id='min'></fieldset><fieldset id='max'></fieldset></div>",
    );
    let tree = build_and_layout(&doc, "
        body { margin: 0 }
        fieldset { margin: 0; padding: 0; border: 0; width: 30px; height: 20px; min-width: 0 }
        .row { display: flex; width: 80px; flex-wrap: wrap }
        #wide { min-width: 60px }
        .column { display: flex; flex-direction: column }
        #min { height: 15px; min-height: 40px }
        #max { height: 50px; max-height: 10px }
    ", 400.0, &MockMetrics);
    let node = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|item| item.element == Some(element)).unwrap()
    };
    assert_eq!(node("wrap").y, node("wide").y + node("wide").height);
    assert_eq!(node("min").height, 40.0);
    assert_eq!(node("max").y, node("min").y + 40.0);
    assert_eq!(node("max").height, 10.0);
}

#[test]
fn xhtml_fieldset_flex_items_redistribute_after_min_max_clamping() {
    let doc = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body>\
         <div class='flex'><fieldset id='item'/></div>\
         <div class='flex'>some words <fieldset id='text'/></div>\
         <div class='flex'><fieldset id='grow-a' style='flex:5'/><fieldset id='grow-b' style='flex:3'/></div>\
         <div class='flex'><fieldset id='basis-a' style='width:33px;flex:2 auto'/><fieldset id='basis-b' style='width:13px;flex:3 auto'/></div>\
         <div class='flex'><fieldset id='shrink-a' style='width:150px;flex:1 4 auto'/><fieldset id='shrink-b' style='width:100px;flex:1 3 auto'/></div>\
         <div class='flex'><fieldset id='max-a' style='width:33px;flex:2 auto'/><fieldset id='max-b' style='width:13px;max-width:90px;flex:3 auto'/></div>\
         <div class='flex'><fieldset id='min-a' style='width:33px;flex:2 auto'/><fieldset id='min-b' style='width:13px;min-width:150px;flex:3 auto'/></div>\
         <div class='flex'><fieldset id='fraction-a' style='width:33px;flex:0.2 auto'/><fieldset id='fraction-b' style='width:13px;flex:0.2 auto'/></div>\
         <div class='flex'><fieldset id='clamp-a' style='width:33px;flex:2 auto'/><fieldset id='clamp-b' style='width:13px;min-width:150px;max-width:100px;flex:3 auto'/></div>\
         </body></html>",
    ).unwrap();
    let css = ".flex { display:flex; width:200px; margin:0; line-height:8px; justify-content:space-between } fieldset { min-width:0; width:10px; height:20px; border:1px dotted green; margin:0; padding:0 }";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let width = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap().width
    };
    for (id, expected) in [
        ("item", 12.0), ("text", 12.0),
        ("grow-a", 124.5), ("grow-b", 75.5),
        ("basis-a", 95.0), ("basis-b", 105.0),
        ("shrink-a", 116.0), ("shrink-b", 84.0),
        ("max-a", 108.0), ("max-b", 92.0),
        ("min-a", 48.0), ("min-b", 152.0),
        ("fraction-a", 65.0), ("fraction-b", 45.0),
        ("clamp-a", 48.0), ("clamp-b", 152.0),
    ] {
        assert!((width(id) - expected).abs() < 0.1, "{id}: {} != {expected}", width(id));
    }
}

#[test]
fn empty_nested_blocks_collapse_margins_inside_anonymous_table_cells() {
    let tree = layout(
        "<div id='table'>
           <div class='row'><div class='empty' style='width:100px'><div class='empty'></div></div>
             <div class='empty'></div></div>
           <div class='row'><div class='empty'></div></div>
           <div class='row'></div>
         </div>",
        "body {margin:0} #table {display:table; height:100px} .row {display:table-row}
         .empty {margin:50px 0}",
        400.0,
    );
    let mut rows = Vec::new();
    collect(&tree.root, &|b| b.kind == BoxKind::TableRow, &mut rows);
    assert_eq!(rows.iter().map(|row| row.height).collect::<Vec<_>>(), [50.0, 50.0, 0.0]);
}

#[test]
fn adjoining_siblings_share_the_strut_of_an_empty_block() {
    let doc = donnatella_html::parse(
        "<div id=frame><div id=before></div><div id=empty><div id=nested></div></div><div id=after></div></div>",
    );
    let tree = build_and_layout(
        &doc,
        "body {margin:0}
         #frame {border:1px solid}
         #before {height:10px; margin-bottom:12px}
         #empty {margin:20px 0 -8px}
         #nested {margin:30px 0 5px}
         #after {height:10px; margin-top:18px}",
        400.0,
        &MockMetrics,
    );
    let block = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
    };
    assert_eq!(block("empty").height, 0.0);
    assert_eq!(block("after").y - (block("before").y + block("before").height), 22.0);
}

#[test]
fn adjacent_nonempty_block_margins_collapse_for_all_signs() {
    for (bottom, top, expected) in [(16, 16, 16), (8, 24, 24), (-8, -16, -16), (20, -8, 12), (-20, 8, -12)] {
        let doc = donnatella_html::parse("<body><p id=a>A</p><p id=b>B</p><p id=c>C</p></body>");
        let css = format!("body {{ margin:0 }} p {{ margin:0; }} #a, #b {{ margin-bottom:{bottom}px }} #b, #c {{ margin-top:{top}px }}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let y = |id: &str| {
            let node = doc.get_element_by_id(id).unwrap();
            let b = find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap();
            (b.y, b.height)
        };
        let (a, ah) = y("a");
        let (b, bh) = y("b");
        let (c, _) = y("c");
        assert!((b - a - ah - f64::from(expected)).abs() < 0.01, "margins {bottom}, {top}");
        assert!((c - b - bh - f64::from(expected)).abs() < 0.01, "second pair {bottom}, {top}");
    }
}

#[test]
fn clear_without_clearance_still_allows_adjacent_margins_to_collapse() {
    let doc = donnatella_html::parse("<body><p id=a>A</p><p id=b>B</p></body>");
    let tree = build_and_layout(&doc, "body { margin:0 } p { margin: 0 } #a { margin-bottom: 10px } #b { margin-top: 20px; clear: both }", 400.0, &MockMetrics);
    let block = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
    };
    assert!((block("b").y - block("a").y - block("a").height - 20.0).abs() < 0.01);
}

#[test]
fn clearance_prevents_a_block_from_moving_above_a_float() {
    let doc = donnatella_html::parse("<body><div id=f></div><p id=a>A</p><p id=b>B</p></body>");
    let tree = build_and_layout(&doc, "body { margin:0 } #f { float:left; width:10px; height:100px } p { margin:0 } #a { margin-bottom:10px } #b { margin-top:20px; clear:both }", 400.0, &MockMetrics);
    let block = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
    };
    assert!(block("b").y >= block("f").y + block("f").height);
}

#[test]
fn xhtml_directionality_respects_namespaces_and_own_dir() {
    use donnatella_dom::Directionality::{Ltr, Rtl};
    let doc = donnatella_xml::parse(r#"<html xmlns='http://www.w3.org/1999/xhtml' xmlns:x='urn:other'><body dir='rtl'><bdi id='a'>abc</bdi><bdi id='b' dir='bad'>אב</bdi><span id='c' x:dir='ltr'>text</span><svg xmlns='http://www.w3.org/2000/svg' id='foreign' dir='ltr'/></body></html>"#).unwrap();
    for (id, expected) in [("a", Ltr), ("b", Rtl), ("c", Rtl), ("foreign", Rtl)] {
        assert_eq!(doc.directionality(doc.get_element_by_id(id).unwrap()), expected, "{id}");
    }
    let node = doc.get_element_by_id("b").unwrap();
    let styles = donnatella_css::compute_styles(&doc, "");
    assert_eq!(styles[&node].get("direction"), Some("rtl"));
    let tree = build_and_layout(&doc, "#b { display:block }", 400.0, &MockMetrics);
    let bdi = find(&tree.root, &|b| b.element == Some(node)).unwrap();
    assert!(bdi.props.direction_rtl);
}

#[test]
fn absolute_descendants_use_nearest_positioned_padding_box() {
    let doc = donnatella_html::parse("<div id=outer><div id=middle><div id=inner><span id=target></span></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;left:15px;top:10px;width:200px;height:100px;border:5px solid;padding:10px} #middle {margin:25px} #inner {margin:20px} #target {position:absolute;left:7px;top:11px;width:20px;height:10px}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    assert!((box_of("target").x - (box_of("outer").x + 5.0 + 7.0)).abs() < 0.01);
    assert!((box_of("target").y - (box_of("outer").y + 5.0 + 11.0)).abs() < 0.01);
    let target = box_of("target");
    assert_eq!(donnatella_layout::hit_test_visible_overflow(&tree.root, target.x + 1.0, target.y + 1.0), doc.get_element_by_id("target"));
}

#[test]
fn positioned_descendant_uses_nearest_ancestor_and_fixed_uses_viewport() {
    let doc = donnatella_html::parse("<div id=outer><div id=inner><div><i id=absolute></i><i id=fixed></i></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;left:40px;top:30px;width:220px;height:140px} #inner {position:relative;left:20px;top:10px;width:100px;height:60px;border:3px solid} #absolute {position:absolute;right:7px;bottom:9px;width:20px;height:10px} #fixed {position:fixed;left:3px;top:4px;width:8px;height:8px}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    let inner = box_of("inner"); let absolute = box_of("absolute"); let fixed = box_of("fixed");
    assert!((absolute.x - (inner.x + inner.width - 3.0 - 7.0 - absolute.width)).abs() < 0.01);
    assert!((absolute.y - (inner.y + inner.height - 3.0 - 9.0 - absolute.height)).abs() < 0.01);
    assert!((fixed.x - 3.0).abs() < 0.01 && (fixed.y - 4.0).abs() < 0.01);
}

#[test]
fn block_static_positions_follow_flow_with_auto_insets() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><div class=outer><div class=flow><div class=before></div>",
        "<div class=target id=normal></div><div class=target id=offset style='left:7%;top:2px'></div>",
        "<div class=after></div></div></div>",
        "<div class=outer dir=rtl><div class=flow><div class=before></div>",
        "<div class=target id=rtl style='direction:ltr'></div><div class=after></div></div></div>",
        "<div class=outer><div class=flow><div class=before></div>",
        "<div class=target id=fixed style='position:fixed'></div><div class=after></div></div></div>",
        "<div class=outer><div class=flow><div class=target id=first></div></div></div>",
    ));
    let css = "body { margin:0 }
        .outer { position:relative; width:220px; margin:12px 0 0 10px; border:3px solid; padding:7px; display:flow-root }
        .flow { margin:5px 18px 6px 11px; padding:9px; border:2px solid }
        .before { height:16px; margin:0 0 13px; position:relative; top:17px; left:12px }
        .after { height:8px; margin:25px 0 0 }
        .target { position:absolute; width:35px; height:9px; margin:4px 6px 0 5px }";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    for (id, x, y) in [
        ("normal", 47.0, 71.0), ("offset", 34.38, 21.0), ("rtl", 170.0, 185.0),
        ("fixed", 47.0, 299.0), ("first", 47.0, 384.0),
    ] {
        let node = doc.get_element_by_id(id).unwrap();
        let child = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        assert!((child.x - x).abs() < 0.01 && (child.y - y).abs() < 0.01,
            "{id}: expected ({x}, {y}), got ({}, {})", child.x, child.y);
    }
}

#[test]
fn absolute_bottom_and_percentages_use_auto_height_positioned_ancestor() {
    let doc = donnatella_html::parse("<div id=outer><div id=flow><div id=target></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;width:200px;border:5px solid;padding:10px} #flow {height:80px} #target {position:absolute;left:10%;bottom:10%;width:20%;height:25%}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    let outer = box_of("outer"); let target = box_of("target");
    let cw = outer.width - 10.0; let ch = outer.height - 10.0;
    assert!((target.x - (outer.x + 5.0 + cw * 0.1)).abs() < 0.01);
    assert!((target.width - cw * 0.2).abs() < 0.01);
    assert!((target.height - ch * 0.25).abs() < 0.01);
    assert!((target.y - (outer.y + 5.0 + ch * 0.9 - target.height)).abs() < 0.01);
}

#[test]
fn absolute_top_bottom_gives_flex_a_definite_height() {
    let doc = donnatella_html::parse("<div id=outer><div id=flex><div id=item></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;width:300px;height:200px} #flex {display:flex;position:absolute;top:0;bottom:0}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    assert_eq!(box_of("flex").height, 200.0);
    assert_eq!(box_of("item").height, 200.0);
    assert!(box_of("flex").props.height.is_none(), "the computed auto height is restored after layout");
}

#[test]
fn flex_static_positions_use_its_content_box_only_on_auto_inset_axes() {
    let doc = donnatella_html::parse(r#"
        <!doctype html>
        <div class=frame><div class=flex><div class=flow></div>
            <div class=target id=bottom style="bottom:9px;left:auto;right:auto"></div>
        </div></div>
        <div class=frame><div class=flex style="position:static;flex-direction:row-reverse;justify-content:flex-start;align-items:flex-end">
            <div class=flow></div><div class=target id=outer></div>
        </div></div>
        <div class=frame><div class=flex style="direction:rtl;flex-direction:column;justify-content:flex-end;align-items:flex-start">
            <div class=target id=right style="align-self:center;right:24px"></div>
        </div></div>
        <div class=frame><div class=flex style="flex-direction:column-reverse;justify-content:start;align-items:flex-end">
            <img class=target id=fixed alt="" style="position:fixed;align-self:flex-start">
        </div></div>
        <div class=frame><div class=flex style="writing-mode:vertical-rl;direction:rtl;justify-content:flex-start;align-items:flex-end">
            <div class=target id=vertical></div>
        </div></div>
        <div class=frame><div class=flex style="flex-wrap:wrap-reverse;justify-content:space-between">
            <div class=target id=logical style="align-self:start"></div>
        </div></div>
        <div class=frame><div class=flex style="flex-wrap:wrap-reverse;justify-content:space-around">
            <div class=target id=wrap style="align-self:flex-start"></div>
        </div></div>
        <div class=frame><div class=flex style="height:auto;min-height:100px;width:100px;flex-direction:column">
            <div class=flow></div><div class=target id=overflow style="width:200px"></div>
        </div></div>
    "#);
    let css = "body { margin:0 }
        .frame { position:relative; margin-left:25px; width:400px; height:200px }
        .flex { display:flex; position:relative; margin-left:10px; width:200px; height:100px;
                padding:7px 12px 5px 8px; border:3px solid; align-items:center; justify-content:center }
        .flow { width:80px; height:40px }
        .target { position:absolute; width:30px; height:20px; margin:2px 6px 4px 10px; border:2px solid }";
    let tree = build_and_layout(&doc, css, 600.0, &MockMetrics);
    for (id, x, y, width) in [
        ("bottom", 96.0, 78.0, 34.0),
        ("outer", 171.0, 82.0, 34.0),
        ("right", 159.0, 82.0, 34.0),
        ("fixed", 21.0, 12.0, 34.0),
        ("vertical", 21.0, 82.0, 34.0),
        ("logical", 21.0, 12.0, 34.0),
        ("wrap", 96.0, 82.0, 34.0),
        ("overflow", -39.0, 47.0, 204.0),
    ] {
        let node = doc.get_element_by_id(id).unwrap();
        let parent = doc.parent(node).unwrap();
        let target = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        let flex = find(&tree.root, &|b| b.element == Some(parent)).unwrap();
        assert_eq!([target.x - flex.x, target.y - flex.y, target.width, target.height], [x, y, width, 24.0], "{id}");
    }
}

#[test]
fn flex_static_safe_alignment_only_adjusts_cross_axis_overflow() {
    let doc = donnatella_html::parse(r#"
        <!doctype html>
        <div class=flex><div id=fits class=target style="height:25px;align-self:safe end"></div></div>
        <div class=flex><div id=safe class=target style="align-self:safe center"></div></div>
        <div class=flex><div id=unsafe class=target style="align-self:unsafe center"></div></div>
        <div class=flex><div id=explicit class=target style="align-self:safe center;bottom:10px"></div></div>
        <div class=frame><div class=static><div id=outer class=wide></div></div></div>
        <div class=frame><div class=static><div id=oversized class=wide style="width:225px"></div></div></div>
        <div class=frame><div class=static style="writing-mode:vertical-rl;flex-direction:row">
            <div id=orthogonal class=wide style="width:225px"></div>
        </div></div>
    "#);
    let css = "body { margin:0 }
        .flex { position:relative; display:flex; width:50px; height:50px;
                padding:3px 9px 15px 20px; border:3px solid }
        .target { position:absolute; width:75px; height:80px; margin:2px 4px 3px 5px }
        .frame { position:relative; width:200px; border:3px solid }
        .static { display:flex; flex-direction:column; width:50px; height:50px;
                  margin-left:125px; border:3px solid }
        .wide { position:absolute; width:60px; height:40px; border:2px dotted; align-self:safe center }";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    for (id, x, y) in [
        ("fits", 28.0, 28.0),
        ("safe", 28.0, 5.0),
        ("unsafe", 28.0, -9.5),
        ("explicit", 28.0, -22.0),
        ("outer", -4.0, 3.0),
        ("oversized", -19.0, 3.0),
        ("orthogonal", -86.5, 3.0),
    ] {
        let node = doc.get_element_by_id(id).unwrap();
        let target = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        let parent = doc.parent(node).unwrap();
        let flex = find(&tree.root, &|b| b.element == Some(parent)).unwrap();
        assert_eq!((target.x - flex.x, target.y - flex.y), (x, y), "{id}");
    }
}

#[test]
fn absolute_descendants_cross_static_flex_grid_and_table_boxes() {
    for (markup, css) in [
        ("<div id=outer><div id=container><div><i id=target></i></div></div></div>", "#container {display:flex}"),
        ("<div id=outer><div id=container><div><i id=target></i></div></div></div>", "#container {display:grid}"),
        ("<div id=outer><table id=container><tr><td><div><i id=target></i></div></td></tr></table></div>", "table {border-spacing:0} td {padding:0}"),
    ] {
        let doc = donnatella_html::parse(markup);
        let css = format!("body {{margin:0}} #outer {{position:relative;left:17px;top:13px;width:200px;height:120px;border:4px solid}} #target {{position:absolute;left:8px;top:9px;width:12px;height:10px}} {css}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
        assert!((box_of("target").x - (box_of("outer").x + 12.0)).abs() < 0.01, "{markup}");
        assert!((box_of("target").y - (box_of("outer").y + 13.0)).abs() < 0.01, "{markup}");
    }
}

#[test]
fn positioned_flex_and_grid_containers_bound_direct_and_nested_absolute_boxes() {
    for display in ["flex", "grid"] {
        let doc = donnatella_html::parse("<div id=outer><div id=mid><i id=nested></i></div><i id=direct></i></div>");
        let css = format!("body {{margin:0}} #outer {{display:{display};position:relative;left:17px;top:13px;width:200px;height:120px;border:4px solid}} #nested, #direct {{position:absolute;right:8px;bottom:9px;width:12px;height:10px}}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
        let outer = box_of("outer");
        for id in ["nested", "direct"] {
            let child = box_of(id);
            assert!((child.x - (outer.x + outer.width - 4.0 - 8.0 - child.width)).abs() < 0.01, "{display} {id} x");
            assert!((child.y - (outer.y + outer.height - 4.0 - 9.0 - child.height)).abs() < 0.01, "{display} {id} y");
        }
    }
}

#[test]
fn nested_absolute_boxes_establish_their_own_containing_block_in_rtl() {
    let doc = donnatella_html::parse("<div id=outer dir=rtl><div><div id=parent><div><i id=child></i></div></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;left:30px;top:20px;width:200px;height:120px} #parent {position:absolute;left:12px;top:14px;width:80px;height:40px;border:3px solid} #child {position:absolute;right:7px;bottom:5px;width:10px;height:8px}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    let (outer, parent, child) = (box_of("outer"), box_of("parent"), box_of("child"));
    assert!((parent.x - (outer.x + 12.0)).abs() < 0.01);
    assert!((parent.y - (outer.y + 14.0)).abs() < 0.01);
    assert!((child.x - (parent.x + parent.width - 3.0 - 7.0 - child.width)).abs() < 0.01);
    assert!((child.y - (parent.y + parent.height - 3.0 - 5.0 - child.height)).abs() < 0.01);
}

#[test]
fn fixed_percentages_and_descendant_absolute_use_distinct_containing_blocks() {
    let doc = donnatella_html::parse("<div id=outer><div><div id=fixed><div><i id=inner></i></div></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;left:30px;top:20px;width:150px;height:100px} #fixed {position:fixed;right:10px;bottom:20px;width:20%;height:10%} #inner {position:absolute;right:7px;bottom:5px;width:10px;height:8px}";
    let tree = donnatella_layout::build_and_layout_vh(&doc, css, 400.0, Some(300.0), &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    let (fixed, inner) = (box_of("fixed"), box_of("inner"));
    assert!((fixed.x - 310.0).abs() < 0.01 && (fixed.y - 250.0).abs() < 0.01);
    assert!((fixed.width - 80.0).abs() < 0.01 && (fixed.height - 30.0).abs() < 0.01);
    assert!((inner.x - (fixed.x + fixed.width - 7.0 - inner.width)).abs() < 0.01);
    assert!((inner.y - (fixed.y + fixed.height - 5.0 - inner.height)).abs() < 0.01);
}

#[test]
fn absolute_right_bottom_uses_the_final_border_box_and_margins() {
    let doc = donnatella_html::parse("<div id=outer><div><div id=target>content</div></div></div>");
    let css = "body {margin:0} #outer {position:relative;width:200px;height:100px;border:5px solid} #target {position:absolute;right:7px;bottom:9px;width:20px;padding:3px;border:2px solid;margin:4px}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    let (outer, target) = (box_of("outer"), box_of("target"));
    assert!((target.x - (outer.x + outer.width - 5.0 - 7.0 - 4.0 - target.width)).abs() < 0.01, "x={} width={}", target.x, target.width);
    assert!((target.y - (outer.y + outer.height - 5.0 - 9.0 - 4.0 - target.height)).abs() < 0.01, "y={} height={}", target.y, target.height);
}

#[test]
fn absolute_top_left_applies_margin_once() {
    let doc = donnatella_html::parse("<div id=outer><div><div id=target></div></div></div>");
    let css = "body {margin:0} #outer {position:relative;width:200px;height:100px;border:5px solid} #target {position:absolute;left:7px;top:9px;width:20px;height:10px;margin:4px;border:2px solid}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
    let (outer, target) = (box_of("outer"), box_of("target"));
    assert!((target.x - (outer.x + 5.0 + 7.0 + 4.0)).abs() < 0.01);
    assert!((target.y - (outer.y + 5.0 + 9.0 + 4.0)).abs() < 0.01);
}

#[test]
fn positioned_table_and_cell_contain_nested_absolute_descendants() {
    for positioned in ["table", "cell"] {
        let doc = donnatella_html::parse("<table id=table><tr><td id=cell><div><i id=target></i></div></td></tr></table>");
        let css = format!("body {{margin:0}} table {{width:200px;height:100px;border-spacing:0;border:3px solid}} td {{padding:0;border:2px solid}} #{positioned} {{position:relative}} #target {{position:absolute;right:7px;bottom:5px;width:10px;height:8px}}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let box_of = |id: &str| { let node = doc.get_element_by_id(id).unwrap(); find(&tree.root, &|b| b.element == Some(node)).unwrap() };
        let ancestor = box_of(positioned); let target = box_of("target");
        let border = if positioned == "table" { 3.0 } else { 2.0 };
        assert!((target.x - (ancestor.x + ancestor.width - border - 7.0 - target.width)).abs() < 0.01, "{positioned} x");
        assert!((target.y - (ancestor.y + ancestor.height - border - 5.0 - target.height)).abs() < 0.01, "{positioned} y");
    }
}

#[test]
fn visible_overflow_hit_testing_respects_clipped_positioned_ancestor() {
    let doc = donnatella_html::parse("<div id=outer><div id=clip><i id=target></i></div></div>");
    let css = "body {margin:0} #outer {width:100px;height:80px} #clip {position:relative;width:10px;height:10px;overflow:hidden} #target {position:absolute;left:20px;top:1px;width:10px;height:8px}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let id = doc.get_element_by_id("target").unwrap();
    let target = find(&tree.root, &|b| b.element == Some(id)).unwrap();
    assert_ne!(donnatella_layout::hit_test_visible_overflow(&tree.root, target.x + 1.0, target.y + 1.0), Some(id));
}

#[test]
fn text_runs_with_different_font_baselines_align_without_overlapping_next_line() {
    use donnatella_css::FontSpec;
    use donnatella_layout::{FontMetrics, build_and_layout};
    struct ScriptMetrics;
    impl FontMetrics for ScriptMetrics {
        fn text_width(&self, text: &str, _: &FontSpec) -> f64 { text.chars().count() as f64 * 8.0 }
        fn natural_line_height(&self, _: &FontSpec) -> f64 { 20.0 }
        fn text_baseline(&self, text: &str, _: &FontSpec) -> f64 {
            match text { "A" => 10.0, "B" => 16.0, _ => 12.0 }
        }
    }
    let doc = donnatella_html::parse("<div>A<span>B</span><br>C</div>");
    let tree = build_and_layout(&doc, "body {margin:0}", 400.0, &ScriptMetrics);
    let find_run = |text: &str| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let (a, b, c) = (find_run("A"), find_run("B"), find_run("C"));
    assert!((a.y + ScriptMetrics.text_baseline("A", &a.props.font) - b.y - ScriptMetrics.text_baseline("B", &b.props.font)).abs() < 0.01);
    assert!(a.y + a.height <= c.y + 0.01);
    assert!(b.y + b.height <= c.y + 0.01);
}

#[test]
fn nested_block_wrapper_margins_join_the_first_and_last_child() {
    let doc = donnatella_html::parse(
        "<body><p id=before>Before</p><div id=outer><section id=inner>\n<p id=child>Child</p>\n</section></div><p id=after>After</p></body>",
    );
    // Top strut: max(10, 24) + min(-6, -8) = 16.
    // Bottom strut: max(20, 14) + min(-7, -12) = 8.
    let css = "body,p,section,div{margin:0}
        #before{margin-bottom:10px} #outer{margin-top:-6px;margin-bottom:20px}
        #inner{width:100px;margin-top:24px;margin-bottom:-7px}
        #child{margin-top:-8%;margin-bottom:-12%} #after{margin-top:14px}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let item = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
    };
    let before = item("before");
    let outer = item("outer");
    let inner = item("inner");
    let child = item("child");
    let after = item("after");
    assert_eq!(outer.y, inner.y);
    assert_eq!(inner.y, child.y);
    assert!((child.y - before.y - before.height - 16.0).abs() < 0.01);
    assert!((after.y - child.y - child.height - 8.0).abs() < 0.01);
    assert_eq!(outer.height, child.height);
}

#[test]
fn block_wrapper_edges_respect_padding_border_height_and_new_contexts() {
    for (style, top, bottom) in [
        ("padding-top:3px; border-bottom:2px solid", 23.0, 32.0),
        ("height:100px", 0.0, 0.0),
        ("min-height:1px", 0.0, 30.0),
        ("display:flow-root", 20.0, 30.0),
        ("overflow-x:auto", 20.0, 30.0),
        ("overflow:clip", 0.0, 0.0),
    ] {
        let doc = donnatella_html::parse("<body><div id=wrapper><p id=child>Child</p></div></body>");
        let css = format!("body,#wrapper,p{{margin:0}} #wrapper{{{style}}} #child{{margin:20px 0 30px}}");
        let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
        let item = |id: &str| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
        };
        let wrapper = item("wrapper");
        let child = item("child");
        assert!((child.y - wrapper.y - top).abs() < 0.01, "{style}");
        if style == "height:100px" {
            assert_eq!(wrapper.height, 100.0);
        } else {
            assert!((wrapper.y + wrapper.height - child.y - child.height - bottom).abs() < 0.01, "{style}");
        }
    }
}

#[test]
fn first_child_clearance_cannot_collapse_through_its_wrapper() {
    let doc = donnatella_html::parse("<body><aside id=float></aside><div id=wrapper><p id=child>Child</p></div></body>");
    let css = "body,#wrapper,p{margin:0} aside{float:left;width:25px;height:60px}
        #child{clear:left;margin-top:20px}";
    let tree = build_and_layout(&doc, css, 300.0, &MockMetrics);
    let item = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
    };
    assert_eq!(item("wrapper").y, 0.0);
    assert!(item("child").y >= item("float").y + item("float").height);
}

#[test]
fn flex_and_grid_items_keep_their_children_inside_their_margin_edges() {
    for display in ["flex", "grid"] {
        let doc = donnatella_html::parse("<body><main><div id=item><p id=child>Child</p></div></main></body>");
        let css = format!("body,main,div,p{{margin:0}} main{{display:{display};align-items:start}}
            #child{{margin:20px 0 30px}}");
        let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
        let item = |id: &str| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node) && b.kind == BoxKind::Block).unwrap()
        };
        let wrapper = item("item");
        let child = item("child");
        assert!((child.y - wrapper.y - 20.0).abs() < 0.01, "{display}");
        assert!((wrapper.y + wrapper.height - child.y - child.height - 30.0).abs() < 0.01, "{display}");
    }
}

#[test]
fn details_content_box_styles_only_the_disclosure_content() {
    let mut doc = donnatella_html::parse(
        r#"<details id="details" open data-label="prefix">
             <div id="content">Body</div><summary id="summary">Summary</summary>
           </details>"#,
    );
    let css = r#"
        details::details-content { padding: 10px; background: lime; color: blue }
        details::details-content::before { content: attr(data-label, "fallback") }
        details::details-content::after { content: attr(data-missing, "suffix") }
    "#;
    let details = doc.get_element_by_id("details").unwrap();
    let summary = doc.get_element_by_id("summary").unwrap();
    let content = doc.get_element_by_id("content").unwrap();
    let assert_content = |tree: &donnatella_layout::BoxTree, open: bool| {
        let wrapper = find(&tree.root, &|b| b.element.is_none() && b.paint_origin() == Some(details)
            && b.props.background == Some(donnatella_css::parse_color(
                &donnatella_css::Tokenizer::tokenize("lime")
            ).unwrap())).unwrap();
        let summary_box = find(&tree.root, &|b| b.element == Some(summary)).unwrap();
        assert!(find(wrapper, &|b| b.element == Some(summary)).is_none());
        assert!(summary_box.y < wrapper.y);
        assert!(wrapper.height >= 20.0);
        for text in ["prefix", "suffix", "Body"] {
            assert_eq!(find(wrapper, &|b| b.text == text).is_some(), open, "{text}");
        }
        if open {
            let body = find(wrapper, &|b| b.element == Some(content)).unwrap();
            assert_eq!(body.x, wrapper.x + 10.0);
            assert_eq!(body.props.color, donnatella_css::parse_color(
                &donnatella_css::Tokenizer::tokenize("blue")
            ).unwrap());
        }
    };
    assert_content(&build_and_layout(&doc, css, 320.0, &MockMetrics), true);
    doc.remove_attribute(details, "open");
    assert_content(&build_and_layout(&doc, css, 320.0, &MockMetrics), false);
}

#[test]
fn display_contents_unboxes_details_and_summary() {
    let doc = donnatella_html::parse(
        "<!doctype html><p>You should see the word PASS below.</p>\
         P<details open><summary>A</summary><span>S</span></details>S",
    );
    let css = "details, summary { all: initial; border: 10px solid red; display: contents }\
               details::details-content { display: contents }";
    let details = doc.get_elements_by_tag_name("details")[0];
    let summary = doc.get_elements_by_tag_name("summary")[0];
    let styles = donnatella_layout::style_document(&doc, css);
    assert_eq!(styles[&details].get("display"), Some("contents"));
    assert_eq!(styles[&summary].get("display"), Some("contents"));

    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    assert!(find(&tree.root, &|b| b.element == Some(details)).is_none());
    assert!(find(&tree.root, &|b| b.element == Some(summary)).is_none());
    let text = |value| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == value).unwrap();
    let [p, a, middle_s] = [text("P"), text("A"), text("S")];
    let trailing_s = find(&tree.root, &|b| {
        b.kind == BoxKind::TextRun && b.text == "S" && b.x > middle_s.x
    }).unwrap();
    assert!(p.y == a.y && a.y == middle_s.y && middle_s.y == trailing_s.y);
    assert!(p.x + p.width <= a.x);
    assert!(a.x + a.width <= middle_s.x);
    assert!(middle_s.x + middle_s.width <= trailing_s.x);
}

#[test]
fn author_display_overrides_ua_except_hidden_input_state() {
    let doc = donnatella_html::parse(
        "<input id=ordinary><input id=secret type=hidden><div id=hidden hidden></div>",
    );
    let css = "input { display: block } input[type=hidden] { display: block } #hidden { display: block }";
    let ordinary = doc.get_element_by_id("ordinary").unwrap();
    let secret = doc.get_element_by_id("secret").unwrap();
    let hidden = doc.get_element_by_id("hidden").unwrap();

    let styles = donnatella_layout::style_document(&doc, css);
    assert_eq!(styles[&ordinary].get("display"), Some("block"));
    assert_eq!(styles[&secret].get("display"), Some("none"));
    assert_eq!(styles[&hidden].get("display"), Some("block"));

    let tree = build_and_layout(&doc, css, 320.0, &MockMetrics);
    assert!(find(&tree.root, &|b| b.element == Some(ordinary)).is_some());
    assert!(find(&tree.root, &|b| b.element == Some(secret)).is_none());
    assert!(find(&tree.root, &|b| b.element == Some(hidden)).is_some());
}

#[test]
fn flex_gaps_are_reserved_before_flexing_and_justifying() {
    let tree = layout(
        "<div class=row><div></div><div></div><div></div></div>
         <div class=column><div></div><div></div><div></div></div>",
        ".row, .column { display:flex; width:220px }
         .row { column-gap:99px; gap:normal 10%; justify-content:space-between }
         .row div { flex:1 0 40px; height:10px }
         .column { flex-direction:column-reverse; row-gap:10px }
         .column div { height:20px }",
        400.0,
    );
    let row = flex_container(&tree);
    assert!((row.children[0].width - (220.0 - 44.0) / 3.0).abs() < 0.01);
    for pair in row.children.windows(2) {
        assert!((pair[1].x - pair[0].x - pair[0].width - 22.0).abs() < 0.01);
    }
    let column = find(&tree.root, &|b| b.props.flex_direction == donnatella_layout::box_tree::FlexDirection::ColumnReverse)
        .unwrap();
    assert_eq!(column.height, 80.0);
    assert_eq!(column.children.iter().map(|item| item.y - column.y).collect::<Vec<_>>(), vec![60.0, 30.0, 0.0]);
}

#[test]
fn flex_wrapping_uses_item_and_line_gaps_on_both_axes() {
    let tree = layout(
        "<div class=f><div></div><div></div><div></div></div>",
        ".f { display:flex; flex-flow:wrap-reverse row; width:200px; gap:7px 1px }
         .f div { flex:0 0 100px; height:10px }",
        400.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.height, 44.0);
    assert_eq!(f.children.iter().map(|item| item.x - f.x).collect::<Vec<_>>(), vec![0.0, 0.0, 0.0]);
    assert_eq!(f.children.iter().map(|item| item.y - f.y).collect::<Vec<_>>(), vec![34.0, 17.0, 0.0]);
}

#[test]
fn vertical_flex_directions_and_wrapping_use_logical_axes() {
    let doc = donnatella_html::parse(
        "<div id=row><i></i><i></i><i></i></div>
         <div id=column><i></i><i></i></div>
         <div id=wrap><i></i><i></i><i></i></div>",
    );
    let css = "
        body { margin: 0 }
        body > div { display: flex; width: 100px; height: 80px;
                     align-items: flex-start; gap: 10% 12.5% }
        i { display: block; flex: none; width: 20px; height: 20px }
        #row { writing-mode: vertical-rl; direction: rtl }
        #column { writing-mode: sideways-lr; flex-direction: column-reverse }
        #wrap { writing-mode: vertical-rl; flex-flow: row wrap-reverse;
                align-content: flex-start; height: 60px; gap: 10px 5px }
    ";
    let tree = build_and_layout(&doc, css, 320.0, &MockMetrics);
    let offsets = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        let flex = find(&tree.root, &|b| b.element == Some(element)).unwrap();
        flex.children.iter().map(|item| (item.x - flex.x, item.y - flex.y)).collect::<Vec<_>>()
    };
    assert_eq!(offsets("row"), [(80.0, 60.0), (80.0, 30.0), (80.0, 0.0)]);
    assert_eq!(offsets("column"), [(80.0, 60.0), (50.0, 60.0)]);
    assert_eq!(offsets("wrap"), [(0.0, 0.0), (0.0, 25.0), (30.0, 0.0)]);
}

#[test]
fn vertical_flex_fieldset_keeps_the_rendered_legend_outside_item_layout() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=row><legend id=legend></legend><i id=first></i><i id=second></i></fieldset>
         <fieldset id=column><legend hidden></legend><i id=hidden_first></i><i id=hidden_second></i></fieldset>
         <fieldset id=minimum><legend></legend><i></i><i></i></fieldset>",
    );
    let css = "
        body { margin: 0 }
        fieldset { display: flex; writing-mode: vertical-rl; border: 4px solid;
                   margin: 0; padding: 6px 8px 10px 12px; align-items: flex-start; gap: 7px 9px }
        #row, #column { width: 120px; height: 70px; min-inline-size: 0 }
        #column { display: inline-flex; flex-direction: column }
        #minimum { height: 25px }
        legend { width: 16px; height: 40px; margin: 0; padding: 0 }
        i { display: block; flex: none; width: 22px; height: 30px }
        i + i { width: 25px; height: 35px }
    ";
    let tree = build_and_layout(&doc, css, 320.0, &MockMetrics);
    let item = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(element)).unwrap()
    };
    let offset = |id, fieldset| {
        let child = item(id);
        let origin = item(fieldset);
        (child.x - origin.x, child.y - origin.y)
    };
    assert_eq!(offset("legend", "row"), (132.0, 10.0));
    assert_eq!(offset("first", "row"), (102.0, 10.0));
    assert_eq!(offset("second", "row"), (99.0, 49.0));
    assert_eq!(offset("hidden_first", "column"), (114.0, 10.0));
    assert_eq!(offset("hidden_second", "column"), (82.0, 10.0));
    assert_eq!((item("minimum").width, item("minimum").height), (65.0, 98.0));
}

#[test]
fn orthogonal_flex_auto_width_follows_items_and_wrapped_lines() {
    let doc = donnatella_html::parse(
        "<div id=row><i></i><i></i><i></i></div>
         <div id=column><i></i><i></i><i></i></div>
         <div id=wrap><i></i><i></i><i></i></div>
         <div id=percentage><i></i></div>",
    );
    let css = "
        body { margin: 0 }
        body > div { display: flex; writing-mode: vertical-rl;
                     align-items: flex-start; gap: 7px 9px }
        i { display: block; flex: none; width: 20px; height: 30px }
        i + i { width: 24px }
        i + i + i { width: 28px }
        #column { display: inline-flex; flex-direction: column }
        #wrap { height: 65px; flex-wrap: wrap }
        #percentage { width: 50% }
    ";
    let tree = build_and_layout(&doc, css, 320.0, &MockMetrics);
    let item = |id| {
        let element = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(element)).unwrap()
    };
    assert_eq!((item("row").width, item("row").height), (28.0, 108.0));
    assert_eq!((item("column").width, item("column").height), (86.0, 30.0));
    assert_eq!((item("wrap").width, item("wrap").height), (86.0, 65.0));
    assert_eq!(item("percentage").width, 160.0);
}

#[test]
fn oversized_flex_gap_overflows_without_negative_item_widths() {
    let tree = layout(
        "<div class=f><div></div><div></div></div>",
        ".f { display:flex; width:40px; column-gap:80px } .f div { width:20px; height:10px }",
        400.0,
    );
    let f = flex_container(&tree);
    assert_eq!(f.children[0].width, 0.0);
    assert_eq!(f.children[1].width, 0.0);
    assert_eq!(f.children[1].x - f.children[0].x, 80.0);
}

#[test]
fn horizontal_logical_sizes_and_margins_position_rtl_flex_items() {
    let tree = layout(
        "<div dir=rtl class=f><div></div><div></div></div>",
        ".f { display: flex; inline-size: 100px; column-gap: 10px }
         .f div { inline-size: 20px; block-size: 30px; margin-inline-start: 5px }",
        300.0,
    );
    let f = flex_container(&tree);
    assert_eq!((f.width, f.height), (100.0, 30.0));
    assert_eq!(f.children[0].x - f.x, 75.0);
    assert_eq!(f.children[1].x - f.x, 40.0);
}

#[test]
fn shadow_layout_composes_named_slots_and_scopes_inline_styles() {
    let doc = donnatella_html::parse(
        "<!doctype html><div id=host class=panel><template shadowrootmode=open>
            <style>
                :host(.panel) > section { padding-left: 24px }
                :host { padding-top: 10px; padding-bottom: 12px !important }
                .private { display: inline }
                slot { font-size: 20px }
                slot::slotted(.assigned) { font-size: 30px }
            </style>
            <section id=section><span class=private>SHADOW</span>
                <slot name=chosen><span>HIDDEN FALLBACK</span></slot>
                <slot name=empty>VISIBLE FALLBACK</slot>
            </section>
        </template><span class=assigned slot=chosen>ASSIGNED</span>
        <span>UNASSIGNED</span></div><span class=private>OUTSIDE</span>",
    );
    let tree = build_and_layout(
        &doc,
        ".private { display: none } #host { padding-top: 4px; padding-bottom: 2px !important }",
        500.0,
        &MockMetrics,
    );
    let host = doc.get_element_by_id("host").unwrap();
    let root = doc.shadow_root(host).unwrap().node;
    let section = doc.get_element_by_id_in_tree(root, "section").unwrap();
    let host_box = find(&tree.root, &|node| node.element == Some(host)).unwrap();
    let section_box = find(&tree.root, &|node| node.element == Some(section)).unwrap();
    use donnatella_css::Length;
    assert_eq!(section_box.props.padding[3], Length::Px(24.0));
    assert_eq!(host_box.props.padding[0], Length::Px(4.0));
    assert_eq!(host_box.props.padding[2], Length::Px(12.0));

    for (text, font_size) in [("SHADOW", 16.0), ("ASSIGNED", 30.0), ("VISIBLE", 20.0)] {
        let run = find(&tree.root, &|node| node.text.split_whitespace().any(|word| word == text)).unwrap();
        assert_eq!(run.props.font.size_px, font_size, "{text}");
    }
    for text in ["HIDDEN", "UNASSIGNED", "OUTSIDE"] {
        assert!(find(&tree.root, &|node| node.text.contains(text)).is_none(), "{text}");
    }
}

#[test]
fn text_inline_elements_and_controls_survive_as_grid_items() {
    let tree = layout(
        "<div id=g>\n  plain <b>bold</b>\n  <textarea></textarea>\n  <input>\n</div>",
        "#g { display: grid }",
        400.0,
    );
    let text = |t: &'static str| {
        find(&tree.root, &move |b: &BoxNode| b.kind == BoxKind::TextRun && b.text.contains(t)).is_some()
    };
    assert!(text("plain") && text("bold"));
    for name in ["textarea", "input"] {
        let doc = donnatella_html::parse("<div id=g>\n  plain <b>bold</b>\n  <textarea></textarea>\n  <input>\n</div>");
        let node = doc.get_elements_by_tag_name(name)[0];
        let found = find(&tree.root, &move |b: &BoxNode| b.element == Some(node) && b.kind == BoxKind::Replaced);
        assert!(found.is_some_and(|b| b.width > 0.0 && b.height > 0.0), "{name}");
    }
    let grid = find(&tree.root, &|b| b.props.display == donnatella_layout::Display::Grid).unwrap();
    // text, bold, textarea and input: white space makes no item of its own
    assert_eq!(grid.children.len(), 4);
}

#[test]
fn auto_margins_center_a_positioned_box_between_its_offsets() {
    for position in ["absolute", "fixed"] {
        let css = format!(
            "body {{ margin: 0 }} div {{ position: {position}; left: 0; right: 0; margin: 0 auto; max-width: 200px; width: 90% }}"
        );
        let tree = layout("<div>x</div>", &css, 1000.0);
        let div = find(&tree.root, &|b| b.props.position != donnatella_layout::Position::Static).unwrap();
        assert_eq!((div.x, div.width), (400.0, 200.0), "{position}");
    }
}

#[test]
fn grid_items_keep_their_text_after_being_measured() {
    let tree = layout(
        "<div id=g><div>in a <b>div</b></div>direct</div>",
        "#g { display: grid }",
        400.0,
    );
    for word in ["in", "div", "direct"] {
        let run = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text.contains(word));
        assert!(run.is_some(), "{word}");
    }
}

#[test]
fn auto_grid_columns_share_the_container_width() {
    for (columns, expected) in [("none", vec![400.0]), ("100px auto auto", vec![100.0, 150.0, 150.0])] {
        let tree = layout(
            "<div id=g><div>a</div><div>b</div><div>c</div></div>",
            &format!("body {{ margin: 0 }} #g {{ display: grid; grid-template-columns: {columns} }}"),
            400.0,
        );
        let grid = find(&tree.root, &|b| b.props.display == donnatella_layout::Display::Grid).unwrap();
        let widths: Vec<f64> = grid.children.iter().take(expected.len()).map(|b| b.width).collect();
        assert_eq!(widths, expected, "{columns}");
    }
}

#[test]
fn inline_block_margins_take_room_on_the_line() {
    let tree = layout(
        "<div id=w><span>a</span><span>b</span></div>",
        "body { margin: 0 } #w { display: inline-block } span { display: inline-block; width: 20px; margin: 5px 30px 7px 10px }",
        400.0,
    );
    let mut boxes = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::InlineBlock && b.width == 20.0, &mut boxes);
    assert_eq!(boxes.iter().map(|b| (b.x, b.y)).collect::<Vec<_>>(), [(10.0, 5.0), (70.0, 5.0)]);
    // the shrink-to-fit parent is wide enough for both margin boxes
    let parent = find(&tree.root, &|b| b.kind == BoxKind::InlineBlock && b.width > 20.0).unwrap();
    assert_eq!(parent.width, 120.0);
    assert!(parent.height >= 12.0 + boxes[0].height);
}

#[test]
fn marquee_viewport_stretches_and_preserves_cascaded_widths() {
    let doc = donnatella_html::parse(
        "<div><span id='before'>before</span><marquee id='stretch'>x</marquee><span id='after'>after</span></div>
         <div><marquee id='vertical' direction='up'>x</marquee></div>
         <div><marquee id='explicit-auto' width='50%'>x</marquee></div>
         <div><marquee id='legacy' width='50%'>unbreakable-text</marquee></div>
         <div><marquee id='author' width='50%'>unbreakable-text</marquee></div>
         <div><marquee id='zero'>unbreakable-text</marquee></div>
         <div><marquee id='limited'>x</marquee></div>",
    );
    let tree = build_and_layout(
        &doc,
        "body { margin:0 } div { width:200px } span { display:inline-block }
         marquee { border: 1px solid; padding: 0 2%; margin: 0 7px }
         #explicit-auto { width: auto } #author { width: 30% }
         #zero { width: 0 } #limited { max-width:60% }",
        400.0,
        &MockMetrics,
    );
    let by_id = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap()
    };
    for (id, width) in [
        ("stretch", 186.0), ("vertical", 186.0), ("explicit-auto", 10.0 + 8.0),
        ("legacy", 110.0), ("author", 70.0), ("zero", 10.0), ("limited", 130.0),
    ] {
        assert_eq!(by_id(id).width, width, "{id}");
    }
    assert_eq!(by_id("stretch").x, 7.0);
    assert!(by_id("stretch").y > by_id("before").y);
    assert!(by_id("after").y > by_id("stretch").y);
}

#[test]
fn nested_marquee_keeps_max_content_but_drops_its_text_minimum() {
    let doc = donnatella_html::parse(
        "<section><div id='short'><marquee id='short-marquee'>x</marquee></div></section>
         <section><div id='long'><marquee id='long-marquee'>aVeryLongUnbreakableWord more words</marquee></div></section>
         <section><div id='min-content'><marquee id='min-marquee'>unbreakable-text</marquee></div></section>
         <section><div id='percentage'><marquee id='percent-marquee' width='50%'>four words</marquee></div></section>",
    );
    let tree = build_and_layout(
        &doc,
        "body { margin: 0 } section { width: 150px }
         div { display: inline-block } #min-content { width: min-content }
         marquee { border: 1px solid }",
        400.0,
        &MockMetrics,
    );
    let width = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap().width
    };
    assert_eq!((width("short"), width("short-marquee")), (10.0, 10.0));
    assert_eq!((width("long"), width("long-marquee")), (150.0, 150.0));
    assert_eq!((width("min-content"), width("min-marquee")), (2.0, 2.0));
    assert_eq!((width("percentage"), width("percent-marquee")), (82.0, 43.0));
}

#[test]
fn textareas_honor_size_limits_and_a_declared_zero_border() {
    let tree = layout(
        "<textarea id=a></textarea><textarea id=b></textarea>",
        "#a { height: 80px; max-height: 22px; min-width: 300px } #b { border: 0 }",
        400.0,
    );
    let mut areas = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Replaced, &mut areas);
    assert_eq!((areas[0].height, areas[0].width), (30.0, 308.0));
    assert_eq!(areas[0].props.border_width, [Length::Px(1.0); 4]);
    assert_eq!(areas[1].props.border_width, [Length::Px(0.0); 4]);
}

#[test]
fn textarea_rows_and_css_sizes_include_the_used_box_edges_once() {
    let tree = layout(
        "<textarea rows=1></textarea><textarea rows=1 id=plain></textarea>
         <textarea rows=1 id=pct></textarea><textarea id=content></textarea>
         <textarea id=border></textarea><textarea id=absolute></textarea>",
        "body { margin: 0 }
         textarea { line-height: 19.5px }
         #plain { padding: 0; border: 0 }
         #pct { padding: 1%; border: 0 }
         #content, #border, #absolute { width: 90px; height: 40px; padding: 3px 5px; border: 2px solid }
         #border { box-sizing: border-box; min-width: 93px; max-height: 37px }
         #absolute { position: absolute; top: 0; left: 0 }",
        1000.0,
    );
    let mut areas = Vec::new();
    find_all(&tree.root, &|b| b.kind == BoxKind::Replaced, &mut areas);
    assert_eq!(areas[0].height, 27.5);
    assert_eq!(areas[1].height, 19.5);
    assert_eq!(areas[2].height, 39.5);
    assert_eq!(areas[2].props.padding, [Length::Px(10.0); 4]);
    assert_eq!((areas[3].width, areas[3].height), (104.0, 50.0));
    assert_eq!((areas[4].width, areas[4].height), (93.0, 37.0));
    assert_eq!((areas[5].width, areas[5].height), (104.0, 50.0));
}

#[test]
fn textarea_flex_padding_resolves_against_the_flex_container() {
    let tree = layout(
        "<div><textarea rows=1></textarea></div>",
        "body { margin: 0 } div { display: flex; width: 300px; align-items: flex-start }
         textarea { width: 40px; line-height: 19.5px; padding: 1%; border: 0 }",
        400.0,
    );
    let area = find(&tree.root, &|b| b.kind == BoxKind::Replaced).unwrap();
    assert_eq!((area.width, area.height), (46.0, 25.5));
    assert_eq!(area.props.padding, [Length::Px(3.0); 4]);
}

#[test]
fn grid_area_places_items_from_two_values() {
    let tree = layout(
        "<div id=g><div>G</div><div>R</div></div>",
        "#g { display: grid } #g div { grid-area: 1 / 1 }",
        200.0,
    );
    let grid = find(&tree.root, &|b| b.props.display == donnatella_layout::Display::Grid).unwrap();
    assert_eq!(grid.children[0].y, grid.children[1].y);
}

#[test]
fn inline_svg_is_a_replaced_box_with_the_page_paint() {
    let tree = layout(
        "<div><svg viewBox='0 0 20 10' height=30><path class=p d='M0 0h20v10z'/></svg>
         <span><svg width=16 height=16></svg></span></div>",
        "svg { color: red } .p { fill: currentColor }",
        400.0,
    );
    let mut svgs = Vec::new();
    find_all(&tree.root, &|b| b.inline_svg.is_some(), &mut svgs);
    assert_eq!(svgs.iter().map(|b| (b.width, b.height)).collect::<Vec<_>>(), [(60.0, 30.0), (16.0, 16.0)]);
    let (doc, root) = &**svgs[0].inline_svg.as_ref().unwrap();
    let style = doc.get_attribute(doc.children(*root)[0], "style").unwrap();
    assert!(style.contains("fill:currentColor"), "{style}");
}

#[test]
fn percent_heights_of_pictures_resolve_in_a_flex_container() {
    for display in ["flex", "inline-flex"] {
        let tree = layout(
            "<div id=a><svg viewBox='0 0 189 53'></svg></div>",
            &format!("#a {{ display: {display}; height: 44px }} svg {{ height: 100%; width: auto }}"),
            600.0,
        );
        let svg = find(&tree.root, &|b| b.inline_svg.is_some()).unwrap();
        assert_eq!((svg.width.round(), svg.height), (157.0, 44.0), "{display}");
    }
}

#[test]
fn closed_popover_has_no_box_and_open_popover_is_positioned_in_the_viewport() {
    use donnatella_dom::PopoverMode;
    let mut doc = donnatella_html::parse(concat!(
        "<!doctype html><div id=container style='margin-top:180px'>",
        "<div id=popup popover>Popup</div></div><dialog id=dialog></dialog>",
    ));
    let popup = doc.get_element_by_id("popup").unwrap();
    let css = "#popup { width: 80px; height: 40px; padding: 0; border: 0; background: red; }";
    let closed = build_and_layout(&doc, css, 500.0, &MockMetrics);
    assert!(find(&closed.root, &|node| node.element == Some(popup)).is_none());
    doc.show_popover(popup, None, PopoverMode::Auto);
    let opened = donnatella_layout::build_and_layout_vh(&doc, css, 500.0, Some(300.0), &MockMetrics);
    let popup_box = opened.root.children.iter().find(|node| node.element == Some(popup)).unwrap();
    assert_eq!(popup_box.width, 80.0);
    assert_eq!(popup_box.x, 210.0);
    assert_eq!(popup_box.height, 40.0);
    assert_eq!(popup_box.y, 130.0);
    assert_eq!(popup_box.props.background, Some(donnatella_css::Color { r: 255, g: 0, b: 0, a: 1.0 }));
    assert!(find(popup_box, &|node| node.text == "Popup").is_some());
}

#[test]
fn html4_character_alignment_reserves_combined_intrinsic_width() {
    let doc = donnatella_html::parse_with_mode(
        "<table align=char><tr><td>12345.1</td></tr><tr><td>1.12345</td></tr><tr><td style='text-align:right'>1234567</td></tr></table>",
        donnatella_html::ParserMode::Html4);
    for width in ["max-content", "min-content"] {
        let css = format!("body {{margin:0}} table {{width:{width};border-spacing:0}} td {{padding:0}}");
        let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.kind == BoxKind::Table).unwrap();
        let a = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "12345.1").unwrap();
        let b = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "1.12345").unwrap();
        assert!((table.width - 88.0).abs() < 0.01, "{width}: {}", table.width);
        assert!((a.x + 40.0 - b.x - 8.0).abs() < 0.01);
        assert!(b.x + b.width <= table.x + table.width + 0.01, "aligned suffix fits");
    }
}

#[test]
fn legacy_character_axis_uses_each_cells_padding_and_borders() {
    for rtl in [false, true] {
        let direction = if rtl { "rtl" } else { "ltr" };
        let markup = format!("<table dir='{direction}'><col align='char' char='.' />
            <tbody><tr><td id='a'>1234.5</td></tr><tr><td id='b'>1.1234</td></tr></tbody></table>");
        let documents = [
            donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4),
            donnatella_xml::parse(&format!(
                "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'>
                 <html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>"
            )).unwrap(),
        ];
        let (start, end) = if rtl { ("right", "left") } else { ("left", "right") };
        let css = format!("body {{margin:0}}
            table {{width:max-content;border-spacing:0}}
            td {{padding:0}}
            #a {{padding-{start}:4px;padding-{end}:52px;border-{end}:2px solid}}
            #b {{padding-{start}:38px;padding-{end}:4px;border-{start}:2px solid}}");
        for doc in documents {
            let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.kind == BoxKind::Table).unwrap();
            assert_eq!(table.width, 118.0, "{direction}");
            let axis = table.x + if rtl { table.width - 48.0 } else { 48.0 };
            for (text, prefix) in [("1234.5", 32.0), ("1.1234", 8.0)] {
                let run = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
                let marker = run.x + if rtl { run.width - prefix } else { prefix };
                assert!((marker - axis).abs() < 0.01, "{direction} {text}: {marker} vs {axis}");
            }
        }
    }
}

#[test]
fn html4_character_fixed_offset_contributes_to_intrinsic_width() {
    let doc = donnatella_html::parse_with_mode("<table align=char charoff=64><tr><td>1.12345</td></tr></table>", donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:max-content;border-spacing:0} td {padding:0}", 300.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.kind == BoxKind::Table).unwrap();
    let run = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "1.12345").unwrap();
    assert!((table.width - 112.0).abs() < 0.01, "width {}", table.width);
    assert!((run.x + 8.0 - table.x - 64.0).abs() < 0.01);
    assert!(run.x + run.width <= table.x + table.width + 0.01);
}

#[test]
fn html4_character_intrinsic_spans_share_start_column_axis_in_both_directions() {
    for direction in ["ltr", "rtl"] {
        for width in ["min-content", "max-content"] {
            let html = format!("<table dir='{direction}'><col align=char><col><tr><td id=a>12345.1</td><td>X</td></tr><tr><td id=b colspan=2>1.123456789</td></tr></table>");
            let doc = donnatella_html::parse_with_mode(&html, donnatella_html::ParserMode::Html4);
            let css = format!("body {{margin:0}} table {{width:{width};border-spacing:2px}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 500.0, &MockMetrics);
            let cell = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
            let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
            let a = run("12345.1");
            let b = run("1.123456789");
            let (am, bm) = if direction == "rtl" {
                (a.x + a.width - 40.0, b.x + b.width - 8.0)
            } else { (a.x + 40.0, b.x + 8.0) };
            assert!((am - bm).abs() < 0.01, "{direction} {width}: markers {am} {bm}");
            for (id, text) in [("a", a), ("b", b)] {
                let bounds = cell(id);
                assert!(text.x >= bounds.x - 0.01 && text.x + text.width <= bounds.x + bounds.width + 0.01,
                    "{direction} {width} {id}: text [{},{}], cell [{},{}]", text.x, text.x + text.width, bounds.x, bounds.x + bounds.width);
            }
        }
    }
}

#[test]
fn html4_character_intrinsic_spans_honor_fixed_offsets_and_start_columns() {
    let html = "<table><col><col align=char><col><tr><td>X</td><td id=a>12345.1</td><td>X</td></tr><tr><td>X</td><td id=b colspan=2>1.123456789</td></tr><tr><td>X</td><td id=c colspan=2 charoff=80>1.123456</td></tr></table>";
    let doc = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:max-content;border-spacing:2px} td {padding:0}", 500.0, &MockMetrics);
    let cell = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let a = run("12345.1");
    let b = run("1.123456789");
    let c = run("1.123456");
    assert!((a.x + 40.0 - b.x - 8.0).abs() < 0.01);
    assert!((c.x + 8.0 - cell("c").x - 80.0).abs() < 0.01);
    for (id, text) in [("a", a), ("b", b), ("c", c)] {
        assert!(text.x >= cell(id).x - 0.01 && text.x + text.width <= cell(id).x + cell(id).width + 0.01, "{id} fits");
    }
}

#[test]
fn html4_character_intrinsic_overlapping_spans_all_fit() {
    let html = "<table><col align=char><col><col><tr><td id=a>12345.1</td><td>X</td><td>X</td></tr><tr><td id=b colspan=2>1.123456</td><td>X</td></tr><tr><td id=c colspan=3>1.123456789012</td></tr></table>";
    let doc = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
    let tree = build_and_layout(&doc, "body {margin:0} table {width:min-content;border-spacing:2px} td {padding:0}", 500.0, &MockMetrics);
    let cell = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let a = run("12345.1");
    for (id, text) in [("a", a), ("b", run("1.123456")), ("c", run("1.123456789012"))] {
        let prefix = if id == "a" { 40.0 } else { 8.0 };
        assert!((a.x + 40.0 - text.x - prefix).abs() < 0.01, "{id} aligns");
        assert!(text.x >= cell(id).x - 0.01 && text.x + text.width <= cell(id).x + cell(id).width + 0.01, "{id} fits");
    }
}

#[test]
fn legacy_relative_side_caption_percentages_use_the_table_wrapper() {
    for side in ["left", "right"] {
        for direction in ["ltr", "rtl"] {
            for empty in [false, true] {
                for inset in ["left:10%", "right:10%"] {
                    let row = if empty { "" } else { "<tr><td>GRID</td></tr>" };
                    let html = format!("<table id=t dir='{direction}'><caption id=cap align={side}>CAP</caption>{row}</table><p id=after>AFTER</p>");
                    let doc = donnatella_html::parse_with_mode(&html, donnatella_html::ParserMode::Html4);
                    let css = "body,table,p {margin:0} table {width:100px;border-spacing:0} caption {width:40px;height:30px;padding:0} td {padding:0}";
                    let base = build_and_layout(&doc, css, 400.0, &MockMetrics);
                    let moved = build_and_layout(&doc, &format!("{css} caption {{position:relative;{inset}}}"), 400.0, &MockMetrics);
                    let find_id = |tree: &donnatella_layout::BoxTree, id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap().clone();
                    let (table, original, caption) = (find_id(&moved, "t"), find_id(&base, "cap"), find_id(&moved, "cap"));
                    let dx = if inset.starts_with("left") { table.width * 0.1 } else { -table.width * 0.1 };
                    assert!((caption.x - original.x - dx).abs() < 0.01, "{side} {direction} {empty} {inset}: moved {} expected {dx}", caption.x - original.x);
                    assert_eq!(find_id(&base, "after").y, find_id(&moved, "after").y, "relative offset does not change flow");
                    let point = caption.x + caption.width / 2.0;
                    let mut hit = donnatella_layout::hit_test(&moved.root, point, caption.y + 1.0);
                    while hit.is_some() && hit != doc.get_element_by_id("cap") {
                        hit = hit.and_then(|node| doc.parent(node));
                    }
                    assert_eq!(hit, doc.get_element_by_id("cap"), "{side} {direction} {empty} {inset}: hit follows relative caption");
                }
            }
        }
    }
}

#[test]
fn legacy_xhtml_side_caption_relative_percent_uses_wrapper_width() {
    for kind in ["Transitional", "Frameset"] {
        let html = format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 {kind}//EN' 'http://www.w3.org/TR/xhtml1/DTD/xhtml1-{kind}.dtd'><html xmlns='http://www.w3.org/1999/xhtml'><body><table id='t'><caption id='cap' align='right'>CAP</caption><tr><td>X</td></tr></table></body></html>");
        let doc = donnatella_xml::parse(&html).unwrap();
        let css = "body,table {margin:0} table {width:100px;border-spacing:0} caption {width:40px;padding:0;position:relative;left:10%} td {padding:0}";
        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        let caption = find(&tree.root, &|b| b.element == doc.get_element_by_id("cap")).unwrap();
        let [grid_x, _, grid_width, _] = table.table_grid_rect.unwrap();
        assert!((caption.x - (table.x + grid_x + grid_width + table.width * 0.1)).abs() < 0.01, "{kind}");
    }
}

#[test]
fn inline_table_baseline_tracks_first_row_not_caption_or_last_row() {
    for caption in ["", "<caption>CAPTION</caption>"] {
        let html = format!("<div id=p><span>OUTER</span><table id=t>{caption}<tr><td style='vertical-align:baseline'>FIRST</td></tr><tr><td>SECOND</td></tr></table><span>AFTER</span></div><div id=next>NEXT</div>");
        let doc = donnatella_html::parse(&html);
        let css = "body,p {margin:0} table {display:inline-table;border-spacing:0;border:3px solid;padding:0} td {padding:2px} caption {padding:0}";
        let tree = build_and_layout(&doc, css, 500.0, &MockMetrics);
        let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
        let outer = run("OUTER");
        let first = run("FIRST");
        let second = run("SECOND");
        let next = find(&tree.root, &|b| b.element == doc.get_element_by_id("next")).unwrap();
        let baseline = |run: &donnatella_layout::BoxNode| run.y + MockMetrics.text_baseline(&run.text, &run.props.font);
        assert!((baseline(outer) - baseline(first)).abs() < 0.01, "{caption:?}: outer {} first {}", baseline(outer), baseline(first));
        assert!(baseline(second) > baseline(first));
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        assert!(next.y >= table.y + table.height - 0.01, "next line clears table");
    }
}

#[test]
fn empty_inline_table_uses_bottom_border_baseline() {
    let doc = donnatella_html::parse("<div>OUTER<table id=t></table></div>");
    let tree = build_and_layout(&doc, "body,p {margin:0} table {display:inline-table;width:30px;height:30px;border:3px solid}", 300.0, &MockMetrics);
    let outer = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "OUTER").unwrap();
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    assert!((outer.y + MockMetrics.text_baseline(&outer.text, &outer.props.font) - table.y - table.height).abs() < 0.01);
}

#[test]
fn inline_table_baseline_uses_first_row_without_baseline_cells() {
    for row in ["<tr id=r style='height:20px'></tr>", "<tr id=r><td id=c style='vertical-align:middle;height:40px;padding:4px'>MID</td></tr>"] {
        let html = format!("<div>OUTER<table id=t>{row}<tr><td>SECOND</td></tr></table></div>");
        let doc = donnatella_html::parse(&html);
        let tree = build_and_layout(&doc, "body,div {margin:0} table {display:inline-table;border-spacing:0;border:2px solid} td {padding:0}", 500.0, &MockMetrics);
        let outer = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "OUTER").unwrap();
        let first = find(&tree.root, &|b| b.element == doc.get_element_by_id("r")).unwrap();
        let expected = if let Some(id) = doc.get_element_by_id("c") {
            let cell = find(&tree.root, &|b| b.element == Some(id)).unwrap();
            cell.y + cell.height - 4.0
        } else { first.y + first.height / 2.0 };
        assert!((outer.y + MockMetrics.text_baseline(&outer.text, &outer.props.font) - expected).abs() < 0.01, "{row}");
    }
}

#[test]
fn body_defines_link_system_colors_and_pointer_active_selectors() {
    let html = concat!(
        "<body link='#13579b' alink='#d02468' vlink='#2468ac'>",
        "<a id='first' href='#first'><span id='label'>First</span></a>",
        "<a id='second' href='#second'>Second</a>",
        "<a id='placeholder'>Named anchor</a><p id='custom'>Custom</p></body>",
    );
    let xml = format!("<html xmlns='http://www.w3.org/1999/xhtml'>{html}</html>");
    for mut doc in [
        donnatella_html::parse(html),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xml).unwrap(),
    ] {
        let [first, label, second, placeholder, custom] =
            ["first", "label", "second", "placeholder", "custom"].map(|id| doc.get_element_by_id(id).unwrap());
        let css = concat!(
            "a:active span { background-color: VisitedText; }",
            "#second { color: green; }",
            "#custom { --ink: ActiveText; color: var(--ink); background-color: LinkText; }",
        );
        let styles = donnatella_layout::style_document(&doc, css);
        assert_eq!(styles[&first].get("color"), Some("#13579b"));
        assert_eq!(styles[&label].get("background-color"), None);
        assert_eq!(styles[&placeholder].get("color"), None);
        assert_eq!(styles[&custom].get("color"), Some("#d02468"));
        assert_eq!(styles[&custom].get("background-color"), Some("#13579b"));

        let label_text = doc.children(label)[0];
        assert!(doc.set_pointer_active(Some(label_text)));
        let styles = donnatella_layout::style_document(&doc, css);
        assert_eq!(styles[&first].get("color"), Some("#d02468"));
        assert_eq!(styles[&label].get("color"), Some("#d02468"));
        assert_eq!(styles[&label].get("background-color"), Some("#2468ac"));
        assert_eq!(styles[&second].get("color"), Some("green"));
        assert!(doc.set_pointer_active(Some(second)));
        assert_eq!(
            donnatella_layout::style_document(&doc, css)[&second].get("color"),
            Some("green")
        );

        assert!(doc.set_pointer_active(None));
        let styles = donnatella_layout::style_document(&doc, css);
        assert_eq!(styles[&first].get("color"), Some("#13579b"));
        assert_eq!(styles[&label].get("background-color"), None);
    }
}

#[test]
fn empty_inline_blocks_align_their_bottom_margin_edges() {
    let doc = donnatella_html::parse("<!doctype html><div><span id=tall></span> <span id=short></span></div>");
    let tree = build_and_layout(&doc,
        "body { margin: 0 } span { display: inline-block; width: 50px }
         #tall { height: 80px } #short { height: 40px; margin-bottom: 5px }",
        200.0, &MockMetrics,
    );
    let rect = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
    assert_eq!(rect("tall").y, 0.0);
    assert_eq!(rect("short").y, 35.0);
}

#[test]
fn inline_table_baseline_aligns_replaced_and_inline_block_neighbors() {
    let html = "<div>OUTER<table id=t><tr><td style='vertical-align:baseline'>TABLE</td></tr></table><img id=img width=20 height=30><span id=visible>FIRST<br>LAST</span><span id=empty></span><span id=clip>CLIPPED</span></div><div id=after>AFTER</div>";
    let doc = donnatella_html::parse(html);
    let css = "body,div {margin:0} table {display:inline-table;border-spacing:0} td {padding:0} img {margin:5px 0 7px} #visible,#empty,#clip {display:inline-block;margin:3px 0 6px;height:50px} #empty {width:20px} #clip {overflow:hidden}";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let element = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let baseline = |run: &BoxNode| run.y + MockMetrics.text_baseline(&run.text, &run.props.font);
    let shared = baseline(run("OUTER"));
    assert!((baseline(run("TABLE")) - shared).abs() < 0.01);
    assert!((baseline(run("LAST")) - shared).abs() < 0.01, "visible inline-block last line");
    assert!((element("img").y + element("img").height + 7.0 - shared).abs() < 0.01, "replaced bottom margin edge");
    for id in ["empty", "clip"] {
        let b = element(id);
        assert!((b.y + b.height + 6.0 - shared).abs() < 0.01, "{id} bottom margin edge");
    }
    let after = element("after");
    for id in ["t", "img", "visible", "empty", "clip"] {
        let b = element(id);
        let bottom_margin = if id == "img" { 7.0 } else if id == "t" { 0.0 } else { 6.0 };
        assert!(after.y + 0.01 >= b.y + b.height + bottom_margin, "line clears {id}");
    }
}

#[test]
fn inline_block_with_block_table_uses_its_bottom_baseline() {
    let html = "<div>OUTER<table><tr><td style='vertical-align:baseline'>TABLE</td></tr></table><span id=block><table style='display:table'><tr><td>INNER</td></tr></table></span></div>";
    let doc = donnatella_html::parse(html);
    let css = "body,div {margin:0} table {display:inline-table;border-spacing:0} td {padding:0} #block {display:inline-block;height:60px;margin-bottom:5px}";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let outer = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "OUTER").unwrap();
    let block = find(&tree.root, &|b| b.element == doc.get_element_by_id("block")).unwrap();
    let shared = outer.y + MockMetrics.text_baseline(&outer.text, &outer.props.font);
    assert!((shared - block.y - block.height - 5.0).abs() < 0.01, "block table does not supply inline-block baseline");
}

#[test]
fn inline_block_with_inline_table_uses_its_first_row_baseline() {
    let html = "<div>OUTER<table><tr><td style='vertical-align:baseline'>TABLE</td></tr></table><span id=block><table><caption>CAPTION</caption><tr><td style='vertical-align:baseline'>INNER</td></tr></table></span></div>";
    let doc = donnatella_html::parse(html);
    let css = "body,div {margin:0} table {display:inline-table;border-spacing:0} td,caption {padding:0} #block {display:inline-block;height:80px}";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let run = |text| find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == text).unwrap();
    let baseline = |run: &BoxNode| run.y + MockMetrics.text_baseline(&run.text, &run.props.font);
    assert!((baseline(run("OUTER")) - baseline(run("INNER"))).abs() < 0.01);
}

#[test]
fn inline_table_bottom_margin_remains_in_line_after_baseline_shift() {
    let html = "<div>TEXT<table id=t><tr><td style='vertical-align:baseline'>TABLE</td></tr></table><img width=10 height=70></div><div id=after>AFTER</div>";
    let doc = donnatella_html::parse(html);
    let css = "body,div {margin:0} table {display:inline-table;border-spacing:0;margin-bottom:30px} td {padding:0}";
    let tree = build_and_layout(&doc, css, 600.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let after = find(&tree.root, &|b| b.element == doc.get_element_by_id("after")).unwrap();
    assert!(after.y + 0.01 >= table.y + table.height + 30.0, "line includes the shifted table's bottom margin");
}

#[test]
fn table_fit_content_clamps_available_width_to_intrinsic_bounds() {
    let html = "<div><table id=t><tr><td>12345 12345</td></tr></table></div>";
    let doc = donnatella_html::parse(html);
    for (available, expected) in [(24, 40.0), (60, 60.0), (200, 88.0)] {
        let css = format!("body,div,table {{margin:0}} div {{width:{available}px}} table {{width:fit-content;border-spacing:0}} td {{padding:0}}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        assert!((table.width - expected).abs() < 0.01, "available {available}: {}", table.width);
    }
}

#[test]
fn fixed_table_fit_content_uses_first_row_and_column_measures() {
    let cases = [
        ("definite overrides content", "<tr><td style='width:50px'><i></i></td><td></td>", 200, 50.0, [50.0, 0.0]),
        ("later row is ignored", "<tr><td></td><td></td></tr><tr><td><i></i></td><td></td>", 200, 0.0, [0.0, 0.0]),
        ("auto cells use preferred content", "<tr><td><i></i></td><td></td>", 200, 180.0, [90.0, 90.0]),
        ("space caps auto cells", "<tr><td><i></i></td><td></td>", 100, 100.0, [50.0, 50.0]),
        ("percentages reserve room", "<tr><td style='width:50px'></td><td style='width:50%'></td>", 200, 100.0, [50.0, 50.0]),
        ("percentage content increases preferred width", "<tr><td style='width:60%'><i></i></td><td style='width:20%'></td>", 500, 300.0, [225.0, 75.0]),
        ("empty percentage tracks can shrink", "<tr><td style='width:60%'></td><td style='width:20%'></td>", 500, 0.0, [0.0, 0.0]),
        ("columns override cell length", "<col style='width:40px'><col style='width:20%'><tr><td style='width:50px'><i></i></td><td></td>", 200, 50.0, [40.0, 10.0]),
        ("caption grows grid", "<caption style='width:120px'></caption><tr><td style='width:50px'></td><td></td>", 200, 120.0, [50.0, 70.0]),
    ];
    for (case, rows, available, expected, cells) in cases {
        let doc = donnatella_html::parse(&format!("<!doctype html><div><table id=t>{rows}</table></div>"));
        let css = format!("body,table {{margin:0}} body > div {{width:{available}px}} table {{table-layout:fixed;width:fit-content;border-spacing:0}} td {{padding:0}} i {{display:inline-block;width:180px}}");
        let tree = build_and_layout(&doc, &css, 600.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        let row = find(table, &|b| b.kind == BoxKind::TableRow).unwrap();
        assert!((table.width - expected).abs() < 0.01, "{case}: {}", table.width);
        for (cell, width) in row.children.iter().zip(cells) {
            assert!((cell.width - width).abs() < 0.01, "{case} cell: {}", cell.width);
        }
    }
}

#[test]
fn rowless_fixed_fit_content_table_keeps_column_widths_and_caption_floor() {
    let doc = donnatella_html::parse("<!doctype html><table id=t><caption></caption><col span=2></table>");
    let table_id = doc.get_element_by_id("t");
    let css = "table {table-layout:fixed; width:fit-content; border-spacing:3px; border:2px solid; padding:0 4px}";
    for (rule, expected) in [("", 18.0), ("col {width:100px}", 221.0), ("caption {width:80px}", 80.0), ("table {min-width:100px}", 100.0)] {
        let tree = build_and_layout(&doc, &format!("{css} {rule}"), 200.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == table_id).unwrap();
        assert_eq!(table.width, expected, "{rule}");
    }
}

#[test]
fn table_fit_content_accounts_for_available_space_and_edges() {
    let doc = donnatella_html::parse("<div><table id=t><tr><td>12345 12345</td></tr></table></div>");
    for display in ["table", "inline-table"] {
        for (available, expected) in [(30, 50.0), (90, 80.0), (200, 98.0)] {
            let css = format!("body,div,table {{margin:0}} div {{width:{available}px}} table {{display:{display};width:fit-content;margin:0 5px;border:2px solid;padding:3px;border-spacing:0}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            assert!((table.width - expected).abs() < 0.01, "{display} available {available}: {}", table.width);
        }
    }
}

#[test]
fn table_fit_content_author_css_overrides_legacy_width_attribute() {
    let doc = donnatella_html::parse_with_mode("<div><table id=t width=500><tr><td>12345 12345</td></tr></table></div>", donnatella_html::ParserMode::Html4);
    let css = "body,div,table {margin:0} div {width:60px} table {width:fit-content;border-spacing:0} td {padding:0}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    assert!((table.width - 60.0).abs() < 0.01, "author fit-content overrides width attribute, got {}", table.width);
}

#[test]
fn table_fit_content_respects_explicit_minimum_and_maximum_width() {
    let doc = donnatella_html::parse("<div><table id=t><tr><td>12345 12345</td></tr></table></div>");
    for (rule, expected) in [("max-width:50px", 50.0), ("min-width:100px", 100.0)] {
        let css = format!("body,div,table {{margin:0}} div {{width:200px}} table {{width:fit-content;{rule};border-spacing:0}} td {{padding:0}}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        assert!((table.width - expected).abs() < 0.01, "{rule}: {}", table.width);
    }
}

#[test]
fn table_fit_content_minimum_includes_definite_descendant_boxes() {
    let doc = donnatella_html::parse("<div><table id=t><tr><td><div style='width:100px'></div></td></tr></table></div>");
    let css = "body,div,table {margin:0} body > div {width:30px} table {width:fit-content;border-spacing:0} td {padding:0}";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    assert!((table.width - 100.0).abs() < 0.01, "definite descendant establishes intrinsic minimum, got {}", table.width);
}


#[test]
fn rowspan_extra_height_is_proportional_for_unconstrained_nonempty_rows() {
    for (collapse, spacing, expected) in [("collapse", 0, [75.0,25.0]), ("separate", 4, [72.0,24.0])] {
        let html = "<table id=t><tr id=a><td><div style='height:45px'></div></td><td rowspan=2><div style='height:100px'></div></td></tr><tr id=b><td><div style='height:15px'></div></td></tr></table>";
        let doc = donnatella_html::parse(html);
        let css = format!("body,table {{margin:0}} table {{border-collapse:{collapse};border-spacing:{spacing}px}} td {{padding:0}}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        for (id, height) in [("a", expected[0]), ("b", expected[1])] {
            let row = find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
            assert!((row.height - height).abs() < 0.01, "{collapse} {id}: got {} expected {height}", row.height);
        }
    }
}

#[test]
fn rowspan_proportional_growth_preserves_constrained_and_empty_row_fallback() {
    let cases = [
        ("<table><tr id=a style='height:45px'><td><div style='height:45px'></div></td><td rowspan=2><div style='height:100px'></div></td></tr><tr id=b><td><div style='height:15px'></div></td></tr></table>", [65.0,35.0]),
        ("<table><tbody style='height:1px'><tr><td></td></tr><tr id=a><td><div style='height:45px'></div></td><td rowspan=2><div style='height:100px'></div></td></tr><tr id=b><td><div style='height:15px'></div></td></tr></tbody></table>", [65.0,35.0]),
        ("<table><tr id=a><td><div style='height:45px'></div></td><td rowspan=2><div style='height:100px'></div></td></tr><tr id=b></tr></table>", [72.5,27.5]),
    ];
    for (html, expected) in cases {
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout(&doc, "body,table {margin:0} table {border-collapse:collapse} td {padding:0}", 400.0, &MockMetrics);
        for (id, height) in [("a", expected[0]), ("b", expected[1])] {
            let row = find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
            assert!((row.height - height).abs() < 0.01, "{id} got {} expected {height}: {html}", row.height);
        }
    }
}

#[test]
fn file_selector_button_has_separate_styled_geometry_and_summary() {
    use donnatella_css::PseudoElement;
    let mut doc = donnatella_html::parse("<div><input id=f type=file><span>AFTER</span></div>");
    let input = doc.get_element_by_id("f").unwrap();
    let css = "body,div {margin:0} input {color:black} input::file-selector-button {width:140px;height:30px;color:green;background:red;border:2px solid blue}";
    let check = |doc: &donnatella_dom::Document, expected: &str| {
        let tree = build_and_layout(doc, css, 500.0, &MockMetrics);
        let control = find(&tree.root, &|b| b.element == Some(input) && b.kind == BoxKind::InlineBlock).unwrap();
        let button = find(control, &|b| b.generated_pseudo() == Some((input, &PseudoElement::FileSelectorButton))).unwrap();
        let label = find(button, &|b| b.kind == BoxKind::TextRun && b.text == "Choose").unwrap();
        let summary = find(control, &|b| b.kind == BoxKind::TextRun && b.text == expected).unwrap();
        assert!((button.width - 140.0).abs() < 0.01, "button width {}", button.width);
        assert!((button.height - 30.0).abs() < 0.01, "button height {}", button.height);
        assert!(summary.x >= button.x + button.width, "filename follows selector");
        assert!(label.props.color.g > label.props.color.r, "pseudo color reaches button label");
        assert_eq!(donnatella_layout::hit_test(&tree.root, button.x + 3.0, button.y + 3.0), Some(input));
    };
    check(&doc, "No");
    let file = donnatella_dom::FormFile { name: "example.txt".into(), content_type: "text/plain".into(), bytes: std::sync::Arc::from(&b"x"[..]), last_modified: 0 };
    doc.set_selected_files(input, std::sync::Arc::from([file.clone()]));
    check(&doc, "example.txt");
    doc.set_attribute(input, "multiple", "");
    doc.set_selected_files(input, std::sync::Arc::from([file.clone(), file]));
    check(&doc, "2");
}

#[test]
fn file_selector_button_supports_hidden_pseudo_and_rtl_input() {
    use donnatella_css::PseudoElement;
    for direction in ["ltr", "rtl"] {
        let html = format!("<input id=f type=FILE dir={direction}>");
        let doc = donnatella_html::parse(&html);
        let input = doc.get_element_by_id("f").unwrap();
        let css = "body {margin:0} input {width:220px} input::file-selector-button {width:80px;height:30px}";
        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        let control = find(&tree.root, &|b| b.element == Some(input) && b.kind == BoxKind::InlineBlock).unwrap();
        let button = find(control, &|b| b.generated_pseudo() == Some((input, &PseudoElement::FileSelectorButton))).unwrap();
        let label = find(control, &|b| b.kind == BoxKind::TextRun && b.text == "No").unwrap();
        if direction == "ltr" { assert!(label.x >= button.x + button.width, "LTR button is at inline start"); }
        // MockMetrics does not reorder inline items with Pango's bidi pass;
        // the real-Pango position is covered in donnatella-render tests.
        let hidden_css = format!("{css} input::file-selector-button {{display:none}}");
        let hidden = build_and_layout(&doc, &hidden_css, 400.0, &MockMetrics);
        assert!(find(&hidden.root, &|b| b.generated_pseudo() == Some((input, &PseudoElement::FileSelectorButton))).is_none());
        assert!(find(&hidden.root, &|b| b.kind == BoxKind::TextRun && b.text == "No").is_some());
    }
}

#[test]
fn table_definite_trailing_columns_create_grid_tracks() {
    for (columns, extra, expected) in [
        ("<col style='width:100px'><col style='width:100px'><col style='width:100px'><col style='width:100px'>", true, 450.0),
        ("<col span=4 style='width:100px'>", true, 450.0),
        ("<col style='width:100px'><col style='width:100px'><col style='width:50%'><col style='width:0'>", false, 230.0),
        ("<col style='width:100px'><col style='width:100px'><col style='width:100px;max-width:0'><col style='width:100px;max-width:0'>", false, 230.0),
        ("<col style='width:100px'><col style='width:100px'><col style='width:100px;max-width:40px'><col style='width:100px;max-width:40px'>", false, 330.0),
    ] {
        for dir in ["ltr", "rtl"] {
            let html = format!("<table id=t dir={dir} cellspacing=10>{columns}<tr><td id=a>1</td><td>2</td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let tree = build_and_layout(&doc, "body,table {margin:0} td {padding:0}", 800.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("a")).unwrap();
            assert!((table.width - expected).abs() < 0.01, "{dir} {columns}: {}", table.width);
            if extra && dir == "rtl" { assert!((cell.x - table.x - 340.0).abs() < 0.01, "RTL starts at the rightmost track"); }
        }
    }
}

#[test]
fn definite_column_min_max_constrain_intrinsic_grid_tracks() {
    for (style, separate, collapsed) in [
        ("width:100px;max-width:40px", 210.0, 160.0),
        ("min-width:100px;max-width:0", 450.0, 400.0),
        ("width:100px;max-width:0", 46.0, 16.0),
        ("width:100px;max-width:10%", 450.0, 400.0),
    ] {
        for (collapse, expected) in [("separate", separate), ("collapse", collapsed)] {
            let html = format!("<!doctype html><table id=t><col span=4 style='{style}'><tr><td>1</td><td>2</td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("body,table {{margin:0}} table {{border-collapse:{collapse};border-spacing:10px}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            assert_eq!(table.width, expected, "{style} {collapse}");
        }
    }

    let doc = donnatella_html::parse("<!doctype html><table id=t><col span=2 style='width:100px;max-width:40px'><tr><td id=c>MMMMMMMMMM</td><td>x</td></tr></table>");
    let css = "body,table {margin:0} table {border-spacing:0} td {padding:0}";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("c")).unwrap();
    assert_eq!(cell.width, 80.0, "unbreakable content sets the first column minimum");
    assert_eq!(table.width, 120.0, "the other constrained column remains 40px");
}

#[test]
fn automatic_tables_resolve_percentage_tracks_before_distributing_excess() {
    for (table_width, hints, contents, expected_width, expected) in [
        ("auto", ["1%", "20px", "auto"], [40, 0, 20], 500.0, [40.0, 20.0, 440.0]),
        ("auto", ["50%", "auto", "0"], [120, 20, 0], 240.0, [120.0, 120.0, 0.0]),
        ("auto", ["calc(50% + 0px)", "auto", "0"], [120, 20, 0], 240.0, [120.0, 120.0, 0.0]),
        ("auto", ["50%", "auto", "0"], [20, 80, 0], 160.0, [80.0, 80.0, 0.0]),
        ("auto", ["25%", "25%", "auto"], [40, 80, 50], 320.0, [80.0, 80.0, 160.0]),
        ("200px", ["20px", "0", "1%"], [0, 0, 100], 200.0, [100.0, 0.0, 100.0]),
        ("200px", ["70%", "70%", "auto"], [80, 35, 0], 200.0, [140.0, 60.0, 0.0]),
    ] {
        for direction in ["ltr", "rtl"] {
            let cells = hints.into_iter().zip(contents).enumerate().map(|(i, (hint, content))| {
                format!("<td id=c{i} style='width:{hint}'><div style='width:{content}px'></div></td>")
            }).collect::<String>();
            let html = format!("<!doctype html><table id=t dir={direction}><tr>{cells}</tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("body {{margin:0}} table {{width:{table_width};border-spacing:0}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 500.0, &MockMetrics);
            let width = |id| {
                let node = doc.get_element_by_id(id).unwrap();
                find(&tree.root, &|b| b.element == Some(node)).unwrap().width
            };
            assert!((width("t") - expected_width).abs() < 0.01, "{direction} {hints:?}");
            for (id, expected) in ["c0", "c1", "c2"].into_iter().zip(expected) {
                assert!((width(id) - expected).abs() < 0.01, "{direction} {hints:?} {id}: {}", width(id));
            }
        }
    }
}

#[test]
fn automatic_collapsed_table_cells_keep_intrinsic_width_above_small_hints() {
    for (table_css, preferred) in [("auto", None), ("100%", Some(300.0)), ("100px", Some(100.0))] {
        for (hint, cell_width) in [(0, 11.0), (2, 11.0), (20, 23.0)] {
            let html = format!("<!doctype html><table id=t><tr><td id=a style='width:{hint}px'>1</td><td id=b>2</td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!(
                "body {{margin:0}} table {{width:{table_css};border-collapse:collapse;border:2px solid black}} td {{padding:1px;font-size:16px}}",
            );
            let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
            let width = |id| {
                let node = doc.get_element_by_id(id).unwrap();
                find(&tree.root, &|b| b.element == Some(node)).unwrap().width
            };
            let table_width = preferred.unwrap_or(cell_width + 13.0);
            assert_eq!(width("t"), table_width, "{table_css}, {hint}");
            assert_eq!(width("a"), cell_width, "{table_css}, {hint}");
            assert_eq!(width("b"), table_width - cell_width - 2.0, "{table_css}, {hint}");
        }
    }
}

#[test]
fn definite_column_limits_constrain_explicit_automatic_tables() {
    for (columns, content, table_width, widths) in [
        ("<col style='min-width:90px'><col><col>", "", 240.0, [240.0, 0.0, 0.0]),
        ("<col style='width:140px;max-width:40px'><col><col>", "", 240.0, [40.0, 100.0, 100.0]),
        ("<col style='width:140px;max-width:0'><col><col>", "", 240.0, [0.0, 120.0, 120.0]),
        ("<col style='width:40px;min-width:90px'><col><col>", "", 240.0, [90.0, 75.0, 75.0]),
        ("<col style='width:80px;min-width:90px;max-width:40px'><col><col>", "", 240.0, [90.0, 75.0, 75.0]),
        ("<colgroup span=2 style='min-width:120px'></colgroup><col>", "", 240.0, [120.0, 120.0, 0.0]),
        ("<col style='width:75%;max-width:25%'><col><col>", "", 240.0, [60.0, 90.0, 90.0]),
        ("<col style='width:140px;max-width:40px'><col><col>", "<div style='width:90px'></div>", 240.0, [90.0, 75.0, 75.0]),
        ("<col span=2 style='min-width:140px'><col>", "", 280.0, [140.0, 140.0, 0.0]),
        ("<col><col><col><col style='min-width:70px'>", "", 240.0, [0.0, 0.0, 0.0]),
    ] {
        let html = format!(
            "<!doctype html><table id=t>{columns}<tr><td id=a>{content}</td><td id=b></td><td id=c></td></tr></table>"
        );
        let doc = donnatella_html::parse(&html);
        let css = "table {width:240px; border-spacing:0} td {padding:0}";
        let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
        let width = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap().width
        };
        assert_eq!(width("t"), table_width, "{columns}");
        assert_eq!(["a", "b", "c"].map(width), widths, "{columns}");
    }
}

#[test]
fn positioned_auto_tables_cap_available_width_at_the_containing_block() {
    for (element, inset, content, wrapper, expected_width, expected_x) in [
        ("table", "left:-100px", "X X X X X X X X X", "", 100.0, -100.0),
        ("table", "left:-100px;right:0", "X X X X X X X X X", "", 100.0, -100.0),
        ("table", "right:-100px", "X X X X X X X X X", "", 100.0, 100.0),
        ("table", "left:30px", "X X X X X X X X X", "", 70.0, 30.0),
        ("table", "", "X X X X X X X X X", "margin-left:-100px", 100.0, -100.0),
        ("table", "left:-100px;width:150px", "X", "", 150.0, -100.0),
        ("table", "left:-100px", "<div style='width:160px'></div>", "", 160.0, -100.0),
        ("div", "left:-100px;right:0", "X", "", 200.0, -100.0),
    ] {
        let content = if element == "table" { format!("<tr><td>{content}</td></tr>") } else { content.into() };
        let html = format!(
            "<!doctype html><div class=container><div style='{wrapper}'><{element} id=subject style='{inset}'>{content}</{element}></div></div>",
        );
        let doc = donnatella_html::parse(&html);
        let css = "body {margin:0} .container {position:relative;width:100px;height:100px}
                   #subject {position:absolute;top:0;border-spacing:0} td {padding:0}";
        let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
        let node = doc.get_element_by_id("subject").unwrap();
        let subject = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        assert_eq!((subject.width, subject.x), (expected_width, expected_x), "{element} {inset} {wrapper}");
    }
}

#[test]
fn mixed_calculations_are_auto_column_width_hints_in_both_modes() {
    for (columns, cell, automatic, fixed) in [
        ("<col style='width:calc(20% + 80px)'>", "", 100.0, 100.0),
        ("<col style='width:calc(75% - 40px)'>", "", 100.0, 100.0),
        ("<colgroup span=1 style='width:calc(20% + 80px)'></colgroup>", "", 100.0, 100.0),
        ("<colgroup style='width:60px'><col style='width:calc(20% + 80px)'></colgroup>", "", 60.0, 100.0),
        ("<colgroup style='width:calc(20% + 80px)'><col style='width:75px'></colgroup>", "", 75.0, 75.0),
        ("<col style='width:calc(20% + 0px)'>", "", 40.0, 40.0),
        ("<col style='width:calc(70px + 0%)'>", "", 100.0, 100.0),
        ("<col style='width:calc(60px + 10px)'>", "", 70.0, 70.0),
        ("<col style='width:min(20%,80px)'>", "", 100.0, 100.0),
        ("<col style='width:min(20%,50%)'>", "", 40.0, 40.0),
        ("<col style='width:calc(20% + 80px)'>", " style='width:75px'", 75.0, 75.0),
    ] {
        for (mode, expected) in [("auto", automatic), ("fixed", fixed)] {
            let html = format!("<!doctype html><table>{columns}<tr><td id=a{cell}></td><td id=b></td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("table {{width:200px;table-layout:{mode};border-spacing:0}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let width = |id| {
                let node = doc.get_element_by_id(id).unwrap();
                find(&tree.root, &|b| b.element == Some(node)).unwrap().width
            };
            assert_eq!(width("a"), expected, "{mode} {columns} {cell}");
            assert_eq!(width("b"), 200.0 - expected, "{mode} {columns} {cell}");
        }
    }
}

#[test]
fn cyclic_mixed_column_widths_do_not_force_an_auto_table() {
    for collapse in ["separate", "collapse"] {
        for width in ["calc(100px + 1%)", "calc(100px - 1%)"] {
            let html = format!("<!doctype html><table id=t><col span=4 style='width:{width}'><tr><td>1</td><td>2</td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("body,table {{margin:0}} table {{border-collapse:{collapse};border-spacing:10px}} td {{padding:0}}");
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            let expected = if collapse == "separate" { 46.0 } else { 16.0 };
            assert_eq!(table.width, expected, "{width} {collapse}");
        }
    }

    let doc = donnatella_html::parse("<!doctype html><table id=t><col style='width:calc(40px + 50%)'><col><tr><td id=c>x</td><td><div style='width:100px'></div></td></tr></table>");
    let tree = build_and_layout(&doc, "body,table {margin:0} table {border-spacing:0} td {padding:0}", 800.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("c")).unwrap();
    assert_eq!(table.width, 108.0);
    assert_eq!(cell.width, 8.0);

    for (constraint, expected) in [("min-width:100px", 450.0), ("min-width:40px;max-width:0", 210.0)] {
        let html = format!("<!doctype html><table id=t><col span=4 style='width:calc(100px + 1%);{constraint}'><tr><td>1</td><td>2</td></tr></table>");
        let doc = donnatella_html::parse(&html);
        let tree = build_and_layout(&doc, "body,table {margin:0} table {border-spacing:10px} td {padding:0}", 800.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        assert_eq!(table.width, expected, "{constraint} remains effective");
    }
}

#[test]
fn fixed_column_limits_apply_to_hints_and_keep_automatic_shares() {
    let cases = [
        ("width:30px", "<col style='min-width:90px'><col><col>", "", 90.0, [30.0, 30.0, 30.0]),
        ("width:100px", "<col style='min-width:90px'><col style='width:50px'><col>", "", 140.0, [45.0, 50.0, 45.0]),
        ("width:240px", "<col style='min-width:90px'><col><col>", "width:40px", 240.0, [90.0, 75.0, 75.0]),
        ("width:240px", "<col style='width:20%;min-width:90px'><col><col>", "", 240.0, [90.0, 75.0, 75.0]),
        ("width:240px", "<col style='width:75%;max-width:calc(25% + 0px)'><col><col>", "", 240.0, [60.0, 90.0, 90.0]),
        ("width:240px", "<col style='width:140px;max-width:40px'><col><col>", "", 240.0, [140.0, 50.0, 50.0]),
        ("width:240px", "<col><col><col><col style='width:90px;max-width:0'>", "", 240.0, [50.0, 50.0, 50.0]),
        ("width:240px", "<col><col><col><col style='width:50%;max-width:20%'>", "", 240.0, [64.0, 64.0, 64.0]),
        ("width:30px", "<col style='min-width:calc(0% + 40px)'><col><col>", "", 30.0, [10.0, 10.0, 10.0]),
        ("width:30px", "<col style='min-width:40%'><col><col>", "", 30.0, [10.0, 10.0, 10.0]),
        ("width:min-content", "<colgroup span=2 style='min-width:120px'></colgroup><col>", "", 240.0, [80.0, 80.0, 80.0]),
        ("width:fit-content", "<col style='min-width:90px'><col style='width:50%'><col>", "", 180.0, [45.0, 90.0, 45.0]),
    ];
    for (rule, columns, first_cell, table_width, cell_widths) in cases {
        let doc = donnatella_html::parse(&format!(
            "<!doctype html><table id=t>{columns}<tr><td id=a style='{first_cell}'></td><td id=b></td><td id=c></td></tr></table>"
        ));
        let css = format!("table {{table-layout:fixed; border-spacing:0; {rule}}} td {{padding:0}}");
        let tree = build_and_layout(&doc, &css, 320.0, &MockMetrics);
        let width = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap().width
        };
        assert!((width("t") - table_width).abs() < 0.01, "{rule} {columns}: {}", width("t"));
        for (actual, expected) in ["a", "b", "c"].map(width).into_iter().zip(cell_widths) {
            assert!((actual - expected).abs() < 0.01, "{rule} {columns}: {actual}");
        }
    }
}

#[test]
fn fixed_table_definite_trailing_columns_share_the_grid_width() {
    let doc = donnatella_html::parse("<table id=t><col span=4 style='width:100px'><tr><td id=a>1</td><td>2</td></tr></table>");
    let css = "body,table {margin:0} table {width:450px;table-layout:fixed;border-spacing:10px} td {padding:0}";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
    let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("a")).unwrap();
    assert!((table.width - 450.0).abs() < 0.01);
    assert!((cell.width - 100.0).abs() < 0.01, "first cell uses one of four tracks: {}", cell.width);
}

#[test]
fn borderless_collapsed_table_definite_columns_extend_the_grid() {
    for dir in ["ltr", "rtl"] {
        let html = format!("<!doctype html><table id=t dir={dir}><col span=4 style='width:100px'><tr><td id=a>1</td><td>2</td></tr></table>");
        let doc = donnatella_html::parse(&html);
        let css = "body,table {margin:0} table {border-collapse:collapse} td {padding:0}";
        let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
        let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
        let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("a")).unwrap();
        assert_eq!(table.width, 400.0, "{dir} table width");
        assert_eq!(cell.width, 100.0, "{dir} first track width");
        if dir == "rtl" {
            assert_eq!(cell.x - table.x, 300.0, "RTL starts at the rightmost track");
        }
    }
}

#[test]
fn collapsed_table_ignores_used_padding_but_separate_table_keeps_it() {
    for display in ["table", "inline-table"] {
        for collapse in ["collapse", "separate"] {
            let mut geometry = Vec::new();
            for pad in [0, 10] {
                let doc = donnatella_html::parse("<!doctype html><table id=t><tr><td id=c></td></tr></table>");
                let css = format!("body,table {{margin:0}} table {{display:{display};border-collapse:{collapse};border-spacing:0;padding:{pad}px}} td {{width:40px;height:30px;padding:0}}");
                let tree = build_and_layout(&doc, &css, 300.0, &MockMetrics);
                let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
                let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("c")).unwrap();
                assert_eq!(table.props.padding[0], donnatella_css::Length::Px(pad as f64));
                geometry.push((table.width, table.height, cell.x - table.x, cell.y - table.y));
            }
            if collapse == "collapse" {
                assert_eq!(geometry[0], geometry[1], "{display} collapsed padding");
            } else {
                assert_eq!(geometry[1].0 - geometry[0].0, 20.0, "{display} separate width");
                assert_eq!(geometry[1].1 - geometry[0].1, 20.0, "{display} separate height");
                assert_eq!(geometry[1].2 - geometry[0].2, 10.0, "{display} separate x");
                assert_eq!(geometry[1].3 - geometry[0].3, 10.0, "{display} separate y");
            }
        }
    }
}

#[test]
fn collapsed_table_outer_border_and_trailing_column_geometry() {
    // These table and cell rectangles agree with Firefox for both sources of
    // a 10px winning outer edge, with and without empty trailing tracks.
    for (kind, table_width, cell_width, cell_offset) in [
        ("", 40.0, 40.0, 0.0),
        ("table", 60.0, 50.0, 5.0),
        ("cell", 60.0, 50.0, 5.0),
        ("both", 60.0, 50.0, 5.0),
    ] {
        for trailing in [false, true] {
            let cols = if trailing { "<col span=3 style='width:50px'>" } else { "" };
            let width = if trailing { "" } else { "width:40px;" };
            let html = format!("<!doctype html><table id=t>{cols}<tr><td id=c style='{width}'></td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let table_border = if matches!(kind, "table" | "both") { "border:10px solid green;" } else { "" };
            let cell_border = if matches!(kind, "cell" | "both") { "border:10px solid green;" } else { "" };
            let css = format!("body,table {{margin:0}} table {{border-collapse:collapse;{table_border}}} td {{padding:0;{cell_border}}}");
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let table = find(&tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            let cell = find(&tree.root, &|b| b.element == doc.get_element_by_id("c")).unwrap();
            let expected_table = if trailing { match kind { "" => 150.0, "cell" => 155.0, _ => 160.0 } } else { table_width };
            let expected_cell = if trailing { 50.0 } else { cell_width };
            assert_eq!(table.width, expected_table, "{kind} trailing={trailing} table");
            assert_eq!(cell.width, expected_cell, "{kind} trailing={trailing} cell");
            assert_eq!(cell.x - table.x, cell_offset, "{kind} trailing={trailing} cell offset");

            let fixed_css = format!("{css} table {{width:200px}}");
            let fixed_tree = build_and_layout(&doc, &fixed_css, 800.0, &MockMetrics);
            let fixed_table = find(&fixed_tree.root, &|b| b.element == doc.get_element_by_id("t")).unwrap();
            let fixed_cell = find(&fixed_tree.root, &|b| b.element == doc.get_element_by_id("c")).unwrap();
            assert_eq!(fixed_table.width, 200.0, "{kind} trailing={trailing} specified table width");
            if !trailing {
                let expected = if kind.is_empty() { 200.0 } else { 190.0 };
                assert_eq!(fixed_cell.width, expected, "{kind} specified cell width");
            } else {
                let expected = match kind { "" => 200.0 / 3.0, "cell" => 65.0, _ => 190.0 / 3.0 };
                assert!((fixed_cell.width - expected).abs() < 0.01, "{kind} specified first track: {}", fixed_cell.width);
            }
        }
    }
}

#[test]
fn writing_mode_preserves_orientation_and_inheritance() {
    use donnatella_layout::WritingMode;
    let html = "<div id=horizontal></div><div id=vr><div id=inherited></div><div id=reset></div></div><div id=vl></div><div id=sr></div><div id=sl></div>";
    let css = "#vr { writing-mode: vertical-rl } #vl { writing-mode: vertical-lr } #sr { writing-mode: sideways-rl } #sl { writing-mode: sideways-lr } #reset { writing-mode: horizontal-tb }";
    let doc = donnatella_html::parse(html);
    let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &donnatella_layout::MockMetrics);
    for (id, expected) in [("horizontal", WritingMode::HorizontalTb), ("vr", WritingMode::VerticalRl), ("inherited", WritingMode::VerticalRl), ("reset", WritingMode::HorizontalTb), ("vl", WritingMode::VerticalLr), ("sr", WritingMode::SidewaysRl), ("sl", WritingMode::SidewaysLr)] {
        let node = doc.get_element_by_id(id).unwrap();
        let b = find(&tree.root, &|b| b.element == Some(node)).unwrap();
        assert_eq!(b.props.writing_mode, expected, "{id}");
        assert_eq!(b.props.writing_mode.is_vertical(), expected != WritingMode::HorizontalTb, "{id}");
    }
}


#[test]
fn base_select_listboxes_lay_out_real_options_groups_and_rich_content() {
    let doc = donnatella_html::parse(r#"
        <!doctype html><select id="list" size="2">
          <option id="one" selected><span id="rich">First</span></option>
          <optgroup id="group" label="Group"><option id="two">Second</option></optgroup>
          <option id="three">Third</option>
        </select>
        <select id="multiple" multiple><option>One</option></select>
        <select id="native" size="2"><option id="native-option">Native</option></select>
        <select id="dropdown"><option id="dropdown-option">Dropdown</option></select>
        <select id="multiple-dropdown" multiple size="1"><option id="popup-option">Popup</option></select>
    "#);
    let css = "body { margin: 0 } select:not(#native) { appearance: base-select }
               #list { width: 140px } #two { min-block-size: 35px }";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let box_for = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node))
    };
    let list = box_for("list").unwrap();
    let first = box_for("one").unwrap();
    let group = box_for("group").unwrap();
    let second = box_for("two").unwrap();
    let third = box_for("three").unwrap();
    assert!(list.is_base_select_listbox());
    assert_eq!((list.width, list.height), (142.0, 50.0));
    assert_eq!((first.x, first.y, first.width, first.height), (list.x + 1.0, list.y + 1.0, 140.0, 24.0));
    assert_eq!(group.y, first.y + first.height);
    assert_eq!(second.x, group.x);
    assert_eq!(second.width, group.width);
    assert!(second.y > group.y);
    assert_eq!(second.height, 35.0);
    assert_eq!(third.y, group.y + group.height);
    assert!(find(first, &|b| b.element == doc.get_element_by_id("rich")).is_some());
    assert_eq!(donnatella_layout::hit_test_visible_overflow(&tree.root, first.x + 1.0, first.y + 1.0), first.element);
    assert_ne!(donnatella_layout::hit_test_visible_overflow(&tree.root, third.x + 1.0, third.y + 1.0), third.element);
    assert_eq!(box_for("multiple").unwrap().height, 98.0);
    for (select, option) in [("native", "native-option"), ("multiple-dropdown", "popup-option")] {
        assert_eq!(box_for(select).unwrap().kind, BoxKind::Replaced);
        assert!(box_for(option).is_none());
    }
    let fallback = box_for("dropdown").unwrap();
    assert_eq!(fallback.kind, BoxKind::InlineBlock);
    assert!(!fallback.custom_select_picker);
    assert!(box_for("dropdown-option").is_none());
}


#[test]
fn scroll_ranges_end_inside_the_scrollport_border() {
    use std::collections::HashMap;

    let doc = donnatella_html::parse(
        "<div id=outer><div id=tall></div></div><div id=fit><div id=child></div></div>",
    );
    let mut tree = build_and_layout(&doc, "body { margin: 0 }
        #outer, #fit { width: 100px; height: 60px; overflow: auto; border: 5px solid }
        #tall { width: 120px; height: 100px } #child { height: 60px }", 300.0, &MockMetrics);
    let outer = doc.get_element_by_id("outer").unwrap();
    let fit = doc.get_element_by_id("fit").unwrap();
    let scrollports = donnatella_layout::apply_scroll_offsets(&mut tree, &HashMap::from([(outer, [100.0; 2])]));
    assert_eq!(scrollports[&outer].maximum, [20.0, 40.0]);
    assert_eq!(scrollports[&outer].offset, [20.0, 40.0]);
    assert!(!scrollports.contains_key(&fit));
    let box_for = |id| {
        let node = doc.get_element_by_id(id).unwrap();
        find(&tree.root, &|b| b.element == Some(node)).unwrap()
    };
    let viewport = box_for("outer");
    let content = box_for("tall");
    assert_eq!(content.x + content.width, viewport.x + viewport.width - 5.0);
    assert_eq!(content.y + content.height, viewport.y + viewport.height - 5.0);
}

#[test]
fn custom_select_dropdown_anchors_the_real_option_boxes_above_page_content() {
    let mut doc = donnatella_html::parse(r#"
        <!doctype html><div id=clipped style="overflow:hidden;height:55px">
          <select id=select>
            <button id=button><selectedcontent id=label></selectedcontent></button>
            <option id=first selected><span>First</span></option>
            <option id=second><span id=rich>Second</span></option>
          </select>
        </div><div id=behind style="height:150px;background:red">Behind</div>
    "#);
    let select = doc.get_element_by_id("select").unwrap();
    let css = "body { margin:0 } select { appearance:base-select; width:100px }
        select::picker(select) { appearance:base-select; background:blue; width:110px }
        #rich { color:lime }";
    let get = |id| doc.get_element_by_id(id).unwrap();
    let (button, second, rich) = (get("button"), get("second"), get("rich"));
    let closed = build_and_layout(&doc, css, 400.0, &MockMetrics);
    assert!(find(&closed.root, &|b| b.element == Some(button)).is_some());
    assert!(find(&closed.root, &|b| b.element == Some(second)).is_none());

    assert!(doc.show_select_picker(select));
    let open = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let select_box = find(&open.root, &|b| b.element == Some(select)).unwrap();
    assert!(select_box.custom_select_picker);
    let picker = open.root.children.iter().find(|b| b.select_picker_owner() == Some(select)).unwrap();
    assert_eq!(picker.props.background, donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize("blue")));
    assert_eq!((picker.x, picker.y, picker.width), (select_box.x, select_box.y + select_box.height, 110.0));
    let second_box = find(picker, &|b| b.element == Some(second)).unwrap();
    assert!(find(second_box, &|b| b.element == Some(rich)).is_some());
    assert_eq!(donnatella_layout::hit_test_visible_overflow(&open.root, second_box.x + 1.0, second_box.y + second_box.height / 2.0), Some(second));
    assert!(find(picker, &|b| b.element == Some(button)).is_none());
}

#[test]
fn visited_foregrounds_use_the_link_cascade_without_changing_normal_styles() {
    let mut doc = donnatella_html::parse(concat!(
        "<body link='#0000ff' vlink='#008000' alink='#ff0000'>",
        "<a id=legacy href='/one'><span id=inherited>Legacy</span></a>",
        "<a id=author href='/two'><span id=override style='color: orange'>Author</span></a>",
        "<span id=peer>Unrelated</span><a id=named>Named</a>",
    ));
    let css = concat!(
        "a:link#author { color: blue; }",
        "a:visited#author { color: purple; background-image: url(/probe); display: block; }",
        "a:visited#author + #peer { color: lime; }",
    );
    let [legacy, inherited, author, overridden, peer, named] =
        ["legacy", "inherited", "author", "override", "peer", "named"]
            .map(|id| doc.get_element_by_id(id).unwrap());
    let mut styler = donnatella_layout::PageStyler::default();
    let normal = styler.style(&doc, css, 200.0, None, &MockMetrics);
    let ink = styler.link_paint_colors(&doc, &normal);
    let rgb = |node| {
        let (anchor, color) = ink[&node];
        (anchor, [color.r, color.g, color.b])
    };
    assert_eq!(rgb(legacy), (legacy, [0, 128, 0]));
    assert_eq!(rgb(inherited), (legacy, [0, 128, 0]));
    assert_eq!(rgb(author), (author, [128, 0, 128]));
    assert_eq!(rgb(overridden), (author, [255, 165, 0]));
    assert!(!ink.contains_key(&peer));
    assert!(!ink.contains_key(&named));
    assert_eq!(normal.elements[&legacy].get("color"), Some("#0000ff"));
    assert_eq!(normal.elements[&author].get("color"), Some("blue"));
    assert!(normal.elements[&author].get("background-image").is_none());
    assert_ne!(normal.elements[&author].get("display"), Some("block"));

    assert!(doc.set_pointer_active(Some(inherited)));
    let normal = styler.style(&doc, css, 200.0, None, &MockMetrics);
    let active = styler.link_paint_colors(&doc, &normal)[&legacy].1;
    assert_eq!([active.r, active.g, active.b], [255, 0, 0]);
}

#[test]
fn fieldset_scroll_port_excludes_only_the_rendered_legend() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field><legend id=legend><span id=badge></span>
         <span id=inner><span id=inner_content></span></span></legend><legend id=other></legend>
         <div id=content></div></fieldset>",
    );
    let mut tree = build_and_layout(&doc, "
        body { margin: 0 }
        fieldset { margin: 0; width: 100px; height: 100px; padding: 20px;
                   border: 10px solid; position: relative; overflow: auto }
        legend { height: 30px; padding: 0 }
        #badge { position: absolute; top: 0; left: 40px; width: 180px; height: 15px }
        #inner { display: block; overflow: auto; width: 20px; height: 20px }
        #inner_content { display: block; height: 100px }
        #content { height: 200px }",
        300.0, &MockMetrics);
    let node = |id| doc.get_element_by_id(id).unwrap();
    let position = |tree: &donnatella_layout::BoxTree, id| {
        let b = find(&tree.root, &|b| b.element == Some(node(id))).unwrap();
        [b.x, b.y]
    };
    let legend = position(&tree, "legend");
    let badge = position(&tree, "badge");
    let other = position(&tree, "other");
    let content = position(&tree, "content");
    let inner_content = position(&tree, "inner_content");
    let offsets = std::collections::HashMap::from([
        (node("field"), [500.0, 70.0]),
        (node("inner"), [0.0, 10.0]),
    ]);
    let ports = donnatella_layout::apply_scroll_offsets(&mut tree, &offsets);
    assert_eq!(ports[&node("field")].offset, [0.0, 70.0]);
    assert_eq!(ports[&node("field")].maximum, [0.0, 150.0]);
    assert_eq!(ports[&node("inner")].offset, [0.0, 10.0]);
    assert_eq!(position(&tree, "legend"), legend);
    assert_eq!(position(&tree, "badge"), badge);
    assert_eq!(position(&tree, "other"), [other[0], other[1] - 70.0]);
    assert_eq!(position(&tree, "content"), [content[0], content[1] - 70.0]);
    assert_eq!(position(&tree, "inner_content"), [inner_content[0], inner_content[1] - 10.0]);
    let hit = |x, y| donnatella_layout::hit_test_visible_overflow(&tree.root, x, y);
    assert_eq!(hit(170.0, 20.0), Some(node("badge")));
    assert_ne!(hit(70.0, 27.0), Some(node("content")));
    assert_eq!(hit(40.0, 35.0), Some(node("content")));
    assert_eq!(hit(40.0, 155.0), Some(node("field")));
}

#[test]
fn fieldset_scroll_ranges_include_in_flow_padding_in_block_flex_and_grid_contents() {
    for display in ["block", "flex", "grid"] {
        for (legend, reserved) in [("", 0.0), ("<legend hidden></legend>", 0.0), ("<legend></legend>", 20.0)] {
            let doc = donnatella_html::parse(&format!(
                "<!doctype html><fieldset id=normal>{legend}<div></div></fieldset>
                 <fieldset id=absolute>{legend}<div></div></fieldset>
                 <fieldset id=fits>{legend}<div></div></fieldset>",
            ));
            let css = format!(
                "body {{ margin: 0 }}
                 fieldset {{ display: {display}; margin: 0; width: 100px; height: 100px;
                             min-width: 0; padding: 11px 17px 23px 29px; border: 10px solid;
                             position: relative; overflow: auto }}
                 legend {{ height: 30px; padding: 0 }}
                 #normal div {{ width: 180px; height: 200px; flex: none }}
                 #absolute div {{ position: absolute; left: 140px; top: 140px; width: 20px; height: 20px }}
                 #fits div {{ width: 40px; height: 40px }}",
            );
            let mut tree = build_and_layout(&doc, &css, 350.0, &MockMetrics);
            let normal = doc.get_element_by_id("normal").unwrap();
            let absolute = doc.get_element_by_id("absolute").unwrap();
            let fits = doc.get_element_by_id("fits").unwrap();
            let ports = donnatella_layout::apply_scroll_offsets(&mut tree, &std::collections::HashMap::new());
            let context = format!("{display} with {legend:?}");
            assert_eq!(ports[&normal].maximum, [80.0, 100.0 + reserved], "{context}");
            assert_eq!(ports[&absolute].maximum, [14.0, 26.0 + reserved], "{context}");
            assert!(!ports.contains_key(&fits), "{context}");
        }
    }
}

#[test]
fn legend_block_margins_limit_centering_without_changing_the_content_reservation() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field><legend id=legend></legend><div id=content></div></fieldset>",
    );
    for (border, height, top, bottom, legend_top, content_top) in [
        (2, 20, -30, 0, -18.0, 6.0),
        (12, 20, -30, 5, -13.0, 16.0),
        (12, 20, -20, -10, -4.0, 16.0),
        (12, 6, -20, 0, 3.0, 16.0),
        (12, 6, -20, 4, 2.0, 16.0),
        (12, 6, 0, 10, 0.0, 20.0),
        (12, 6, 8, -10, 8.0, 16.0),
    ] {
        let css = format!(
            "body {{ margin:0 }}
             fieldset {{ width:40px; margin:0; padding:4px; border:2px solid; border-top-width:{border}px }}
             legend {{ width:10px; height:{height}px; padding:0; margin:{top}px 0 {bottom}px }}
             #content {{ height:10px }}"
        );
        let tree = build_and_layout(&doc, &css, 200.0, &MockMetrics);
        let offset = |id| {
            let node = doc.get_element_by_id(id).unwrap();
            find(&tree.root, &|b| b.element == Some(node)).unwrap().y
        };
        let fieldset_top = offset("field");
        assert_eq!(offset("legend") - fieldset_top, legend_top, "{border}, {height}, {top}, {bottom}");
        assert_eq!(offset("content") - fieldset_top, content_top, "{border}, {height}, {top}, {bottom}");
    }
}

#[test]
fn ordinary_vertical_inline_blocks_measure_and_place_their_block_children() {
    let doc = donnatella_html::parse("<!doctype html><article id=outer>
        <section id=first></section><section id=second></section></article>");
    for (mode, first_x, second_x) in [
        ("vertical-lr", 0.0, 64.0), ("vertical-rl", 64.0, 0.0),
        ("sideways-lr", 0.0, 64.0), ("sideways-rl", 64.0, 0.0),
    ] {
        for size in ["", "box-sizing:border-box;width:120px;min-width:128px;height:200px;max-height:192px"] {
            let css = format!(
                "body {{ margin:0 }} article {{ display:inline-block; writing-mode:{mode}; {size} }}
                 section {{ width:32px; height:160px; border:16px solid }}"
            );
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let rect = |id| {
                let b = find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
                [b.x, b.y, b.width, b.height]
            };
            assert_eq!(rect("outer"), [0.0, 0.0, 128.0, 192.0], "{mode}, {size}");
            assert_eq!(rect("first"), [first_x, 0.0, 64.0, 192.0], "{mode}, {size}");
            assert_eq!(rect("second"), [second_x, 0.0, 64.0, 192.0], "{mode}, {size}");
        }
    }
}

#[test]
fn ordinary_vertical_block_uses_inline_margins_and_rotated_text_lines() {
    let doc = donnatella_html::parse("<!doctype html><article id=outer>
        <section id=text>AAAA BBBB</section><section id=end></section></article>");
    for mode in ["vertical-lr", "vertical-rl"] {
        let css = format!(
            "body {{ margin:0 }} article {{ writing-mode:{mode}; width:80px; height:80px;
                                             font:16px/20px monospace }}
             #text {{ height:40px; margin-top:auto; margin-bottom:auto }}
             #end {{ width:20px; height:20px; margin-top:auto }}"
        );
        let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
        let box_for = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
        let text = box_for("text");
        let end = box_for("end");
        let first = find(text, &|b| b.kind == BoxKind::TextRun && b.text == "AAAA").unwrap();
        let second = find(text, &|b| b.kind == BoxKind::TextRun && b.text == "BBBB").unwrap();
        assert_eq!([text.width, text.height, text.y, end.y], [40.0, 40.0, 20.0, 60.0], "{mode}");
        assert!(first.vertical_text && second.vertical_text, "{mode}");
        assert_eq!(first.x > second.x, mode == "vertical-rl", "{mode}");
        assert_eq!(text.x > end.x, mode == "vertical-rl", "{mode}");
    }
}

#[test]
fn vertical_fieldset_places_its_legend_on_the_logical_block_start_border() {
    for (mode, legend_x, content_x) in [
        ("vertical-lr", 0.0, 16.0), ("vertical-rl", 48.0, 32.0),
        ("sideways-lr", 0.0, 16.0), ("sideways-rl", 48.0, 32.0),
    ] {
        for (attributes, legend_y) in [
            ("align=left", 16.0), ("align=center", 76.0), ("align=right", 136.0),
        ] {
            let doc = donnatella_html::parse(&format!(
                "<!doctype html><fieldset id=field dir=rtl><legend id=legend {attributes}></legend>                 <section id=content></section></fieldset>",
            ));
            let css = format!(
                "body {{ margin:0 }} fieldset {{ writing-mode:{mode}; width:32px; height:160px;
                 margin:0; padding:0; border:16px solid }}
                 legend, section {{ width:16px; height:40px; padding:0 }}"
            );
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let box_for = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
            let field = box_for("field");
            let legend = box_for("legend");
            let content = box_for("content");
            assert_eq!([field.width, field.height], [64.0, 192.0], "{mode}");
            assert_eq!([legend.x, legend.y], [legend_x, legend_y], "{mode} {attributes}");
            let content_y = if mode == "sideways-lr" { 16.0 } else { 136.0 };
            assert_eq!([content.x, content.y], [content_x, content_y], "{mode}");
            let gap = field.fieldset.as_ref().unwrap().legend_gap.unwrap();
            assert_eq!(gap, [legend_x, legend_y, 16.0, 40.0], "{mode} {attributes}");
        }
    }
}

#[test]
fn vertical_fieldset_reserves_space_for_a_thick_legend_and_honors_inline_minimums() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field><legend id=legend>MMMM</legend><section id=body></section></fieldset>",
    );
    for mode in ["vertical-lr", "vertical-rl"] {
        for (author_minimum, field_height) in [("", 64.0), ("min-height:0;", 42.0)] {
            let css = format!(
                "body {{ margin:0 }} fieldset {{ writing-mode:{mode}; width:32px; height:10px;
                   margin:0; padding:0; border:16px solid; font:16px/16px monospace; {author_minimum} }}
                 legend {{ width:24px; padding:0 }} section {{ width:12px; height:10px }}"
            );
            let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
            let box_for = |id| find(&tree.root, &|b| b.element == doc.get_element_by_id(id)).unwrap();
            let field = box_for("field");
            let legend = box_for("legend");
            let body = box_for("body");
            assert_eq!([field.width, field.height], [64.0, field_height], "{mode} {author_minimum}");
            assert_eq!(legend.height, 32.0, "{mode} {author_minimum}");
            assert_eq!(body.x, if mode == "vertical-lr" { 24.0 } else { 28.0 }, "{mode}");
        }
    }
}

#[test]
fn vertical_legend_wraps_to_its_available_inline_size() {
    for (margins, offset, height) in [("0", 16.0, 40.0), ("4px 0 6px", 20.0, 32.0)] {
        let doc = donnatella_html::parse(
            "<!doctype html><fieldset><legend id=legend>AAAA BBBB CCCC</legend></fieldset>",
        );
        let css = format!(
            "body {{ margin:0 }} fieldset {{ writing-mode:vertical-rl; width:80px; height:40px;
                      min-height:0; padding:0; margin:0; border:16px solid; font:16px/16px monospace }}
             legend {{ margin:{margins}; padding:0 }}"
        );
        let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
        let legend = find(&tree.root, &|b| b.element == doc.get_element_by_id("legend")).unwrap();
        assert_eq!([legend.x, legend.y, legend.width, legend.height], [64.0, offset, 48.0, height]);
    }
}

#[test]
fn grid_columns_and_item_alignment_follow_inline_direction() {
    let cases = [
        ("rtl", "normal", "normal", "inherit", "20px", "1", 127.0),
        ("rtl", "normal", "normal", "inherit", "20px", "2", 47.0),
        ("rtl", "normal", "left", "inherit", "20px", "2", 27.0),
        ("rtl", "normal", "right", "inherit", "20px", "2", 47.0),
        ("rtl", "normal", "self-start", "ltr", "20px", "2", 27.0),
        ("rtl", "normal", "self-end", "ltr", "20px", "2", 47.0),
        ("rtl", "left", "start", "inherit", "20px", "2", 27.0),
        ("rtl", "right", "start", "inherit", "20px", "2", 47.0),
        ("rtl", "normal", "start", "inherit", "90px", "2", -23.0),
        ("rtl", "normal", "end", "inherit", "90px", "2", 27.0),
        ("rtl", "normal", "center", "inherit", "90px", "2", 2.0),
        ("ltr", "normal", "end", "inherit", "90px", "2", 37.0),
        ("rtl", "normal", "safe end", "inherit", "90px", "2", -23.0),
        ("rtl", "normal", "safe center", "inherit", "90px", "2", -23.0),
        ("rtl", "space-between", "center", "inherit", "20px", "2", 17.0),
    ];
    let doc = donnatella_html::parse("<!doctype html><div id=grid><div id=item></div></div>");
    let grid_id = doc.get_element_by_id("grid");
    let item_id = doc.get_element_by_id("item");
    for (direction, justify_content, justify_self, item_direction, width, column, x) in cases {
        let css = format!(
            "body {{ margin:0 }}
            #grid {{ display:grid; width:150px; grid-template-columns:75px 50px;
                     grid-auto-rows:30px; gap:0 5px; direction:{direction}; justify-content:{justify_content} }}
            #item {{ margin:0 3px 0 7px; height:10px; width:{width}; grid-column:{column};
                     justify-self:{justify_self}; direction:{item_direction} }}",
        );
        let tree = build_and_layout(&doc, &css, 800.0, &MockMetrics);
        let grid = find(&tree.root, &|b| b.element == grid_id).unwrap();
        let item = find(grid, &|b| b.element == item_id).unwrap();
        assert_eq!(item.x - grid.x, x, "{direction}/{justify_content}/{justify_self}/{item_direction}/{width}/{column}");
    }
}

#[test]
fn grid_fieldset_preserves_safe_rtl_alignment_in_its_anonymous_grid() {
    let doc = donnatella_html::parse("<!doctype html><fieldset id=grid><legend></legend><div id=item></div></fieldset>");
    let css = "body { margin:0 }
        #grid { display:grid; width:150px; min-width:0; margin:0; padding:0; border:0;
                grid-template-columns:75px 50px; gap:0 5px; direction:rtl; justify-items:safe end }
        legend { margin:0; padding:0 }
        #item { margin:0 3px 0 7px; height:10px; width:90px; grid-column:2 }";
    let tree = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let grid = find(&tree.root, &|b| b.element == doc.get_element_by_id("grid")).unwrap();
    let item = find(grid, &|b| b.element == doc.get_element_by_id("item")).unwrap();
    assert_eq!(item.x - grid.x, -23.0);
}

/// `overflow` on the body belongs to the viewport: a popup positioned past
/// the end of a short body is still part of the page.
#[test]
fn body_overflow_is_the_viewports_and_does_not_clip_the_body() {
    use donnatella_layout::Overflow;
    fn body_overflow(css: &str) -> [Overflow; 2] {
        let doc = donnatella_html::parse("<body><div id=menu style='position: absolute; top: 40px; height: 500px'>menu</div><p>short</p>");
        let tree = donnatella_layout::build_and_layout(&doc, css, 600.0, &donnatella_layout::MockMetrics);
        let body = doc.get_elements_by_tag_name("body")[0];
        fn find(b: &donnatella_layout::BoxNode, node: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
            if b.element == Some(node) { return Some(b); }
            b.children.iter().find_map(|child| find(child, node))
        }
        find(&tree.root, body).unwrap().props.overflow
    }
    assert_eq!(body_overflow("body { overflow-y: scroll }"), [Overflow::Visible; 2]);
    assert_eq!(body_overflow("body { overflow: hidden }"), [Overflow::Visible; 2]);
    // the root element's own overflow is the one that goes to the viewport
    assert_eq!(body_overflow("html { overflow: hidden } body { overflow: hidden }"), [Overflow::Hidden; 2]);
}
