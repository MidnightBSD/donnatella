//! HTML button command reflection and command target resolution.

use super::metadata::{self, Interface};
use super::{element_cap, node_to_js, ElCap};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    js_string, Context, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
};
use donnatella_dom::{Document, NodeId};
use std::rc::Rc;

/// Canonical command spelling; custom command names retain their original case.
pub(crate) fn command_value(doc: &Document, node: NodeId) -> String {
    if !doc.is_html_element(node, "button") {
        return String::new();
    }
    let value = doc.content_attribute(node, "command").unwrap_or("");
    if value.starts_with("--") {
        return value.to_owned();
    }
    [
        "show-modal",
        "close",
        "request-close",
        "show-popover",
        "hide-popover",
        "toggle-popover",
    ]
    .into_iter()
    .find(|keyword| value.eq_ignore_ascii_case(keyword))
    .unwrap_or("")
    .to_owned()
}

/// Resolve the reflected target in the button's tree or an ancestor tree.
/// Shared with the later button activation implementation.
pub(crate) fn command_target(host: &Rc<crate::DomHost>, node: NodeId) -> Option<NodeId> {
    let cap = ElCap::new(host.clone(), node);
    let doc = host.doc.borrow();
    if !doc.is_html_element(node, "button") {
        return None;
    }
    let revision = doc.commandfor_revision(node);
    let explicit = cap.identity.command_target.borrow().clone();
    if let Some((_, target)) = explicit.filter(|(stored, _)| *stored == revision) {
        let target = target.upgrade()?;
        let location = target.location();
        if !Rc::ptr_eq(host, &location.host) || !doc.is_live_node(location.node) {
            return None;
        }
        return accessible(&doc, node, location.node).then_some(location.node);
    }
    let id = doc
        .content_attribute(node, "commandfor")
        .filter(|id| !id.is_empty())?;
    doc.get_element_by_id_in_tree(doc.tree_root(node), id)
}

pub(super) fn accessible(doc: &Document, source: NodeId, target: NodeId) -> bool {
    let target_root = doc.tree_root(target);
    let mut root = doc.tree_root(source);
    loop {
        if root == target_root {
            return true;
        }
        let Some(host) = doc.shadow_host(root) else {
            return false;
        };
        root = doc.tree_root(host);
    }
}

pub(crate) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult<()> {
    let command_get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (host, node) = metadata::receiver(this, Interface::Button, ctx)?;
        let value = command_value(&host.doc.borrow(), node);
        Ok(JsString::from(value).into())
    });
    let command_set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        metadata::receiver(this, Interface::Button, ctx)?;
        let value = args
            .first()
            .cloned()
            .unwrap_or_else(JsValue::undefined)
            .to_string(ctx)?
            .to_std_string_escaped();
        let (host, node) = metadata::receiver(this, Interface::Button, ctx)?;
        host.doc.borrow_mut().set_attribute(node, "command", &value);
        host.mark_dirty();
        Ok(JsValue::undefined())
    });
    let target_get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (host, node) = metadata::receiver(this, Interface::Button, ctx)?;
        match command_target(&host, node) {
            Some(target) => node_to_js(&host, target, ctx),
            None => Ok(JsValue::null()),
        }
    });
    let target_set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        metadata::receiver(this, Interface::Button, ctx)?;
        let input = args.first().cloned().unwrap_or_else(JsValue::undefined);
        let target = if input.is_null_or_undefined() {
            None
        } else {
            let target = element_cap(&input, ctx)
                .ok_or_else(|| {
                    JsNativeError::typ().with_message("commandForElement requires an Element")
                })?
                .current();
            let valid = {
                let doc = target.host.doc.borrow();
                doc.is_live_node(target.node)
                    && doc.is_element(target.node)
                    && !doc.is_document_fragment(target.node)
            };
            if !valid {
                return Err(JsNativeError::typ()
                    .with_message("commandForElement requires an Element")
                    .into());
            }
            Some(target.identity.clone())
        };
        let (host, node) = metadata::receiver(this, Interface::Button, ctx)?;
        let cap = ElCap::new(host.clone(), node);
        let revision = {
            let mut doc = host.doc.borrow_mut();
            if target.is_some() {
                doc.set_attribute(node, "commandfor", "");
            } else {
                doc.remove_attribute(node, "commandfor");
            }
            doc.commandfor_revision(node)
        };
        *cap.identity.command_target.borrow_mut() =
            target.map(|target| (revision, Rc::downgrade(&target)));
        host.mark_dirty();
        Ok(JsValue::undefined())
    });
    for (name, get, set) in [
        ("command", command_get, command_set),
        ("commandForElement", target_get, target_set),
    ] {
        let get = FunctionObjectBuilder::new(ctx.realm(), get)
            .name(js_string!(format!("get {name}")))
            .build();
        let set = FunctionObjectBuilder::new(ctx.realm(), set)
            .name(js_string!(format!("set {name}")))
            .length(1)
            .build();
        prototype.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .get(get)
                .set(set)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    Ok(())
}

/// Apply button commands after the click's default action is accepted.
pub(crate) fn activate(cap: &ElCap, ctx: &mut Context) -> JsResult<()> {
    let command = {
        let doc = cap.host.doc.borrow();
        if !doc.is_html_element(cap.node, "button") {
            drop(doc);
            return super::popover::activate(cap, ctx);
        }
        if doc.form_control_disabled(cap.node)
            || !cap.host.has_browsing_context.get()
            || (doc.form_owner(cap.node).is_some()
                && !matches!(
                    doc.content_attribute(cap.node, "type"), Some(value) if value.eq_ignore_ascii_case("button")
                ))
        {
            return Ok(());
        }
        command_value(&doc, cap.node)
    };
    let Some(target) = command_target(&cap.host, cap.node) else {
        return super::popover::activate(cap, ctx);
    };
    let action = match command.as_str() {
        "show-modal" | "close" | "request-close"
            if cap.host.doc.borrow().is_html_element(target, "dialog") =>
        {
            true
        }
        "show-popover" | "hide-popover" | "toggle-popover"
            if cap.host.doc.borrow().element_namespace(target)
                == Some(&donnatella_dom::Namespace::Html) =>
        {
            // the event is for any HTML element; only a popover acts on it
            cap.host.doc.borrow().popover_mode(target).is_some()
        }
        custom if custom.starts_with("--") => false,
        _ => return Ok(()),
    };
    let target = ElCap::new(cap.host.clone(), target);
    if !super::command_event::fire(cap, target.node, &command, ctx)? || !action {
        return Ok(());
    }
    let target = target.current();
    if !target.host.doc.borrow().is_connected(target.node) {
        return Ok(());
    }
    let source = cap.current();
    let result = source
        .host
        .doc
        .borrow()
        .content_attribute(source.node, "value")
        .map(str::to_owned);
    match command.as_str() {
        "show-modal" if !target.host.doc.borrow().has_attribute(target.node, "open") => {
            super::show_dialog(&target, true, Some(&source), ctx)?;
        }
        "close" => {
            super::close_dialog_from(&target, result, Some(&source), ctx)?;
        }
        "request-close" => {
            super::request_dialog_close_from(&target.host, target.node, result, Some(&source), ctx)?;
        }
        "show-popover" | "hide-popover" | "toggle-popover" => {
            let operation = command.strip_suffix("-popover").unwrap_or("");
            super::popover::invoke(&source, &target, operation, ctx)?;
        }
        _ => {}
    }
    Ok(())
}
