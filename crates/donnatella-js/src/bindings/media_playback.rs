//! Script control of the embedding browser's native media player.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use boa_engine::builtins::promise::ResolvingFunctions;
use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsPromise;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{js_string, Context, JsData, JsNativeError, JsValue};
use donnatella_dom::NodeId;

use super::{element_cap, metadata::Interface, ElCap, JsResult2};
use crate::{events, DomHost, UiEvent};

#[derive(Clone, Copy, Debug)]
pub enum MediaCommand {
    Play { node: NodeId, id: u64 },
    Pause { node: NodeId },
    Seek { node: NodeId, seek: MediaSeek },
}

#[derive(Clone, Copy, Debug)]
pub struct MediaSeek {
    pub id: u64,
    pub seconds: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaPosition {
    pub seconds: f64,
    pub duration: Option<f64>,
    pub ready_state: u16,
    pub seekable: Option<(f64, f64)>,
    pub playing: bool,
    pub ended: bool,
    pub completed_seek: Option<u64>,
}

#[derive(Clone, Copy, Default)]
struct State {
    position: MediaPosition,
    desired_playing: Option<bool>,
    last_timeupdate: f64,
    seek: Option<MediaSeek>,
    announced_seek: bool,
}

#[derive(Trace, Finalize)]
struct PendingPlay {
    id: u64,
    resolvers: Vec<ResolvingFunctions>,
}

#[derive(Default, Trace, Finalize)]
pub(crate) struct Playback {
    #[unsafe_ignore_trace]
    pub(crate) enabled: Cell<bool>,
    #[unsafe_ignore_trace]
    next_play: Cell<u64>,
    #[unsafe_ignore_trace]
    next_seek: Cell<u64>,
    #[unsafe_ignore_trace]
    states: RefCell<BTreeMap<NodeId, State>>,
    #[unsafe_ignore_trace]
    pub(crate) commands: RefCell<Vec<MediaCommand>>,
    plays: GcRefCell<BTreeMap<NodeId, PendingPlay>>,
}

impl MediaCommand {
    fn node(self) -> NodeId {
        match self {
            Self::Play { node, .. } | Self::Pause { node } | Self::Seek { node, .. } => node,
        }
    }
}

impl Playback {
    fn queue(&self, command: MediaCommand) {
        let mut commands = self.commands.borrow_mut();
        let seeking = matches!(command, MediaCommand::Seek { .. });
        commands.retain(|pending| {
            pending.node() != command.node()
                || matches!(pending, MediaCommand::Seek { .. }) != seeking
        });
        commands.push(command);
    }
}

#[derive(Trace, Finalize, JsData)]
struct TimeRanges(Option<(f64, f64)>);

impl Class for TimeRanges {
    const NAME: &'static str = "TimeRanges";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult2<()> {
        let length = FunctionObjectBuilder::new(
            class.context().realm(),
            NativeFunction::from_fn_ptr(range_length),
        )
        .name(js_string!("get length"))
        .build();
        class
            .accessor(
                js_string!("length"),
                Some(length),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            )
            .method(
                js_string!("start"),
                1,
                NativeFunction::from_fn_ptr(range_start),
            )
            .method(js_string!("end"), 1, NativeFunction::from_fn_ptr(range_end));
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<Self> {
        Err(JsNativeError::typ()
            .with_message("Illegal constructor")
            .into())
    }
}

fn ranges(this: &JsValue) -> JsResult2<Option<(f64, f64)>> {
    this.as_object()
        .and_then(|object| object.downcast::<TimeRanges>().ok())
        .map(|object| object.borrow().data().0)
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected TimeRanges receiver")
                .into()
        })
}

fn range_length(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    Ok(u32::from(ranges(this)?.is_some()).into())
}

fn range(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<(f64, f64)> {
    let range = ranges(this)?;
    let index = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a time range index"))?;
    if index.to_u32(ctx)? == 0 {
        if let Some(range) = range {
            return Ok(range);
        }
    }
    Err(crate::dom_exception::new_error(
        "IndexSizeError",
        "Time range index is out of bounds",
        ctx,
    ))
}

fn range_start(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(range(this, args, ctx)?.0.into())
}

fn range_end(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(range(this, args, ctx)?.1.into())
}

fn seekable(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(TimeRanges::from_data(TimeRanges(state(this, ctx)?.position.seekable), ctx)?.into())
}

pub(super) fn install(ctx: &mut Context) -> JsResult2<()> {
    ctx.register_global_class::<TimeRanges>()?;
    let prototype = Interface::Media
        .prototype(ctx)
        .expect("HTMLMediaElement prototype");
    let constructor = ctx
        .global_object()
        .get(js_string!("HTMLMediaElement"), ctx)?
        .as_object()
        .expect("HTMLMediaElement constructor");
    for (value, name) in [
        "HAVE_NOTHING",
        "HAVE_METADATA",
        "HAVE_CURRENT_DATA",
        "HAVE_FUTURE_DATA",
        "HAVE_ENOUGH_DATA",
    ]
    .into_iter()
    .enumerate()
    {
        let descriptor = PropertyDescriptor::builder()
            .value(value as u16)
            .enumerable(true)
            .build();
        prototype.define_property_or_throw(js_string!(name), descriptor.clone(), ctx)?;
        constructor.define_property_or_throw(js_string!(name), descriptor, ctx)?;
    }
    super::text_tracks::add_method(&prototype, "play", 0, play, ctx)?;
    super::text_tracks::add_method(&prototype, "pause", 0, pause, ctx)?;
    // The front end picks up a changed source by itself; `load` only has to
    // stop what is playing.
    super::text_tracks::add_method(&prototype, "load", 0, pause, ctx)?;
    super::text_tracks::add_method(&prototype, "canPlayType", 1, can_play_type, ctx)?;
    for (name, getter) in [
        ("paused", NativeFunction::from_fn_ptr(paused)),
        ("readyState", NativeFunction::from_fn_ptr(ready_state)),
        ("seeking", NativeFunction::from_fn_ptr(seeking)),
        ("seekable", NativeFunction::from_fn_ptr(seekable)),
        ("duration", NativeFunction::from_fn_ptr(duration)),
        ("ended", NativeFunction::from_fn_ptr(ended)),
    ] {
        super::text_tracks::accessor(&prototype, name, getter, None, ctx)?;
    }
    super::text_tracks::accessor(
        &prototype,
        "currentTime",
        NativeFunction::from_fn_ptr(current_time),
        Some(NativeFunction::from_fn_ptr(set_current_time)),
        ctx,
    )?;
    for event in [
        "loadedmetadata",
        "loadeddata",
        "canplay",
        "canplaythrough",
        "error",
        "durationchange",
        "play",
        "playing",
        "pause",
        "ended",
        "timeupdate",
        "seeking",
        "seeked",
    ] {
        let get = NativeFunction::from_copy_closure_with_captures(
            |this, _, event: &String, ctx| {
                let cap = receiver(this, ctx)?;
                Ok(cap
                    .host
                    .element_handler_override(cap.node, event)
                    .unwrap_or_else(|| events::attribute_handler(ctx, &cap.host, cap.node, event)))
            },
            event.to_owned(),
        );
        let set = NativeFunction::from_copy_closure_with_captures(
            |this, args, event: &String, ctx| {
                let cap = receiver(this, ctx)?;
                let value = args.first().cloned().unwrap_or_else(JsValue::null);
                cap.host.set_element_handler(cap.node, event, value);
                Ok(JsValue::undefined())
            },
            event.to_owned(),
        );
        super::text_tracks::accessor(&prototype, &format!("on{event}"), get, Some(set), ctx)?;
    }
    Ok(())
}

fn receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<ElCap> {
    element_cap(this, ctx)
        .filter(|cap| {
            let doc = cap.host.doc.borrow();
            doc.is_html_element(cap.node, "video") || doc.is_html_element(cap.node, "audio")
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected HTMLMediaElement receiver")
                .into()
        })
}

fn state(this: &JsValue, ctx: &mut Context) -> JsResult2<State> {
    let cap = receiver(this, ctx)?;
    let state = cap
        .host
        .playback
        .states
        .borrow()
        .get(&cap.node)
        .copied()
        .unwrap_or_default();
    Ok(state)
}

fn paused(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let state = state(this, ctx)?;
    Ok((!state.desired_playing.unwrap_or(state.position.playing)).into())
}

fn current_time(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let state = state(this, ctx)?;
    Ok(state
        .seek
        .map_or(state.position.seconds, |seek| {
            state
                .position
                .seekable
                .or_else(|| state.position.duration.map(|duration| (0.0, duration)))
                .map_or(seek.seconds, |(start, end)| seek.seconds.clamp(start, end))
        })
        .into())
}

fn seeking(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let state = state(this, ctx)?;
    Ok((state.seek.is_some() && state.position.duration.is_some()).into())
}

fn set_current_time(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = receiver(this, ctx)?;
    let seconds = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_number(ctx)?;
    if !seconds.is_finite() {
        return Err(JsNativeError::typ()
            .with_message("currentTime requires a finite number")
            .into());
    }
    let playback = &cap.host.playback;
    let seek = begin_seek(&cap.host, cap.node, seconds);
    if playback.enabled.get() {
        playback.queue(MediaCommand::Seek {
            node: cap.node,
            seek,
        });
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn ready_state(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(state(this, ctx)?.position.ready_state.into())
}

pub(crate) fn begin_seek(host: &DomHost, node: NodeId, seconds: f64) -> MediaSeek {
    let playback = &host.playback;
    let id = playback.next_seek.get();
    playback.next_seek.set(id + 1);
    let seek = MediaSeek { id, seconds };
    playback.states.borrow_mut().entry(node).or_default().seek = Some(seek);
    seek
}

fn duration(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(state(this, ctx)?
        .position
        .duration
        .unwrap_or(f64::NAN)
        .into())
}

fn ended(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let state = state(this, ctx)?;
    Ok((state.position.ended && state.seek.is_none()).into())
}

fn play(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = receiver(this, ctx)?;
    let playback = &cap.host.playback;
    if !playback.enabled.get() {
        let error = crate::dom_exception::new_error(
            "NotSupportedError",
            "Native playback is unavailable",
            ctx,
        );
        return Ok(JsPromise::reject(error, ctx)?.into());
    }
    let (promise, resolver) = JsPromise::new_pending(ctx);
    let mut plays = playback.plays.borrow_mut();
    if let Some(pending) = plays.get_mut(&cap.node) {
        pending.resolvers.push(resolver);
    } else {
        let id = playback.next_play.get();
        playback.next_play.set(id + 1);
        plays.insert(
            cap.node,
            PendingPlay {
                id,
                resolvers: vec![resolver],
            },
        );
        playback.queue(MediaCommand::Play { node: cap.node, id });
        let mut states = playback.states.borrow_mut();
        let state = states.entry(cap.node).or_default();
        state.desired_playing = Some(true);
        if let Some(seek) = state.seek.filter(|_| state.position.duration.is_none()) {
            // A start position may have been set while the element had no source.
            playback.queue(MediaCommand::Seek {
                node: cap.node,
                seek,
            });
        }
        cap.host.mark_dirty();
    }
    Ok(promise.into())
}

fn can_play_type(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = receiver(this, ctx)?;
    let mime = args.first().cloned().unwrap_or_default().to_string(ctx)?.to_std_string_lossy();
    let mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let playable = cap.host.playback.enabled.get()
        && matches!(mime.as_str(), "video/mp4" | "video/webm" | "video/ogg" | "audio/mpeg" | "audio/mp4" | "audio/ogg" | "audio/wav");
    Ok(boa_engine::js_string!(if playable { "maybe" } else { "" }).into())
}
fn pause(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = receiver(this, ctx)?;
    let playback = &cap.host.playback;
    if playback.enabled.get() {
        let pending = playback.plays.borrow_mut().remove(&cap.node);
        if let Some(pending) = pending {
            settle(
                pending,
                Err(("AbortError", "Playback was interrupted by pause()")),
                ctx,
            )?;
        }
        playback
            .states
            .borrow_mut()
            .entry(cap.node)
            .or_default()
            .desired_playing = Some(false);
        playback.queue(MediaCommand::Pause { node: cap.node });
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn settle(
    mut play: PendingPlay,
    result: Result<(), (&str, &str)>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let rejection = match result {
        Ok(()) => None,
        Err((name, message)) => {
            Some(crate::dom_exception::new_error(name, message, ctx).into_opaque(ctx)?)
        }
    };
    for resolver in play.resolvers.drain(..) {
        if let Some(error) = &rejection {
            resolver
                .reject
                .call(&JsValue::undefined(), std::slice::from_ref(error), ctx)?;
        } else {
            resolver.resolve.call(&JsValue::undefined(), &[], ctx)?;
        }
    }
    Ok(())
}

pub(crate) fn finish(
    host: &DomHost,
    node: NodeId,
    id: u64,
    result: Result<(), (&str, &str)>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let pending = {
        let mut plays = host.playback.plays.borrow_mut();
        if plays.get(&node).is_none_or(|pending| pending.id != id) {
            return Ok(());
        }
        plays.remove(&node).expect("pending play")
    };
    if let Some(state) = host.playback.states.borrow_mut().get_mut(&node) {
        state.desired_playing = None;
    }
    settle(pending, result, ctx)
}

fn notify(
    host: &Rc<DomHost>,
    node: NodeId,
    event: &'static str,
    ctx: &mut Context,
) -> JsResult2<()> {
    events::dispatch(
        ctx,
        host,
        node,
        UiEvent {
            kind: event,
            bubbles: false,
            cancelable: false,
        },
        events::EventDetail::None,
    )?;
    Ok(())
}

pub(crate) fn announce_seeks(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<()> {
    let pending: Vec<_> = host
        .playback
        .states
        .borrow()
        .iter()
        .filter(|(_, state)| {
            state.seek.is_some() && state.position.duration.is_some() && !state.announced_seek
        })
        .map(|(&node, _)| node)
        .collect();
    for node in pending {
        host.playback
            .states
            .borrow_mut()
            .get_mut(&node)
            .expect("seeking media")
            .announced_seek = true;
        notify(host, node, "seeking", ctx)?;
    }
    Ok(())
}

pub(crate) fn fail_seek(host: &DomHost, node: NodeId, id: u64) {
    if let Some(state) = host.playback.states.borrow_mut().get_mut(&node) {
        if state.seek.is_some_and(|seek| seek.id == id) && state.position.duration.is_some() {
            state.seek = None;
            state.announced_seek = false;
        }
    }
}

pub(crate) fn update(
    host: &Rc<DomHost>,
    node: NodeId,
    position: Option<MediaPosition>,
    ctx: &mut Context,
) -> JsResult2<()> {
    {
        let doc = host.doc.borrow();
        if !doc.is_html_element(node, "video") && !doc.is_html_element(node, "audio") {
            return Ok(());
        }
    }
    let next = position.unwrap_or_default();
    let before = {
        let mut states = host.playback.states.borrow_mut();
        let state = states.entry(node).or_default();
        let before = state.position;
        state.position = next;
        if state.desired_playing == Some(next.playing) {
            state.desired_playing = None;
        }
        if position.is_none() {
            state.announced_seek = false;
        }
        before
    };
    announce_seeks(host, ctx)?;
    let notifications = {
        let mut states = host.playback.states.borrow_mut();
        let state = states.entry(node).or_default();
        let seeked = state
            .seek
            .is_some_and(|seek| next.completed_seek == Some(seek.id));
        if seeked {
            state.seek = None;
            state.announced_seek = false;
        }
        let mut notifications = Vec::new();
        if next.duration.is_some() && next.duration != before.duration {
            notifications.push("durationchange");
        }
        for (threshold, event) in [
            (1, "loadedmetadata"),
            (2, "loadeddata"),
            (3, "canplay"),
            (4, "canplaythrough"),
        ] {
            if before.ready_state < threshold && next.ready_state >= threshold {
                notifications.push(event);
            }
        }
        if next.playing && !before.playing {
            notifications.extend(["play", "playing"]);
        }
        if seeked
            || (state.seek.is_none()
                && next.seconds != before.seconds
                && (!next.playing
                    || next.seconds < state.last_timeupdate
                    || next.seconds >= state.last_timeupdate + 0.25))
        {
            notifications.push("timeupdate");
            state.last_timeupdate = next.seconds;
        }
        if seeked {
            notifications.push("seeked");
        }
        if !next.playing && before.playing {
            notifications.push("pause");
        }
        if next.ended && !before.ended {
            notifications.push("ended");
        }
        notifications
    };
    for event in notifications {
        notify(host, node, event, ctx)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, MediaCommand, MediaPosition};

    #[test]
    fn play_promises_follow_the_active_request_and_pause_cancels_startup() {
        let mut engine = JsEngine::new(donnatella_html::parse("<video id=video></video>")).unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("video").unwrap();
        engine.enable_native_media();
        engine.eval(r#"
            var video = document.getElementById("video");
            var results = [], events = [];
            if (!video.paused || video.currentTime !== 0 || !isNaN(video.duration)) throw "initial state";
            video.onplaying = () => { events.push("playing"); video.pause(); };
            video.addEventListener("pause", () => events.push("pause"));
            video.play().catch(error => results.push(error.name));
        "#).unwrap();
        let [MediaCommand::Play { id: old, .. }] = engine.take_media_commands()[..] else {
            panic!("expected a play command");
        };
        engine
            .eval(
                r#"
            video.pause();
            video.play().then(() => results.push("first"));
            video.play().then(() => results.push("second"));
        "#,
            )
            .unwrap();
        let [MediaCommand::Play { id, .. }] = engine.take_media_commands()[..] else {
            panic!("expected only a replacement play command");
        };
        assert_ne!(old, id);
        engine
            .finish_media_play(node, old, Err(("NotSupportedError", "stale")))
            .unwrap();
        engine.finish_media_play(node, id, Ok(())).unwrap();
        engine
            .update_media_position(
                node,
                Some(MediaPosition {
                    seconds: 0.5,
                    duration: Some(8.0),
                    ready_state: 4,
                    seekable: Some((0.0, 8.0)),
                    playing: true,
                    ended: false,
                    completed_seek: None,
                }),
            )
            .unwrap();
        assert!(matches!(
            engine.take_media_commands()[..],
            [MediaCommand::Pause { .. }]
        ));
        engine
            .update_media_position(
                node,
                Some(MediaPosition {
                    seconds: 0.5,
                    duration: Some(8.0),
                    ready_state: 4,
                    seekable: Some((0.0, 8.0)),
                    playing: false,
                    ended: false,
                    completed_seek: None,
                }),
            )
            .unwrap();
        engine.pump_timers().unwrap();
        let passes = engine
            .eval(
                r#"
            results.join() === "AbortError,first,second" && events.join() === "playing,pause" &&
            video.paused && video.currentTime === 0.5 && video.duration === 8
        "#,
            )
            .unwrap();
        assert_eq!(passes.as_boolean(), Some(true));
    }
}
