//! Deferred fetching and delivery of markup-backed text tracks.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use donnatella_dom::{Document, NodeId, TextTrackMode};
use donnatella_net::Client;
use donnatella_render::webvtt;

use crate::DomHost;
use crate::events::{self, EventDetail, UiEvent};

use super::{
    Cell, Context, Cue, ElCap, GcRefCell, Interface, JsObject, JsResult2, JsString, JsValue,
    NativeFunction, PropertyDescriptor, TextTrack, accessor, element_track, interfaces, js_string,
    receiver,
};

const NONE: u32 = 0;
const LOADING: u32 = 1;
const LOADED: u32 = 2;
const ERROR: u32 = 3;
const FETCH_LIMIT: usize = 4;
const POLL_DELAY: Duration = Duration::from_millis(10);

#[derive(Default)]
pub(crate) struct TrackLoads {
    loads: RefCell<BTreeMap<NodeId, Load>>,
    workers: Arc<AtomicUsize>,
}

#[derive(PartialEq, Eq)]
pub(in crate::bindings) enum Source {
    Resolved(webvtt::Source),
    Unavailable(Option<String>),
}

impl Source {
    fn new(doc: &Document, node: NodeId, opaque_origin: bool) -> Self {
        let attribute = doc.get_attribute(node, "src");
        match webvtt::resolve_source(doc, node, opaque_origin) {
            Some(url) => Self::Resolved(url),
            None => Self::Unavailable(attribute.map(str::to_owned)),
        }
    }
}

pub(in crate::bindings) fn attribute_source(cap: &ElCap, attribute: &str) -> Option<Source> {
    if !attribute.eq_ignore_ascii_case("src") {
        return None;
    }
    let doc = cap.host.doc.borrow();
    doc.is_html_element(cap.node, "track")
        .then(|| Source::new(&doc, cap.node, cap.host.opaque_origin.get()))
}

pub(in crate::bindings) fn source_changed(
    cap: &ElCap,
    previous: Option<Source>,
    ctx: &mut Context,
) -> JsResult2<()> {
    if let Some(previous) = previous {
        let current = Source::new(
            &cap.host.doc.borrow(),
            cap.node,
            cap.host.opaque_origin.get(),
        );
        if current != previous {
            cap.host.track_loads.loads.borrow_mut().remove(&cap.node);
            clear_cues(cap.clone(), ctx)?;
        }
    }
    Ok(())
}

struct Load {
    source: Source,
    phase: Phase,
}

type ParsedTrack = Option<Vec<webvtt::Cue>>;

enum Phase {
    Fetching(Receiver<ParsedTrack>),
    Ready(ParsedTrack),
    Finished(u32),
}

impl Phase {
    fn poll(&mut self) -> Option<ParsedTrack> {
        match self {
            Self::Fetching(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(None),
            },
            Self::Ready(result) => Some(result.take()),
            Self::Finished(_) => None,
        }
    }

    fn state(&self) -> u32 {
        match self {
            Self::Finished(state) => *state,
            _ => LOADING,
        }
    }
}

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    accessor(
        prototype,
        "readyState",
        NativeFunction::from_fn_ptr(ready_state),
        None,
        ctx,
    )?;
    let constructor = ctx
        .global_object()
        .get(js_string!("HTMLTrackElement"), ctx)?;
    let constructor = constructor
        .as_object()
        .expect("HTMLTrackElement constructor");
    for (name, value) in [
        ("NONE", NONE),
        ("LOADING", LOADING),
        ("LOADED", LOADED),
        ("ERROR", ERROR),
    ] {
        for object in [prototype, &constructor] {
            object.define_property_or_throw(
                js_string!(name),
                PropertyDescriptor::builder()
                    .value(value)
                    .enumerable(true)
                    .build(),
                ctx,
            )?;
        }
    }
    for (attribute, event) in [("onload", "load"), ("onerror", "error")] {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = receiver(this, Interface::Track, ctx)?;
            Ok(host.element_handler(node, event))
        });
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let (host, node) = receiver(this, Interface::Track, ctx)?;
            host.set_element_handler(
                node,
                event,
                args.first().cloned().unwrap_or_else(JsValue::null),
            );
            Ok(JsValue::undefined())
        });
        accessor(prototype, attribute, get, Some(set), ctx)?;
    }
    Ok(())
}

fn ready_state(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let (host, node) = receiver(this, Interface::Track, ctx)?;
    let source = Source::new(&host.doc.borrow(), node, host.opaque_origin.get());
    let loads = host.track_loads.loads.borrow();
    Ok(loads
        .get(&node)
        .filter(|load| load.source == source)
        .map_or(NONE, |load| load.phase.state())
        .into())
}

fn automatically_selected(doc: &Document, media: NodeId, node: NodeId) -> bool {
    doc.has_attribute(node, "default")
        && doc.text_track_mode(node) == TextTrackMode::Disabled
        && doc.showing_caption_track(media) == Some(node)
}

pub(crate) fn next_delay(host: &DomHost) -> Option<Duration> {
    let doc = host.doc.borrow();
    let loads = host.track_loads.loads.borrow();
    let mut delay = None;
    let at_capacity = host.track_loads.workers.load(Ordering::Relaxed) >= FETCH_LIMIT;
    for node in doc.text_track_elements() {
        let Some(media) = doc.text_track_parent(node) else {
            continue;
        };
        let load = loads.get(&node);
        match load {
            Some(load) if load.source == Source::new(&doc, node, host.opaque_origin.get()) => {
                match load.phase {
                    Phase::Ready(_) => return Some(Duration::ZERO),
                    Phase::Fetching(_) => delay = Some(POLL_DELAY),
                    Phase::Finished(_) => {}
                }
            }
            _ if doc.text_track_mode(node) != TextTrackMode::Disabled
                || automatically_selected(&doc, media, node) =>
            {
                if !at_capacity {
                    return Some(Duration::ZERO);
                }
                delay = Some(POLL_DELAY);
            }
            Some(_) => return Some(Duration::ZERO),
            None => {}
        }
    }
    delay
}

pub(crate) fn pump(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<usize> {
    host.track_loads
        .loads
        .borrow_mut()
        .retain(|&node, _| host.doc.borrow().is_live_node(node));
    let nodes: Vec<_> = host.doc.borrow().text_track_elements().collect();
    let mut tasks = 0;
    for node in nodes {
        let (source, enabled, automatic, media) = {
            let doc = host.doc.borrow();
            let Some(media) = doc.text_track_parent(node) else {
                continue;
            };
            (
                Source::new(&doc, node, host.opaque_origin.get()),
                doc.text_track_mode(node) != TextTrackMode::Disabled,
                automatically_selected(&doc, media, node),
                media,
            )
        };
        if automatic {
            host.doc
                .borrow_mut()
                .set_text_track_mode(node, TextTrackMode::Showing);
            super::list_events::mode_changed(ElCap::new(host.clone(), media), ctx)?;
            host.mark_dirty();
        }
        let mut loads = host.track_loads.loads.borrow_mut();
        if let Some(load) = loads.get_mut(&node).filter(|load| load.source == source) {
            if let Some(result) = load.phase.poll() {
                let event = if result.is_some() { "load" } else { "error" };
                load.phase = Phase::Finished(if result.is_some() { LOADED } else { ERROR });
                drop(loads);
                if let Some(cues) = result {
                    append_file_cues(ElCap::new(host.clone(), node), cues, ctx)?;
                }
                events::dispatch(
                    ctx,
                    host,
                    node,
                    UiEvent {
                        kind: event,
                        bubbles: false,
                        cancelable: false,
                    },
                    EventDetail::None,
                )?;
                ctx.run_jobs()?;
                tasks += 1;
            }
        } else {
            let stale = loads.remove(&node).is_some();
            let phase = if enabled || automatic {
                start_fetch(host, &source)
            } else {
                None
            };
            if let Some(phase) = phase {
                loads.insert(node, Load { source, phase });
                tasks += 1;
            }
            drop(loads);
            if stale {
                clear_cues(ElCap::new(host.clone(), node), ctx)?;
            }
        }
    }
    Ok(tasks)
}

fn start_fetch(host: &DomHost, source: &Source) -> Option<Phase> {
    let Source::Resolved(source) = source else {
        return Some(Phase::Ready(None));
    };
    if source.url.scheme() == "data" {
        return Some(Phase::Ready(webvtt::fetch(source, Client::default())));
    }
    let workers = Arc::clone(&host.track_loads.workers);
    if workers.load(Ordering::Relaxed) >= FETCH_LIMIT {
        return None;
    }
    let source = source.clone();
    let client = Client {
        cookies: host.store.clone(),
        ..Client::default()
    };
    let (send, receive) = mpsc::channel();
    workers.fetch_add(1, Ordering::Relaxed);
    let worker_count = Arc::clone(&workers);
    match std::thread::Builder::new()
        .name("webvtt-track".into())
        .spawn(move || {
            let result = webvtt::fetch(&source, client);
            let _ = send.send(result);
            worker_count.fetch_sub(1, Ordering::Relaxed);
        }) {
        Ok(_) => Some(Phase::Fetching(receive)),
        Err(_) => {
            workers.fetch_sub(1, Ordering::Relaxed);
            Some(Phase::Ready(None))
        }
    }
}

fn clear_cues(cap: ElCap, ctx: &mut Context) -> JsResult2<()> {
    let track = element_track(cap, ctx)?;
    let data = track.downcast_ref::<TextTrack>().expect("markup track");
    for object in data.cues.borrow_mut().drain(..) {
        let cue = object.downcast_ref::<Cue>().expect("track cue");
        *cue.owner.borrow_mut() = None;
    }
    Ok(())
}

fn append_file_cues(cap: ElCap, parsed: Vec<webvtt::Cue>, ctx: &mut Context) -> JsResult2<()> {
    let track = element_track(cap, ctx)?;
    let data = track.downcast_ref::<TextTrack>().expect("markup track");
    let prototype = interfaces(ctx).cue.clone();
    let mut regions = BTreeMap::new();
    data.cues.borrow_mut().extend(parsed.into_iter().map(|cue| {
        JsObject::from_proto_and_data(
            prototype.clone(),
            Cue {
                start: Cell::new(cue.start as f64 / 1000.0),
                end: Cell::new(cue.end as f64 / 1000.0),
                text: GcRefCell::new(JsString::from(cue.text.as_str())),
                id: GcRefCell::new(JsString::from(cue.id.as_str())),
                pause_on_exit: Cell::new(false),
                settings: RefCell::new(cue.settings),
                region: GcRefCell::new(cue.region.as_ref().map(|region| {
                    regions.entry(Arc::as_ptr(region))
                        .or_insert_with(|| super::cue_settings::parsed_region(region, ctx)).clone()
                })),
                owner: GcRefCell::new(Some(track.clone())),
            },
        )
    }));
    Ok(())
}
