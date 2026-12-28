//! HTMLElement popover state, invokers and toggle events.

use super::metadata::{self, Interface};
use super::{ElCap, element_cap, node_to_js};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    Context, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};
use donnatella_dom::{Namespace, NodeId, PopoverMode};
use std::cell::Cell;
use std::rc::Rc;

struct Transition<'a>(&'a Cell<bool>);

impl Drop for Transition<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

fn html_cap(value: &JsValue, ctx: &mut Context) -> JsResult<ElCap> {
    element_cap(value, ctx)
        .filter(|cap| cap.host.doc.borrow().element_namespace(cap.node) == Some(&Namespace::Html))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected an HTMLElement")
                .into()
        })
}

fn validate(cap: &ElCap, ctx: &mut Context) -> JsResult<PopoverMode> {
    let doc = cap.host.doc.borrow();
    let Some(mode) = doc.popover_mode(cap.node) else {
        return Err(crate::dom_exception::new_error(
            "NotSupportedError",
            "The element has no popover attribute.",
            ctx,
        ));
    };
    if !doc.is_connected(cap.node)
        || !cap.host.has_browsing_context.get()
        || doc.is_modal_dialog(cap.node)
    {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError",
            "The popover requires a connected, active, non-modal element.",
            ctx,
        ));
    }
    Ok(mode)
}

fn options_source(options: &JsObject, ctx: &mut Context) -> JsResult<Option<ElCap>> {
    let source = options.get(js_string!("source"), ctx)?;
    if source.is_undefined() || source.is_null() {
        Ok(None)
    } else {
        html_cap(&source, ctx).map(Some)
    }
}

pub(super) fn show(cap: &ElCap, source: Option<&ElCap>, ctx: &mut Context) -> JsResult<()> {
    validate(cap, ctx)?;
    if cap.host.doc.borrow().is_popover_open(cap.node) {
        return Ok(());
    }
    if cap.host.changing_popover.replace(true) {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError",
            "A popover transition is in progress.",
            ctx,
        ));
    }
    let _guard = Transition(&cap.host.changing_popover);
    if !crate::toggle_event::fire(
        &cap.host,
        cap.node,
        "beforetoggle",
        (false, true, true),
        source,
        ctx,
    )? {
        return Ok(());
    }
    let current = cap.current();
    if !Rc::ptr_eq(&current.host, &cap.host) {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError",
            "The popover changed documents.",
            ctx,
        ));
    }
    let mode = validate(&current, ctx)?;
    let source_node = source
        .map(ElCap::current)
        .filter(|source| Rc::ptr_eq(&cap.host, &source.host))
        .map(|source| source.node);
    let (effective_mode, to_close) =
        cap.host
            .doc
            .borrow()
            .popovers_before_open(cap.node, source_node, mode);
    for node in to_close {
        hide_one(&ElCap::new(cap.host.clone(), node), None, false, ctx)?;
    }
    if !Rc::ptr_eq(&cap.current().host, &cap.host) || validate(cap, ctx)? != mode {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError",
            "The popover changed during opening.",
            ctx,
        ));
    }
    let close_picker = cap.host.doc.borrow().popover_closes_select_picker(cap.node, source_node, effective_mode);
    if close_picker {
        crate::select_picker::hide(&cap.host, true, ctx)?;
    }
    let previous_focus = if effective_mode != PopoverMode::Manual
        && cap.host.doc.borrow().top_dismissible_popover().is_none()
    {
        cap.host.focused.get()
    } else {
        None
    };
    cap.host
        .doc
        .borrow_mut()
        .show_popover(cap.node, source_node, effective_mode);
    {
        let doc = cap.host.doc.borrow();
        let mut restore = cap.host.focus_before_popover.borrow_mut();
        restore.retain(|&node, _| doc.is_popover_open(node));
        if let Some(previous) = previous_focus {
            restore.insert(cap.node, previous);
        }
    }
    *cap.identity.toggle_source.borrow_mut() = source.map(ElCap::capture);
    cap.host.mark_dirty();
    focus_autofocus(cap, ctx)
}

fn focus_autofocus(cap: &ElCap, ctx: &mut Context) -> JsResult<()> {
    let autofocus = {
        let doc = cap.host.doc.borrow();
        if doc.is_html_element(cap.node, "dialog") {
            let styles = cap.host.focus_styles(&doc);
            doc.dialog_focus_target(cap.node, &|node| {
                crate::focus::visible_for_focus(&doc, &styles, node)
            })
        } else {
            let styles = cap.host.focus_styles(&doc);
            let mut nodes = vec![cap.node];
            let mut found = None;
            while let Some(node) = nodes.pop() {
                if doc.has_attribute(node, "autofocus")
                    && doc.is_focusable(node)
                    && crate::focus::visible_for_focus(&doc, &styles, node)
                {
                    found = Some(node);
                    break;
                }
                nodes.extend(doc.flat_children(node).iter().rev().copied());
            }
            found
        }
    };
    if let Some(node) = autofocus {
        crate::focus::focus_element(&cap.host, node, ctx)?;
    }
    Ok(())
}

fn hide_one(
    cap: &ElCap,
    source: Option<&ElCap>,
    restore_focus: bool,
    ctx: &mut Context,
) -> JsResult<()> {
    if !cap.host.doc.borrow().is_popover_open(cap.node) {
        return Ok(());
    }
    crate::toggle_event::fire(
        &cap.host,
        cap.node,
        "beforetoggle",
        (true, false, false),
        source,
        ctx,
    )?;
    if !cap.host.doc.borrow_mut().hide_popover(cap.node) {
        return Ok(());
    }
    let previous = cap.host.focus_before_popover.borrow_mut().remove(&cap.node);
    *cap.identity.toggle_source.borrow_mut() = source.map(ElCap::capture);
    cap.host.mark_dirty();
    let focused_inside = cap.host.focused.get().is_some_and(|focused| {
        let doc = cap.host.doc.borrow();
        std::iter::successors(Some(focused), |&node| doc.flat_parent(node))
            .any(|node| node == cap.node)
    });
    if restore_focus && focused_inside {
        if let Some(previous) = previous {
            crate::focus::focus_element(&cap.host, previous, ctx)?;
        }
    }
    Ok(())
}

pub(super) fn hide(cap: &ElCap, source: Option<&ElCap>, ctx: &mut Context) -> JsResult<()> {
    let mode = validate(cap, ctx)?;
    if !cap.host.doc.borrow().is_popover_open(cap.node) {
        return Ok(());
    }
    if cap.host.changing_popover.replace(true) {
        return Ok(());
    }
    let _guard = Transition(&cap.host.changing_popover);
    if mode != PopoverMode::Manual {
        let to_close = cap
            .host
            .doc
            .borrow()
            .dismissible_popovers_above(Some(cap.node));
        for node in to_close {
            hide_one(&ElCap::new(cap.host.clone(), node), None, false, ctx)?;
        }
    }
    hide_one(cap, source, true, ctx)
}

pub(crate) fn dismiss(
    host: &Rc<crate::DomHost>,
    boundary: Option<NodeId>,
    ctx: &mut Context,
) -> JsResult<()> {
    if host.changing_popover.replace(true) {
        return Ok(());
    }
    let _guard = Transition(&host.changing_popover);
    let to_close = host.doc.borrow().dismissible_popovers_above(boundary);
    for node in to_close {
        hide_one(&ElCap::new(host.clone(), node), None, false, ctx)?;
    }
    Ok(())
}

pub(crate) fn escape(host: &Rc<crate::DomHost>, ctx: &mut Context) -> JsResult<bool> {
    let node = host.doc.borrow().top_dismissible_popover();
    if let Some(node) = node {
        hide(&ElCap::new(host.clone(), node), None, ctx)?;
    }
    Ok(node.is_some())
}

fn getter_setter(
    prototype: &JsObject,
    name: &str,
    get: NativeFunction,
    set: NativeFunction,
    ctx: &mut Context,
) -> JsResult<()> {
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
    Ok(())
}

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult<()> {
    getter_setter(
        prototype,
        "popover",
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let cap = html_cap(this, ctx)?;
            let mode = cap.host.doc.borrow().popover_mode(cap.node);
            Ok(mode
                .map(|mode| JsString::from(mode.keyword()).into())
                .unwrap_or(JsValue::null()))
        }),
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            html_cap(this, ctx)?;
            let value = args
                .first()
                .filter(|value| !value.is_null_or_undefined())
                .map(|value| {
                    value
                        .to_string(ctx)
                        .map(|value| value.to_std_string_escaped())
                })
                .transpose()?;
            let cap = html_cap(this, ctx)?;
            let mut doc = cap.host.doc.borrow_mut();
            if let Some(value) = value {
                doc.set_attribute(cap.node, "popover", &value);
            } else {
                doc.remove_attribute(cap.node, "popover");
            }
            cap.host.mark_dirty();
            Ok(JsValue::undefined())
        }),
        ctx,
    )?;
    for name in ["onbeforetoggle", "ontoggle"] {
        let kind = if name == "ontoggle" {
            "toggle"
        } else {
            "beforetoggle"
        };
        getter_setter(
            prototype,
            name,
            NativeFunction::from_copy_closure(move |this, _, ctx| {
                let cap = html_cap(this, ctx)?;
                Ok(cap.host.element_handler(cap.node, kind))
            }),
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                let cap = html_cap(this, ctx)?;
                cap.host.set_element_handler(
                    cap.node,
                    kind,
                    args.first().cloned().unwrap_or_else(JsValue::null),
                );
                Ok(JsValue::undefined())
            }),
            ctx,
        )?;
    }

    let show_native = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = html_cap(this, ctx)?;
        let source = args
            .first()
            .and_then(JsValue::as_object)
            .map(|options| options_source(&options, ctx))
            .transpose()?
            .flatten();
        show(&cap.current(), source.as_ref(), ctx)?;
        Ok(JsValue::undefined())
    });
    let hide_native = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = html_cap(this, ctx)?;
        hide(&cap, None, ctx)?;
        Ok(JsValue::undefined())
    });
    let toggle_native = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = html_cap(this, ctx)?;
        let options = args.first().and_then(JsValue::as_object);
        let force = if let Some(options) = &options {
            let value = options.get(js_string!("force"), ctx)?;
            (!value.is_undefined()).then(|| value.to_boolean())
        } else {
            args.first()
                .filter(|value| !value.is_null_or_undefined())
                .map(JsValue::to_boolean)
        };
        let source = options
            .map(|options| options_source(&options, ctx))
            .transpose()?
            .flatten();
        let cap = cap.current();
        validate(&cap, ctx)?;
        let open = cap.host.doc.borrow().is_popover_open(cap.node);
        match (open, force) {
            (false, None | Some(true)) => show(&cap, source.as_ref(), ctx)?,
            (true, None | Some(false)) => hide(&cap, source.as_ref(), ctx)?,
            _ => {}
        }
        let current = cap.current();
        let open = current.host.doc.borrow().is_popover_open(current.node);
        Ok(open.into())
    });
    for (name, native) in [
        ("showPopover", show_native),
        ("hidePopover", hide_native),
        ("togglePopover", toggle_native),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), native)
            .name(js_string!(name))
            .build();
        prototype.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .value(function)
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    Ok(())
}

fn action(doc: &donnatella_dom::Document, node: NodeId) -> &'static str {
    match doc.content_attribute(node, "popovertargetaction") {
        Some(value) if value.eq_ignore_ascii_case("show") => "show",
        Some(value) if value.eq_ignore_ascii_case("hide") => "hide",
        _ => "toggle",
    }
}

pub(crate) fn invoker_target(cap: &ElCap) -> Option<NodeId> {
    let doc = cap.host.doc.borrow();
    let tree = doc.tree_root(cap.node);
    let explicit = cap.identity.popover_target.borrow();
    if let Some((_, target)) = explicit
        .as_ref()
        .filter(|(revision, _)| *revision == doc.popover_target_revision(cap.node))
    {
        let target = target.upgrade()?.location();
        return (Rc::ptr_eq(&target.host, &cap.host)
            && doc.is_live_node(target.node)
            && crate::bindings::command::accessible(&doc, cap.node, target.node))
        .then_some(target.node);
    }
    let id = doc
        .content_attribute(cap.node, "popovertarget")
        .filter(|id| !id.is_empty())?;
    doc.get_element_by_id_in_tree(tree, id)
}

pub(super) fn install_invoker(
    prototype: &JsObject,
    interface: Interface,
    ctx: &mut Context,
) -> JsResult<()> {
    getter_setter(
        prototype,
        "popoverTargetElement",
        NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = metadata::receiver(this, interface, ctx)?;
            match invoker_target(&ElCap::new(host.clone(), node)) {
                Some(target) => node_to_js(&host, target, ctx),
                None => Ok(JsValue::null()),
            }
        }),
        NativeFunction::from_copy_closure(move |this, args, ctx| {
            let (host, node) = metadata::receiver(this, interface, ctx)?;
            let cap = ElCap::new(host.clone(), node);
            let target = args
                .first()
                .filter(|value| !value.is_null_or_undefined())
                .map(|value| {
                    element_cap(value, ctx)
                        .map(|target| target.current().identity.clone())
                        .ok_or_else(|| JsNativeError::typ().with_message("Expected an Element"))
                })
                .transpose()?;
            let mut doc = host.doc.borrow_mut();
            if target.is_some() {
                doc.set_attribute(node, "popovertarget", "");
            } else {
                doc.remove_attribute(node, "popovertarget");
            }
            *cap.identity.popover_target.borrow_mut() = target
                .map(|identity| (doc.popover_target_revision(node), Rc::downgrade(&identity)));
            host.mark_dirty();
            Ok(JsValue::undefined())
        }),
        ctx,
    )?;
    getter_setter(
        prototype,
        "popoverTargetAction",
        NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = metadata::receiver(this, interface, ctx)?;
            let value = action(&host.doc.borrow(), node);
            Ok(JsString::from(value).into())
        }),
        NativeFunction::from_copy_closure(move |this, args, ctx| {
            metadata::receiver(this, interface, ctx)?;
            let value = args
                .first()
                .cloned()
                .unwrap_or_default()
                .to_string(ctx)?
                .to_std_string_escaped();
            let (host, node) = metadata::receiver(this, interface, ctx)?;
            host.doc
                .borrow_mut()
                .set_attribute(node, "popovertargetaction", &value);
            host.mark_dirty();
            Ok(JsValue::undefined())
        }),
        ctx,
    )
}

pub(super) fn invoke(
    source: &ElCap,
    target: &ElCap,
    action: &str,
    ctx: &mut Context,
) -> JsResult<()> {
    if validate(target, ctx).is_err() {
        return Ok(());
    }
    let open = target.host.doc.borrow().is_popover_open(target.node);
    if open && action != "show" {
        hide(target, Some(source), ctx)?;
    } else if !open && action != "hide" {
        show(target, Some(source), ctx)?;
    }
    Ok(())
}

pub(super) fn activate(cap: &ElCap, ctx: &mut Context) -> JsResult<()> {
    if !cap.host.doc.borrow().popover_invoker_is_eligible(cap.node) {
        return Ok(());
    }
    let Some(target) = invoker_target(cap) else {
        return Ok(());
    };
    let operation = action(&cap.host.doc.borrow(), cap.node);
    invoke(cap, &ElCap::new(cap.host.clone(), target), operation, ctx)
}
