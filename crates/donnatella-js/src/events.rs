//! Event propagation for script dispatch and browser input, including
//! retargeting across shadow boundaries.

use std::rc::Rc;

use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::object::{builtins::JsArray, FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction, Source};
use donnatella_dom::{Document, NodeId, ShadowMode, DOCUMENT_NODE};

use crate::bindings::{NodeIdentity, RelatedEvent, node_location};
use crate::host::DomHost;
use crate::toggle_event::ToggleEvent;
use crate::bindings::command_event::CommandEventData;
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

fn key_code(key: &str) -> u32 {
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Escape" => 27,
        " " => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        _ => match key.as_bytes() {
            [c] if c.is_ascii_alphanumeric() => u32::from(c.to_ascii_uppercase()),
            _ => 0,
        },
    }
}

pub(crate) enum EventDetail<'a> {
    None,
    Keyboard { key: &'a str, shift: bool, control: bool },
    TextInput { input_type: &'static str, data: Option<&'a str> },
    Clipboard(JsObject),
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
    if event.kind == "beforematch" && matches!(&detail, EventDetail::None) && !event.cancelable {
        return crate::bindings::in_document_realm(host, ctx, |ctx| {
            let object = crate::bindings::simple_event(ctx, host, event.kind, event.bubbles, trusted)?;
            Ok(!dispatch_object(ctx, host, node, &object)?)
        });
    }
    if matches!(event.kind, "load" | "error") && !event.bubbles && !event.cancelable
        && matches!(&detail, EventDetail::None) && {
            let doc = host.doc.borrow();
            doc.is_live_node(node) && (doc.is_html_element(node, "object") || doc.is_html_element(node, "embed"))
        }
    {
        let object = crate::bindings::simple_event(ctx, host, event.kind, false, trusted)?;
        return Ok(!dispatch_object(ctx, host, node, &object)?);
    }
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
        EventDetail::Keyboard { key, shift, control } => {
            object.create_data_property_or_throw(js_string!("key"), JsString::from(key), ctx)?;
            // the legacy numeric code, which many handlers still test
            let code = key_code(key);
            for (name, value) in [("keyCode", code), ("which", code)] {
                object.create_data_property_or_throw(JsString::from(name), value, ctx)?;
            }
            for (name, value) in [("shiftKey", shift), ("ctrlKey", control), ("altKey", false),
                ("metaKey", false), ("isComposing", false), ("repeat", false)]
            {
                object.create_data_property_or_throw(JsString::from(name), value, ctx)?;
            }
        }
        EventDetail::TextInput { input_type, data } => {
            object.create_data_property_or_throw(js_string!("inputType"), JsString::from(input_type), ctx)?;
            let data = data.map_or_else(JsValue::null, |text| JsString::from(text).into());
            object.create_data_property_or_throw(js_string!("data"), data, ctx)?;
            object.create_data_property_or_throw(js_string!("isComposing"), false, ctx)?;
        }
        EventDetail::Clipboard(data) => {
            object.define_property_or_throw(js_string!("clipboardData"),
                boa_engine::property::PropertyDescriptor::builder()
                    .value(data).enumerable(true).configurable(true), ctx)?;
            if let Some(constructor) = ctx.global_object().get(js_string!("ClipboardEvent"), ctx)?.as_object() {
                if let Some(prototype) = constructor.get(js_string!("prototype"), ctx)?.as_object() {
                    object.set_prototype(Some(prototype));
                }
            }
        }
    }
    for (name, method) in [
        ("preventDefault", NativeFunction::from_fn_ptr(|this, _, ctx| {
            if let Some(event) = this.as_object() {
                if may_cancel(ctx, &event)? {
                    event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                }
            }
            Ok(JsValue::undefined())
        })),
        ("stopPropagation", NativeFunction::from_fn_ptr(stop_propagation)),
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
        | "input" | "beforeinput" | "copy" | "cut" | "paste" | "focus" | "blur" | "focusin" | "focusout"
        | "pointerdown" | "pointerup" | "pointermove" | "pointerover" | "pointerout")
}

#[derive(Clone, Trace, Finalize)]
struct PathMember {
    receiver: JsValue,
    in_shadow: bool,
    closed_root: bool,
    closed_slot: bool,
}

struct PathStep {
    identity: Option<Rc<NodeIdentity>>,
    target: JsValue,
    related: JsValue,
    at_target: bool,
}

#[derive(Trace, Finalize)]
struct ActiveDispatch {
    event: JsObject,
    path: Vec<PathMember>,
    current: usize,
    stop_immediately: bool,
    /// The running listener may not cancel the event.
    passive: bool,
}

/// Events made by `createEvent` that `initEvent` has not named yet.
#[derive(Trace, Finalize, JsData)]
struct Uninitialized(boa_engine::object::builtins::JsWeakMap);

pub(crate) fn mark_uninitialized(ctx: &mut Context, event: &JsObject, uninitialized: bool) -> JsResult<()> {
    if ctx.get_data::<Uninitialized>().is_none() {
        let map = boa_engine::object::builtins::JsWeakMap::new(ctx);
        ctx.insert_data(Uninitialized(map));
    }
    let map = ctx.get_data::<Uninitialized>().expect("just inserted").0.clone();
    map.set(event, uninitialized.into(), ctx)?;
    Ok(())
}

fn require_initialized(ctx: &mut Context, event: &JsObject) -> JsResult<()> {
    let Some(map) = ctx.get_data::<Uninitialized>().map(|data| data.0.clone()) else { return Ok(()) };
    if map.get(event, ctx)?.to_boolean() {
        return Err(crate::dom_exception::new_error("InvalidStateError", "The event has not been initialized", ctx));
    }
    Ok(())
}

/// Whether `preventDefault` may cancel this event now.
pub(crate) fn may_cancel(ctx: &mut Context, event: &JsObject) -> JsResult<bool> {
    let passive = ctx.get_data::<ActiveEvents>().is_some_and(|active| {
        active.0.borrow().iter().rev().find(|entry| &entry.event == event).is_some_and(|entry| entry.passive)
    });
    Ok(!passive && event.get(js_string!("cancelable"), ctx)?.to_boolean())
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

pub(crate) fn install_window_event(ctx: &mut Context) -> JsResult<()> {
    let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |_, _, ctx| {
            let Some(active) = ctx.get_data::<ActiveEvents>() else { return Ok(JsValue::undefined()) };
            let events = active.0.borrow();
            Ok(events.iter().rev().find(|entry| {
                entry.path.get(entry.current).is_some_and(|member| !member.in_shadow)
            }).map_or_else(JsValue::undefined, |entry| entry.event.clone().into()))
        },
    )).name(js_string!("get event")).build();
    let setter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |this, args, ctx| {
            if let Some(window) = this.as_object() {
                window.create_data_property_or_throw(js_string!("event"),
                    args.first().cloned().unwrap_or_default(), ctx)?;
            }
            Ok(JsValue::undefined())
        },
    )).name(js_string!("set event")).length(1).build();
    ctx.global_object().define_property_or_throw(js_string!("event"),
        boa_engine::property::PropertyDescriptor::builder().get(getter).set(setter)
            .enumerable(true).configurable(true).build(), ctx)?;
    Ok(())
}

pub(crate) fn stop_propagation(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(event) = this.as_object() {
        event.set(js_string!("cancelBubble"), true, true, ctx)?;
    }
    Ok(JsValue::undefined())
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

pub(crate) fn retarget_event_value(
    value: JsValue, receiver: &JsValue, ctx: &mut Context,
) -> JsResult<JsValue> {
    let Some(source) = node_location(&value, ctx) else { return Ok(value) };
    let receiver = node_location(receiver, ctx)
        .filter(|node| Rc::ptr_eq(&source.host, &node.host)).map(|node| node.node);
    let adjusted = source.host.doc.borrow().retarget_node(source.node, receiver);
    if adjusted == source.node { Ok(value) } else { target_object(ctx, &source.host, adjusted) }
}

fn is_closed_root(doc: &Document, node: NodeId) -> bool {
    doc.shadow_host(node).and_then(|host| doc.shadow_root(host))
        .is_some_and(|root| root.options.mode == ShadowMode::Closed)
}

struct EventPath {
    steps: Vec<PathStep>,
    members: Vec<PathMember>,
    clear_targets: bool,
}

fn event_path(
    host: &Rc<DomHost>, original: NodeId, kind: &str, composed: bool, mut related_value: JsValue,
    legacy_window_target: bool, ctx: &mut Context,
) -> JsResult<EventPath> {
    let mut related_node = None;
    if let Some(location) = node_location(&related_value, ctx) {
        if original == WINDOW_TARGET || !Rc::ptr_eq(host, &location.host) {
            let adjusted = location.host.doc.borrow().retarget_node(location.node, None);
            related_value = target_object(ctx, &location.host, adjusted)?;
        } else {
            related_node = Some(location.node);
        }
    }
    if original == WINDOW_TARGET {
        let Some(window) = crate::bindings::document_window(host) else {
            return Ok(EventPath { steps: Vec::new(), members: Vec::new(), clear_targets: false });
        };
        let window = JsValue::from(window);
        let target = if legacy_window_target { target_object(ctx, host, DOCUMENT_NODE)? } else { window.clone() };
        return Ok(EventPath {
            steps: vec![PathStep {
                identity: None, target, related: related_value, at_target: true,
            }],
            members: vec![PathMember { receiver: window, in_shadow: false, closed_root: false, closed_slot: false }],
            clear_targets: false,
        });
    }

    // Snapshot the route and retargeting before any callbacks can move nodes.
    let doc = host.doc.borrow();
    let has_shadows = doc.has_shadow_roots();
    let adjust_related = |receiver| related_node.map(|related| {
        if has_shadows { doc.retarget_node(related, receiver) } else { related }
    });
    let mut related = adjust_related(Some(original));
    if related == Some(original) && related_node != related {
        return Ok(EventPath { steps: Vec::new(), members: Vec::new(), clear_targets: false });
    }
    let original_root = doc.tree_root(original);
    let mut node = original;
    let mut target = original;
    let mut last_target_related = related;
    let (mut at_target, mut closed_slot) = (true, false);
    let mut nodes = Vec::new();
    loop {
        let in_shadow = has_shadows && doc.shadow_host(doc.tree_root(node)).is_some();
        let closed_root = in_shadow && is_closed_root(&doc, node);
        nodes.push((node, target, related, at_target, in_shadow, closed_root, closed_slot));
        let slot = has_shadows.then(|| doc.assigned_slot(node)).flatten();
        let parent = slot.or_else(|| doc.parent(node)).or_else(|| {
            (composed || node != original_root).then(|| doc.shadow_host(node)).flatten()
        });
        let Some(parent) = parent else { break };
        let adjusted = if has_shadows { doc.retarget_node(target, Some(parent)) } else { target };
        let parent_related = adjust_related(Some(parent));
        at_target = target != adjusted;
        if at_target {
            // Moving within one shadow tree cannot produce a transition at
            // its host when both retargeted endpoints are the host.
            if parent_related == Some(parent) { break; }
            last_target_related = parent_related;
        }
        related = parent_related;
        target = adjusted;
        closed_slot = slot.is_some_and(|slot| is_closed_root(&doc, doc.tree_root(slot)));
        node = parent;
    }
    let clear_targets = has_shadows && [Some(target), last_target_related].into_iter().flatten()
        .any(|node| doc.shadow_host(doc.tree_root(node)).is_some());
    let window_related = adjust_related(None);
    drop(doc);

    let resolve_related = |related: Option<NodeId>, ctx: &mut Context| related.map_or_else(
        || Ok(related_value.clone()), |node| target_object(ctx, host, node),
    );
    let mut members = Vec::new();
    let mut steps = Vec::new();
    for (node, target, related, at_target, in_shadow, closed_root, closed_slot) in nodes {
        members.push(PathMember {
            receiver: target_object(ctx, host, node)?, in_shadow, closed_root, closed_slot,
        });
        steps.push(PathStep {
            identity: Some(host.node_identity(node)), target: target_object(ctx, host, target)?,
            related: resolve_related(related, ctx)?, at_target,
        });
    }
    let window = if node == DOCUMENT_NODE && kind != "load" {
        crate::bindings::document_window(host)
    } else {
        None
    };
    if let Some(window) = window {
        members.push(PathMember {
            receiver: window.into(), in_shadow: false, closed_root: false, closed_slot: false,
        });
        steps.push(PathStep {
            identity: None, target: target_object(ctx, host, target)?,
            related: resolve_related(window_related, ctx)?, at_target: false,
        });
    }
    Ok(EventPath { steps, members, clear_targets })
}

fn set_related(event: &JsObject, value: JsValue) {
    if let Some(data) = event.downcast_ref::<RelatedEvent>() {
        *data.related.borrow_mut() = value;
    }
}

fn set_target(event: &JsObject, target: JsValue, ctx: &mut Context) -> JsResult<()> {
    if let Some(toggle) = event.downcast_ref::<ToggleEvent>() {
        toggle.set_target(target);
    } else {
        event.set(js_string!("target"), target, true, ctx)?;
    }
    Ok(())
}

fn set_invocation(event: &JsObject, current: JsValue, phase: u8, ctx: &mut Context) -> JsResult<()> {
    if let Some(toggle) = event.downcast_ref::<ToggleEvent>() {
        toggle.set_invocation(current, phase);
    } else {
        event.set(js_string!("currentTarget"), current, true, ctx)?;
        event.set(js_string!("eventPhase"), phase, true, ctx)?;
    }
    Ok(())
}

pub(crate) fn is_dispatching(ctx: &Context, event: &JsObject) -> bool {
    ctx.get_data::<ActiveEvents>().is_some_and(|active| active.0.borrow().iter().any(|entry| &entry.event == event))
}

pub(crate) fn dispatch_object(
    ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, event: &JsObject,
) -> JsResult<bool> {
    dispatch_object_inner(ctx, host, node, event, false)
}

pub(crate) fn dispatch_pagehide(ctx: &mut Context, host: &Rc<DomHost>) -> JsResult<()> {
    let event = crate::bindings::page_transition_event(ctx, host, "pagehide", (true, true, false), false, true)?;
    dispatch_object_inner(ctx, host, WINDOW_TARGET, &event, true)?;
    ctx.run_jobs()
}

fn dispatch_object_inner(
    ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, event: &JsObject,
    legacy_window_target: bool,
) -> JsResult<bool> {
    if ctx.get_data::<ActiveEvents>().is_none() {
        ctx.insert_data(ActiveEvents::default());
    }
    if is_dispatching(ctx, event) {
        return Err(crate::dom_exception::new_error("InvalidStateError", "Event is already being dispatched", ctx));
    }
    require_initialized(ctx, event)?;
    let kind = event.get(js_string!("type"), ctx)?.to_string(ctx)?.to_std_string_escaped();
    let bubbles = event.get(js_string!("bubbles"), ctx)?.to_boolean();
    let composed = event.get(js_string!("composed"), ctx)?.to_boolean();
    let related = event.downcast_ref::<RelatedEvent>()
        .map_or_else(JsValue::null, |data| data.related.borrow().clone());
    let EventPath { steps, members, clear_targets } = event_path(host, node, &kind, composed, related, legacy_window_target, ctx)?;
    // Freeze source retargeting before any listener can move the source.
    let command_source = event.downcast_ref::<CommandEventData>().map(|data| data.source.clone());
    let sources = if let Some(source) = &command_source {
        members.iter().map(|member| retarget_event_value(source.clone(), &member.receiver, ctx))
            .collect::<JsResult<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let final_source = command_source.map(|source| retarget_event_value(source, &JsValue::null(), ctx)).transpose()?;
    let active = ActiveDispatch { event: event.clone(), path: members, current: 0, stop_immediately: false, passive: false };
    active_events(ctx).0.borrow_mut().push(active);
    let result = invoke_path(ctx, host, &steps, event, &kind, bubbles, &sources);
    active_events(ctx).0.borrow_mut().pop();
    if let Some(command) = event.downcast_ref::<CommandEventData>() {
        *command.dispatched_source.borrow_mut() = final_source;
    }
    if clear_targets {
        set_target(event, JsValue::null(), ctx)?;
        set_related(event, JsValue::null());
    } else if let Some(step) = steps.iter().rfind(|step| bubbles || step.at_target) {
        set_target(event, step.target.clone(), ctx)?;
        set_related(event, step.related.clone());
    }
    set_invocation(event, JsValue::null(), 0, ctx)?;
    event.set(js_string!("cancelBubble"), false, true, ctx)?;
    result?;
    Ok(!event.get(js_string!("defaultPrevented"), ctx)?.to_boolean())
}

fn set_passive(ctx: &Context, passive: bool) {
    if let Some(entry) = active_events(ctx).0.borrow_mut().last_mut() {
        entry.passive = passive;
    }
}

fn active_events(ctx: &Context) -> &ActiveEvents {
    ctx.get_data::<ActiveEvents>().expect("active event state")
}

fn invoke_path(
    ctx: &mut Context, host: &Rc<DomHost>, steps: &[PathStep], event: &JsObject,
    kind: &str, bubbles: bool, command_sources: &[JsValue],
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
            if let Some(command) = event.downcast_ref::<CommandEventData>() {
                *command.dispatched_source.borrow_mut() = command_sources.get(index).cloned();
            }
            set_target(event, step.target.clone(), ctx)?;
            set_related(event, step.related.clone());
            let phase = if step.at_target { 2 } else if capture { 1 } else { 3 };
            set_invocation(event, receiver.clone(), phase, ctx)?;
            let location = || step.identity.as_ref().map(|identity| identity.location());
            let initial = location();
            let (initial_host, initial_node) = initial.as_ref()
                .map_or((host, WINDOW_TARGET), |location| (&location.host, location.node));
            for listener in initial_host.listener_ids(initial_node, kind, Some(capture)) {
                if active_events(ctx).0.borrow().last().is_some_and(|entry| entry.stop_immediately) {
                    break;
                }
                let current = location();
                let host = current.as_ref().map_or(host, |location| &location.host);
                let (passive, signal) = host.listener_options(listener);
                if let Some(signal) = signal.as_ref().and_then(JsValue::as_object) {
                    if signal.get(js_string!("aborted"), ctx)?.to_boolean() {
                        host.drop_listener(listener);
                        continue;
                    }
                }
                let Some(listener) = host.take_listener(listener) else { continue };
                set_passive(ctx, passive);
                let outcome = call_listener(&listener, &receiver, event, ctx);
                set_passive(ctx, false);
                if let Err(error) = outcome {
                    crate::report_error(host, ctx, &error);
                }
            }
            let current = location();
            let (host, id) = current.as_ref().map_or((host, WINDOW_TARGET), |location| (&location.host, location.node));
            if capture
                // these run their `window` handlers where they are raised
                || (id == WINDOW_TARGET && matches!(kind, "load" | "hashchange" | "popstate"))
                || active_events(ctx).0.borrow().last().is_some_and(|entry| entry.stop_immediately)
            {
                continue;
            }
            if id == WINDOW_TARGET && kind == "error" {
                let arguments = event.downcast_ref::<crate::bindings::error_event::ErrorFields>()
                    .map(|fields| fields.arguments());
                if let Some(arguments) = arguments {
                    let Some(global) = crate::bindings::document_global(host) else { continue };
                    let handler = global.get(js_string!("onerror"), ctx);
                    match handler.and_then(|handler| handler.as_callable().map_or(
                        Ok(JsValue::undefined()), |handler| handler.call(&receiver, &arguments, ctx),
                    )) {
                        Ok(value) if value.as_boolean() == Some(true) && may_cancel(ctx, event)? => {
                            event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                        }
                        Ok(_) => {}
                        Err(error) => crate::report_error(host, ctx, &error),
                    }
                    continue;
                }
            }
            let handler = host.element_handler_override(id, kind)
                .unwrap_or_else(|| {
                    if id == DOCUMENT_NODE || id == WINDOW_TARGET {
                        JsValue::null()
                    } else {
                        attribute_handler(ctx, host, id, kind)
                    }
                });
            let Some(handler) = handler.as_callable() else { continue };
            match handler.call(&receiver, &[event.clone().into()], ctx) {
                Ok(value) if value.as_boolean() == Some(false)
                    && event.get(js_string!("cancelable"), ctx)?.to_boolean() =>
                {
                    if let Some(toggle) = event.downcast_ref::<ToggleEvent>() {
                        toggle.cancel();
                    } else {
                        event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                    }
                }
                Ok(_) => {}
                Err(error) => crate::report_error(host, ctx, &error),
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

/// Events with an `on…` handler property on elements, documents and windows.
pub(crate) const HANDLER_EVENTS: &[&str] = &[
    "abort",
    "animationcancel",
    "animationend",
    "animationiteration",
    "animationstart",
    "auxclick",
    "beforecopy",
    "beforecut",
    "beforeinput",
    "beforematch",
    "beforepaste",
    "beforetoggle",
    "blur",
    "cancel",
    "canplay",
    "canplaythrough",
    "change",
    "close",
    "contextlost",
    "contextmenu",
    "contextrestored",
    "copy",
    "cuechange",
    "cut",
    "dblclick",
    "drag",
    "dragend",
    "dragenter",
    "dragleave",
    "dragover",
    "dragstart",
    "drop",
    "durationchange",
    "emptied",
    "ended",
    "error",
    "focus",
    "focusin",
    "focusout",
    "gotpointercapture",
    "input",
    "invalid",
    "keydown",
    "keypress",
    "keyup",
    "load",
    "loadeddata",
    "loadedmetadata",
    "loadstart",
    "lostpointercapture",
    "mousedown",
    "mouseenter",
    "mouseleave",
    "mousemove",
    "mouseout",
    "mouseover",
    "mouseup",
    "paste",
    "pause",
    "play",
    "playing",
    "pointercancel",
    "pointerdown",
    "pointerenter",
    "pointerleave",
    "pointermove",
    "pointerout",
    "pointerover",
    "pointerup",
    "progress",
    "ratechange",
    "reset",
    "resize",
    "scroll",
    "scrollend",
    "securitypolicyviolation",
    "seeked",
    "seeking",
    "selectstart",
    "stalled",
    "submit",
    "suspend",
    "timeupdate",
    "toggle",
    "touchcancel",
    "touchend",
    "touchmove",
    "touchstart",
    "transitioncancel",
    "transitionend",
    "transitionrun",
    "transitionstart",
    "volumechange",
    "waiting",
    "wheel",
];

/// Compile an `on…="…"` content attribute.
pub(crate) fn attribute_handler(ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, kind: &str) -> JsValue {
    let code = {
        let doc = host.doc.borrow();
        doc.scripting_enabled
            .then(|| doc.get_attribute(node, &format!("on{kind}"))
                .filter(|code| doc.policy.inline("script-src-attr", code, None))
                .map(str::to_owned))
            .flatten()
    };
    let Some(code) = code else { return JsValue::null() };
    crate::bindings::in_document_realm(host, ctx, |ctx| {
        ctx.eval(Source::from_bytes(&format!("(function (event) {{\n{code}\n}})")))
    })
        .unwrap_or_else(|error| {
            host.push_console("error", format!("Uncaught {error}"));
            JsValue::null()
        })
}

/// Dispatch on an EventTarget with no DOM parent.
pub(crate) fn dispatch_at_target(
    ctx: &mut Context,
    target: &JsObject,
    event: &JsObject,
    mut invoke: impl FnMut(bool, &str, &mut Context) -> JsResult<()>,
) -> JsResult<bool> {
    if is_dispatching(ctx, event) {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError", "Event is already being dispatched", ctx,
        ));
    }
    let kind = event.get(js_string!("type"), ctx)?.to_string(ctx)?.to_std_string_escaped();
    if ctx.get_data::<ActiveEvents>().is_none() {
        ctx.insert_data(ActiveEvents::default());
    }
    let receiver: JsValue = target.clone().into();
    set_target(event, receiver.clone(), ctx)?;
    set_invocation(event, receiver.clone(), 2, ctx)?;
    active_events(ctx).0.borrow_mut().push(ActiveDispatch {
        event: event.clone(),
        path: vec![PathMember { receiver, in_shadow: false, closed_root: false, closed_slot: false }],
        current: 0,
        stop_immediately: false,
        passive: false,
    });
    let result = invoke(true, &kind, ctx).and_then(|()| {
        if !event.get(js_string!("cancelBubble"), ctx)?.to_boolean() {
            invoke(false, &kind, ctx)?;
        }
        Ok(())
    });
    active_events(ctx).0.borrow_mut().pop();
    set_invocation(event, JsValue::null(), 0, ctx)?;
    event.set(js_string!("cancelBubble"), false, true, ctx)?;
    result?;
    Ok(!event.get(js_string!("defaultPrevented"), ctx)?.to_boolean())
}

pub(crate) fn immediate_propagation_stopped(ctx: &Context) -> bool {
    active_events(ctx).0.borrow().last().is_some_and(|entry| entry.stop_immediately)
}

pub(crate) fn call_listener(
    listener: &JsValue,
    receiver: &JsValue,
    event: &JsObject,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let argument = event.clone().into();
    if let Some(callback) = listener.as_callable() {
        return callback.call(receiver, &[argument], ctx);
    }
    if let Some(object) = listener.as_object() {
        if let Some(callback) = object.get(js_string!("handleEvent"), ctx)?.as_callable() {
            return callback.call(listener, &[argument], ctx);
        }
    }
    Ok(JsValue::undefined())
}
