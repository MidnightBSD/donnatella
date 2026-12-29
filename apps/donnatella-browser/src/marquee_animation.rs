use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use donnatella_dom::{Document, MarqueeDirection, NodeId};
use donnatella_layout::{
    BoxTree,
    marquee::{self, Motion, Playback},
};

struct Track {
    motion: Motion,
    axis: usize,
    content_start: f64,
    playback: Playback,
    running: bool,
}

/// Tracks are kept across page repaints, and this instance belongs to one
/// page worker. A replacement document gets a new clock.
#[derive(Default)]
pub(crate) struct Animations {
    tracks: HashMap<NodeId, Track>,
    offsets: HashMap<NodeId, [f64; 2]>,
    next_frame: Option<Instant>,
}

impl Animations {
    pub(crate) fn prepare(&mut self, doc: &Document, tree: &BoxTree, now: Instant) {
        if doc.get_elements_by_tag_name("marquee").is_empty() {
            *self = Self::default();
            return;
        }

        let previous = std::mem::take(&mut self.tracks);
        self.tracks = marquee::geometries(doc, tree).into_iter().filter_map(|(node, geometry)| {
            let settings = doc.marquee(node)?;
            let axis = usize::from(settings.direction.is_vertical());
            let motion = Motion {
                behavior: settings.behavior, viewport: geometry.viewport[axis], content: geometry.content[axis],
                toward_start: matches!(settings.direction, MarqueeDirection::Left | MarqueeDirection::Up),
                distance_px: settings.distance_px, interval: Duration::from_millis(settings.delay_ms.into()),
                loops: u32::try_from(settings.loop_count).ok().and_then(NonZeroU32::new),
            };
            let playback = previous.get(&node).map_or_else(Playback::default, |track| track.playback);
            Some((node, Track { motion, axis, content_start: geometry.content_start[axis], playback, running: false }))
        }).collect();
        self.sample(doc, now);
    }

    pub(crate) fn sample(&mut self, doc: &Document, now: Instant) -> bool {
        self.sample_tracks(now, |node| doc.is_connected(node).then(|| doc.marquee_is_running(node)))
    }

    pub(crate) fn sample_preview(&mut self, now: Instant) -> bool {
        self.sample_tracks(now, |_| Some(true))
    }

    /// A stopped track has no timer. Re-arm it when script changes its state.
    pub(crate) fn wake_for_control_changes(&mut self, doc: &Document, now: Instant) {
        if self.tracks.iter().any(|(&node, track)| {
            (doc.is_connected(node) && doc.marquee_is_running(node)) != track.running
        }) {
            self.next_frame = Some(now);
        }
    }

    fn sample_tracks(&mut self, now: Instant, running: impl Fn(NodeId) -> Option<bool>) -> bool {
        let mut animate = false;
        let mut offsets = HashMap::new();
        for (&node, track) in &mut self.tracks {
            let state = running(node);
            track.running = state.unwrap_or(false);
            track.playback.set_running(now, track.running);
            let Some(running) = state else { continue };
            let elapsed = track.playback.elapsed(now);
            let sample = track.motion.sample(elapsed);
            if running && sample.moving {
                animate = true;
            }
            // An initially stopped marquee has not begun moving its content.
            if (!sample.moving && !sample.finished) || (!running && elapsed.is_zero()) {
                continue;
            }
            let mut offset = [0.0; 2];
            offset[track.axis] = sample.offset - track.content_start;
            offsets.insert(node, offset);
        }
        self.next_frame = animate.then(|| now + Duration::from_millis(16));
        if offsets == self.offsets {
            return false;
        }
        self.offsets = offsets;
        true
    }

    pub(crate) fn next_frame(&self) -> Option<Instant> {
        self.next_frame
    }

    pub(crate) fn delay_next_frame(&mut self, next: Instant) {
        self.next_frame = self.next_frame.map(|previous| previous.max(next));
    }

    pub(crate) fn offsets(&self) -> &HashMap<NodeId, [f64; 2]> {
        &self.offsets
    }
}
