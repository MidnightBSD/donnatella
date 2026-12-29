//! Paint native progress pulses in the presented scene without running layout.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use donnatella_layout::{BoxNode, BoxTree, Visibility};
use donnatella_render::PangoMetrics;

use crate::embedded::EmbeddedDocument;
use crate::frames::{FrameContent, FrameState};
use crate::{InboxMsg, PageCmd, PageState, inbox, packed_pixels};

pub(crate) const INTERVAL: Duration = Duration::from_millis(100);
const CYCLE: Duration = Duration::from_millis(1600);

pub(crate) struct Animation {
    due: Instant,
    pending: bool,
    blink: bool,
}

pub(crate) fn has_pulse(node: &BoxNode) -> bool {
    !node.table_cell_fully_collapsed
        && (node.gauge.is_some_and(|gauge| gauge.fraction.is_none())
            && node.props.visibility == Visibility::Visible
            && node.width > 0.0 && node.height > 0.0
            || node.children.iter().any(has_pulse))
}

fn embedded_has_pulse(doc: &EmbeddedDocument) -> bool {
    has_pulse(&doc.tree.root) || doc.nested.values().any(embedded_has_pulse)
}

impl Animation {
    pub(crate) fn for_scene(tree: Option<&BoxTree>, children: &[FrameContent], blink: bool) -> Option<Self> {
        let animates = tree.is_some_and(|tree| has_pulse(&tree.root))
            || children.iter().any(|child| {
                has_pulse(&child.tree.root) || child.nested.values().any(embedded_has_pulse)
            });
        animates.then(|| Self { due: Instant::now(), pending: false, blink })
    }
}

pub(crate) fn request(page: &PageState, start: Instant, now: Instant) {
    let Some(live) = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq) else {
        return;
    };
    let seq = page.render_seq.get();
    for state in [&page.frames, &page.iframe_frames] {
        let Ok(mut state) = state.try_lock() else { continue };
        if state.generation != seq || state.presented != seq {
            continue;
        }
        let Some(animation) = state.progress_animation.as_mut() else { continue };
        if animation.pending || now < animation.due {
            continue;
        }
        let phase = (now.duration_since(start).as_secs_f64() / CYCLE.as_secs_f64()).fract();
        let position = 1.0 - (2.0 * phase - 1.0).abs();
        animation.pending = live.sender.send(PageCmd::ProgressFrame { seq, position }).is_ok();
        break;
    }
}

pub(crate) fn paint(tab: usize, seq: u64, state: &Mutex<FrameState>, position: f64, metrics: &PangoMetrics) {
    let start = Instant::now();
    let mut state = state.lock().unwrap();
    if state.generation != seq || state.presented != seq {
        return;
    }
    let Some(animation) = state.progress_animation.as_mut() else { return };
    animation.pending = false;
    let blink = animation.blink;
    let Some(scene) = &state.scene else { return };
    let Ok((surface, blink)) = scene.render_progress_frame(&state.content, metrics, position, blink) else { return };
    let tree = scene.page.as_ref().map(crate::frame_scroll::PagePaint::visual_tree);
    let size = [surface.width(), surface.height()];
    let pixels = packed_pixels(surface);
    let blink_pixels = blink.map(packed_pixels);
    // Give scripts and input time between pulses even on expensive pages.
    let painted = Instant::now();
    if let Some(animation) = state.progress_animation.as_mut() {
        animation.due = start + INTERVAL.max(4 * painted.duration_since(start));
    }
    drop(state);

    let mut messages = inbox().lock().unwrap();
    messages.retain(|message| !matches!(message, InboxMsg::AnimationPaint { tab_id, .. } if *tab_id == tab));
    messages.push(InboxMsg::AnimationPaint { tab_id: tab, seq, tree, pixels, blink_pixels, size });
}
