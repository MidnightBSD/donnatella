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
use donnatella_net::{Client, RequestCancellation};
use donnatella_render::webvtt;

use crate::DomHost;
use crate::events::{self, EventDetail, UiEvent};

use super::{
    Cell, Context, Cue, ElCap, GcRefCell, Interface, JsObject, JsResult2, JsString, JsValue,
    NativeFunction, PropertyDescriptor, TextTrack, accessor, cue_prototype, element_track, js_string,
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

#[derive(Clone, PartialEq, Eq)]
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
            let enabled =
                cap.host.doc.borrow().text_track_mode(cap.node) != TextTrackMode::Disabled;
            let mut loads = cap.host.track_loads.loads.borrow_mut();
            if let Some(load) = loads.get_mut(&cap.node) {
                load.cue_source = Some(current.clone());
                match load.phase {
                    Phase::Finished(_) => {
                        loads.remove(&cap.node);
                    }
                    Phase::Fetching(_) | Phase::Ready(_) if enabled && load.source != current => {
                        load.phase = Phase::Aborting;
                    }
                    _ => {}
                }
            }
            drop(loads);
            clear_cues(cap.clone(), ctx)?;
        }
    }
    Ok(())
}

struct Load {
    source: Source,
    // The source currently represented by the cue list, while an older
    // request may still be delivering its terminal event.
    cue_source: Option<Source>,
    phase: Phase,
}

impl Load {
    fn source_differs(&self, current: Option<&Source>) -> bool {
        current
            .or(self.cue_source.as_ref())
            .is_some_and(|source| source != &self.source)
    }
}

type ParsedTrack = Option<webvtt::ParsedTrack>;

struct Fetch {
    receiver: Receiver<ParsedTrack>,
    cancellation: RequestCancellation,
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

enum Phase {
    Fetching(Fetch),
    Ready(ParsedTrack),
    Aborting,
    Finished(u32),
}

impl Phase {
    fn poll(&mut self) -> Option<ParsedTrack> {
        match self {
            Self::Fetching(fetch) => match fetch.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(None),
            },
            Self::Ready(result) => Some(result.take()),
            Self::Aborting => Some(None),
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
    for (attribute, event) in [("onload", "load"), ("onerror", "error"), ("oncuechange", "cuechange")] {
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
    let state = host
        .track_loads
        .loads
        .borrow()
        .get(&node)
        .map_or(NONE, |load| load.phase.state());
    Ok(state.into())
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
        let enabled = doc.text_track_mode(node) != TextTrackMode::Disabled;
        let media = doc.text_track_parent(node);
        let load = loads.get(&node);
        if let Some(load) = load {
            match load.phase {
                Phase::Ready(_) | Phase::Aborting => return Some(Duration::ZERO),
                Phase::Fetching(_) => {
                    if enabled {
                        let source =
                            media.map(|_| Source::new(&doc, node, host.opaque_origin.get()));
                        if load.source_differs(source.as_ref()) {
                            return Some(Duration::ZERO);
                        }
                    }
                    delay = Some(POLL_DELAY);
                    continue;
                }
                Phase::Finished(_) => {}
            }
        }
        if media.is_some_and(|media| enabled || automatically_selected(&doc, media, node))
            && load
                .is_none_or(|load| load.source != Source::new(&doc, node, host.opaque_origin.get()))
        {
            if !at_capacity {
                return Some(Duration::ZERO);
            }
            delay = Some(POLL_DELAY);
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
        let (source, mut enabled, media, automatic) = {
            let doc = host.doc.borrow();
            let media = doc.text_track_parent(node);
            (
                Source::new(&doc, node, host.opaque_origin.get()),
                doc.text_track_mode(node) != TextTrackMode::Disabled,
                media,
                media.filter(|&media| automatically_selected(&doc, media, node)),
            )
        };
        if let Some(media) = automatic {
            host.doc
                .borrow_mut()
                .set_text_track_mode(node, TextTrackMode::Showing);
            super::list_events::mode_changed(ElCap::new(host.clone(), media), ctx)?;
            host.mark_dirty();
            enabled = true;
        }

        let clear = media.is_some()
            && host
                .track_loads
                .loads
                .borrow_mut()
                .get_mut(&node)
                .is_some_and(|load| {
                    if load.cue_source.as_ref().unwrap_or(&load.source) == &source {
                        return false;
                    }
                    load.cue_source = Some(source.clone());
                    true
                });
        if clear {
            clear_cues(ElCap::new(host.clone(), node), ctx)?;
        }

        let mut loads = host.track_loads.loads.borrow_mut();
        if let Some(load) = loads.get_mut(&node) {
            let stale = load.source_differs(media.map(|_| &source));
            if !matches!(load.phase, Phase::Finished(_)) {
                if enabled && stale {
                    load.phase = Phase::Aborting;
                }
                let Some(result) = load.phase.poll() else {
                    continue;
                };
                let success = result.is_some();
                load.phase = Phase::Finished(if success { LOADED } else { ERROR });
                drop(loads);
                if !stale {
                    if let Some(cues) = result {
                        append_file_cues(ElCap::new(host.clone(), node), cues, ctx)?;
                    }
                }
                let kind = if success { "load" } else { "error" };
                events::dispatch(
                    ctx,
                    host,
                    node,
                    UiEvent {
                        kind,
                        bubbles: false,
                        cancelable: false,
                    },
                    EventDetail::None,
                )?;
                ctx.run_jobs()?;
                tasks += 1;
                continue;
            }
            if !stale || !enabled || media.is_none() {
                continue;
            }
        }
        if enabled && media.is_some() {
            if let Some(phase) = start_fetch(host, &source) {
                loads.insert(
                    node,
                    Load {
                        source,
                        cue_source: None,
                        phase,
                    },
                );
                tasks += 1;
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
    let cancellation = RequestCancellation::default();
    let client = Client {
        policy: host.script_cors_client.borrow().as_ref()
            .map(|client| client.policy.clone()).unwrap_or_default().destination("media-src"),
        cookies: host.store.clone(),
        cancellation: Some(cancellation.clone()),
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
        Ok(_) => Some(Phase::Fetching(Fetch {
            receiver: receive,
            cancellation,
        })),
        Err(_) => {
            workers.fetch_sub(1, Ordering::Relaxed);
            Some(Phase::Ready(None))
        }
    }
}

fn clear_cues(cap: ElCap, ctx: &mut Context) -> JsResult2<()> {
    let track = element_track(cap, ctx)?;
    let data = track.downcast_ref::<TextTrack>().expect("markup track");
    *data.styles.borrow_mut() = Arc::default();
    for object in data.cues.borrow_mut().drain(..) {
        let cue = object.downcast_ref::<Cue>().expect("track cue");
        *cue.owner.borrow_mut() = None;
    }
    Ok(())
}

fn append_file_cues(cap: ElCap, parsed: webvtt::ParsedTrack, ctx: &mut Context) -> JsResult2<()> {
    let track = element_track(cap, ctx)?;
    let data = track.downcast_ref::<TextTrack>().expect("markup track");
    let prototype = cue_prototype(ctx);
    let mut regions = BTreeMap::new();
    let styles = Arc::new(parsed.styles);
    *data.styles.borrow_mut() = styles.clone();
    data.cues.borrow_mut().extend(parsed.cues.into_iter().map(|cue| {
        JsObject::from_proto_and_data(
            prototype.clone(),
            Cue {
                display_key: super::display_key(ctx),
                start: Cell::new(cue.start as f64 / 1000.0),
                end: Cell::new(cue.end as f64 / 1000.0),
                text: GcRefCell::new(JsString::from(cue.text.as_str())),
                id: GcRefCell::new(JsString::from(cue.id.as_str())),
                pause_on_exit: Cell::new(false),
                listeners: Default::default(),
                settings: RefCell::new(cue.settings),
                region: GcRefCell::new(cue.region.as_ref().map(|region| {
                    regions
                        .entry(Arc::as_ptr(region))
                        .or_insert_with(|| super::cue_settings::parsed_region(region, styles.clone(), ctx))
                        .clone()
                })),
                owner: GcRefCell::new(Some(track.clone())),
            },
        )
    }));
    Ok(())
}
