//! Tests for donnatella-dom tree operations and serialization.

use donnatella_dom::{serialize_document, Document, Namespace, NodeKind, DOCUMENT_NODE};

#[test]
fn select_zero_size_uses_the_default_display_size_for_selectedness() {
    let mut doc = Document::new();
    let root = doc.create_element("html", Namespace::Html);
    let single = doc.create_element("select", Namespace::Html);
    let first = doc.create_element("option", Namespace::Html);
    let second = doc.create_element("option", Namespace::Html);
    let prefix = doc.create_element("select", Namespace::Html);
    let prefix_first = doc.create_element("option", Namespace::Html);
    let prefix_second = doc.create_element("option", Namespace::Html);
    let multiple = doc.create_element("select", Namespace::Html);
    let multiple_option = doc.create_element("option", Namespace::Html);
    doc.set_attribute(single, "size", "2");
    doc.set_attribute(prefix, "size", "2");
    doc.set_attribute(multiple, "size", "0");
    doc.set_attribute(multiple, "multiple", "");
    doc.append_child(DOCUMENT_NODE, root);
    doc.append_child(root, single);
    doc.append_child(single, first);
    doc.append_child(single, second);
    doc.append_child(root, prefix);
    doc.append_child(prefix, prefix_first);
    doc.append_child(prefix, prefix_second);
    doc.append_child(root, multiple);
    doc.append_child(multiple, multiple_option);

    assert!(!doc.option_selected(first));
    doc.set_attribute(single, "size", "0");
    assert!(doc.option_selected(first));
    assert!(!doc.option_selected(prefix_first));
    doc.set_attribute(prefix, "size", "2x");
    assert!(!doc.option_selected(prefix_first));
    doc.set_attribute(prefix, "size", "1x");
    assert!(doc.option_selected(prefix_first));
    assert!(!doc.option_selected(multiple_option));
}

#[test]
fn embed_resource_revision_tracks_its_source_type_and_connection() {
    let mut doc = Document::new();
    let root = doc.create_element("html", Namespace::Html);
    let wrapper = doc.create_element("div", Namespace::Html);
    let embed = doc.create_element("embed", Namespace::Html);
    let object = doc.create_element("object", Namespace::Html);
    doc.append_child(DOCUMENT_NODE, root);
    doc.append_child(root, wrapper);
    doc.append_child(wrapper, embed);
    doc.append_child(wrapper, object);

    let initial = doc.embed_resource_revision(embed);
    doc.set_attribute(embed, "data", "unused");
    doc.set_attribute(object, "src", "unused");
    assert_eq!(doc.embed_resource_revision(embed), initial);
    assert_eq!(doc.object_resource_revision(object), 0);
    doc.set_attribute(embed, "src", "child.svg");
    assert_eq!(doc.embed_resource_revision(embed), initial + 1);
    doc.set_attribute_ns(embed, donnatella_dom::Attribute {
        name: "type".to_owned(), prefix: None, namespace: None, value: "image/svg+xml".to_owned(),
    });
    assert_eq!(doc.embed_resource_revision(embed), initial + 2);
    doc.remove_attribute(embed, "src");
    assert_eq!(doc.embed_resource_revision(embed), initial + 3);
    doc.detach(wrapper);
    doc.append_child(root, wrapper);
    assert_eq!(doc.embed_resource_revision(embed), initial + 4);
    assert_eq!(doc.object_resource_revision(object), 1);
}

#[test]
fn frame_initialization_keeps_connection_settings_through_bootstrap_and_moves() {
    let mut doc = Document::new();
    let root = doc.create_element("html", Namespace::Html);
    let base = doc.create_element("base", Namespace::Html);
    let left = doc.create_element("div", Namespace::Html);
    let right = doc.create_element("div", Namespace::Html);
    let frame = doc.create_element("iframe", Namespace::Html);
    doc.set_attribute(base, "href", "assets/");
    doc.set_attribute(frame, "sandbox", "allow-forms");
    doc.set_attribute(frame, "src", "first.html");
    doc.set_attribute(frame, "srcdoc", "<p>initial</p>");
    assert!(doc.take_frame_initialization(frame).is_none());
    doc.append_child(DOCUMENT_NODE, root);
    doc.append_child(root, base);
    doc.append_child(root, left);
    doc.append_child(root, right);
    doc.append_child(left, frame);
    let epoch = doc.frame_connection_epoch(frame);

    doc.set_url(Some("https://example.test/page".into()));
    doc.set_attribute(base, "href", "/updated/");
    doc.remove_attribute(frame, "sandbox");
    doc.remove_attribute(frame, "srcdoc");
    doc.set_attribute(frame, "src", "about:blank");
    doc.move_before(right, frame, None).unwrap();
    doc.bootstrap_frame_initializations();

    let initial = doc.take_frame_initialization(frame).unwrap();
    assert_eq!(initial.node, frame);
    assert_eq!(initial.connection_epoch, epoch);
    assert_eq!(initial.sandbox.as_deref(), Some("allow-forms"));
    assert_eq!(initial.src.as_deref(), Some("first.html"));
    assert_eq!(initial.srcdoc.as_deref(), Some("<p>initial</p>"));
    assert_eq!(initial.base_href.as_deref(), Some("assets/"));
    assert_eq!(initial.fallback_base_url.as_deref(), Some("https://example.test/page"));
    doc.bootstrap_frame_initializations();
    assert!(doc.take_frame_initialization(frame).is_none());

    doc.detach(right);
    assert!(doc.take_frame_initialization(frame).is_none());
    doc.append_child(root, right);
    let next = doc.take_frame_initialization(frame).unwrap();
    assert_eq!(next.connection_epoch, epoch + 1);
    assert_eq!(next.sandbox, None);
    assert_eq!(next.src.as_deref(), Some("about:blank"));
    assert_eq!(next.srcdoc, None);
    assert_eq!(next.base_href.as_deref(), Some("/updated/"));
}

#[test]
fn adopting_a_frame_discards_its_old_connection_settings() {
    let mut source = Document::new();
    let root = source.create_element("html", Namespace::Html);
    let frame = source.create_element("frame", Namespace::Html);
    source.set_url(Some("https://source.test/".into()));
    source.set_attribute(frame, "sandbox", "");
    source.append_child(DOCUMENT_NODE, root);
    source.append_child(root, frame);

    let mut destination = Document::new();
    let root = destination.create_element("html", Namespace::Html);
    destination.set_url(Some("https://destination.test/".into()));
    destination.append_child(DOCUMENT_NODE, root);
    let moved = destination.transfer_subtree_from(&mut source, frame).unwrap().root;
    assert!(source.take_frame_initialization(frame).is_none());
    destination.bootstrap_frame_initializations();
    assert!(destination.take_frame_initialization(moved).is_none());
    destination.append_child(root, moved);

    let initial = destination.take_frame_initialization(moved).unwrap();
    assert_eq!(initial.node, moved);
    assert_eq!(initial.connection_epoch, 0);
    assert_eq!(initial.fallback_base_url.as_deref(), Some("https://destination.test/"));
    assert_eq!(initial.sandbox, None);
}

#[test]
fn legacy_object_declaration_activation_belongs_to_its_document() {
    let mut source = donnatella_dom::Document::new();
    source.legacy_html_compatibility = true;
    let html = source.create_element("html", Namespace::Html);
    source.append_child(DOCUMENT_NODE, html);
    let object = source.create_element("object", Namespace::Html);
    let fallback = source.create_element("span", Namespace::Html);
    source.set_attribute(object, "declare", "declare");
    source.append_child(object, fallback);
    source.append_child(html, object);
    assert!(source.in_dormant_object_declaration(fallback));
    assert!(!source.focus_allowed(fallback));
    assert!(!source.activate_object_declaration(object));

    source.set_attribute(object, "id", "preview");
    assert!(source.activate_object_declaration(object));
    assert!(source.activate_object_declaration(object));
    assert!(!source.in_dormant_object_declaration(fallback));
    assert!(source.focus_allowed(fallback));
    assert!(!source.clone().is_dormant_object_declaration(object));
    assert_eq!(source.content_attribute(object, "declare"), Some("declare"));
    source.set_attribute(object, "declare", "");
    assert!(!source.is_dormant_object_declaration(object));

    source.remove_attribute(object, "declare");
    source.set_attribute(object, "declare", "");
    assert!(source.is_dormant_object_declaration(object));
    assert!(source.activate_object_declaration(object));

    let mut destination = donnatella_dom::Document::new();
    destination.legacy_html_compatibility = true;
    let html = destination.create_element("html", Namespace::Html);
    destination.append_child(DOCUMENT_NODE, html);
    let imported = destination.import_node(&source, object, true);
    assert!(destination.is_dormant_object_declaration(imported));
    assert!(!destination.activate_object_declaration(imported));
    let moved = destination.transfer_subtree_from(&mut source, object).unwrap();
    destination.append_child(html, moved.root);
    assert!(destination.in_dormant_object_declaration(moved.nodes[&fallback]));
    assert!(destination.activate_object_declaration(moved.root));
    assert!(!destination.in_dormant_object_declaration(moved.nodes[&fallback]));
}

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
#[test]
fn transfer_subtree_moves_nodes_template_content_and_dom_state_without_reusing_ids() {
    use donnatella_dom::{Document, Namespace, NodeKind, DOCUMENT_NODE};
    let mut source = Document::new();
    let page = source.create_element("main", Namespace::Html);
    source.append_child(DOCUMENT_NODE, page);
    let keep = source.create_element("aside", Namespace::Html);
    source.append_child(page, keep);
    let subtree = source.create_element("section", Namespace::Html);
    source.set_attribute(subtree, "id", "moving");
    source.append_child(page, subtree);
    let output = source.create_element("output", Namespace::Html);
    source.append_child(subtree, output);
    source.set_text_content(output, "default");
    source.set_output_value(output, "changed");
    source.set_custom_form_error(output, "Keep this validation message".to_owned());
    source.mark_legacy_isindex(output);
    let template = source.create_element("template", Namespace::Html);
    source.append_child(subtree, template);
    let content = source.template_content(template).unwrap();
    let foreign = source.create_element_with_prefix("Widget", Namespace::Other("urn:test".into()), Some("p".into()));
    source.append_child(content, foreign);
    let text = source.create_text("inside");
    source.append_child(foreign, text);
    let details = source.create_element("details", Namespace::Html);
    source.append_child(subtree, details);
    source.queue_details_toggle(details, false, true);
    let dialog = source.create_element("dialog", Namespace::Html);
    source.append_child(subtree, dialog);
    source.show_dialog(dialog, true).unwrap();
    source.set_dialog_return_value(dialog, "accepted".into());
    source.set_url(Some("https://example.test/#moving".into()));
    assert_eq!(source.fragment_target(), Some(subtree));
    let source_count = source.node_count();

    let mut destination = Document::new();
    let destination_page = destination.create_element("main", Namespace::Html);
    destination.append_child(DOCUMENT_NODE, destination_page);
    let transfer = destination.transfer_subtree_from(&mut source, subtree).unwrap();
    let id = |old| transfer.nodes[&old];
    assert_eq!(transfer.root, id(subtree));
    assert_eq!(transfer.nodes.len(), 9);
    assert_eq!(source.children(page), &[keep]);
    assert_eq!(source.node_count(), source_count);
    assert!(transfer.nodes.keys().all(|&old| matches!(source.kind(old), NodeKind::Transferred)));
    assert_eq!(source.fragment_target(), None);
    assert_eq!(source.active_modal_dialog(), None);
    assert_eq!(source.top_open_dialog(), None);
    assert_eq!(source.take_details_toggles(), Vec::new());
    assert_eq!(source.custom_form_error(output), None);
    assert!(!source.is_legacy_isindex(output));
    assert!(matches!(destination.transfer_subtree_from(&mut source, subtree), Err(donnatella_dom::TransferError::InvalidRoot)));
    assert!(!source.is_live_node(subtree));
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.append_child(page, subtree))).is_err());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.insert_before(page, subtree, None))).is_err());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.append_child(subtree, keep))).is_err());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.insert_before(page, keep, Some(subtree)))).is_err());
    assert_eq!(source.children(page), &[keep]);
    assert_eq!(destination.parent(transfer.root), None);
    assert_eq!(destination.parent(id(template)), Some(transfer.root));
    assert_eq!(destination.template_content(id(template)), Some(id(content)));
    assert_eq!(destination.parent(id(content)), None);
    assert_eq!(destination.parent(id(foreign)), Some(id(content)));
    assert_eq!(destination.parent(id(text)), Some(id(foreign)));
    assert_eq!(destination.output_default_value(id(output)), "default");
    assert_eq!(destination.custom_form_error(id(output)), Some("Keep this validation message"));
    assert!(destination.is_legacy_isindex(id(output)));
    assert_eq!(destination.dialog_return_value(id(dialog)), "accepted");
    assert_eq!(destination.take_details_toggles(), vec![(id(details), false, true)]);
    assert_eq!(destination.active_modal_dialog(), None);
    assert!(matches!(destination.kind(id(foreign)), NodeKind::Element { prefix: Some(p), namespace: Namespace::Other(ns), .. } if p == "p" && ns == "urn:test"));
    destination.append_child(destination_page, transfer.root);
    assert_eq!(destination.get_element_by_id("moving"), Some(transfer.root));
    assert_eq!(source.get_element_by_id("moving"), None);
    assert_eq!(destination.top_open_dialog(), Some(id(dialog)));
    let next = source.create_element("div", Namespace::Html);
    assert!(next as usize >= source_count);
    assert!(matches!(source.kind(keep), NodeKind::Element { .. }));
}

#[test]
fn transfer_preflight_rejects_invalid_roots_and_inconsistent_trees_without_mutation() {
    use donnatella_dom::{Document, Namespace, NodeKind, TransferError, DOCUMENT_NODE};
    let mut source = Document::new();
    let template = source.create_element("template", Namespace::Html);
    source.append_child(DOCUMENT_NODE, template);
    let content = source.template_content(template).unwrap();
    let child = source.create_element("span", Namespace::Html);
    source.append_child(content, child);
    let mut destination = Document::new();
    let before_source = source.node_count();
    let before_destination = destination.node_count();
    assert!(matches!(destination.transfer_subtree_from(&mut source, DOCUMENT_NODE), Err(TransferError::DocumentNode)));
    assert!(matches!(destination.transfer_subtree_from(&mut source, content), Err(TransferError::OwnedTemplateContent)));
    assert!(matches!(destination.transfer_subtree_from(&mut source, u32::MAX), Err(TransferError::InvalidRoot)));
    assert_eq!(source.template_content(template), Some(content));
    assert_eq!(source.children(content), &[child]);
    assert_eq!(source.node_count(), before_source);
    assert_eq!(destination.node_count(), before_destination);
    let mut corrupt = Document::new();
    let dead_parent = corrupt.create_element("div", Namespace::Html);
    let root = corrupt.create_element("div", Namespace::Html);
    corrupt.node_mut(dead_parent).kind = NodeKind::Transferred;
    corrupt.node_mut(dead_parent).children.push(root);
    corrupt.node_mut(root).parent = Some(dead_parent);
    assert!(matches!(destination.transfer_subtree_from(&mut corrupt, root), Err(TransferError::InvalidTopology)));
    assert_eq!(corrupt.parent(root), Some(dead_parent));
    assert_eq!(destination.node_count(), before_destination);
    let mut cyclic = Document::new();
    let parent = cyclic.create_element("div", Namespace::Html);
    let cycle_child = cyclic.create_element("span", Namespace::Html);
    cyclic.append_child(parent, cycle_child);
    cyclic.node_mut(cycle_child).children.push(parent);
    cyclic.node_mut(parent).parent = Some(cycle_child);
    assert!(matches!(destination.transfer_subtree_from(&mut cyclic, parent), Err(TransferError::InvalidTopology)));
    assert_eq!(cyclic.parent(parent), Some(cycle_child));
    assert_eq!(destination.node_count(), before_destination);
    source.node_mut(child).parent = None;
    assert!(matches!(destination.transfer_subtree_from(&mut source, template), Err(TransferError::InvalidTopology)));
    assert_eq!(source.template_content(template), Some(content));
    assert_eq!(source.children(content), &[child]);
    assert_eq!(destination.node_count(), before_destination);
}

#[test]
fn detached_fragment_can_be_transferred_repeatedly_without_duplicate_nodes() {
    use donnatella_dom::{Document, Namespace, NodeKind};
    let mut first = Document::new();
    let fragment = first.create_document_fragment();
    let element = first.create_element("span", Namespace::Html);
    let text = first.create_text("value");
    first.append_child(fragment, element);
    first.append_child(element, text);
    let mut second = Document::new();
    let forward = second.transfer_subtree_from(&mut first, fragment).unwrap();
    let moved_element = forward.nodes[&element];
    assert!(second.is_document_fragment(forward.root));
    assert_eq!(second.text_content(forward.root), "value");
    assert!(matches!(first.kind(fragment), NodeKind::Transferred));
    assert!(matches!(first.kind(element), NodeKind::Transferred));
    let back = first.transfer_subtree_from(&mut second, forward.root).unwrap();
    assert_eq!(first.text_content(back.root), "value");
    assert_eq!(first.children(back.root), &[back.nodes[&moved_element]]);
    assert!(matches!(second.kind(forward.root), NodeKind::Transferred));
    assert!(matches!(second.kind(moved_element), NodeKind::Transferred));
    assert_ne!(back.root, fragment, "tombstone IDs must never be reused");
}

#[test]
fn object_resource_revisions_track_attributes_disconnects_and_adoption() {
    use donnatella_dom::{Attribute, Namespace};
    let mut source = Document::new();
    let root = source.create_element("html", Namespace::Html);
    let left = source.create_element("div", Namespace::Html);
    let right = source.create_element("div", Namespace::Html);
    let object = source.create_element("object", Namespace::Html);
    source.append_child(DOCUMENT_NODE, root);
    source.append_child(root, left);
    source.append_child(root, right);
    source.append_child(left, object);
    assert_eq!(source.object_resource_revision(object), 0);
    source.set_attribute(object, "data", "a.png");
    source.set_attribute(object, "data", "a.png");
    assert_eq!(source.object_resource_revision(object), 2);
    source.set_attribute_ns(object, Attribute {
        name: "data".into(), prefix: Some("x".into()),
        namespace: Some(Namespace::Other("urn:other".into())), value: "foreign".into(),
    });
    assert_eq!(source.object_resource_revision(object), 2);
    source.move_before(right, object, None).unwrap();
    assert_eq!(source.object_resource_revision(object), 2);
    source.detach(right);
    assert_eq!(source.object_resource_revision(object), 3);
    source.append_child(root, right);
    assert_eq!(source.object_resource_revision(object), 3);
    assert!(source.remove_attribute(object, "data"));
    assert_eq!(source.object_resource_revision(object), 4);
    let mut destination = Document::new();
    let moved = destination.transfer_subtree_from(&mut source, right).unwrap();
    let new_object = moved.nodes[&object];
    assert_eq!(source.object_resource_revision(object), 0);
    assert_eq!(destination.object_resource_revision(new_object), 5);
    destination.set_attribute(new_object, "type", "image/png");
    assert_eq!(destination.object_resource_revision(new_object), 6);
}
