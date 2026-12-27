use std::cell::RefCell;
use std::rc::Rc;

use donnatella_dom::{Document, NodeId};
use gtk4::prelude::*;

use crate::webview::{PageState, WebView};

pub(crate) fn connect(view: &WebView, page: &Rc<RefCell<PageState>>) {
    view.set_has_tooltip(true);
    let page = Rc::downgrade(page);
    view.connect_query_tooltip(move |_, x, y, keyboard, tooltip| {
        if keyboard {
            return false;
        }
        let Some(page) = page.upgrade() else { return false };
        let Some(title) = title_at(&page.borrow(), x.into(), y.into()) else {
            return false;
        };
        tooltip.set_text(Some(&title));
        true
    });
}

fn title_at(page: &PageState, x: f64, y: f64) -> Option<String> {
    if page.loading_document {
        return None;
    }
    // Frameset pages intentionally publish no parent box tree. Child viewports
    // still own hover coordinates within their clipped frame rectangles.
    if let Some(title) = frameset_child_title_at(page, x, y) {
        return title;
    }
    let hit = {
        let tree = page.tree.lock().unwrap();
        donnatella_layout::hit_test_visible_overflow(&tree.as_ref()?.root, x, y)?
    };
    let (inline_child, parent_title) = {
        let snapshot = page.dom.lock().unwrap();
        let doc = snapshot.1.as_ref()?;
        if !doc.dialog_allows_interaction(hit) {
            return None;
        }
        let inline_child = doc.is_html_element(hit, "iframe") || doc.is_html_element(hit, "object");
        let parent_title = advisory_title(doc, hit).map(normalize_title);
        (inline_child, parent_title)
    };
    if inline_child {
        if let Some(title) = inline_child_title_at(page, hit, x, y) {
            return title;
        }
    }
    parent_title
}

fn frameset_child_title_at(page: &PageState, x: f64, y: f64) -> Option<Option<String>> {
    let state = page.frames.lock().unwrap();
    if state.presented != state.generation {
        return None;
    }
    let frame = state.content.iter().find(|frame| frame.contains(x, y))?;
    Some(child_title_at(frame, x, y))
}

fn inline_child_title_at(page: &PageState, hit: NodeId, x: f64, y: f64) -> Option<Option<String>> {
    let state = page.iframe_frames.lock().unwrap();
    if state.presented != state.generation {
        return None;
    }
    let frame = state.child(hit)?;
    if !frame.contains(x, y) {
        return None;
    }
    Some(child_title_at(frame, x, y))
}

fn child_title_at(frame: &crate::frames::FrameContent, x: f64, y: f64) -> Option<String> {
    let hit = frame.hit_at(x, y)?;
    if !frame.document.dialog_allows_interaction(hit) {
        return None;
    }
    advisory_title(&frame.document, hit).map(normalize_title)
}

fn normalize_title(title: &str) -> String {
    title
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "\u{fffd}")
}

fn advisory_title(doc: &Document, mut node: NodeId) -> Option<&str> {
    loop {
        if let Some(title) = doc.get_attribute(node, "title") {
            return Some(title).filter(|title| !title.is_empty());
        }
        node = doc.parent(node)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_for(tree: &donnatella_layout::BoxNode, node: NodeId) -> Option<[f64; 4]> {
        if tree.element == Some(node) {
            return Some([tree.x, tree.y, tree.width, tree.height]);
        }
        tree.children.iter().find_map(|child| box_for(child, node))
    }

    fn check_titles(doc: Document) {
        for (id, title) in [
            ("abbr", Some("Cairo & Pango")),
            ("acronym", Some("Graphical user interface")),
            ("nested", Some("Cairo & Pango")),
            ("override", Some("<literal>")),
            ("suppressed", None),
            ("missing", None),
        ] {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(advisory_title(&doc, node), title, "{id}");
        }
    }

    #[test]
    fn advisory_titles_inherit_and_allow_an_empty_override() {
        let contents = r#"<p>
          <abbr id="abbr" title="Cairo &amp; Pango"><em id="nested">CP</em></abbr>
          <acronym id="acronym" title="Graphical user interface">GUI</acronym>
          <span title="outer"><span id="override" title="&lt;literal&gt;">custom</span>
          <span title=""><span id="suppressed">hidden title</span></span></span>
          <span id="missing">untitled</span>
        </p>"#;
        let html4 = format!(
            r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd">{contents}"#
        );
        let xhtml = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Test</title></head><body>{contents}</body></html>"#
        );
        check_titles(donnatella_html::parse_with_mode(
            &html4,
            donnatella_html::ParserMode::Html4,
        ));
        check_titles(donnatella_html::parse(&format!("<!doctype html>{contents}")));
        check_titles(donnatella_xml::parse(&xhtml).unwrap());
    }

    #[test]
    fn embedded_titles_follow_child_hit_testing_and_clip_to_the_frame() {
        let embedded = crate::embedded::render_embedded_document(
            "<body title='child body'><p id='target' title='child tip'>Hover here</p><p id='inherited'>Inherited child title</p></body>",
            "https://example.test/child", "text/html", 100, 150, &|_| None,
        ).unwrap();
        let mut frame = embedded.into_frame(crate::frames::FrameSlot {
            node: 7,
            name: None,
            src: None,
            bounds: [20.0, 30.0, 200.0, 300.0],
        });
        let target = frame.document.get_element_by_id("target").unwrap();
        let [x, y, width, height] = box_for(&frame.tree.root, target).unwrap();
        frame.offset = [4.0, 3.0];
        let point = |rect: [f64; 4]| {
            [
                20.0 + (rect[0] + rect[2] / 2.0 - frame.offset[0]) * 2.0,
                30.0 + (rect[1] + rect[3] / 2.0 - frame.offset[1]) * 2.0,
            ]
        };
        let [parent_x, parent_y] = point([x, y, width, height]);
        assert_eq!(
            child_title_at(&frame, parent_x, parent_y).as_deref(),
            Some("child tip")
        );
        assert_eq!(child_title_at(&frame, 19.0, parent_y), None);

        let inherited = frame.document.get_element_by_id("inherited").unwrap();
        let inherited_point = point(box_for(&frame.tree.root, inherited).unwrap());
        assert_eq!(
            child_title_at(&frame, inherited_point[0], inherited_point[1]).as_deref(),
            Some("child body")
        );
        let empty_override = frame.document.get_elements_by_tag_name("body")[0];
        frame.document.set_attribute(empty_override, "title", "");
        frame.document.set_attribute(inherited, "title", "");
        let empty_point = point(box_for(&frame.tree.root, inherited).unwrap());
        assert_eq!(child_title_at(&frame, empty_point[0], empty_point[1]), None);
        assert_eq!(
            child_title_at(&frame, parent_x, parent_y).as_deref(),
            Some("child tip")
        );
    }
}
