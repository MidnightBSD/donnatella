//! Script control of the embedding browser's native media player.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use boa_engine::builtins::promise::ResolvingFunctions;
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsNativeError, JsValue};
use donnatella_dom::NodeId;

use super::{element_cap, metadata::Interface, ElCap, JsResult2};
use crate::{events, DomHost, UiEvent};

#[derive(Clone, Copy, Debug)]
pub enum MediaCommand {
    Play { node: NodeId, id: u64 },
    Pause { node: NodeId },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaPosition {
    pub seconds: f64,
    pub duration: Option<f64>,
    pub playing: bool,
    pub ended: bool,
}

#[derive(Clone, Copy, Default)]
struct State {
    position: MediaPosition,
    desired_playing: Option<bool>,
    last_timeupdate: f64,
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
    states: RefCell<BTreeMap<NodeId, State>>,
    #[unsafe_ignore_trace]
    pub(crate) commands: RefCell<Vec<MediaCommand>>,
    plays: GcRefCell<BTreeMap<NodeId, PendingPlay>>,
}

impl MediaCommand {
    fn node(self) -> NodeId {
        match self {
            Self::Play { node, .. } | Self::Pause { node } => node,
        }
    }
}

impl Playback {
    fn queue(&self, command: MediaCommand) {
        let mut commands = self.commands.borrow_mut();
        commands.retain(|pending| pending.node() != command.node());
        commands.push(command);
    }
}

pub(super) fn install(ctx: &mut Context) -> JsResult2<()> {
    let prototype = Interface::Media
        .prototype(ctx)
        .expect("HTMLMediaElement prototype");
    super::text_tracks::add_method(&prototype, "play", 0, play, ctx)?;
    super::text_tracks::add_method(&prototype, "pause", 0, pause, ctx)?;
    for (name, getter) in [
        ("paused", NativeFunction::from_fn_ptr(paused)),
        ("currentTime", NativeFunction::from_fn_ptr(current_time)),
        ("duration", NativeFunction::from_fn_ptr(duration)),
        ("ended", NativeFunction::from_fn_ptr(ended)),
    ] {
        super::text_tracks::accessor(&prototype, name, getter, None, ctx)?;
    }
    for event in [
        "loadedmetadata",
        "durationchange",
        "play",
        "playing",
        "pause",
        "ended",
        "timeupdate",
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
    Ok(state(this, ctx)?.position.seconds.into())
}

fn duration(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(state(this, ctx)?
        .position
        .duration
        .unwrap_or(f64::NAN)
        .into())
}

fn ended(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(state(this, ctx)?.position.ended.into())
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
        playback
            .states
            .borrow_mut()
            .entry(cap.node)
            .or_default()
            .desired_playing = Some(true);
        cap.host.mark_dirty();
    }
    Ok(promise.into())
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
    let notifications = {
        let mut states = host.playback.states.borrow_mut();
        let state = states.entry(node).or_default();
        let before = state.position;
        let next = position.unwrap_or_default();
        state.position = next;
        if state.desired_playing == Some(next.playing) {
            state.desired_playing = None;
        }
        let mut notifications = Vec::new();
        if next.duration.is_some() && next.duration != before.duration {
            notifications.push("durationchange");
            if before.duration.is_none() {
                notifications.push("loadedmetadata");
            }
        }
        if next.playing && !before.playing {
            notifications.extend(["play", "playing"]);
        }
        if next.seconds != before.seconds
            && (!next.playing
                || next.seconds < state.last_timeupdate
                || next.seconds >= state.last_timeupdate + 0.25)
        {
            notifications.push("timeupdate");
            state.last_timeupdate = next.seconds;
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
                    playing: true,
                    ended: false,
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
                    playing: false,
                    ended: false,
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
