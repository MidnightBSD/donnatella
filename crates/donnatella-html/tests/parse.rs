//! Integration tests for donnatella-html parsing.

use donnatella_dom::{serialize_document, Namespace, QuirksMode};
use donnatella_html::{parse, parse_with_mode, ParseProgress, ParserMode, ScriptedParser};

fn body_text(doc: &donnatella_dom::Document) -> String {
    doc.body().map(|b| doc.text_content(b)).unwrap_or_default()
}

#[test]
fn simple_document_structure() {
    let doc = parse("<!DOCTYPE html><html><head><title>Hi</title></head><body><p>Hello</p></body></html>");
    assert_eq!(doc.quirks_mode, QuirksMode::NoQuirks);
    let html = doc.document_element().unwrap();
    assert_eq!(doc.element_name(html), Some("html"));
    assert!(doc.head().is_some());
    assert!(doc.body().is_some());
    let title = doc.get_elements_by_tag_name("title")[0];
    assert_eq!(doc.text_content(title), "Hi");
    assert_eq!(body_text(&doc), "Hello");
}

#[test]
fn template_contents_are_in_a_detached_fragment() {
    let doc = parse(
        "<body>before<template id='t'><p>inert <b>markup</b></p><script>window.ran = true;</script></template>after</body>",
    );
    let template = doc.get_element_by_id("t").expect("template");
    let content = doc.template_content(template).expect("template content");
    let p = doc.children(content)[0];

    assert!(doc.children(template).is_empty());
    assert_eq!(doc.parent(p), Some(content));
    assert_eq!(doc.text_content(content), "inert markupwindow.ran = true;");
    assert_eq!(doc.text_content(doc.body().unwrap()), "beforeafter");
    assert_eq!(doc.get_elements_by_tag_name("script").len(), 0);
    let serialized = serialize_document(&doc);
    assert!(serialized.contains("<template id=\"t\"><p>inert <b>markup</b></p><script>window.ran = true;</script></template>"));
}

#[test]
fn template_in_head_restores_head_insertion_mode() {
    let doc = parse(
        "<html><head><template id='t'><p>inert</p></template><title>after template</title></head><body><p>outside</p></body></html>",
    );
    let template = doc.get_element_by_id("t").expect("head template");
    let content = doc.template_content(template).unwrap();
    let title = doc.get_elements_by_tag_name("title")[0];
    assert_eq!(doc.parent(title), doc.head());
    assert_eq!(doc.text_content(content), "inert");
    assert_eq!(body_text(&doc), "outside");
}

#[test]
fn stray_template_end_tag_does_not_pop_the_document_stack() {
    let doc = parse("<body><p>before</template><p>after</body>");
    let paragraphs = doc.get_elements_by_tag_name("p");
    assert_eq!(paragraphs.len(), 2);
    assert_eq!(doc.text_content(paragraphs[0]), "before");
    assert_eq!(doc.text_content(paragraphs[1]), "after");
    assert_eq!(doc.parent(paragraphs[1]), doc.body());
}

#[test]
fn template_table_tokens_resume_the_enclosing_insertion_mode() {
    let doc = parse("<table><template id='rows'><tr> <td>x</template><tr><td>outside</table>");
    let template = doc.get_element_by_id("rows").unwrap();
    let table = doc.get_elements_by_tag_name("table")[0];
    let content = doc.template_content(template).unwrap();
    assert_eq!(doc.parent(template), Some(table));
    assert_eq!(doc.element_name(doc.children(content)[0]), Some("tr"));
    assert_eq!(doc.text_content(content), " x");
    assert_eq!(doc.element_name(doc.children(table)[1]), Some("tbody"));
    assert_eq!(doc.text_content(table), "outside");
}

#[test]
fn foster_parenting_stays_in_the_innermost_template() {
    let doc = parse("<table><template id='outer'><template><table>A<tr><td>x</table></template><col></template></table>");
    let outer = doc.get_element_by_id("outer").unwrap();
    let outer_content = doc.template_content(outer).unwrap();
    let inner = doc.children(outer_content)[0];
    let content = doc.template_content(inner).unwrap();
    assert_eq!(doc.text_content(doc.children(content)[0]), "A");
    assert_eq!(doc.element_name(doc.children(content)[1]), Some("table"));
    assert_eq!(doc.element_name(doc.children(outer_content)[1]), Some("col"));
    assert_eq!(body_text(&doc), "");
}

#[test]
fn template_fragment_uses_its_context_without_consuming_it() {
    let mut doc = parse("<template id='t'></template>");
    let template = doc.get_element_by_id("t").unwrap();
    let content = doc.template_content(template).unwrap();
    donnatella_html::parse_fragment_into(&mut doc, content, "template", "</template><td>first<td>second");
    let names: Vec<_> = doc.children(content).iter().map(|&child| doc.element_name(child)).collect();
    assert_eq!(names, [Some("td"), Some("td")]);
    assert_eq!(doc.text_content(content), "firstsecond");
}

#[test]
fn misnested_formatting_reparents_the_special_block_and_preserves_attributes() {
    let doc = parse("<b class=x>1<i id=y>2<p>3</b>4");
    assert!(serialize_document(&doc).contains(concat!(
        "<body><b class=\"x\">1<i id=\"y\">2</i></b>",
        "<i id=\"y\"><p><b class=\"x\">3</b>4</p></i></body>"
    )));
}

#[test]
fn formatting_recovery_stays_in_the_template_fragment() {
    for (markup, expected) in [
        (
            "<body><template><i><menu>Foo</i>",
            "<template><i></i><menu><i>Foo</i></menu></template>",
        ),
        (
            "<template><a><table><a>",
            "<template><a><a></a><table></table></a></template>",
        ),
    ] {
        let doc = parse(markup);
        let template = doc.get_elements_by_tag_name("template")[0];
        let content = doc.template_content(template).unwrap();
        assert!(doc.children(template).is_empty());
        assert!(!doc.children(content).is_empty());
        assert!(serialize_document(&doc).contains(expected));
        assert_eq!(body_text(&doc), "");
    }
}

#[test]
fn document_bom_is_removed_without_removing_an_interior_character() {
    let doc = parse("\u{FEFF}<!doctype html><title>Hi</title><p>A\u{FEFF}B</p>");
    assert_eq!(doc.quirks_mode, QuirksMode::NoQuirks);
    let title = doc.get_elements_by_tag_name("title")[0];
    assert_eq!(doc.parent(title), doc.head());
    assert_eq!(body_text(&doc), "A\u{FEFF}B");
}

#[test]
fn fragment_preserves_a_leading_bom_character() {
    let mut doc = parse("<main></main>");
    let main = doc.get_elements_by_tag_name("main")[0];
    donnatella_html::parse_fragment_into(&mut doc, main, "main", "\u{FEFF}content");
    assert_eq!(doc.text_content(main), "\u{FEFF}content");
}

#[test]
fn implied_html_head_body() {
    let doc = parse("<p>just a paragraph");
    assert!(doc.document_element().is_some());
    assert!(doc.head().is_some());
    assert!(doc.body().is_some());
    assert_eq!(body_text(&doc), "just a paragraph");
    assert_eq!(doc.quirks_mode, QuirksMode::Quirks); // no doctype
}

#[test]
fn attributes_and_quoting() {
    let doc = parse(r#"<body><div id="a" class='b c' data-x=plain empty=""></div></body>"#);
    let div = doc.get_elements_by_tag_name("div")[0];
    assert_eq!(doc.get_attribute(div, "id"), Some("a"));
    assert_eq!(doc.get_attribute(div, "class"), Some("b c"));
    assert_eq!(doc.get_attribute(div, "data-x"), Some("plain"));
    assert_eq!(doc.get_attribute(div, "empty"), Some(""));
    // case-insensitive lookup
    assert_eq!(doc.get_attribute(div, "ID"), Some("a"));
}

#[test]
fn duplicate_attribute_first_wins() {
    let doc = parse(r#"<body><p id="one" id="two">x</p></body>"#);
    let p = doc.get_elements_by_tag_name("p")[0];
    assert_eq!(doc.get_attribute(p, "id"), Some("one"));
}

#[test]
fn character_references() {
    let doc = parse("<body><p>a &amp; b &lt;tag&gt; &quot;q&quot; &#65;&#x42; &copy; &nbsp;end</p></body>");
    assert_eq!(body_text(&doc), "a & b <tag> \"q\" AB \u{A9} \u{A0}end");
}

#[test]
fn legacy_reference_without_semicolon() {
    let doc = parse("<body><p>&copy 2024 &amp x</p></body>");
    assert_eq!(body_text(&doc), "\u{A9} 2024 & x");
}

#[test]
fn reference_not_expanded_in_attribute_when_followed_by_alnum() {
    let doc = parse("<body><a href=\"?a=1&copy=2\">x</a></body>");
    let a = doc.get_elements_by_tag_name("a")[0];
    assert_eq!(doc.get_attribute(a, "href"), Some("?a=1&copy=2"));
}

#[test]
fn numeric_reference_remap_and_bad_values() {
    // 0x80 remaps to EURO SIGN per the spec's Windows-1252 table
    let doc = parse("<body><p>&#x80; &#0; &#xD800;</p></body>");
    assert_eq!(body_text(&doc), "\u{20AC} \u{FFFD} \u{FFFD}");
}

#[test]
fn processing_instructions() {
    let doc = parse("<body><?t  a=\"b\"?><?e?><?q a?b><?xml version='1.0'?><?1?>");
    let body = doc.body().unwrap();
    let nodes: Vec<String> = doc
        .children(body)
        .iter()
        .map(|&c| match doc.kind(c) {
            donnatella_dom::NodeKind::ProcessingInstruction { target, data } => format!("{target}|{data}"),
            donnatella_dom::NodeKind::Comment { data } => format!("comment|{data}"),
            _ => "other".to_string(),
        })
        .collect();
    assert_eq!(nodes, ["t|a=\"b\"", "e|", "q|a?b", "comment|?xml version='1.0'?", "comment|?1?"]);
}

#[test]
fn comments() {
    let doc = parse("<body><!-- a comment --><p>x<!-- inner --></p><?bogus pi?></body>");
    let body = doc.body().unwrap();
    let comments: Vec<_> = doc
        .get_elements_by_tag_name("*")
        .into_iter()
        .filter(|&n| matches!(doc.kind(n), donnatella_dom::NodeKind::Comment { .. }))
        .collect();
    let _ = comments;
    // walk body children
    let kinds: Vec<String> = doc
        .children(body)
        .iter()
        .map(|&c| match doc.kind(c) {
            donnatella_dom::NodeKind::Comment { data } => format!("comment:{}", data),
            donnatella_dom::NodeKind::Element { name, .. } => format!("el:{}", name),
            donnatella_dom::NodeKind::Text { .. } => "text".to_string(),
            donnatella_dom::NodeKind::Cdata { .. } => "cdata".to_string(),
            _ => "other".to_string(),
        })
        .collect();
    assert_eq!(kinds, vec!["comment: a comment ", "el:p", "other"]);
}

#[test]
fn void_and_self_closing_elements() {
    let doc = parse("<body><p>a<br>b<img src=\"x.png\"/>c</p><hr><input type=text></body>");
    let p = doc.get_elements_by_tag_name("p")[0];
    assert_eq!(doc.text_content(p), "abc");
    let kids: Vec<&str> = doc
        .children(p)
        .iter()
        .filter_map(|&c| doc.element_name(c))
        .collect();
    assert_eq!(kids, vec!["br", "img"]);
    assert_eq!(doc.get_elements_by_tag_name("input").len(), 1);
}

#[test]
fn hr_closes_the_paragraph_but_br_stays_inside() {
    use donnatella_html::{parse_with_mode, ParserMode};
    for mode in [ParserMode::Html4, ParserMode::Html5] {
        let doc = parse_with_mode("<p>First<br>Second<hr><p>Last", mode);
        let paragraphs = doc.get_elements_by_tag_name("p");
        let rule = doc.get_elements_by_tag_name("hr")[0];
        let line_break = doc.get_elements_by_tag_name("br")[0];
        assert_eq!(paragraphs.len(), 2, "{mode:?}");
        assert_eq!(doc.parent(line_break), Some(paragraphs[0]), "{mode:?}");
        assert_eq!(doc.parent(rule), doc.body(), "{mode:?}");
        assert_eq!(doc.next_sibling(paragraphs[0]), Some(rule), "{mode:?}");
        assert_eq!(doc.next_sibling(rule), Some(paragraphs[1]), "{mode:?}");
        assert_eq!(doc.text_content(paragraphs[0]), "FirstSecond", "{mode:?}");
        assert!(doc.children(rule).is_empty(), "{mode:?}");
    }
}

#[test]
fn script_is_rawtext() {
    let doc = parse("<body><script>if (a < b && c > d) { x = \"</div>\"; }</script></body>");
    let script = doc.get_elements_by_tag_name("script")[0];
    assert_eq!(
        doc.text_content(script),
        "if (a < b && c > d) { x = \"</div>\"; }"
    );
    // no div element should exist
    assert!(doc.get_elements_by_tag_name("div").is_empty());
}

#[test]
fn title_is_rcdata() {
    let doc = parse("<head><title>a &amp; b</title></head>");
    let title = doc.get_elements_by_tag_name("title")[0];
    assert_eq!(doc.text_content(title), "a & b");
}

#[test]
fn style_is_rawtext() {
    let doc = parse("<head><style>p > b { color: red; }</style></head>");
    let style = doc.get_elements_by_tag_name("style")[0];
    assert_eq!(doc.text_content(style), "p > b { color: red; }");
}

#[test]
fn paragraphs_auto_close() {
    let doc = parse("<body><p>one<p>two<p>three</body>");
    let ps = doc.get_elements_by_tag_name("p");
    assert_eq!(ps.len(), 3);
    assert_eq!(doc.text_content(ps[0]), "one");
    assert_eq!(doc.text_content(ps[1]), "two");
    assert_eq!(doc.text_content(ps[2]), "three");
}

#[test]
fn list_items_auto_close() {
    let doc = parse("<body><ul><li>a<li>b<li>c</ul></body>");
    let lis = doc.get_elements_by_tag_name("li");
    assert_eq!(lis.len(), 3);
    assert_eq!(doc.text_content(lis[1]), "b");
}

#[test]
fn nested_ordered_list_items_close_in_their_own_list() {
    let doc = parse(
        "<ol start=-2><li>outer<ol reversed start=5><li>inner one<li>inner two</ol><li>last</ol>",
    );
    let lists = doc.get_elements_by_tag_name("ol");
    let items = doc.get_elements_by_tag_name("li");

    assert_eq!(items.len(), 4);
    assert_eq!(doc.children(lists[0]), &[items[0], items[3]]);
    assert_eq!(doc.parent(lists[1]), Some(items[0]));
    assert_eq!(doc.children(lists[1]), &[items[1], items[2]]);
    assert_eq!(doc.text_content(items[1]), "inner one");
    assert_eq!(doc.text_content(items[2]), "inner two");
}

#[test]
fn stray_list_item_end_tag_cannot_close_an_outer_item() {
    let doc = parse("<ol><li>outer<ul></li><li>inner</ul><li>last</ol>");
    let outer = doc.get_elements_by_tag_name("ol")[0];
    let inner = doc.get_elements_by_tag_name("ul")[0];
    let items = doc.get_elements_by_tag_name("li");

    assert_eq!(items.len(), 3);
    assert_eq!(doc.children(outer), &[items[0], items[2]]);
    assert_eq!(doc.parent(inner), Some(items[0]));
    assert_eq!(doc.children(inner), &[items[1]]);
}

#[test]
fn description_items_close_the_previous_term_or_description() {
    let doc = parse("<dl><dt><div>term A<dd>definition A<dt>term B<dd>definition B</dl>");
    let list = doc.get_elements_by_tag_name("dl")[0];
    let terms = doc.get_elements_by_tag_name("dt");
    let descriptions = doc.get_elements_by_tag_name("dd");

    assert_eq!(terms.len(), 2);
    assert_eq!(descriptions.len(), 2);
    assert_eq!(
        doc.children(list),
        &[terms[0], descriptions[0], terms[1], descriptions[1]]
    );
    assert_eq!(doc.text_content(terms[0]), "term A");
}

#[test]
fn description_item_end_tag_uses_default_scope() {
    let doc = parse("<dl><dd><button>button</dd>after</dl>");
    let list = doc.get_elements_by_tag_name("dl")[0];
    let description = doc.get_elements_by_tag_name("dd")[0];

    assert_eq!(doc.text_content(description), "button");
    assert_eq!(doc.text_content(list), "buttonafter");
}

#[test]
fn special_elements_other_than_address_div_and_p_stop_list_item_autoclose() {
    let doc = parse("<ul><li>outer<section><li>inner</section><li>last</ul>");
    let list = doc.get_elements_by_tag_name("ul")[0];
    let section = doc.get_elements_by_tag_name("section")[0];
    let items = doc.get_elements_by_tag_name("li");

    assert_eq!(items.len(), 3);
    assert_eq!(doc.children(list), &[items[0], items[2]]);
    assert_eq!(doc.parent(section), Some(items[0]));
    assert_eq!(doc.children(section), &[items[1]]);
}

#[test]
fn heading_closes_p() {
    let doc = parse("<body><p>text<h1>Title</h1></body>");
    let h1 = doc.get_elements_by_tag_name("h1")[0];
    assert_eq!(doc.text_content(h1), "Title");
    let p = doc.get_elements_by_tag_name("p")[0];
    assert_eq!(doc.text_content(p), "text");
}

#[test]
fn table_structure_with_implied_tbody() {
    let doc = parse("<body><table><tr><td>a<td>b<tr><td>c</table></body>");
    assert_eq!(doc.get_elements_by_tag_name("table").len(), 1);
    assert_eq!(doc.get_elements_by_tag_name("tbody").len(), 1);
    assert_eq!(doc.get_elements_by_tag_name("tr").len(), 2);
    assert_eq!(doc.get_elements_by_tag_name("td").len(), 3);
}

#[test]
fn explicit_row_group_end_tags_preserve_the_enclosing_table() {
    for mode in [ParserMode::Html4, ParserMode::Html5] {
        let doc = parse_with_mode(
            "<table id=first><thead><tr><th>H</th></tr></thead>\
             <tbody><tr><td>B</td></tr></tbody><tfoot><tr><td>F</td></tr></tfoot></table>\
             <table id=second><tr><td>Next</td></tr></table><p>After</p>",
            mode,
        );
        let body = doc.body().unwrap();
        let first = doc.get_element_by_id("first").unwrap();
        let second = doc.get_element_by_id("second").unwrap();
        let groups: Vec<_> = doc
            .children(first)
            .iter()
            .filter_map(|&child| doc.element_name(child))
            .collect();
        assert_eq!(groups, ["thead", "tbody", "tfoot"]);
        assert_eq!(doc.parent(first), Some(body));
        assert_eq!(doc.parent(second), Some(body));
        assert_eq!(doc.text_content(first), "HBF");
        assert_eq!(doc.text_content(second), "Next");
    }
}

#[test]
fn legacy_table_groups_and_mixed_cells_close_when_end_tags_are_omitted() {
    for mode in [ParserMode::Html4, ParserMode::Html5] {
        let doc = parse_with_mode(
            "<table><thead><tr><th>A<td>B<tfoot><tr><td>C<th>D<tbody><tr><td>E<td>F</table>",
            mode,
        );
        let table = doc.get_elements_by_tag_name("table")[0];
        let groups: Vec<_> = doc
            .children(table)
            .iter()
            .map(|&group| (doc.element_name(group).unwrap(), doc.text_content(group)))
            .collect();
        assert_eq!(
            groups,
            [("thead", "AB".into()), ("tfoot", "CD".into()), ("tbody", "EF".into())]
        );
        let cells: Vec<_> = doc
            .get_elements_by_tag_name("tr")
            .into_iter()
            .map(|row| {
                doc.children(row)
                    .iter()
                    .filter_map(|&cell| doc.element_name(cell))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            cells,
            [vec!["th", "td"], vec!["td", "th"], vec!["td", "td"]]
        );
    }
}

#[test]
fn unmatched_row_group_end_tag_does_not_close_a_cell_or_row() {
    let doc = parse("<table><tbody><tr><td>A</thead>B</td><td>C</td></tr></tbody></table>");
    let cells = doc.get_elements_by_tag_name("td");
    assert_eq!(cells.len(), 2);
    assert_eq!(doc.parent(cells[0]), doc.parent(cells[1]));
    assert_eq!(doc.text_content(cells[0]), "AB");
    assert_eq!(doc.text_content(cells[1]), "C");
}

#[test]
fn foster_parenting_moves_text_before_table() {
    let doc = parse("<body><table>hello<tr><td>x</td></tr></table></body>");
    let body = doc.body().unwrap();
    // first child of body should be the text "hello", then the table
    let first = doc.first_child(body).unwrap();
    assert!(matches!(doc.kind(first), donnatella_dom::NodeKind::Text { .. }));
    assert_eq!(doc.text_content(first), "hello");
    let table = doc.get_elements_by_tag_name("table")[0];
    assert_eq!(doc.parent(table), Some(body));
}

#[test]
fn misnested_formatting_closes_after_the_reparented_text() {
    let doc = parse("<body><b>1<p>2</b>3</p></body>");
    assert!(serialize_document(&doc).contains("<body><b>1</b><p><b>2</b>3</p></body>"));
}

#[test]
fn anchor_in_active_formatting() {
    let doc = parse("<body><a href=/1>x</a><a href=/2>y</a></body>");
    let as_ = doc.get_elements_by_tag_name("a");
    assert_eq!(as_.len(), 2);
    assert_eq!(doc.get_attribute(as_[0], "href"), Some("/1"));
    assert_eq!(doc.get_attribute(as_[1], "href"), Some("/2"));
}

#[test]
fn select_options() {
    let doc = parse("<body><select><option>a<option>b</select></body>");
    let opts = doc.get_elements_by_tag_name("option");
    assert_eq!(opts.len(), 2);
    assert_eq!(doc.text_content(opts[0]), "a");
    assert_eq!(doc.text_content(opts[1]), "b");
}

#[test]
fn html5_select_preserves_customizable_markup_and_html4_keeps_legacy_rules() {
    let html = "<select><button><selectedcontent></selectedcontent></button>\
        <optgroup><option><span>One</span><option>Two<hr><option>Three</select><p>After";
    let doc = parse(html);
    let select = doc.get_elements_by_tag_name("select")[0];
    let button = doc.get_elements_by_tag_name("button")[0];
    let selectedcontent = doc.get_elements_by_tag_name("selectedcontent")[0];
    assert_eq!(doc.parent(button), Some(select));
    assert_eq!(doc.parent(selectedcontent), Some(button));
    let options = doc.select_option_nodes(select);
    assert_eq!(options.len(), 3);
    assert_eq!(doc.text_content(options[0]), "One");
    let spans = doc.get_elements_by_tag_name("span");
    assert_eq!(spans.len(), 2);
    assert_eq!(doc.parent(spans[0]), Some(selectedcontent));
    assert_eq!(doc.parent(spans[1]), Some(options[0]));
    assert_eq!(doc.parent(doc.get_elements_by_tag_name("hr")[0]), Some(select));
    assert_eq!(doc.parent(doc.get_elements_by_tag_name("p")[0]), doc.body());

    let legacy = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
    assert!(legacy.get_elements_by_tag_name("selectedcontent").is_empty());
    assert!(legacy.get_elements_by_tag_name("span").is_empty());
}

#[test]
fn svg_foreign_content() {
    let doc = parse("<body><svg viewBox=\"0 0 10 10\"><foreignObject><p>hi</p></foreignObject><circle/></svg></body>");
    let svg = doc.get_elements_by_tag_name("svg")[0];
    assert_eq!(doc.element_namespace(svg), Some(&Namespace::Svg));
    let fo = doc.get_elements_by_tag_name("foreignObject");
    assert_eq!(fo.len(), 1);
    assert_eq!(doc.element_namespace(fo[0]), Some(&Namespace::Svg));
    // inside foreignObject (integration point) HTML rules apply
    assert_eq!(doc.get_elements_by_tag_name("p").len(), 1);
    let circle = doc.get_elements_by_tag_name("circle");
    assert_eq!(circle.len(), 1);
}

#[test]
fn mathml_foreign_content() {
    let doc = parse("<body><math><mi>x</mi></math></body>");
    let math = doc.get_elements_by_tag_name("math")[0];
    assert_eq!(doc.element_namespace(math), Some(&Namespace::MathMl));
    assert_eq!(doc.get_elements_by_tag_name("mi").len(), 1);
}

#[test]
fn cdata_in_html_is_bogus_comment() {
    let doc = parse("<body><p><![CDATA[not cdata]]></p></body>");
    let p = doc.get_elements_by_tag_name("p")[0];
    // the CDATA becomes a comment node inside p
    let has_comment = doc
        .children(p)
        .iter()
        .any(|&c| matches!(doc.kind(c), donnatella_dom::NodeKind::Comment { .. }));
    assert!(has_comment);
}

#[test]
fn content_after_body_end_tag() {
    let doc = parse("<html><body><p>x</p></body></html><p>after</p>");
    // the trailing <p> is reprocessed into body
    let ps = doc.get_elements_by_tag_name("p");
    assert_eq!(ps.len(), 2);
    assert_eq!(doc.text_content(ps[1]), "after");
}

#[test]
fn end_br_becomes_start_br() {
    let doc = parse("<body><p>a</br>b</p></body>");
    let p = doc.get_elements_by_tag_name("p")[0];
    let brs = doc.get_elements_by_tag_name("br");
    assert_eq!(brs.len(), 1);
    assert_eq!(doc.parent(brs[0]), Some(p));
}

#[test]
fn image_renamed_to_img() {
    let doc = parse("<body><image src=x.png></body>");
    assert_eq!(doc.get_elements_by_tag_name("img").len(), 1);
    assert_eq!(doc.get_elements_by_tag_name("image").len(), 0);
}

#[test]
fn doctype_public_ids_set_quirks() {
    let strict = parse(
        r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd"><html></html>"#,
    );
    assert_eq!(strict.quirks_mode, QuirksMode::NoQuirks);
    let transitional = parse(
        r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd"><html></html>"#,
    );
    assert_eq!(transitional.quirks_mode, QuirksMode::LimitedQuirks);
    let legacy = parse("<!DOCTYPE HTML PUBLIC \"-//IETF//DTD HTML 2.0//EN\"><html></html>");
    assert_eq!(legacy.quirks_mode, QuirksMode::Quirks);
    let bad_name = parse("<!DOCTYPE foo><html></html>");
    assert_eq!(bad_name.quirks_mode, QuirksMode::Quirks);
}

#[test]
fn html5_doctype_modes_distinguish_public_prefixes_and_system_ids() {
    for (public, system, mode) in [
        ("-//iEtf//dTd html 3//en", None, QuirksMode::Quirks),
        (
            "-//WebTechs//DTD Mozilla HTML//EN",
            None,
            QuirksMode::Quirks,
        ),
        (
            "-/W3C/DTD HTML 4.0 Transitional/EN",
            None,
            QuirksMode::Quirks,
        ),
        (
            "-//W3O//DTD W3 HTML Strict 3.0//EN//",
            None,
            QuirksMode::Quirks,
        ),
        (
            "-//W3O//DTD W3 HTML Strict 3.0//EN// suffix",
            None,
            QuirksMode::NoQuirks,
        ),
        ("HTML", None, QuirksMode::Quirks),
        ("HTML suffix", None, QuirksMode::NoQuirks),
        (
            "Unknown",
            Some("HTTP://WWW.IBM.COM/data/dtd/v11/ibmxhtml1-transitional.dtd"),
            QuirksMode::Quirks,
        ),
        (
            "-//W3C//DTD HTML 4.01 Frameset//EN",
            None,
            QuirksMode::Quirks,
        ),
        (
            "-//W3C//DTD HTML 4.01 Frameset//EN",
            Some(""),
            QuirksMode::Quirks,
        ),
        (
            "-//W3C//DTD HTML 4.01 Frameset//EN",
            Some("frameset.dtd"),
            QuirksMode::LimitedQuirks,
        ),
        (
            "-//W3C//DTD XHTML 1.0 Transitional//EN",
            None,
            QuirksMode::LimitedQuirks,
        ),
    ] {
        let system_text = system.map_or_else(String::new, |id| format!(" \"{id}\""));
        let doc = parse(&format!(
            "<!doctype html public \"{public}\"{system_text}><p>x"
        ));
        assert_eq!(doc.quirks_mode, mode, "{public} {system:?}");
    }
}

#[test]
fn script_created_stream_classifies_doctype_when_the_token_is_complete() {
    let mut parser = ScriptedParser::script_created(true, true);
    let mut doc = donnatella_dom::Document::new();
    for markup in ["<!doctype html public", " \"-//IETF//DTD HTML 3//\""] {
        assert!(parser.insert(markup));
        assert_eq!(parser.advance(&mut doc), ParseProgress::InsertionPoint);
        assert_eq!(doc.quirks_mode, QuirksMode::NoQuirks);
    }
    assert!(parser.insert(">"));
    assert_eq!(parser.advance(&mut doc), ParseProgress::InsertionPoint);
    assert_eq!(doc.quirks_mode, QuirksMode::Quirks);
}

#[test]
fn table_start_preserves_open_paragraph_only_in_quirks_mode() {
    for (doctype, preserves_paragraph) in [
        ("", true),
        ("<!doctype html>", false),
        ("<!doctype html public '-//W3C//DTD XHTML 1.0 Transitional//EN'>", false),
    ] {
        let doc = parse(&format!("{doctype}<p id=paragraph>text<table id=table><tr><td>cell</table>"));
        let table = doc.get_element_by_id("table").unwrap();
        let expected_parent = if preserves_paragraph {
            doc.get_element_by_id("paragraph")
        } else {
            doc.body()
        };
        assert_eq!(doc.parent(table), expected_parent, "{doctype}");
        assert_eq!(doc.text_content(table), "cell");
    }
}

#[test]
fn html4_mode_quirks_rules() {
    let strict = parse_with_mode(
        r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd"><p>x"#,
        ParserMode::Html4,
    );
    assert_eq!(strict.quirks_mode, QuirksMode::NoQuirks);
    let transitional = parse_with_mode(
        r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><p>x"#,
        ParserMode::Html4,
    );
    assert_eq!(transitional.quirks_mode, QuirksMode::LimitedQuirks);
    let none = parse_with_mode("<p>x", ParserMode::Html4);
    assert_eq!(none.quirks_mode, QuirksMode::Quirks);
}

#[test]
fn get_element_by_id_and_tag_name() {
    let doc = parse(r#"<body><div id="main"><span class="a">1</span><span class="b">2</span></div></body>"#);
    let main = doc.get_element_by_id("main").unwrap();
    assert_eq!(doc.element_name(main), Some("div"));
    assert_eq!(doc.get_elements_by_tag_name("span").len(), 2);
    // html, head, body, div, span, span
    assert_eq!(doc.get_elements_by_tag_name("*").len(), 6);
    assert!(doc.get_element_by_id("nope").is_none());
}

#[test]
fn serialize_round_trip() {
    let src = "<!DOCTYPE html><html><head><title>T &amp; t</title></head><body><p class=\"x\">a &lt; b<br>c</p><!-- note --></body></html>";
    let doc = parse(src);
    let out = serialize_document(&doc);
    assert!(out.contains("<!DOCTYPE html>"));
    assert!(out.contains("<title>T &amp; t</title>"));
    assert!(out.contains("<p class=\"x\">a &lt; b<br>c</p>"));
    assert!(out.contains("<!-- note -->"));
    // reparse the serialization: structure should be stable
    let doc2 = parse(&out);
    assert_eq!(body_text(&doc2), "a < bc");
}

#[test]
fn textarea_rcdata_and_leading_newline() {
    let doc = parse("<body><textarea>\nline1 &amp; line2</textarea></body>");
    let ta = doc.get_elements_by_tag_name("textarea")[0];
    assert!(doc.text_content(ta).contains("line1 & line2"));
}

#[test]
fn plaintext_consumes_rest() {
    let doc = parse("<body><plaintext><b>not a tag</b>");
    let pt = doc.get_elements_by_tag_name("plaintext")[0];
    assert_eq!(doc.text_content(pt), "<b>not a tag</b>");
    assert!(doc.get_elements_by_tag_name("b").is_empty());
}

#[test]
fn head_elements_in_body_stay_in_body() {
    // meta inside body is just inserted where it appears
    let doc = parse("<body><p>a</p><meta name=\"x\" content=\"y\"></body>");
    let meta = doc.get_elements_by_tag_name("meta")[0];
    assert_eq!(doc.parent(meta), Some(doc.body().unwrap()));
}

#[test]
fn upper_case_tags_lowercased() {
    let doc = parse("<BODY><DIV CLASS=\"X\">hi</DIV></BODY>");
    assert_eq!(doc.get_elements_by_tag_name("div").len(), 1);
    let div = doc.get_elements_by_tag_name("div")[0];
    // attribute names are lowercased; values keep their case
    assert_eq!(doc.get_attribute(div, "class"), Some("X"));
}

#[test]
fn whitespace_inside_row_does_not_split_cells_into_rows() {
    // newlines between <tr>/<td> tags are whitespace and must not close the row
    let doc = parse("<body><table>\n<tr>\n<td>a</td>\n<td>b</td>\n</tr>\n</table></body>");
    let trs = doc.get_elements_by_tag_name("tr");
    assert_eq!(trs.len(), 1, "one row, got {}", trs.len());
    let tds = doc.get_elements_by_tag_name("td");
    assert_eq!(tds.len(), 2);
    assert_eq!(doc.parent(tds[0]), Some(trs[0]));
    assert_eq!(doc.parent(tds[1]), Some(trs[0]));
}

#[test]
fn multiple_tables_in_body_stay_in_body() {
    let doc = parse("<body><table><tr><td>a</td></tr></table><br><table><tr><td>b</td></tr></table></body>");
    let tables = doc.get_elements_by_tag_name("table");
    assert_eq!(tables.len(), 2);
    let body = doc.body().unwrap();
    assert_eq!(doc.parent(tables[0]), Some(body));
    assert_eq!(doc.parent(tables[1]), Some(body), "second table must stay in body");
    assert_eq!(doc.get_elements_by_tag_name("td").len(), 2);
}

#[test]
fn div_inside_button_stays_in_body() {
    // regression: a <div> (or any block) inside <button> used to make
    // in_button_scope("p") true (button counted as a target), so
    // pop_until("p") popped body/html and everything after the button
    // landed outside <body> (yahoo.com rendered empty because of this)
    let doc = parse("<body><button><span></span><div class=\"tip\">hello</div></button><p>after</p></body>");
    let body = doc.body().unwrap();
    let divs = doc.get_elements_by_tag_name("div");
    assert_eq!(divs.len(), 1);
    let mut n = divs[0];
    let mut in_body = false;
    loop {
        if n == body {
            in_body = true;
            break;
        }
        match doc.parent(n) {
            Some(p) => n = p,
            None => break,
        }
    }
    assert!(in_body, "div inside <button> must remain inside <body>");
    let ps = doc.get_elements_by_tag_name("p");
    assert_eq!(ps.len(), 1);
    assert_eq!(doc.parent(ps[0]), Some(body), "<p> after </button> must stay in body");
    assert_eq!(doc.text_content(divs[0]), "hello");
}

#[test]
fn button_scope_boundary_is_button_not_target() {
    // <p> inside <button>: p IS in button scope (button is above p? no:
    // scope walks from top: p found first -> true). <p> OUTSIDE a button
    // but with a <button> deeper... use: body > button > (closed) ... p
    // p after the button is NOT in button scope.
    let doc = parse("<body><button>b</button><p>after</p><div><p>inner</p></div></body>");
    let ps = doc.get_elements_by_tag_name("p");
    assert_eq!(ps.len(), 2);
    // serialize and make sure nothing landed after </body>
    let s = donnatella_dom::serialize_document(&doc);
    let pos = s.find("</body></html>").expect("body close");
    let rest = s[pos + "</body></html>".len()..].trim();
    assert!(rest.is_empty(), "content after </body></html>: {:?}", &rest[..rest.len().min(80)]);
}

#[test]
fn frameset_children_and_fallback_are_parsed_in_frameset_mode() {
    for mode in [ParserMode::Html4, ParserMode::Html5] {
        let doc = parse_with_mode("<!doctype html><html><head><title>x</title></head><frameset cols='50%,*'><frame src='a'><frameset rows='*,*'><frame src='b'><frame src='c'></frameset><noframes><body>fallback</body></noframes></frameset></html>", mode);
        let sets = doc.get_elements_by_tag_name("frameset");
        let frames = doc.get_elements_by_tag_name("frame");
        assert_eq!(sets.len(), 2);
        assert_eq!(frames.len(), 3);
        assert_eq!(doc.element_name(doc.parent(sets[0]).unwrap()), Some("html"));
        assert_eq!(doc.parent(frames[0]), Some(sets[0]));
        assert_eq!(doc.parent(sets[1]), Some(sets[0]));
        assert_eq!(doc.parent(frames[1]), Some(sets[1]));
        assert_eq!(doc.parent(frames[2]), Some(sets[1]));
        assert_eq!(doc.text_content(doc.get_elements_by_tag_name("noframes")[0]), "<body>fallback</body>");
    }
}

#[test]
fn ruby_closes_explicit_and_implied_base_and_annotation_tags() {
    let doc = parse("<p><ruby id=r><rb>A</rb><rb>B<rt>one</rt><rt>two</ruby> tail</p>");
    let ruby = doc.get_element_by_id("r").unwrap();
    let names: Vec<_> = doc.children(ruby).iter().map(|&node| doc.element_name(node)).collect();
    assert_eq!(names, [Some("rb"), Some("rb"), Some("rt"), Some("rt")]);
    assert_eq!(doc.text_content(ruby), "ABonetwo");
    assert_eq!(body_text(&doc), "ABonetwo tail");
}
#[test]
fn noscript_parses_body_fallback_when_scripting_is_disabled() {
    use donnatella_html::{parse_with_scripting, ParserMode};

    let source = "<!doctype html><body><noscript>P<b>AS</b>S &amp;</noscript>";
    for mode in [ParserMode::Html4, ParserMode::Html5] {
        let enabled = parse_with_scripting(source, mode, true);
        let noscript = enabled.get_elements_by_tag_name("noscript")[0];
        assert_eq!(enabled.text_content(noscript), "P<b>AS</b>S &amp;");
        assert!(enabled.get_elements_by_tag_name("b").is_empty());

        let disabled = parse_with_scripting(source, mode, false);
        let noscript = disabled.get_elements_by_tag_name("noscript")[0];
        assert_eq!(disabled.text_content(noscript), "PASS &");
        let bold = disabled.get_elements_by_tag_name("b")[0];
        assert_eq!(disabled.parent(bold), Some(noscript));
    }
}

#[test]
fn head_noscript_ignores_nested_head_and_reprocesses_body_content() {
    let source = "<!doctype html><head><noscript><head><style></style><p id=body>Visible";
    let doc = donnatella_html::parse_with_scripting(source, donnatella_html::ParserMode::Html5, false);
    let noscript = doc.get_elements_by_tag_name("noscript")[0];
    assert!(doc.is_html_element(doc.children(noscript)[0], "style"));
    assert_eq!(doc.parent(doc.get_element_by_id("body").unwrap()), doc.body());
}

#[test]
fn legacy_isindex_expands_and_modern_mode_remains_unchanged() {
    let source = "<p>before<isindex action='/search' prompt='Find: ' id=q name=bad>after";
    let doc = parse_with_mode(source, ParserMode::Html4);
    let form = doc.get_elements_by_tag_name("form")[0];
    let input = doc.get_elements_by_tag_name("input")[0];
    assert_eq!(doc.get_attribute(form, "action"), Some("/search"));
    assert_eq!(doc.get_attribute(input, "name"), Some("isindex"));
    assert_eq!(doc.get_attribute(input, "id"), Some("q"));
    assert_eq!(doc.get_attribute(input, "prompt"), None);
    assert!(doc.is_legacy_isindex(input));
    assert_eq!(doc.text_content(doc.get_elements_by_tag_name("label")[0]), "Find: ");
    assert_eq!(doc.get_elements_by_tag_name("hr").len(), 2);
    assert!(body_text(&doc).contains("after"));
    let modern = parse(source);
    assert!(modern.get_elements_by_tag_name("form").is_empty());
    assert_eq!(modern.get_elements_by_tag_name("isindex").len(), 1);
}

#[test]
fn legacy_isindex_ignores_nested_form_and_detects_doctype() {
    let head = parse_with_mode("<html><head><title>Index</title><isindex></head><body>after</body></html>", ParserMode::Html4);
    let label = head.get_elements_by_tag_name("label")[0];
    assert_eq!(head.text_content(label), "This is a searchable index. Enter search keywords: ");
    assert!(head.text_content(head.body().unwrap()).contains("after"));
    let nested = parse_with_mode("<form><isindex><input name=x></form>", ParserMode::Html4);
    assert_eq!(nested.get_elements_by_tag_name("input").len(), 1);
    assert_eq!(nested.get_attribute(nested.get_elements_by_tag_name("input")[0], "name"), Some("x"));
    let legacy = donnatella_html::parse_document("<!--lead--><!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN'><isindex>");
    assert_eq!(legacy.get_elements_by_tag_name("input").len(), 1);
    let modern = donnatella_html::parse_document("<!doctype html><isindex>");
    assert_eq!(modern.get_elements_by_tag_name("isindex").len(), 1);
    let no_doctype = donnatella_html::parse_document("<p>-//W3C//DTD HTML 4.01 Transitional//EN<isindex>");
    assert_eq!(no_doctype.get_elements_by_tag_name("isindex").len(), 1);
}
