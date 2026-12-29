//! Focus changes and dialog focus restoration in a browsing context.

use std::collections::BTreeMap;
use std::rc::Rc;

use boa_engine::{Context, JsResult};
use donnatella_css::ComputedStyle;
use donnatella_dom::{Document, NodeId, DOCUMENT_NODE};

use crate::{bindings, host::DomHost};

pub(crate) fn active_element(host: &DomHost, root: NodeId) -> Option<NodeId> {
    let doc = host.doc.borrow();
    let focused = host.focused.get().filter(|&node| doc.is_live_node(node) && doc.is_connected(node));
    let candidate = doc.retarget_node(focused.unwrap_or(DOCUMENT_NODE), Some(root));
    if doc.tree_root(candidate) != root {
        return None;
    }
    if candidate == DOCUMENT_NODE {
        doc.body().or_else(|| doc.document_element())
    } else {
        Some(candidate)
    }
}

// CSS visibility and attachment may change independently of selectedness.
pub(crate) fn listbox_options(host: &DomHost, select: NodeId) -> Option<Vec<NodeId>> {
    {
        let doc = host.doc.borrow();
        if !doc.is_html_element(select, "select") || !doc.focus_allowed(select)
            || doc.form_control_disabled(select)
        {
            return None;
        }
    }
    let boxes = host.element_boxes();
    let doc = host.doc.borrow();
    if !boxes.get(&select).is_some_and(|b| b.base_select_listbox
        || b.custom_select_picker && doc.open_select_picker() == Some(select))
    {
        return None;
    }
    let geometry = host.geometry.borrow();
    Some(doc.select_option_nodes(select).into_iter().filter(|&node| {
        boxes.contains_key(&node) && doc.focus_allowed(node) && !doc.form_control_disabled(node)
            && !matches!(geometry.styles.get(&node).and_then(|style| style.get("visibility")),
                Some("hidden" | "collapse"))
    }).collect())
}

pub(crate) fn native_focus_target(host: &DomHost, node: NodeId) -> NodeId {
    let Some(options) = listbox_options(host, node) else { return node };
    let selected = || {
        let doc = host.doc.borrow();
        doc.select_options(node).into_iter().find(|option| option.selected && options.contains(&option.node))
            .map(|option| option.node)
    };
    host.focused.get().filter(|focused| options.contains(focused))
        .or_else(selected).or_else(|| options.first().copied()).unwrap_or(node)
}

pub(crate) fn focus_listbox_option(host: &Rc<DomHost>, option: NodeId, ctx: &mut Context) -> JsResult<()> {
    change_focus(host, Some(option), ctx)?;
    if host.focused.get() == Some(option) {
        use crate::scroll::Alignment::Nearest;
        host.scroll_into_view(option, [Nearest; 2], true);
    }
    Ok(())
}

pub(crate) fn focus_element(host: &Rc<DomHost>, node: NodeId, ctx: &mut Context) -> JsResult<()> {
    let select = {
        let doc = host.doc.borrow();
        doc.is_html_element(node, "option").then(|| doc.option_select(node)).flatten()
    };
    if let Some(select) = select {
        if let Some(options) = listbox_options(host, select) {
            if options.contains(&node) {
                focus_listbox_option(host, node, ctx)?;
            }
            return Ok(());
        }
    }
    let target = native_focus_target(host, node);
    if target != node {
        return focus_listbox_option(host, target, ctx);
    }
    let candidate = {
        let doc = host.doc.borrow();
        if !doc.focus_allowed(node) {
            return Ok(());
        }
        let styles = host.focus_styles(&doc);
        let visible = |node| visible_for_focus(&doc, &styles, node);
        if doc.shadow_root(node).is_some_and(|root| root.options.delegates_focus) {
            host.focused.get().filter(|&focused| doc.is_shadow_including_descendant(focused, node))
                .or_else(|| doc.focus_delegate(node, &visible))
        } else if doc.is_focusable(node) && visible(node) {
            Some(node)
        } else {
            doc.labeled_control(node)
                .filter(|&control| doc.is_focusable(control) && doc.focus_allowed(control) && visible(control))
        }
    };
    if candidate.is_some() {
        change_focus(host, candidate, ctx)?;
    }
    Ok(())
}

pub(crate) fn remember_dialog_focus(host: &Rc<DomHost>, dialog: NodeId) {
    let doc = host.doc.borrow();
    let mut before = host.focus_before_dialog.borrow_mut();
    before.retain(|&node, _| doc.has_attribute(node, "open") && doc.is_connected(node));
    before.insert(dialog, host.focused.get());
}

pub(crate) fn dialog_opened(host: &Rc<DomHost>, dialog: NodeId, ctx: &mut Context) -> JsResult<()> {
    let target = {
        let doc = host.doc.borrow();
        let styles = host.focus_styles(&doc);
        doc.dialog_focus_target(dialog, &|node| visible_for_focus(&doc, &styles, node))
    };
    if target.is_some() || host.doc.borrow().is_modal_dialog(dialog) {
        change_focus(host, target, ctx)?;
    }
    Ok(())
}

pub(crate) fn dialog_closed(
    host: &Rc<DomHost>, dialog: NodeId, was_modal: bool, ctx: &mut Context,
) -> JsResult<()> {
    let restored = host.focus_before_dialog.borrow_mut().remove(&dialog).flatten();
    let focus_was_inside = host.focused.get().is_some_and(|focused| {
        let doc = host.doc.borrow();
        std::iter::successors(Some(focused), |&node| doc.flat_parent(node))
            .any(|node| node == dialog)
    });
    if was_modal || focus_was_inside {
        let restored = restored.filter(|&node| {
            let doc = host.doc.borrow();
            doc.focus_allowed(node) && visible_for_focus(&doc, &host.focus_styles(&doc), node)
        });
        if restored.is_some() {
            change_focus(host, restored, ctx)?;
        }
    }
    Ok(())
}

pub(crate) fn fixup_focus(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    let picker = host.doc.borrow().open_select_picker();
    if picker.is_some_and(|select| !crate::select_picker::supports(host, select)) {
        crate::select_picker::hide(host, true, ctx)?;
    }
    if host.focused.get().is_some_and(|node| !host.doc.borrow().focus_allowed(node)) {
        change_focus(host, None, ctx)?;
    }
    Ok(())
}

pub(crate) fn visible_for_focus(doc: &Document, styles: &BTreeMap<NodeId, ComputedStyle>, node: NodeId) -> bool {
    let Some(style) = styles.get(&node) else { return false };
    if matches!(style.get("visibility"), Some("hidden" | "collapse")) {
        return false;
    }
    if doc.is_html_element(node, "area") {
        return area_has_visible_image(doc, styles, node);
    }
    style.get("display") != Some("contents")
        && std::iter::successors(Some(node), |&node| doc.flat_parent(node))
            .all(|node| styles.get(&node).and_then(|style| style.get("display")) != Some("none"))
}

// An image-map area owns a focusable shape on the image and has no CSS box.
fn area_has_visible_image(doc: &Document, styles: &BTreeMap<NodeId, ComputedStyle>, area: NodeId) -> bool {
    let map = std::iter::successors(doc.parent(area), |&node| doc.parent(node))
        .find(|&node| doc.is_html_element(node, "map"));
    let Some(map) = map else { return false };
    let Some(name) = doc.get_attribute(map, "name").filter(|name| !name.is_empty()) else { return false };
    let root = doc.tree_root(map);
    let first_map = doc.shadow_including_elements().into_iter().find(|&node| {
        doc.is_html_element(node, "map") && doc.tree_root(node) == root && doc.get_attribute(node, "name") == Some(name)
    });
    if first_map != Some(map) {
        return false;
    }
    let legacy = doc.legacy_html_compatibility || doc.content_type == Some("application/xhtml+xml");
    styles.keys().copied().any(|image| {
        (doc.is_html_element(image, "img") || legacy && doc.is_html_element(image, "object"))
            && doc.get_attribute(image, "usemap").and_then(|value| value.strip_prefix('#')) == Some(name)
            && doc.tree_root(image) == root && doc.focus_allowed(image) && visible_for_focus(doc, styles, image)
    })
}

pub(crate) fn change_focus(
    host: &Rc<DomHost>, target: Option<NodeId>, ctx: &mut Context,
) -> JsResult<()> {
    let target = target.filter(|&node| host.doc.borrow().focus_allowed(node));
    let prior = host.focused.get();
    if target == prior {
        return Ok(());
    }
    let sequence = host.focus_sequence.get().wrapping_add(1);
    host.focus_sequence.set(sequence);
    host.set_focused_node(None);
    if let Some(prior) = prior.filter(|&node| host.doc.borrow().is_live_node(node)) {
        host.doc.borrow_mut().remove_attribute(prior, "focused");
        host.mark_dirty();
        bindings::fire_focus_event(host, prior, target, "blur", ctx)?;
        if host.focus_sequence.get() != sequence {
            return Ok(());
        }
        bindings::fire_focus_event(host, prior, target, "focusout", ctx)?;
    }
    if host.focus_sequence.get() != sequence {
        return Ok(());
    }
    if let Some(node) = target.filter(|&node| host.doc.borrow().focus_allowed(node)) {
        host.set_focused_node(Some(node));
        host.doc.borrow_mut().set_attribute(node, "focused", "");
        host.mark_dirty();
        bindings::fire_focus_event(host, node, prior, "focus", ctx)?;
        if host.focus_sequence.get() == sequence {
            bindings::fire_focus_event(host, node, prior, "focusin", ctx)?;
        }
    }
    Ok(())
}
