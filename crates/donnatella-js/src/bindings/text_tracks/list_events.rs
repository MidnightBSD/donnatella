//! TextTrackList event handlers and media-element tasks.

use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

use donnatella_dom::NodeId;

use crate::{DomHost, events};

use super::super::{
    Cap, EventPrototypes, event_options, in_document_realm, initialize_event, listener_capture, listener_once,
};
use super::{
    Context, Cue, ElCap, ElementCapture, Finalize, FunctionObjectBuilder, GcRefCell, JsData,
    JsNativeError, JsObject, JsResult2, JsValue, List, NativeFunction, TextTrack, Trace, accessor,
    add_method, element_track, install_event_constructor, js_string, list_target, media_list_for,
    track_object,
};

#[derive(Trace, Finalize, JsData)]
struct TrackEvent {
    track: JsValue,
}

#[derive(Default, Trace, Finalize)]
pub(super) struct Listeners {
    next_id: Cell<u64>,
    entries: GcRefCell<Vec<Listener>>,
}

#[derive(Trace, Finalize)]
struct Listener {
    id: u64,
    kind: String,
    callback: JsValue,
    capture: bool,
    once: bool,
    handler: bool,
}

impl Listeners {
    fn push(&self, kind: String, callback: JsValue, capture: bool, once: bool, handler: bool) {
        let id = self.next_id.replace(self.next_id.get() + 1);
        self.entries.borrow_mut().push(Listener {
            id,
            kind,
            callback,
            capture,
            once,
            handler,
        });
    }
}

#[derive(Trace, Finalize)]
struct Task {
    media: ElementCapture,
    target: JsObject,
    element: Option<ElementCapture>,
    #[unsafe_ignore_trace]
    kind: &'static str,
    track: Option<JsObject>,
}

#[derive(Trace, Finalize, JsData)]
struct MediaTasks {
    track_event: JsObject,
    queue: GcRefCell<VecDeque<Task>>,
}

pub(super) fn install(prototype: &JsObject, cap: &Cap, ctx: &mut Context) -> JsResult2<()> {
    let event_proto = ctx
        .realm().host_defined().get::<EventPrototypes>()
        .expect("Event interface")
        .event
        .clone();
    let track_event =
        JsObject::from_proto_and_data(event_proto, boa_engine::builtins::object::OrdinaryObject);
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(construct_track_event, cap.clone()),
    )
    .name(js_string!("TrackEvent"))
    .length(1)
    .constructor(true)
    .build();
    install_event_constructor("TrackEvent", &track_event, &constructor, ctx)?;
    accessor(
        &track_event,
        "track",
        NativeFunction::from_fn_ptr(|this, _, _| {
            let object = this.as_object().ok_or_else(event_receiver)?;
            let data = object
                .downcast_ref::<TrackEvent>()
                .ok_or_else(event_receiver)?;
            Ok(data.track.clone())
        }),
        None,
        ctx,
    )?;
    ctx.realm().host_defined_mut().insert(MediaTasks {
        track_event,
        queue: GcRefCell::default(),
    });

    install_target(
        prototype,
        cap,
        &[
            ("onaddtrack", "addtrack"),
            ("onremovetrack", "removetrack"),
            ("onchange", "change"),
        ],
        ctx,
    )
}

pub(super) fn install_target(
    prototype: &JsObject,
    cap: &Cap,
    handlers: &[(&str, &'static str)],
    ctx: &mut Context,
) -> JsResult2<()> {
    add_method(prototype, "addEventListener", 2, add_listener, ctx)?;
    add_method(prototype, "removeEventListener", 2, remove_listener, ctx)?;
    let native = NativeFunction::from_copy_closure_with_captures(dispatch_event, cap.clone());
    let dispatcher = FunctionObjectBuilder::new(ctx.realm(), native)
        .name(js_string!("dispatchEvent"))
        .length(1)
        .build();
    prototype.define_property_or_throw(
        js_string!("dispatchEvent"),
        super::PropertyDescriptor::builder()
            .value(dispatcher)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    for &(attribute, kind) in handlers {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            with_listeners(this, ctx, |listeners, _| {
                let entries = listeners.entries.borrow();
                Ok(entries
                    .iter()
                    .find(|entry| entry.handler && entry.kind == kind)
                    .map_or_else(JsValue::null, |entry| entry.callback.clone()))
            })
        });
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            with_listeners(this, ctx, |listeners, _| {
                let callback = args.first().filter(|value| value.as_callable().is_some());
                let mut entries = listeners.entries.borrow_mut();
                let prior = entries
                    .iter()
                    .position(|entry| entry.handler && entry.kind == kind);
                match (prior, callback) {
                    (Some(index), Some(callback)) => entries[index].callback = callback.clone(),
                    (Some(index), None) => {
                        entries.remove(index);
                    }
                    (None, Some(callback)) => {
                        drop(entries);
                        listeners.push(kind.into(), callback.clone(), false, false, true);
                    }
                    (None, None) => {}
                }
                Ok(JsValue::undefined())
            })
        });
        accessor(prototype, attribute, get, Some(set), ctx)?;
    }
    Ok(())
}

fn event_receiver() -> JsNativeError {
    JsNativeError::typ().with_message("Expected a TrackEvent")
}

fn construct_track_event(
    new_target: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let target = new_target
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("TrackEvent requires new"))?;
    let kind = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("TrackEvent requires a type"))?
        .to_string(ctx)?
        .to_std_string_escaped();
    let options = args.get(1);
    let flags = event_options(options, ctx)?;
    let track = match options.and_then(JsValue::as_object) {
        Some(options) => options.get(js_string!("track"), ctx)?,
        None => JsValue::null(),
    };
    let track = if track.is_null_or_undefined() {
        JsValue::null()
    } else {
        track_object(&track)?.into()
    };
    let prototype = target
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .unwrap_or_else(|| with_tasks(ctx, |tasks| tasks.track_event.clone()));
    let event = JsObject::from_proto_and_data(prototype, TrackEvent { track });
    initialize_event(&event, ctx, &cap.host, &kind, flags, false)?;
    Ok(event.into())
}

fn list_listeners(data: &List) -> JsResult2<&Listeners> {
    match data {
        List::Tracks { listeners, .. } => Ok(listeners),
        List::Cues { .. } => Err(JsNativeError::typ()
            .with_message("Expected a TextTrackList")
            .into()),
    }
}

fn with_listeners<T>(
    this: &JsValue,
    ctx: &mut Context,
    run: impl FnOnce(&Listeners, &mut Context) -> JsResult2<T>,
) -> JsResult2<T> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a text track event target"))?;
    if let Some(cue) = object.downcast_ref::<Cue>() {
        return run(&cue.listeners, ctx);
    }
    if let Some(track) = object.downcast_ref::<TextTrack>() {
        return run(&track.listeners, ctx);
    }
    let target = list_target(this, ctx)?;
    let data = target.downcast_ref::<List>().expect("list target");
    let listeners = list_listeners(&data)?;
    run(listeners, ctx)
}

fn add_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    with_listeners(this, ctx, |listeners, ctx| {
        let kind = super::super::arg_string(args, 0, ctx)?;
        let Some(callback) = args.get(1).filter(|value| value.is_object()) else {
            return Ok(JsValue::undefined());
        };
        let capture = listener_capture(args.get(2), ctx)?;
        let once = listener_once(args.get(2), ctx)?;
        if !listeners.entries.borrow().iter().any(|entry| {
            !entry.handler
                && entry.kind == kind
                && entry.capture == capture
                && &entry.callback == callback
        }) {
            listeners.push(kind, callback.clone(), capture, once, false);
        }
        Ok(JsValue::undefined())
    })
}

fn remove_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    with_listeners(this, ctx, |listeners, ctx| {
        let kind = super::super::arg_string(args, 0, ctx)?;
        if let Some(callback) = args.get(1) {
            let capture = listener_capture(args.get(2), ctx)?;
            listeners.entries.borrow_mut().retain(|entry| {
                entry.handler
                    || entry.kind != kind
                    || entry.capture != capture
                    || &entry.callback != callback
            });
        }
        Ok(JsValue::undefined())
    })
}

fn dispatch_event(
    this: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let target = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a text track event target"))?;
    let event = args
        .first()
        .and_then(JsValue::as_object)
        .ok_or_else(|| JsNativeError::typ().with_message("Expected an Event"))?;
    Ok(dispatch(&cap.host, &target, &event, ctx)?.into())
}

fn dispatch(
    host: &Rc<DomHost>,
    target: &JsObject,
    event: &JsObject,
    ctx: &mut Context,
) -> JsResult2<bool> {
    let receiver: JsValue = target.clone().into();
    with_listeners(&receiver, ctx, |listeners, ctx| {
        events::dispatch_at_target(ctx, target, event, |capture, kind, ctx| {
            let ids: Vec<_> = listeners
                .entries
                .borrow()
                .iter()
                .filter(|entry| entry.kind == kind && entry.capture == capture)
                .map(|entry| entry.id)
                .collect();
            for id in ids {
                if events::immediate_propagation_stopped(ctx) {
                    break;
                }
                let (callback, handler) = {
                    let mut entries = listeners.entries.borrow_mut();
                    let Some(index) = entries.iter().position(|entry| entry.id == id) else {
                        continue;
                    };
                    let entry = &entries[index];
                    let result = (entry.callback.clone(), entry.handler);
                    if entry.once {
                        entries.remove(index);
                    }
                    result
                };
                match events::call_listener(&callback, &receiver, event, ctx) {
                    Ok(value)
                        if handler
                            && value.as_boolean() == Some(false)
                            && event.get(js_string!("cancelable"), ctx)?.to_boolean() =>
                    {
                        event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                    }
                    Ok(_) => {}
                    Err(error) => crate::report_error(host, ctx, &error),
                }
            }
            Ok(())
        })
    })
}

fn with_tasks<T>(ctx: &Context, action: impl FnOnce(&MediaTasks) -> T) -> T {
    let data = ctx.realm().host_defined();
    action(data.get::<MediaTasks>().expect("text track list events installed"))
}

fn enqueue_task(task: Task, ctx: &mut Context) {
    let media = task.media.resolved();
    in_document_realm(&media.host, ctx, |ctx| {
        with_tasks(ctx, |tasks| {
            let mut queue = tasks.queue.borrow_mut();
            if task.kind != "change" || !queue.iter().any(|queued| {
                queued.kind == "change" && queued.target == task.target
            }) {
                queue.push_back(task);
            }
        });
    });
}

pub(super) fn enqueue(
    list: JsObject, kind: &'static str, track: Option<JsObject>, ctx: &mut Context,
) -> JsResult2<()> {
    let target = list_target(&list.clone().into(), ctx)?;
    let media = {
        let data = target.downcast_ref::<List>().expect("text track list");
        let List::Tracks { media, .. } = &*data else { unreachable!("media track list") };
        media.clone()
    };
    enqueue_task(Task { media, target: list, element: None, kind, track }, ctx);
    Ok(())
}

pub(super) fn enqueue_cue_event(
    media: &ElCap,
    target: JsObject,
    element: Option<ElementCapture>,
    kind: &'static str,
    ctx: &mut Context,
) {
    enqueue_task(Task { media: media.capture(), target, element, kind, track: None }, ctx);
}

pub(super) fn mode_changed(media: ElCap, ctx: &mut Context) -> JsResult2<()> {
    enqueue(media_list_for(media, ctx)?, "change", None, ctx)
}

fn transfer_tasks(source: &Rc<DomHost>, destination: &Rc<DomHost>, ctx: &mut Context) {
    let realm = in_document_realm(destination, ctx, |ctx| ctx.realm().clone());
    let moved = in_document_realm(source, ctx, |ctx| {
        if ctx.realm() == &realm {
            return VecDeque::new();
        }
        with_tasks(ctx, |tasks| {
            let mut queue = tasks.queue.borrow_mut();
            let (moved, remaining) = std::mem::take(&mut *queue).into_iter().partition(|task| {
                Rc::ptr_eq(&task.media.resolved().host, destination)
            });
            *queue = remaining;
            moved
        })
    });
    if !moved.is_empty() {
        in_document_realm(destination, ctx, |ctx| {
            with_tasks(ctx, |tasks| tasks.queue.borrow_mut().extend(moved));
        });
    }
}

pub(crate) fn collect(
    host: &Rc<DomHost>,
    transfer: Option<(&Rc<DomHost>, &BTreeMap<NodeId, NodeId>)>,
    ctx: &mut Context,
) {
    if !ctx.realm().host_defined().has::<MediaTasks>() {
        return;
    }
    if let Some((destination, _)) = transfer {
        transfer_tasks(host, destination, ctx);
    }
    let Ok(mut doc) = host.doc.try_borrow_mut() else {
        return;
    };
    let changes = doc.take_text_track_changes();
    drop(doc);
    let cap = |node| {
        let (host, node) = transfer
            .and_then(|(destination, map)| map.get(&node).map(|&id| (destination, id)))
            .unwrap_or((host, node));
        ElCap::new(host.clone(), node)
    };
    for (media, track, added) in changes {
        let kind = if added { "addtrack" } else { "removetrack" };
        let result = media_list_for(cap(media), ctx).and_then(|list| {
            let track = element_track(cap(track), ctx)?;
            enqueue(list, kind, Some(track), ctx)
        });
        if let Err(error) = result {
            crate::report_error(host, ctx, &error);
        }
    }
}

pub(crate) fn pending(ctx: &Context) -> bool {
    with_tasks(ctx, |tasks| !tasks.queue.borrow().is_empty())
}

pub(crate) fn pump(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<usize> {
    in_document_realm(host, ctx, |ctx| {
        let count = with_tasks(ctx, |tasks| tasks.queue.borrow().len());
        for _ in 0..count {
            let task = with_tasks(ctx, |tasks| tasks.queue.borrow_mut().pop_front());
            let Some(task) = task else { break };
            let media = task.media.resolved();
            if media.host.doc.borrow().is_live_node(media.node) {
                in_document_realm(&media.host, ctx, |ctx| fire_task(&task, &media.host, ctx))?;
            }
            ctx.run_jobs()?;
        }
        Ok(count)
    })
}

fn fire_task(task: &Task, host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<()> {
    let event = if let Some(track) = &task.track {
        let prototype = with_tasks(ctx, |tasks| tasks.track_event.clone());
        JsObject::from_proto_and_data(prototype, TrackEvent { track: track.clone().into() })
    } else {
        let prototype = ctx.realm().host_defined().get::<EventPrototypes>()
            .expect("Event interface").event.clone();
        JsObject::from_proto_and_data(prototype, boa_engine::builtins::object::OrdinaryObject)
    };
    initialize_event(&event, ctx, host, task.kind, (false, false, false), true)?;
    dispatch(host, &task.target, &event, ctx)?;
    if let Some(element) = &task.element {
        let cap = element.resolved();
        let event = events::UiEvent { kind: task.kind, bubbles: false, cancelable: false };
        in_document_realm(&cap.host, ctx, |ctx| {
            events::dispatch(ctx, &cap.host, cap.node, event, events::EventDetail::None)
        })?;
    }
    Ok(())
}
