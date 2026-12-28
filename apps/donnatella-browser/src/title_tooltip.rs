use std::cell::RefCell;
use std::rc::Rc;

use donnatella_dom::{Document, NodeId};
use gtk4::prelude::*;

use crate::webview::{PageState, WebView};

pub(crate) fn connect(view: &WebView, page: &Rc<RefCell<PageState>>) {
    view.set_has_tooltip(true);
    let unrealize_page = Rc::downgrade(page);
    view.connect_unrealize(move |_| {
        if let Some(page) = unrealize_page.upgrade() {
            dismiss_keyboard(&page);
        }
    });
    let focus_page = Rc::downgrade(page);
    view.connect_has_focus_notify(move |view| {
        if !view.has_focus() {
            if let Some(page) = focus_page.upgrade() {
                dismiss_keyboard(&page);
            }
        }
    });
    let page = Rc::downgrade(page);
    view.connect_query_tooltip(move |_, x, y, keyboard, tooltip| {
        let Some(page) = page.upgrade() else { return false };
        let title = if keyboard {
            focused_title(&page).map(|(title, bounds)| {
                tooltip.set_tip_area(&tip_area(bounds));
                title
            })
        } else {
            title_at(&page.borrow(), x.into(), y.into())
        };
        let Some(title) = title else {
            return false;
        };
        tooltip.set_text(Some(&title));
        true
    });
}

/// Toggle a keyboard tooltip without transferring focus out of the document.
pub(crate) fn toggle_keyboard(view: &WebView, page: &Rc<RefCell<PageState>>) {
    if dismiss_keyboard(page) {
        return;
    }
    let Some((title, bounds)) = focused_title(page) else { return };
    let popover = gtk4::Popover::new();
    popover.set_autohide(false);
    popover.set_can_focus(false);
    popover.set_can_target(false);
    let label = gtk4::Label::new(Some(&title));
    label.set_wrap(true);
    label.set_max_width_chars(60);
    popover.set_child(Some(&label));
    popover.set_parent(view);
    popover.set_pointing_to(Some(&tip_area(bounds)));
    popover.popup();
    popover.present();
    page.borrow_mut().keyboard_tip = Some(popover);
}

fn tip_area([x, y, width, height]: [f64; 4]) -> gtk4::gdk::Rectangle {
    gtk4::gdk::Rectangle::new(x.round() as i32, y.round() as i32, width.ceil() as i32, height.ceil() as i32)
}

pub(crate) fn dismiss_keyboard(page: &Rc<RefCell<PageState>>) -> bool {
    let Some(popover) = page.borrow_mut().keyboard_tip.take() else { return false };
    popover.popdown();
    if popover.parent().is_some() {
        popover.unparent();
    }
    true
}

fn focused_title(page: &Rc<RefCell<PageState>>) -> Option<(String, [f64; 4])> {
    {
        let page = page.borrow();
        if page.loading_document {
            return None;
        }
    }
    if page.borrow().frame_focus.is_some() {
        let focus = crate::focused_frame(page)?;
        let page = page.borrow();
        let state = page.child_frames(focus).lock().unwrap();
        if state.presented != state.generation {
            return None;
        }
        let node = state.focused_node(focus.node())?;
        let frame = state.child(focus.node())?;
        let title = interactive_title(&frame.document, node)?;
        let ([left, top, width, height], rects) = state.focus_rects(focus.node())?;
        let rect = rects.into_iter().find_map(|[x, y, w, h]| {
            let right = (x + w).min(left + width);
            let bottom = (y + h).min(top + height);
            let x = x.max(left);
            let y = y.max(top);
            (right > x && bottom > y).then_some([x, y, right - x, bottom - y])
        })?;
        return Some((title, rect));
    }
    let page_ref = page.borrow();
    let snapshot = page_ref.dom.lock().unwrap();
    let doc = snapshot.1.as_ref()?;
    let node = page_ref.forms.focus_target(doc)?;
    let title = interactive_title(doc, node)?;
    let bounds = {
        let tree = page_ref.tree.lock().unwrap();
        crate::focus_outlines(&page_ref.forms, doc, tree.as_ref()?).iter().find_map(crate::image_map::FocusOutline::bounds)
    };
    let (x, y, width, height) = bounds.or_else(|| crate::control_rect(page, node))?;
    (width > 0.0 && height > 0.0).then_some((title, [x, y, width, height]))
}

fn interactive_title(doc: &Document, node: NodeId) -> Option<String> {
    if !doc.dialog_allows_interaction(node) {
        return None;
    }
    advisory_title(doc, node).map(normalize_title)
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
    interactive_title(&frame.document, hit)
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
