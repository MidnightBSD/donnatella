//! Tests for donnatella-dom tree operations and serialization.

use donnatella_dom::{serialize_document, Namespace, NodeKind, DOCUMENT_NODE};

#[test]
fn build_tree_and_query() {
    let mut doc = donnatella_dom::Document::new();
    let html = doc.create_element("html", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, html);
    let body = doc.create_element("body", Namespace::Html);
    doc.append_child(html, body);
    let div = doc.create_element("div", Namespace::Html);
    doc.set_attribute(div, "id", "main");
    doc.append_child(body, div);
    let t = doc.create_text("hello");
    doc.append_child(div, t);

    assert_eq!(doc.document_element(), Some(html));
    assert_eq!(doc.body(), Some(body));
    assert_eq!(doc.get_element_by_id("main"), Some(div));
    assert_eq!(doc.text_content(div), "hello");
    assert_eq!(doc.text_content(html), "hello");
    assert_eq!(doc.next_sibling(body), None);
    assert_eq!(doc.prev_sibling(body), None);
    assert_eq!(doc.first_child(html), Some(body));
}

#[test]
fn insert_before_and_remove() {
    let mut doc = donnatella_dom::Document::new();
    let parent = doc.create_element("ul", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, parent);
    let a = doc.create_element("li", Namespace::Html);
    let c = doc.create_element("li", Namespace::Html);
    doc.append_child(parent, a);
    doc.append_child(parent, c);
    let b = doc.create_element("li", Namespace::Html);
    doc.insert_before(parent, b, Some(c));
    let names: Vec<donnatella_dom::NodeId> = doc.children(parent).to_vec();
    assert_eq!(names, vec![a, b, c]);
    doc.remove_child(parent, b);
    assert_eq!(doc.children(parent), &[a, c]);
    assert_eq!(doc.parent(b), None);
}

#[test]
fn reparenting_detaches_from_old_parent() {
    let mut doc = donnatella_dom::Document::new();
    let p1 = doc.create_element("div", Namespace::Html);
    let p2 = doc.create_element("div", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, p1);
    doc.append_child(DOCUMENT_NODE, p2);
    let child = doc.create_text("x");
    doc.append_child(p1, child);
    doc.append_child(p2, child);
    assert_eq!(doc.children(p1).len(), 0);
    assert_eq!(doc.parent(child), Some(p2));
}

#[test]
fn set_attribute_replaces() {
    let mut doc = donnatella_dom::Document::new();
    let e = doc.create_element("a", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, e);
    assert!(!doc.set_attribute(e, "href", "/a"));
    assert!(doc.set_attribute(e, "href", "/b"));
    assert_eq!(doc.get_attribute(e, "href"), Some("/b"));
    assert!(doc.remove_attribute(e, "href"));
    assert!(doc.get_attribute(e, "href").is_none());
}

#[test]
fn serialize_escapes_text_and_attrs() {
    let mut doc = donnatella_dom::Document::new();
    let dt = doc.create_doctype("html", None, None, false);
    doc.append_child(DOCUMENT_NODE, dt);
    let p = doc.create_element("p", Namespace::Html);
    doc.set_attribute(p, "title", "a\"b&c");
    doc.append_child(DOCUMENT_NODE, p);
    let t = doc.create_text("x < y & z");
    doc.append_child(p, t);
    let out = serialize_document(&doc);
    assert_eq!(out, "<!DOCTYPE html><p title=\"a&quot;b&amp;c\">x &lt; y &amp; z</p>");
}

#[test]
fn serialize_void_and_rawtext() {
    let mut doc = donnatella_dom::Document::new();
    let br = doc.create_element("br", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, br);
    let s = doc.create_element("script", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, s);
    let t = doc.create_text("if (a<b) {}");
    doc.append_child(s, t);
    let out = serialize_document(&doc);
    assert_eq!(out, "<br><script>if (a<b) {}</script>");
}

#[test]
fn node_kinds() {
    let mut doc = donnatella_dom::Document::new();
    let c = doc.create_comment("hi");
    doc.append_child(DOCUMENT_NODE, c);
    assert!(matches!(doc.kind(c), NodeKind::Comment { .. }));
    let pi = doc.create_processing_instruction("php", "echo 1;");
    doc.append_child(DOCUMENT_NODE, pi);
    assert!(matches!(
        doc.kind(pi),
        NodeKind::ProcessingInstruction { target, .. } if target == "php"
    ));
}

#[test]
fn html_template_owns_inert_fragment_content() {
    let mut doc = donnatella_dom::Document::new();
    let template = doc.create_element("template", Namespace::Html);
    doc.set_attribute(template, "id", "source");
    let content = doc.template_content(template).expect("template content fragment");
    doc.append_child(DOCUMENT_NODE, template);

    let p = doc.create_element("p", Namespace::Html);
    let text = doc.create_text("inert");
    doc.append_child(p, text);
    doc.append_child(template, p);

    assert!(doc.children(template).is_empty());
    assert_eq!(doc.parent(p), Some(content));
    assert_eq!(doc.text_content(template), "");
    assert_eq!(doc.text_content(content), "inert");
    assert!(doc.get_elements_by_tag_name("p").is_empty());
    let mut html = String::new();
    donnatella_dom::serialize_node(&doc, template, &mut html);
    assert_eq!(html, "<template id=\"source\"><p>inert</p></template>");

    let cloned = doc.clone_node(template, true);
    let cloned_content = doc.template_content(cloned).expect("cloned template fragment");
    let cloned_p = doc.first_child(cloned_content).expect("cloned template child");
    assert_eq!(doc.get_attribute(cloned, "id"), Some("source"));
    assert_ne!(cloned_content, content);
    assert_eq!(doc.parent(cloned_p), Some(cloned_content));
    assert_eq!(doc.text_content(cloned_content), "inert");

    let destination = doc.create_element("div", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, destination);
    doc.append_child(destination, cloned_content);
    assert_eq!(doc.children(destination), &[cloned_p]);
    assert!(doc.children(cloned_content).is_empty());
    assert_eq!(doc.parent(cloned_p), Some(destination));
}
#[test]
fn import_node_preserves_foreign_namespaces_attributes_and_template_contents() {
    use donnatella_dom::{Attribute, Document, Namespace, NodeKind};
    let mut source = Document::new();
    let root = source.create_element_with_prefix("thing", Namespace::Other("urn:example".into()), Some("p".into()));
    if let NodeKind::Element { attributes, .. } = &mut source.node_mut(root).kind {
        attributes.push(Attribute { name: "href".into(), prefix: Some("xlink".into()),
            namespace: Some(Namespace::Xlink), value: "target".into() });
    }
    let template = source.create_element("template", Namespace::Html);
    source.append_child(root, template);
    let content = source.template_content(template).unwrap();
    let text = source.create_text("original");
    source.append_child(content, text);
    let mut destination = Document::new();
    let clone = destination.import_node(&source, root, true);
    assert_eq!(destination.kind(clone), source.kind(root));
    let clone_template = destination.children(clone)[0];
    let clone_content = destination.template_content(clone_template).unwrap();
    assert_eq!(destination.text_content(clone_content), "original");
    destination.set_text_content(clone_content, "changed");
    assert_eq!(source.text_content(content), "original");
    let shallow = destination.import_node(&source, template, false);
    assert!(destination.children(destination.template_content(shallow).unwrap()).is_empty());
    let doctype = source.create_doctype("html", Some("public".into()), Some("system".into()), false);
    let doctype_copy = destination.import_node(&source, doctype, false);
    assert_eq!(source.kind(doctype), destination.kind(doctype_copy));
    let pi = source.create_processing_instruction("xml-stylesheet", "href='example.css'");
    let pi_copy = destination.import_node(&source, pi, false);
    assert_eq!(source.kind(pi), destination.kind(pi_copy));
}
