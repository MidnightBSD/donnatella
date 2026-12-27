//! Event propagation for script dispatch and browser input, including
//! retargeting across shadow boundaries.

use std::collections::HashSet;
use std::rc::Rc;

use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::object::{builtins::JsArray, FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction, Source};
use donnatella_dom::{Document, NodeId, ShadowMode, DOCUMENT_NODE};

use crate::bindings::NodeIdentity;
use crate::host::DomHost;
use crate::hashchange::WINDOW_TARGET;

/// A user action to report to the page.
#[derive(Clone, Copy, Debug)]
pub struct UiEvent {
    pub kind: &'static str,
    pub bubbles: bool,
    pub cancelable: bool,
}

impl UiEvent {
    /// An event that bubbles and can be canceled.
    pub const fn cancelable(kind: &'static str) -> Self {
        UiEvent { kind, bubbles: true, cancelable: true }
    }

    /// A notification of something that has already happened.
    pub const fn notification(kind: &'static str) -> Self {
        UiEvent { kind, bubbles: true, cancelable: false }
    }
}

pub(crate) enum EventDetail<'a> {
    None,
    Keyboard(&'a str),
    Submit(Option<NodeId>),
}

/// Capture the propagation path before invoking any handlers. Its nodes keep
/// their identity if a listener moves them while dispatch is in progress.
pub(crate) fn propagation_path(host: &Rc<DomHost>, node: NodeId, bubbles: bool) -> Vec<Rc<NodeIdentity>> {
    let doc = host.doc.borrow();
    let mut path = vec![host.node_identity(node)];
    if bubbles {
        let mut seen = HashSet::from([node]);
        let mut parent = doc.parent(node);
        while let Some(id) = parent {
            if !seen.insert(id) {
                break;
            }
            path.push(host.node_identity(id));
            parent = doc.parent(id);
        }
    }
    path
}

pub(crate) fn dispatch(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    node: NodeId,
    event: UiEvent,
    detail: EventDetail<'_>,
) -> JsResult<bool> {
    dispatch_with_trust(ctx, host, node, event, detail, true)
}

pub(crate) fn dispatch_with_trust(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    node: NodeId,
    event: UiEvent,
    detail: EventDetail<'_>,
    trusted: bool,
) -> JsResult<bool> {
    let composed = is_composed_ui_event(event.kind);
    let object = ObjectInitializer::new(ctx)
        .property(js_string!("type"), js_string!(event.kind), Attribute::all())
        .property(js_string!("target"), JsValue::null(), Attribute::all())
        .property(js_string!("composed"), composed, Attribute::all())
        .property(js_string!("eventPhase"), 0, Attribute::all())
        .property(js_string!("currentTarget"), JsValue::null(), Attribute::all())
        .property(js_string!("bubbles"), event.bubbles, Attribute::all())
        .property(js_string!("cancelable"), event.cancelable, Attribute::all())
        .property(js_string!("defaultPrevented"), false, Attribute::all())
        .property(js_string!("isTrusted"), trusted, Attribute::READONLY | Attribute::ENUMERABLE)
        .property(js_string!("cancelBubble"), false, Attribute::all())
        .property(js_string!("button"), 0, Attribute::all())
        .build();
    match detail {
        EventDetail::None => {}
        EventDetail::Keyboard(key) => {
            object.create_data_property_or_throw(js_string!("key"), JsString::from(key), ctx)?;
        }
        EventDetail::Submit(submitter) => {
            let submitter = submitter.map(|node| target_object(ctx, host, node))
                .transpose()?.unwrap_or_else(JsValue::null);
            object.define_property_or_throw(
                js_string!("submitter"),
                boa_engine::property::PropertyDescriptor::builder()
                    .value(submitter).enumerable(true).build(),
                ctx,
            )?;
        }
    }
    for (name, method) in [
        ("preventDefault", NativeFunction::from_fn_ptr(|this, _, ctx| {
            if let Some(event) = this.as_object() {
                if event.get(js_string!("cancelable"), ctx)?.to_boolean() {
                    event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                }
            }
            Ok(JsValue::undefined())
        })),
        ("stopPropagation", NativeFunction::from_fn_ptr(|this, _, ctx| {
            if let Some(event) = this.as_object() {
                event.set(js_string!("cancelBubble"), true, true, ctx)?;
            }
            Ok(JsValue::undefined())
        })),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), method).build();
        object.create_data_property_or_throw(JsString::from(name), function, ctx)?;
    }

    install_methods(&object, ctx)?;
    Ok(!dispatch_object(ctx, host, node, &object)?)
}

fn is_composed_ui_event(kind: &str) -> bool {
    matches!(kind, "click" | "auxclick" | "dblclick" | "contextmenu" | "mousedown" | "mouseup"
        | "mousemove" | "mouseover" | "mouseout" | "keydown" | "keyup"
        | "input" | "beforeinput" | "focus" | "blur" | "focusin" | "focusout"
        | "pointerdown" | "pointerup" | "pointermove" | "pointerover" | "pointerout")
}

#[derive(Clone, Trace, Finalize)]
struct PathMember {
    receiver: JsValue,
    closed_root: bool,
    closed_slot: bool,
}

struct PathStep {
    identity: Option<Rc<NodeIdentity>>,
    target: JsValue,
    at_target: bool,
}

#[derive(Trace, Finalize)]
struct ActiveDispatch {
    event: JsObject,
    path: Vec<PathMember>,
    current: usize,
    stop_immediately: bool,
}

#[derive(Default, Trace, Finalize, JsData)]
struct ActiveEvents(GcRefCell<Vec<ActiveDispatch>>);

pub(crate) fn install_methods(object: &JsObject, ctx: &mut Context) -> JsResult<()> {
    for (name, method) in [
        ("composedPath", NativeFunction::from_fn_ptr(composed_path)),
        ("stopImmediatePropagation", NativeFunction::from_fn_ptr(stop_immediately)),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), method)
            .name(JsString::from(name)).build();
        object.define_property_or_throw(JsString::from(name),
            boa_engine::property::PropertyDescriptor::builder()
                .value(function).writable(true).configurable(true).build(), ctx)?;
    }
    Ok(())
}

fn stop_immediately(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(event) = this.as_object() {
        if let Some(active) = ctx.get_data::<ActiveEvents>() {
            if let Some(entry) = active.0.borrow_mut().iter_mut().rev().find(|entry| entry.event == event) {
                entry.stop_immediately = true;
            }
        }
        event.set(js_string!("cancelBubble"), true, true, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn composed_path(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut result = Vec::new();
    if let (Some(event), Some(active)) = (this.as_object(), ctx.get_data::<ActiveEvents>()) {
        if let Some(entry) = active.0.borrow().iter().rev().find(|entry| entry.event == event) {
            let earlier = &entry.path[..entry.current];
            let later = &entry.path[entry.current + 1..];
            // Scan in both directions from currentTarget. A slot and its
            // closed root delimit the segment hidden from outside listeners.
            let (mut nesting, mut limit) = (0, 0);
            for member in earlier.iter().rev() {
                nesting += i32::from(member.closed_root);
                if nesting <= limit { result.push(member.receiver.clone()); }
                nesting -= i32::from(member.closed_slot);
                limit = limit.min(nesting);
            }
            result.reverse();
            result.push(entry.path[entry.current].receiver.clone());
            (nesting, limit) = (0, 0);
            for member in later {
                nesting += i32::from(member.closed_slot);
                if nesting <= limit { result.push(member.receiver.clone()); }
                nesting -= i32::from(member.closed_root);
                limit = limit.min(nesting);
            }
        }
    }
    Ok(JsArray::from_iter(result, ctx).into())
}

fn retarget(doc: &Document, mut target: NodeId, receiver: NodeId) -> NodeId {
    loop {
        let root = doc.tree_root(target);
        let Some(host) = doc.shadow_host(root) else { return target };
        if doc.is_shadow_including_descendant(receiver, root) {
            return target;
        }
        target = host;
    }
}

fn is_closed_root(doc: &Document, node: NodeId) -> bool {
    doc.shadow_host(node).and_then(|host| doc.shadow_root(host))
        .is_some_and(|root| root.options.mode == ShadowMode::Closed)
}

fn event_path(
    host: &Rc<DomHost>, original: NodeId, kind: &str, composed: bool, ctx: &mut Context,
) -> JsResult<(Vec<PathStep>, Vec<PathMember>, JsValue)> {
    if original == WINDOW_TARGET {
        let window = JsValue::from(ctx.global_object());
        return Ok((
            vec![PathStep { identity: None, target: window.clone(), at_target: true }],
            vec![PathMember { receiver: window.clone(), closed_root: false, closed_slot: false }],
            window,
        ));
    }
    // Snapshot the route and retargeting before any callbacks can move nodes.
    let doc = host.doc.borrow();
    let has_shadows = doc.has_shadow_roots();
    let original_root = doc.tree_root(original);
    let mut node = original;
    let mut target = original;
    let (mut at_target, mut closed_slot) = (true, false);
    let mut nodes = Vec::new();
    loop {
        let closed_root = has_shadows && is_closed_root(&doc, node);
        nodes.push((node, target, at_target, closed_root, closed_slot));
        let slot = has_shadows.then(|| doc.assigned_slot(node)).flatten();
        let parent = slot.or_else(|| doc.parent(node)).or_else(|| {
            (composed || node != original_root).then(|| doc.shadow_host(node)).flatten()
        });
        let Some(parent) = parent else { break };
        let adjusted = if has_shadows { retarget(&doc, target, parent) } else { target };
        at_target = target != adjusted;
        target = adjusted;
        closed_slot = slot.is_some_and(|slot| is_closed_root(&doc, doc.tree_root(slot)));
        node = parent;
    }
    let clear_target = has_shadows && doc.shadow_host(doc.tree_root(target)).is_some();
    drop(doc);
    let mut members = Vec::new();
    let mut steps = Vec::new();
    for (node, target, at_target, closed_root, closed_slot) in nodes {
        members.push(PathMember { receiver: target_object(ctx, host, node)?, closed_root, closed_slot });
        steps.push(PathStep { identity: Some(host.node_identity(node)), target: target_object(ctx, host, target)?, at_target });
    }
    let target = steps.last().expect("event path includes its target").target.clone();
    if node == DOCUMENT_NODE && kind != "load" {
        members.push(PathMember {
            receiver: ctx.global_object().into(), closed_root: false, closed_slot: false,
        });
        steps.push(PathStep { identity: None, target: target.clone(), at_target: false });
    }
    Ok((steps, members, if clear_target { JsValue::null() } else { target }))
}

pub(crate) fn dispatch_object(
    ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, event: &JsObject,
) -> JsResult<bool> {
    if ctx.get_data::<ActiveEvents>().is_none() {
        ctx.insert_data(ActiveEvents::default());
    }
    if active_events(ctx).0.borrow().iter().any(|entry| &entry.event == event) {
        return Err(crate::dom_exception::new_error("InvalidStateError", "Event is already being dispatched", ctx));
    }
    let kind = event.get(js_string!("type"), ctx)?.to_string(ctx)?.to_std_string_escaped();
    let bubbles = event.get(js_string!("bubbles"), ctx)?.to_boolean();
    let composed = event.get(js_string!("composed"), ctx)?.to_boolean();
    let (steps, path, final_target) = event_path(host, node, &kind, composed, ctx)?;
    let active = ActiveDispatch { event: event.clone(), path, current: 0, stop_immediately: false };
    active_events(ctx).0.borrow_mut().push(active);
    let result = invoke_path(ctx, host, &steps, event, &kind, bubbles);
    active_events(ctx).0.borrow_mut().pop();
    result?;
    event.set(js_string!("target"), final_target, true, ctx)?;
    event.set(js_string!("currentTarget"), JsValue::null(), true, ctx)?;
    event.set(js_string!("eventPhase"), 0, true, ctx)?;
    event.set(js_string!("cancelBubble"), false, true, ctx)?;
    Ok(!event.get(js_string!("defaultPrevented"), ctx)?.to_boolean())
}

fn active_events(ctx: &Context) -> &ActiveEvents {
    ctx.get_data::<ActiveEvents>().expect("active event state")
}

fn invoke_path(
    ctx: &mut Context, host: &Rc<DomHost>, steps: &[PathStep], event: &JsObject,
    kind: &str, bubbles: bool,
) -> JsResult<()> {
    for capture in [true, false] {
        for offset in 0..steps.len() {
            let index = if capture { steps.len() - 1 - offset } else { offset };
            let step = &steps[index];
            if !capture && !bubbles && !step.at_target { continue; }
            if event.get(js_string!("cancelBubble"), ctx)?.to_boolean() { return Ok(()); }
            let receiver = {
                let mut active = active_events(ctx).0.borrow_mut();
                let entry = active.last_mut().expect("matching dispatch");
                entry.current = index;
                entry.path[index].receiver.clone()
            };
            event.set(js_string!("currentTarget"), receiver.clone(), true, ctx)?;
            event.set(js_string!("target"), step.target.clone(), true, ctx)?;
            let phase = if step.at_target { 2 } else if capture { 1 } else { 3 };
            event.set(js_string!("eventPhase"), phase, true, ctx)?;
            let location = step.identity.as_ref().map(|identity| identity.location());
            let (host, id) = location.as_ref().map_or((host, WINDOW_TARGET), |location| (&location.host, location.node));
            for listener in host.listener_ids(id, kind, Some(capture)) {
                if active_events(ctx).0.borrow().last().is_some_and(|entry| entry.stop_immediately) {
                    break;
                }
                let Some(listener) = host.take_listener(listener) else { continue };
                let result = if let Some(callback) = listener.as_callable() {
                    callback.call(&receiver, &[event.clone().into()], ctx)
                } else if let Some(object) = listener.as_object() {
                    object.get(js_string!("handleEvent"), ctx).and_then(|method| {
                        method.as_callable().map_or(Ok(JsValue::undefined()), |callback| {
                            callback.call(&listener, &[event.clone().into()], ctx)
                        })
                    })
                } else {
                    continue;
                };
                if let Err(error) = result {
                    crate::report_error(host, ctx, &error);
                }
            }
            if capture || id == DOCUMENT_NODE || id == WINDOW_TARGET
                || active_events(ctx).0.borrow().last().is_some_and(|entry| entry.stop_immediately)
            {
                continue;
            }
            let handler = host.element_handler(id, kind);
            let attribute = attribute_handler(ctx, host, id, kind);
            for handler in [handler, attribute] {
                if active_events(ctx).0.borrow().last().is_some_and(|entry| entry.stop_immediately) {
                    break;
                }
                let Some(handler) = handler.as_callable() else { continue };
                match handler.call(&receiver, &[event.clone().into()], ctx) {
                    Ok(value) if value.as_boolean() == Some(false)
                        && event.get(js_string!("cancelable"), ctx)?.to_boolean() =>
                    {
                        event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                    }
                    Ok(_) => {}
                    Err(error) => crate::report_error(host, ctx, &error),
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn target_object(ctx: &mut Context, host: &Rc<DomHost>, node: NodeId) -> JsResult<JsValue> {
    if node == DOCUMENT_NODE {
        if let Some(document) = host.document_obj.borrow().clone() {
            return Ok(document.into());
        }
    }
    Ok(crate::bindings::element_obj(host, node, ctx)?.into())
}

/// Compile an `on…="…"` content attribute.
pub(crate) fn attribute_handler(ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, kind: &str) -> JsValue {
    let code = {
        let doc = host.doc.borrow();
        doc.scripting_enabled
            .then(|| doc.get_attribute(node, &format!("on{kind}")).map(str::to_owned))
            .flatten()
    };
    let Some(code) = code else { return JsValue::null() };
    ctx.eval(Source::from_bytes(&format!("(function (event) {{\n{code}\n}})")))
        .unwrap_or_else(|error| {
            host.push_console("error", format!("Uncaught {error}"));
            JsValue::null()
        })
}
