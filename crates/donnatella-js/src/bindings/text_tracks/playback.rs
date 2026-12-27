//! The text-track part of the media element's time-marches-on steps.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use donnatella_dom::{NodeId, TextTrackMode};
use donnatella_render::webvtt::{Caption, CaptionFrame, CueTimestampPhase};

use crate::{DomHost, bindings::in_document_realm};

use super::{
    list_events, list_members, list_target, media_list_for, sort_cues, track_mode, Context, Cue,
    ElCap, Finalize, GcRefCell, JsData, JsObject, JsResult2, TextTrack, Trace,
};

#[derive(Trace, Finalize)]
struct TrackSnapshot {
    object: JsObject,
    cues: Vec<JsObject>,
}

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub node: NodeId,
    pub seconds: f64,
    pub playing: bool,
    pub ended: bool,
    pub discontinuity: bool,
}

#[derive(Trace, Finalize)]
struct Playback {
    #[unsafe_ignore_trace]
    sample: Sample,
    tracks: Vec<TrackSnapshot>,
    #[unsafe_ignore_trace]
    lease: Rc<()>,
}

#[derive(Default, Trace, Finalize, JsData)]
struct Clock(GcRefCell<BTreeMap<NodeId, Playback>>);

pub(super) fn install(ctx: &mut Context) {
    ctx.realm().host_defined_mut().insert(Clock::default());
}

fn with_clock<T>(ctx: &Context, action: impl FnOnce(&GcRefCell<BTreeMap<NodeId, Playback>>) -> T) -> T {
    let data = ctx.realm().host_defined();
    action(&data.get::<Clock>().expect("playback state").0)
}

pub(crate) fn refresh(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<()> {
    in_document_realm(host, ctx, |ctx| {
        let samples: Vec<_> = with_clock(ctx, |clock| {
            clock.borrow().values().map(|playback| playback.sample).collect()
        });
        for sample in samples {
            update_in_realm(host, Some(sample), ctx)?;
        }
        Ok(())
    })
}

fn clear_tracks(playback: Playback) {
    for track in &playback.tracks {
        clear_active(&track.object, &playback.lease);
    }
}

pub(crate) fn clear(ctx: &Context, node: NodeId) {
    if let Some(playback) = with_clock(ctx, |clock| clock.borrow_mut().remove(&node)) {
        clear_tracks(playback);
    }
}

struct CueEvent {
    target: JsObject,
    time: f64,
    track_order: usize,
    cue_order: usize,
    enter: bool,
}

pub(crate) fn update(
    host: &Rc<DomHost>,
    sample: Option<Sample>,
    ctx: &mut Context,
) -> JsResult2<bool> {
    in_document_realm(host, ctx, |ctx| update_in_realm(host, sample, ctx))
}

fn update_in_realm(host: &Rc<DomHost>, sample: Option<Sample>, ctx: &mut Context) -> JsResult2<bool> {
    let Some(sample) = sample else {
        let previous = with_clock(ctx, |clock| std::mem::take(&mut *clock.borrow_mut()));
        for playback in previous.into_values() {
            clear_tracks(playback);
        }
        return Ok(false);
    };
    let valid = sample.seconds.is_finite() && sample.seconds >= 0.0 && {
        let doc = host.doc.borrow();
        doc.is_live_node(sample.node)
            && (doc.is_html_element(sample.node, "video") || doc.is_html_element(sample.node, "audio"))
    };
    if !valid {
        clear(ctx, sample.node);
        return Ok(false);
    }
    let previous = with_clock(ctx, |clock| clock.borrow_mut().remove(&sample.node));
    let lease = previous.as_ref().map_or_else(|| Rc::new(()), |playback| playback.lease.clone());
    let last_time = previous.as_ref().and_then(|previous| {
        (!sample.discontinuity
            && previous.sample.playing
            && (sample.playing || sample.ended)
            && sample.seconds > previous.sample.seconds)
            .then_some(previous.sample.seconds)
    });
    let media = ElCap::new(host.clone(), sample.node);
    let list = media_list_for(media.clone(), ctx)?;
    let target = list_target(&list.into(), ctx)?;
    let members = list_members(&target, ctx)?;
    if let Some(previous) = &previous {
        for track in &previous.tracks {
            if !members.contains(&track.object) {
                clear_active(&track.object, &previous.lease);
            }
        }
    }

    let mut snapshots = Vec::new();
    let mut affected = Vec::new();
    let mut events = Vec::new();
    let mut should_pause = false;
    for (track_order, object) in members.into_iter().enumerate() {
        let track = object.downcast_ref::<TextTrack>().expect("text track");
        if track_mode(&track) == TextTrackMode::Disabled {
            clear_active(&object, &lease);
            continue;
        }
        // A preserved track can move to another media element or realm. Its
        // new clock owns the active cues even if the prior clock ticks later.
        let current = Rc::downgrade(&lease);
        let mut owner = track.active_clock.borrow_mut();
        if !owner.ptr_eq(&current) {
            track.active_cues.borrow_mut().clear();
            *owner = current;
        }
        drop(owner);

        let known: HashSet<_> = previous
            .as_ref()
            .and_then(|previous| previous.tracks.iter().find(|prior| prior.object == object))
            .into_iter()
            .flat_map(|prior| &prior.cues)
            .collect();
        let cues = track.cues.borrow().clone();
        // Playback samples can be frequent. Cue membership uses identity, and
        // cue order is only needed when events share a timestamp.
        let old_active = track.active_cues.borrow();
        let old_set: HashSet<_> = old_active.iter().collect();
        let mut active = Vec::new();
        let prior_event_count = events.len();
        let mut order = None;
        for cue_object in &cues {
            let cue = cue_object.downcast_ref::<Cue>().expect("track cue");
            let start = cue.start.get();
            let end = cue.end.get();
            let was_active = old_set.contains(cue_object);
            let is_active = !sample.ended && start <= sample.seconds && sample.seconds < end;
            let missed = !is_active
                && !was_active
                && known.contains(cue_object)
                && last_time.is_some_and(|last| start >= last && end.max(start) <= sample.seconds);
            if is_active {
                active.push(cue_object.clone());
            }
            if was_active == is_active && !missed {
                continue;
            }
            let sorted = order.get_or_insert_with(|| {
                let mut sorted = cues.clone();
                sort_cues(&mut sorted);
                sorted
                    .into_iter()
                    .enumerate()
                    .map(|(index, cue)| (cue, index))
                    .collect::<std::collections::HashMap<_, _>>()
            });
            let cue_order = sorted[cue_object];
            if is_active || missed {
                events.push(CueEvent {
                    target: cue_object.clone(),
                    time: start,
                    track_order,
                    cue_order,
                    enter: true,
                });
            }
            if was_active || missed {
                events.push(CueEvent {
                    target: cue_object.clone(),
                    time: end.max(start),
                    track_order,
                    cue_order,
                    enter: false,
                });
                should_pause |= last_time.is_some() && !sample.ended && cue.pause_on_exit.get();
            }
        }
        let removed_active = old_active.iter().any(|cue| !cues.contains(cue));
        drop(old_active);
        *track.active_cues.borrow_mut() = active;
        if removed_active || events.len() != prior_event_count {
            affected.push((object.clone(), track.element.clone()));
        }
        snapshots.push(TrackSnapshot {
            object: object.clone(),
            cues,
        });
    }

    events.sort_by(|first, second| {
        first
            .time
            .partial_cmp(&second.time)
            .expect("cue event times cannot be NaN")
            .then(first.track_order.cmp(&second.track_order))
            .then(first.cue_order.cmp(&second.cue_order))
            .then(second.enter.cmp(&first.enter))
    });
    for event in events {
        list_events::enqueue_cue_event(
            &media,
            event.target,
            None,
            if event.enter { "enter" } else { "exit" },
            ctx,
        );
    }
    for (track, element) in affected {
        list_events::enqueue_cue_event(&media, track, element, "cuechange", ctx);
    }
    with_clock(ctx, |clock| {
        clock.borrow_mut().insert(sample.node, Playback { sample, tracks: snapshots, lease });
    });
    Ok(should_pause)
}

/// Publish active captions in track and cue order, using the same live objects
/// as TextTrack.activeCues. The front end never holds JS objects.
pub(crate) fn caption_frame(
    host: &Rc<DomHost>,
    media: NodeId,
    ctx: &mut Context,
) -> JsResult2<CaptionFrame> {
    in_document_realm(host, ctx, |ctx| caption_frame_in_realm(host, media, ctx))
}

fn caption_frame_in_realm(
    host: &Rc<DomHost>, media: NodeId, ctx: &mut Context,
) -> JsResult2<CaptionFrame> {
    let mut frame = CaptionFrame::default();
    if !host.doc.borrow().is_html_element(media, "video") {
        return Ok(frame);
    }
    let Some((seconds, lease)) = with_clock(ctx, |clock| {
        clock.borrow().get(&media).map(|playback| (playback.sample.seconds, Rc::downgrade(&playback.lease)))
    }) else {
        return Ok(frame);
    };
    let list = media_list_for(ElCap::new(host.clone(), media), ctx)?;
    let target = list_target(&list.into(), ctx)?;
    let mut regions = HashMap::new();
    for object in list_members(&target, ctx)? {
        let track = object.downcast_ref::<TextTrack>().expect("text track");
        let kind = track.element.as_ref().map_or(track.kind, |element| {
            let cap = element.resolved();
            let kind = cap.host.doc.borrow().text_track_kind(cap.node);
            kind
        });
        if !kind.is_caption() || track_mode(&track) != TextTrackMode::Showing
            || !track.active_clock.borrow().ptr_eq(&lease)
        {
            continue;
        }
        let known: HashSet<_> = track.active_cues.borrow().iter().cloned().collect();
        if known.is_empty() {
            continue;
        }
        let mut active: Vec<_> = track
            .cues
            .borrow()
            .iter()
            .filter(|cue| known.contains(*cue))
            .cloned()
            .collect();
        sort_cues(&mut active);
        for object in active {
            let cue = object.downcast_ref::<Cue>().expect("track cue");
            let region = cue.region.borrow().as_ref().map(|region| {
                *regions.entry(region.clone()).or_insert_with(|| {
                    let index = frame.regions.len();
                    frame
                        .regions
                        .push(super::cue_settings::region_snapshot(region, &track.styles.borrow()));
                    index
                })
            });
            let text = cue.text.borrow().to_std_string_lossy();
            let phase = CueTimestampPhase::at(&text, seconds);
            frame.cues.push(Caption {
                display_key: cue.display_key,
                id: cue.id.borrow().to_std_string_lossy(),
                styles: track.styles.borrow().clone(),
                text,
                phase,
                settings: *cue.settings.borrow(),
                region,
            });
        }
    }
    Ok(frame)
}

fn clear_active(object: &JsObject, lease: &Rc<()>) {
    let track = object.downcast_ref::<TextTrack>().expect("text track");
    if track.active_clock.borrow().ptr_eq(&Rc::downgrade(lease)) {
        track.active_cues.borrow_mut().clear();
    }
}
