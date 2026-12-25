
#[test]
fn valueless_attributes_get_empty_value() {
    let doc = donnatella_html::parse("<input type=\"checkbox\" checked><option selected>");
    let els = doc.get_elements_by_tag_name("input");
    assert_eq!(doc.get_attribute(els[0], "checked"), Some(""));
    let opts = doc.get_elements_by_tag_name("option");
    assert_eq!(doc.get_attribute(opts[0], "selected"), Some(""));
}
