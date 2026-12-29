//! Tests for donnatella-xml (XHTML parsing).

use donnatella_dom::Namespace;
use donnatella_xml::parse;

#[test]
fn xhtml_document_with_namespace() {
    let doc = parse(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd">
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>T</title></head>
<body><p class="a">hello &amp; bye</p></body></html>"#,
    )
    .unwrap();
    let html = doc.document_element().unwrap();
    assert_eq!(doc.element_name(html), Some("html"));
    assert_eq!(doc.element_namespace(html), Some(&Namespace::Html));
    let p = doc.get_elements_by_tag_name("p")[0];
    assert_eq!(doc.get_attribute(p, "class"), Some("a"));
    assert_eq!(doc.text_content(p), "hello & bye");
}

#[test]
fn self_closing_and_cdata() {
    let doc = parse(
        r#"<root xmlns="http://www.w3.org/1999/xhtml"><br/><x><![CDATA[<raw> & stuff]]></x></root>"#,
    )
    .unwrap();
    assert_eq!(doc.get_elements_by_tag_name("br").len(), 1);
    let x = doc.get_elements_by_tag_name("x")[0];
    assert_eq!(doc.text_content(x), "<raw> & stuff");
}

#[test]
fn numeric_and_predefined_entities() {
    let doc = parse("<r>&#65;&#x42;&lt;&gt;&amp;&quot;&apos;</r>").unwrap();
    let r = doc.document_element().unwrap();
    assert_eq!(doc.text_content(r), "AB<>&\"'");
}

#[test]
fn internal_entity_declaration() {
    let doc = parse(
        r#"<!DOCTYPE r [<!ENTITY me "donnatella">]><r>&me; engine</r>"#,
    )
    .unwrap();
    assert_eq!(doc.text_content(doc.document_element().unwrap()), "donnatella engine");
}

#[test]
fn standard_xhtml_doctype_resolves_named_character_references() {
    let doc = parse(
        r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "relative.dtd" [
            <!ENTITY euro "override">
            <!ENTITY euro "ignored">
        ]>
        <html xmlns="http://www.w3.org/1999/xhtml">
          <p title="&Aacute;&NotEqualTilde;">&nbsp;&euro;&AMP;nbsp;</p>
        </html>"#,
    )
    .unwrap();
    let p = doc.get_elements_by_tag_name("p")[0];
    assert_eq!(doc.get_attribute(p, "title"), Some("Á\u{2242}\u{338}"));
    assert_eq!(doc.text_content(p), "\u{a0}override&nbsp;");
}

#[test]
fn named_catalog_respects_xml_entity_boundaries() {
    let standard = r#"PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "relative.dtd""#;
    for declaration in [
        r#"<!DOCTYPE html SYSTEM "https://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd">"#.to_string(),
        format!(r#"<!DOCTYPE html {standard} [<!ENTITY nbsp SYSTEM "local.dtd">]>"#),
        format!(r#"<?xml version="1.0" standalone="yes"?><!DOCTYPE html {standard}>"#),
    ] {
        let source = format!("{declaration}<html>&nbsp;</html>");
        assert!(parse(&source).unwrap_err().message.contains("undefined entity"));
    }
    assert!(parse(&format!("<!DOCTYPE html {standard}><html>&nbsp</html>")).is_err());
}

#[test]
fn prefix_resolution() {
    let doc = parse(
        r#"<r xmlns:x="http://www.w3.org/1999/xhtml" xmlns:xl="http://www.w3.org/1999/xlink"><x:a xl:href="u"/></r>"#,
    )
    .unwrap();
    let a = doc.get_elements_by_tag_name("a")[0];
    assert_eq!(doc.element_namespace(a), Some(&Namespace::Html));
    let attrs = doc.attributes(a).unwrap();
    let href = attrs.iter().find(|a| a.name == "href").unwrap();
    assert_eq!(href.namespace, Some(Namespace::Xlink));
    assert_eq!(href.value, "u");
}

#[test]
fn mismatched_end_tag_is_error() {
    let err = parse("<r><a></b></r>").unwrap_err();
    assert!(err.message.contains("mismatched"), "{}", err);
    assert!(err.line >= 1);
}

#[test]
fn undefined_entity_is_error() {
    let err = parse("<r>&nope;</r>").unwrap_err();
    assert!(err.message.contains("undefined entity"), "{}", err);
}

#[test]
fn unterminated_tag_is_error() {
    assert!(parse("<r><a").is_err());
    assert!(parse("<r>text").is_err());
}

#[test]
fn comments_and_pis() {
    let doc = parse("<?xml version=\"1.0\"?><!-- top --><r><?php echo 1; ?><!-- inner --></r><!-- bottom -->").unwrap();
    use donnatella_dom::NodeKind;
    // the XML declaration itself is not a DOM node
    let kinds: Vec<&NodeKind> = doc
        .children(donnatella_dom::DOCUMENT_NODE)
        .iter()
        .map(|&c| doc.kind(c))
        .collect();
    assert_eq!(kinds.len(), 3);
    assert!(matches!(kinds[0], NodeKind::Comment { .. }));
    assert!(matches!(kinds[1], NodeKind::Element { .. }));
    assert!(matches!(kinds[2], NodeKind::Comment { .. }));
    // inside the root: a PI and a comment
    let root = doc.document_element().unwrap();
    let inner: Vec<&NodeKind> = doc.children(root).iter().map(|&c| doc.kind(c)).collect();
    assert!(matches!(inner[0], NodeKind::ProcessingInstruction { target, .. } if target == "php"));
    assert!(matches!(inner[1], NodeKind::Comment { .. }));
}

#[test]
fn transitional_isindex_remains_an_xml_element() {
    let source = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><head><isindex prompt="Find:" /></head><body /></html>"#;
    let doc = parse(source).unwrap();
    let node = doc.get_elements_by_tag_name("isindex")[0];
    assert!(doc.is_legacy_xhtml_isindex(node));
    assert_eq!(doc.element_namespace(node), Some(&Namespace::Html));
    assert_eq!(doc.parent(node), doc.head());
    assert!(doc.get_elements_by_tag_name("form").is_empty());
    assert!(doc.get_elements_by_tag_name("input").is_empty());
    let strict = parse(&source.replace("XHTML 1.0 Transitional", "XHTML 1.0 Strict")).unwrap();
    assert!(!strict.is_legacy_xhtml_isindex(strict.get_elements_by_tag_name("isindex")[0]));
    let other = parse(&source.replace("http://www.w3.org/1999/xhtml", "urn:other")).unwrap();
    assert!(!other.is_legacy_xhtml_isindex(other.get_elements_by_tag_name("isindex")[0]));
}
#[test]
fn legacy_basefont_requires_an_xhtml_public_identifier() {
    let content = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body data-note="XHTML 1.0 Transitional"><basefont size="5"/></body></html>"#;
    let ordinary = donnatella_xml::parse(content).unwrap();
    assert!(!ordinary.legacy_html_compatibility);
    let frameset = format!(r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Frameset//EN" "x">{content}"#);
    let frameset = donnatella_xml::parse(&frameset).unwrap();
    assert!(frameset.legacy_html_compatibility);
}
