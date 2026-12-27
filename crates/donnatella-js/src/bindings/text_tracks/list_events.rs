//! TextTrackList event handlers and media-element tasks.

use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

use donnatella_dom::NodeId;

use crate::{DomHost, events};

use super::super::{
    Cap, EventPrototypes, event_options, initialize_event, listener_capture, listener_once,
};
use super::{
    Context, ElCap, Finalize, FunctionObjectBuilder, GcRefCell, JsData, JsNativeError, JsObject,
    JsResult2, JsValue, List, NativeFunction, Trace, accessor, add_method, element_track,
    install_event_constructor, js_string, list_target, media_list_for, track_object,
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
    list: JsObject,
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
        .get_data::<EventPrototypes>()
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
    ctx.insert_data(MediaTasks {
        track_event,
        queue: GcRefCell::default(),
    });

    add_method(prototype, "addEventListener", 2, add_listener, ctx)?;
    add_method(prototype, "removeEventListener", 2, remove_listener, ctx)?;
    add_method(prototype, "dispatchEvent", 1, dispatch_event, ctx)?;
    for (attribute, kind) in [
        ("onaddtrack", "addtrack"),
        ("onremovetrack", "removetrack"),
        ("onchange", "change"),
    ] {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let target = list_target(this, ctx)?;
            let data = target.downcast_ref::<List>().expect("list target");
            let (_, listeners) = event_target(&data)?;
            let entries = listeners.entries.borrow();
            Ok(entries
                .iter()
                .find(|entry| entry.handler && entry.kind == kind)
                .map_or_else(JsValue::null, |entry| entry.callback.clone()))
        });
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let target = list_target(this, ctx)?;
            let data = target.downcast_ref::<List>().expect("list target");
            let (_, listeners) = event_target(&data)?;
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
        .unwrap_or_else(|| tasks(ctx).track_event.clone());
    let event = JsObject::from_proto_and_data(prototype, TrackEvent { track });
    initialize_event(&event, ctx, &cap.host, &kind, flags, false)?;
    Ok(event.into())
}

fn event_target(data: &List) -> JsResult2<(ElCap, &Listeners)> {
    match data {
        List::Tracks {
            media, listeners, ..
        } => Ok((media.resolved(), listeners)),
        List::Cues { .. } => Err(JsNativeError::typ()
            .with_message("Expected a TextTrackList")
            .into()),
    }
}

fn add_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = list_target(this, ctx)?;
    let data = target.downcast_ref::<List>().expect("list target");
    let (_, listeners) = event_target(&data)?;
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
}

fn remove_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = list_target(this, ctx)?;
    let data = target.downcast_ref::<List>().expect("list target");
    let (_, listeners) = event_target(&data)?;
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
}

fn dispatch_event(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let list = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a TextTrackList"))?;
    let event = args
        .first()
        .and_then(JsValue::as_object)
        .ok_or_else(|| JsNativeError::typ().with_message("Expected an Event"))?;
    Ok(dispatch(&list, &event, ctx)?.into())
}

fn dispatch(list: &JsObject, event: &JsObject, ctx: &mut Context) -> JsResult2<bool> {
    let target = list_target(&list.clone().into(), ctx)?;
    let data = target.downcast_ref::<List>().expect("list target");
    let (media, listeners) = event_target(&data)?;
    let receiver = list.clone().into();
    events::dispatch_at_target(ctx, list, event, |capture, kind, ctx| {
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
                Err(error) => crate::report_error(&media.host, ctx, &error),
            }
        }
        Ok(())
    })
}

fn tasks(ctx: &Context) -> &MediaTasks {
    ctx.get_data::<MediaTasks>()
        .expect("text track list events installed")
}

pub(super) fn enqueue(list: JsObject, kind: &'static str, track: Option<JsObject>, ctx: &Context) {
    let mut queue = tasks(ctx).queue.borrow_mut();
    if kind != "change"
        || !queue
            .iter()
            .any(|task| task.kind == kind && task.list == list)
    {
        queue.push_back(Task { list, kind, track });
    }
}

pub(super) fn mode_changed(media: ElCap, ctx: &mut Context) -> JsResult2<()> {
    enqueue(media_list_for(media, ctx)?, "change", None, ctx);
    Ok(())
}

pub(crate) fn collect(
    host: &Rc<DomHost>,
    transfer: Option<(&Rc<DomHost>, &BTreeMap<NodeId, NodeId>)>,
    ctx: &mut Context,
) {
    if ctx.get_data::<MediaTasks>().is_none() {
        return;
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
            enqueue(list, kind, Some(track), ctx);
            Ok(())
        });
        if let Err(error) = result {
            crate::report_error(host, ctx, &error);
        }
    }
}

pub(crate) fn pending(ctx: &Context) -> bool {
    !tasks(ctx).queue.borrow().is_empty()
}

pub(crate) fn pump(ctx: &mut Context) -> JsResult2<usize> {
    let count = tasks(ctx).queue.borrow().len();
    for _ in 0..count {
        let task = tasks(ctx)
            .queue
            .borrow_mut()
            .pop_front()
            .expect("queued list event");
        let target = list_target(&task.list.clone().into(), ctx)?;
        let data = target.downcast_ref::<List>().expect("list target");
        let (media, _) = event_target(&data)?;
        drop(data);
        let event = if let Some(track) = &task.track {
            JsObject::from_proto_and_data(
                tasks(ctx).track_event.clone(),
                TrackEvent {
                    track: track.clone().into(),
                },
            )
        } else {
            let prototype = ctx
                .get_data::<EventPrototypes>()
                .expect("Event interface")
                .event
                .clone();
            JsObject::from_proto_and_data(prototype, boa_engine::builtins::object::OrdinaryObject)
        };
        initialize_event(
            &event,
            ctx,
            &media.host,
            task.kind,
            (false, false, false),
            true,
        )?;
        dispatch(&task.list, &event, ctx)?;
        ctx.run_jobs()?;
    }
    Ok(count)
}
