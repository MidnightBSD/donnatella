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
    let hit = {
        let tree = page.tree.lock().unwrap();
        donnatella_layout::hit_test_visible_overflow(&tree.as_ref()?.root, x, y)?
    };
    let snapshot = page.dom.lock().unwrap();
    let doc = snapshot.1.as_ref()?;
    if !doc.dialog_allows_interaction(hit) {
        return None;
    }
    advisory_title(doc, hit).map(|title| {
        title.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "\u{fffd}")
    })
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
}
