//! Native access to the descriptions linked by HTML's legacy longdesc attribute.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use donnatella_dom::{Document, NodeId};
use donnatella_layout::{BoxNode, Visibility};
use donnatella_net::Url;
use gtk4::prelude::*;

use crate::embedded::{EmbeddedDocument, LiveHop};
use crate::frames::FrameContent;
use crate::webview::{PageState, WebView};

struct Description {
    label: String,
    url: String,
}

fn description(doc: &Document, node: NodeId, security_url: &str) -> Option<Description> {
    if !doc.is_connected(node)
        || !doc.dialog_allows_interaction(node)
        || !crate::form_state::disclosure_visible(doc, node)
    {
        return None;
    }
    let (kind, name) = if doc.is_html_element(node, "img") {
        ("Open image description", "alt")
    } else if doc.is_html_element(node, "frame") || doc.is_html_element(node, "iframe") {
        ("Open frame description", "title")
    } else {
        return None;
    };
    let reference = doc.content_attribute(node, "longdesc")?.trim();
    if reference.is_empty() {
        return None;
    }
    let base = Url::parse(&crate::embedded::document_base_url(doc)).ok();
    let url =
        Url::parse_with_base_and_encoding(reference, base.as_ref(), doc.character_encoding).ok()?;
    match url.scheme() {
        "http" | "https" | "data" => {}
        "file" if Url::parse(security_url).is_ok_and(|source| source.scheme() == "file") => {}
        _ => return None,
    }
    let label = doc
        .content_attribute(node, name)
        .or_else(|| doc.content_attribute(node, "title"))
        .map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|value| !value.is_empty())
        .map_or_else(
            || kind.to_owned(),
            |value| {
                let mut label: String = value.chars().take(70).collect();
                if label.len() < value.len() {
                    label.push('…');
                }
                format!("{kind} — {label}")
            },
        );
    Some(Description {
        label,
        url: url.to_string(),
    })
}

fn local_description(doc: &Document, node: NodeId) -> Option<Description> {
    description(doc, node, doc.url.as_deref().unwrap_or_default())
}

pub(crate) fn connect(view: &WebView, page: &Rc<RefCell<PageState>>) {
    let page = Rc::downgrade(page);
    let view_weak = view.downgrade();
    let menu = gtk4::GestureClick::new();
    menu.set_button(gtk4::gdk::BUTTON_SECONDARY);
    menu.connect_pressed(move |gesture, _, x, y| {
        let (Some(page), Some(view)) = (page.upgrade(), view_weak.upgrade()) else {
            return;
        };
        if popup(&view, &page, (x, y), descriptions_at(&page, x, y)) {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
        }
    });
    view.add_controller(menu);
}

/// List the descriptions attached to the current rendered page and its shown frames.
pub(crate) fn show_page(view: &WebView, page: &Rc<RefCell<PageState>>) -> bool {
    let offset = page
        .borrow()
        .viewport
        .upgrade()
        .map_or((0.0, 0.0), |viewport| {
            (
                viewport.hadjustment().value(),
                viewport.vadjustment().value(),
            )
        });
    popup(
        view,
        page,
        (offset.0 + 12.0, offset.1 + 12.0),
        page_descriptions(page),
    )
}

fn popup(
    view: &WebView,
    page: &Rc<RefCell<PageState>>,
    (x, y): (f64, f64),
    entries: Vec<Description>,
) -> bool {
    if entries.is_empty() {
        return false;
    }
    let navigation = page.borrow().navigation_seq;
    let page = Rc::downgrade(page);
    let popover = gtk4::Popover::new();
    popover.set_parent(view);
    popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(
        x.round() as i32,
        y.round() as i32,
        1,
        1,
    )));
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .max_content_height(260)
        .child(&rows)
        .build();
    let mut first = None;
    for entry in entries {
        let button = gtk4::Button::with_label(&entry.label);
        button.add_css_class("flat");
        button.set_tooltip_text(Some(&entry.url));
        first.get_or_insert_with(|| button.clone());
        let page = page.clone();
        let menu = popover.downgrade();
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
            if let Some(page) = page.upgrade() {
                let current = {
                    let page = page.borrow();
                    page.navigation_seq == navigation && !page.loading_document
                };
                if current {
                    crate::open_link(&page, entry.url.clone(), None);
                }
            }
        });
        rows.append(&button);
    }
    popover.set_child(Some(&scroller));
    popover.connect_closed(|menu| {
        if menu.parent().is_some() {
            menu.unparent();
        }
    });
    popover.popup();
    if let Some(first) = first {
        first.grab_focus();
    }
    true
}

fn descriptions_at(page: &Rc<RefCell<PageState>>, x: f64, y: f64) -> Vec<Description> {
    if page.borrow().loading_document {
        return Vec::new();
    }
    let mut entries = Vec::new();
    let frameset_owner = {
        let page = page.borrow();
        let state = page.frames.lock().unwrap();
        state
            .slots
            .iter()
            .find(|slot| {
                let [left, top, width, height] = slot.bounds;
                state.presented == state.generation
                    && x >= left
                    && x < left + width
                    && y >= top
                    && y < top + height
            })
            .map(|slot| slot.node)
    };
    let Some(owner) = frameset_owner.or_else(|| crate::page_hit(page, x, y)) else {
        return entries;
    };
    let visible_owner = crate::with_document(page, |doc| {
        if let Some(entry) = local_description(doc, owner) {
            entries.push(entry);
        }
        doc.is_live_node(owner) && crate::form_state::disclosure_visible(doc, owner)
    })
    .unwrap_or(false);
    if visible_owner {
        let page = page.borrow();
        let focus = if frameset_owner.is_some() {
            crate::frames::Focus::Frameset(owner)
        } else {
            crate::frames::Focus::Inline(owner)
        };
        let state = page.child_frames(focus).lock().unwrap();
        if let Some(frame) = state
            .child(owner)
            .filter(|frame| state.child_was_presented(frame))
        {
            child_descriptions_at(frame, x, y, &mut entries);
        }
    }
    entries
}

fn child_descriptions_at(frame: &FrameContent, x: f64, y: f64, entries: &mut Vec<Description>) {
    let Some(node) = frame.hit_at(x, y) else {
        return;
    };
    entries.extend(description(&frame.document, node, &frame.security_url));
    let Some(hit) = frame.live_hit_at(x, y) else {
        return;
    };
    let mut nested = &frame.nested;
    for (parent_hop, child_hop) in hit.path.iter().zip(hit.path.iter().skip(1)) {
        let Some(parent) = nested.get(&parent_hop.node) else {
            return;
        };
        entries.extend(description(
            &parent.document,
            child_hop.node,
            &parent.security_url,
        ));
        nested = &parent.nested;
    }
    entries.extend(description(
        &hit.document.document,
        hit.node,
        &hit.document.security_url,
    ));
}

fn page_descriptions(page: &Rc<RefCell<PageState>>) -> Vec<Description> {
    let mut entries = Vec::new();
    let (tree, frame_slots, shown) = {
        let page = page.borrow();
        if page.loading_document {
            return entries;
        }
        let tree = page.tree.lock().unwrap().clone();
        let slots: Vec<_> = {
            let frames = page.frames.lock().unwrap();
            frames
                .slots
                .iter()
                .filter(|slot| {
                    frames.presented == frames.generation
                        && slot.bounds[2] > 0.0
                        && slot.bounds[3] > 0.0
                })
                .map(|slot| slot.node)
                .collect()
        };
        let shown: Vec<_> = [&page.frames, &page.iframe_frames]
            .into_iter()
            .flat_map(|state| {
                let state = state.lock().unwrap();
                state
                    .content
                    .iter()
                    .filter(|frame| state.child_was_presented(frame))
                    .map(|frame| frame.slot.node)
                    .collect::<Vec<_>>()
            })
            .collect();
        (tree, slots, shown)
    };
    // DOM and child-state locks are acquired independently; the render thread
    // can publish new frame state while replacing the parent DOM snapshot.
    let owners = crate::with_document(page, |doc| {
        if let Some(tree) = &tree {
            tree_descriptions(
                doc,
                doc.url.as_deref().unwrap_or_default(),
                &tree.root,
                &mut entries,
            );
        }
        entries.extend(
            frame_slots
                .into_iter()
                .filter_map(|node| local_description(doc, node)),
        );
        shown
            .into_iter()
            .filter(|&node| {
                doc.is_live_node(node) && crate::form_state::disclosure_visible(doc, node)
            })
            .collect::<HashSet<_>>()
    })
    .unwrap_or_default();
    let page = page.borrow();
    for child_state in [&page.frames, &page.iframe_frames] {
        let state = child_state.lock().unwrap();
        for frame in &state.content {
            if owners.contains(&frame.slot.node) && state.child_was_presented(frame) {
                tree_descriptions(
                    &frame.document,
                    &frame.security_url,
                    &frame.tree.root,
                    &mut entries,
                );
                nested_descriptions(
                    &frame.document,
                    &frame.tree.root,
                    &frame.nested,
                    &mut entries,
                );
            }
        }
    }
    entries
}

fn visible_nodes(root: &BoxNode) -> impl Iterator<Item = NodeId> + '_ {
    let mut pending = vec![root];
    let mut seen = HashSet::new();
    std::iter::from_fn(move || {
        while let Some(node) = pending.pop() {
            pending.extend(node.children.iter().rev());
            if node.props.visibility == Visibility::Visible && node.width > 0.0 && node.height > 0.0
            {
                if let Some(element) = node.element.filter(|&element| seen.insert(element)) {
                    return Some(element);
                }
            }
        }
        None
    })
}

fn tree_descriptions(
    doc: &Document,
    security_url: &str,
    root: &BoxNode,
    entries: &mut Vec<Description>,
) {
    entries.extend(visible_nodes(root).filter_map(|node| description(doc, node, security_url)));
}

fn nested_descriptions(
    doc: &Document,
    root: &BoxNode,
    nested: &HashMap<NodeId, EmbeddedDocument>,
    entries: &mut Vec<Description>,
) {
    if nested.is_empty() {
        return;
    }
    for host in visible_nodes(root) {
        let Some(child) = nested
            .get(&host)
            .filter(|child| LiveHop::from_presented(doc, host, child).is_some())
        else {
            continue;
        };
        tree_descriptions(
            &child.document,
            &child.security_url,
            &child.tree.root,
            entries,
        );
        nested_descriptions(&child.document, &child.tree.root, &child.nested, entries);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_descriptions_use_the_owner_base_and_reject_non_navigation_urls() {
        let mut doc = donnatella_html::parse(
            r##"
            <base href="/descriptions/">
            <a href="/ordinary"><img id=image alt="Route map" longdesc="route.html#details"></a>
            <iframe id=frame title="Schedule" longdesc="timetable.html"></iframe>
            <img id=empty longdesc=" ">
            <img id=file longdesc="file:///local.html">
            <img id=script longdesc="java&#x9;script:alert(1)">
            <div id=invalid longdesc="example.html"></div>
        "##,
        );
        doc.set_url(Some("https://example.test/page/index.html".into()));
        for (id, destination) in [
            (
                "image",
                "https://example.test/descriptions/route.html#details",
            ),
            ("frame", "https://example.test/descriptions/timetable.html"),
        ] {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(local_description(&doc, node).unwrap().url, destination);
        }
        for id in ["empty", "file", "script", "invalid"] {
            assert!(
                local_description(&doc, doc.get_element_by_id(id).unwrap()).is_none(),
                "{id}"
            );
        }
        let file = doc.get_element_by_id("file").unwrap();
        assert!(description(&doc, file, "file:///parent.html").is_some());
    }
}
