//! Nothing a fragment's markup says may put a node outside the target.

fn written(doc: &donnatella_dom::Document) -> String {
    let mut out = String::new();
    donnatella_dom::serialize_node(doc, donnatella_dom::DOCUMENT_NODE, &mut out);
    out
}

fn fragment(context: &str, input: &str) -> String {
    let mut doc = donnatella_html::parse("<div></div>");
    let outside = written(&doc);
    let target = doc.create_element(context, donnatella_dom::Namespace::Html);
    donnatella_html::parse_fragment_into(&mut doc, target, context, input);
    assert_eq!(written(&doc), outside, "{context}: {input}");
    let mut out = String::new();
    for &child in doc.children(doc.template_content(target).unwrap_or(target)) {
        donnatella_dom::serialize_node(&doc, child, &mut out);
    }
    out
}

#[test]
fn stray_end_tags_and_table_modes_stay_inside() {
    assert_eq!(fragment("div", "</div><img><!--c-->"), "<img><!--c-->");
    assert_eq!(fragment("colgroup", "<img>"), "<img>");
    assert_eq!(fragment("tr", "<tr></tr><img>"), "<img>");
    assert_eq!(fragment("tbody", "<caption></caption><img>"), "<img>");
    assert_eq!(fragment("tbody", "x<tr></tr>"), "x<tr></tr>");
    assert_eq!(fragment("table", "</table><img>"), "<img>");
    assert_eq!(fragment("span", "</span></body></html><!--after-->"), "<!--after-->");
}
