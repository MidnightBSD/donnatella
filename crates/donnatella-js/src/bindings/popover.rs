//! The Popover API: `popover`, `showPopover()` and friends, and the buttons
//! that invoke them.

use super::{element_cap, element_obj, ElCap};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{Context, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string};
use donnatella_dom::NodeId;
use std::rc::Rc;

/// Show (`Some(true)`), hide (`Some(false)`) or toggle a popover. A script's
/// call (`strict`) throws for an element that cannot be one.
pub(super) fn change(
    cap: &ElCap, show: Option<bool>, source: Option<&ElCap>, strict: bool, ctx: &mut Context,
) -> JsResult<()> {
    let cap = cap.current();
    let (kind, open, connected) = {
        let doc = cap.host.doc.borrow();
        (doc.popover_kind(cap.node), doc.is_popover_open(cap.node), doc.is_connected(cap.node))
    };
    let show = show.unwrap_or(!open);
    let fail = |name, message, ctx: &mut Context| {
        if strict { Err(crate::dom_exception::new_error(name, message, ctx)) } else { Ok(()) }
    };
    if kind.is_none() {
        return fail("NotSupportedError", "The element has no popover attribute", ctx);
    }
    // asking for the state it is already in does nothing, wherever it is
    if show == open {
        return Ok(());
    }
    if !connected {
        return fail("InvalidStateError", "The popover is not in a document", ctx);
    }
    if cap.host.doc.borrow().is_modal_dialog(cap.node) {
        return fail("InvalidStateError", "A modal dialog cannot be a popover", ctx);
    }
    let allowed = crate::toggle_event::fire(
        &cap.host, cap.node, "beforetoggle", (open, show, show), source, ctx,
    )?;
    let cap = cap.current();
    {
        let doc = cap.host.doc.borrow();
        // a listener may have done it, or made it impossible
        if !allowed || doc.is_popover_open(cap.node) != open || doc.popover_kind(cap.node) != kind
            || !doc.is_connected(cap.node)
        {
            return Ok(());
        }
    }
    if show && kind != Some("manual") {
        hide_others(&cap, ctx)?;
    }
    cap.host.doc.borrow_mut().set_popover_open(cap.node, show);
    cap.host.mark_dirty();
    queue_toggle(&cap, open, show, ctx)
}

/// Showing an automatic popover closes the others it is not inside.
fn hide_others(cap: &ElCap, ctx: &mut Context) -> JsResult<()> {
    let others: Vec<NodeId> = {
        let doc = cap.host.doc.borrow();
        let around: Vec<NodeId> = std::iter::successors(Some(cap.node), |&node| doc.parent(node)).collect();
        let hint = doc.popover_kind(cap.node) == Some("hint");
        doc.open_popovers().iter().rev().copied().filter(|&other| {
            let kind = doc.popover_kind(other);
            !around.contains(&other) && (kind == Some("hint") || (!hint && kind == Some("auto")))
        }).collect()
    };
    for other in others {
        change(&ElCap::new(cap.host.clone(), other), Some(false), None, false, ctx)?;
    }
    Ok(())
}

fn queue_toggle(cap: &ElCap, old: bool, new: bool, ctx: &mut Context) -> JsResult<()> {
    let callback = NativeFunction::from_copy_closure_with_captures(
        |_, _, (cap, old, new): &(super::ElementCapture, bool, bool), ctx| {
            let cap = cap.resolved();
            crate::toggle_event::fire(&cap.host, cap.node, "toggle", (*old, *new, false), None, ctx)?;
            Ok(JsValue::undefined())
        },
        (cap.capture(), old, new),
    );
    let callback = FunctionObjectBuilder::new(ctx.realm(), callback).build();
    cap.host.schedule_timer(0, callback.into());
    Ok(())
}

/// The element named by `popovertarget` or `popoverTargetElement`.
fn named_target(cap: &ElCap) -> Option<NodeId> {
    let explicit = cap.identity.popover_target.borrow().clone();
    let doc = cap.host.doc.borrow();
    let id = doc.content_attribute(cap.node, "popovertarget")?;
    match explicit.and_then(|target| target.upgrade()) {
        Some(target) if id.is_empty() => {
            let location = target.location();
            (Rc::ptr_eq(&cap.host, &location.host) && doc.is_connected(location.node)).then_some(location.node)
        }
        _ => (!id.is_empty()).then(|| doc.get_element_by_id_in_tree(doc.tree_root(cap.node), id)).flatten(),
    }
}

/// The popover clicking a button or button-like input invokes.
fn invoked(cap: &ElCap) -> Option<NodeId> {
    {
        let doc = cap.host.doc.borrow();
        let button = doc.is_html_element(cap.node, "button")
            || ["button", "submit", "reset", "image"].iter().any(|kind| doc.is_input_type(cap.node, kind));
        if !button || doc.form_control_disabled(cap.node) {
            return None;
        }
    }
    named_target(cap).filter(|&target| cap.host.doc.borrow().popover_kind(target).is_some())
}

/// What clicking a button with a popover target does; false if it has none.
pub(crate) fn activate(cap: &ElCap, ctx: &mut Context) -> JsResult<bool> {
    {
        // submitting or resetting a form comes first
        let doc = cap.host.doc.borrow();
        let form_button = doc.is_submit_button(cap.node)
            || doc.get_attribute(cap.node, "type").is_some_and(|kind| kind.eq_ignore_ascii_case("reset"));
        if form_button && doc.form_owner(cap.node).is_some() {
            return Ok(false);
        }
    }
    let Some(target) = invoked(cap) else { return Ok(false) };
    let show = match cap.host.doc.borrow().content_attribute(cap.node, "popovertargetaction") {
        Some(value) if value.eq_ignore_ascii_case("show") => Some(true),
        Some(value) if value.eq_ignore_ascii_case("hide") => Some(false),
        _ => None,
    };
    change(&ElCap::new(cap.host.clone(), target), show, Some(cap), false, ctx)?;
    Ok(true)
}

fn automatic(doc: &donnatella_dom::Document) -> impl Iterator<Item = NodeId> + '_ {
    doc.open_popovers().iter().rev().copied()
        .filter(|&node| matches!(doc.popover_kind(node), Some("auto" | "hint")))
}

/// Close the automatic popovers that neither hold the clicked node nor are
/// invoked by the button it is in.
pub(crate) fn light_dismiss(cap: &ElCap, ctx: &mut Context) -> JsResult<()> {
    let mut kept = Vec::new();
    let around = |node: NodeId, kept: &mut Vec<NodeId>| {
        let doc = cap.host.doc.borrow();
        kept.extend(std::iter::successors(Some(node), |&node| doc.parent(node)));
    };
    around(cap.node, &mut kept);
    for node in kept.clone() {
        if let Some(target) = invoked(&ElCap::new(cap.host.clone(), node)) {
            around(target, &mut kept);
        }
    }
    let others: Vec<NodeId> = automatic(&cap.host.doc.borrow()).filter(|node| !kept.contains(node)).collect();
    for other in others {
        change(&ElCap::new(cap.host.clone(), other), Some(false), None, false, ctx)?;
    }
    Ok(())
}

pub(crate) fn close_top(host: &Rc<crate::host::DomHost>, ctx: &mut Context) -> JsResult<bool> {
    let top = automatic(&host.doc.borrow()).next();
    let Some(top) = top else { return Ok(false) };
    change(&ElCap::new(host.clone(), top), Some(false), None, false, ctx)?;
    Ok(true)
}

fn receiver(this: &JsValue, ctx: &mut Context) -> JsResult<ElCap> {
    element_cap(this, ctx)
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid HTMLElement receiver").into())
}

fn accessor(
    prototype: &JsObject, name: &str, get: NativeFunction, set: NativeFunction, ctx: &mut Context,
) -> JsResult<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), get).name(js_string!(format!("get {name}"))).build();
    let set = FunctionObjectBuilder::new(ctx.realm(), set).name(js_string!(format!("set {name}"))).length(1).build();
    prototype.define_property_or_throw(
        JsString::from(name),
        PropertyDescriptor::builder().get(get).set(set).enumerable(true).configurable(true).build(),
        ctx,
    )?;
    Ok(())
}

fn set_or_remove(cap: &ElCap, name: &str, value: Option<&str>) {
    {
        let mut doc = cap.host.doc.borrow_mut();
        // changing what kind of popover it is closes it
        let before = doc.popover_kind(cap.node);
        match value {
            Some(value) => {
                doc.set_attribute(cap.node, name, value);
            }
            None => {
                doc.remove_attribute(cap.node, name);
            }
        }
        if doc.popover_kind(cap.node) != before && doc.open_popovers().contains(&cap.node) {
            doc.set_popover_open(cap.node, false);
        }
    }
    cap.host.mark_dirty();
}

fn text(args: &[JsValue], ctx: &mut Context) -> JsResult<String> {
    let value = args.first().cloned().unwrap_or_default();
    Ok(value.to_string(ctx)?.to_std_string_lossy())
}

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult<()> {
    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = receiver(this, ctx)?;
        let kind = cap.host.doc.borrow().popover_kind(cap.node);
        Ok(kind.map_or_else(JsValue::null, |kind| JsString::from(kind).into()))
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = receiver(this, ctx)?;
        let value = match args.first() {
            Some(value) if !value.is_null_or_undefined() => Some(text(args, ctx)?),
            _ => None,
        };
        set_or_remove(&cap, "popover", value.as_deref());
        Ok(JsValue::undefined())
    });
    accessor(prototype, "popover", get, set, ctx)?;
    for (name, length, method) in [
        ("showPopover", 0, NativeFunction::from_fn_ptr(|this, _, ctx| {
            change(&receiver(this, ctx)?, Some(true), None, true, ctx).map(|()| JsValue::undefined())
        })),
        ("hidePopover", 0, NativeFunction::from_fn_ptr(|this, _, ctx| {
            change(&receiver(this, ctx)?, Some(false), None, true, ctx).map(|()| JsValue::undefined())
        })),
        ("togglePopover", 0, NativeFunction::from_fn_ptr(|this, args, ctx| {
            let cap = receiver(this, ctx)?;
            let force = match args.first() {
                Some(value) => match value.as_object() {
                    Some(options) => {
                        let force = options.get(js_string!("force"), ctx)?;
                        (!force.is_undefined()).then(|| force.to_boolean())
                    }
                    None => (!value.is_undefined()).then(|| value.to_boolean()),
                },
                None => None,
            };
            change(&cap, force, None, true, ctx)?;
            let cap = cap.current();
            let open = cap.host.doc.borrow().is_popover_open(cap.node);
            Ok(open.into())
        })),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), method).name(js_string!(name)).length(length).build();
        prototype.define_property_or_throw(
            JsString::from(name),
            PropertyDescriptor::builder().value(function).writable(true).enumerable(true).configurable(true).build(),
            ctx,
        )?;
    }
    Ok(())
}

/// `popoverTargetElement` and `popoverTargetAction` of buttons and inputs.
pub(super) fn install_invoker(prototype: &JsObject, ctx: &mut Context) -> JsResult<()> {
    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = receiver(this, ctx)?;
        match named_target(&cap) {
            Some(target) => Ok(element_obj(&cap.host, target, ctx)?.into()),
            None => Ok(JsValue::null()),
        }
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = receiver(this, ctx)?;
        let value = args.first().cloned().unwrap_or_default();
        let target = if value.is_null_or_undefined() {
            None
        } else {
            Some(element_cap(&value, ctx)
                .ok_or_else(|| JsNativeError::typ().with_message("popoverTargetElement requires an Element"))?
                .current().identity.clone())
        };
        set_or_remove(&cap, "popovertarget", target.as_ref().map(|_| ""));
        *cap.identity.popover_target.borrow_mut() = target.map(|target| Rc::downgrade(&target));
        Ok(JsValue::undefined())
    });
    accessor(prototype, "popoverTargetElement", get, set, ctx)?;
    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = receiver(this, ctx)?;
        let doc = cap.host.doc.borrow();
        let value = doc.content_attribute(cap.node, "popovertargetaction").unwrap_or("");
        let action = ["show", "hide"].into_iter().find(|action| value.eq_ignore_ascii_case(action));
        Ok(JsString::from(action.unwrap_or("toggle")).into())
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = receiver(this, ctx)?;
        let value = text(args, ctx)?;
        set_or_remove(&cap, "popovertargetaction", Some(&value));
        Ok(JsValue::undefined())
    });
    accessor(prototype, "popoverTargetAction", get, set, ctx)
}
