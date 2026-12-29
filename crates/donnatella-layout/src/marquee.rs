//! Geometry and playback timing for the legacy HTML marquee element.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use donnatella_dom::{Document, NodeId};
pub use donnatella_dom::MarqueeBehavior as Behavior;

use crate::{BoxKind, BoxNode, BoxTree, Visibility, layout::translate};

/// Sizes and offsets use CSS pixels on the physical movement axis.
#[derive(Clone, Copy, Debug)]
pub struct Motion {
    pub behavior: Behavior,
    pub viewport: f64,
    pub content: f64,
    pub toward_start: bool,
    pub distance_px: u32,
    pub interval: Duration,
    pub loops: Option<NonZeroU32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub offset: f64,
    pub moving: bool,
    pub finished: bool,
}

impl Motion {
    pub fn sample(self, elapsed: Duration) -> Sample {
        if self.distance_px == 0 || !self.viewport.is_finite() || !self.content.is_finite()
            || self.viewport <= 0.0 || self.content <= 0.0
        {
            return Sample { offset: 0.0, moving: false, finished: false };
        }

        let gap = self.viewport - self.content;
        let (from, to) = match (self.behavior, self.toward_start) {
            // Match the historic behavior of scrolling fully off the far
            // edge. A slide instead stops flush against the destination.
            (Behavior::Scroll, true) => (self.viewport, -self.content),
            (Behavior::Scroll, false) => (-self.content, self.viewport),
            (Behavior::Slide, true) => (self.viewport, 0.0),
            (Behavior::Slide, false) => (-self.content, gap),
            (Behavior::Alternate, true) => (gap.max(0.0), gap.min(0.0)),
            (Behavior::Alternate, false) => (gap.min(0.0), gap.max(0.0)),
        };
        let travel = (to - from).abs();
        if travel == 0.0 || !travel.is_finite() {
            return Sample { offset: 0.0, moving: false, finished: false };
        }

        // The interval describes the time to move by one scroll distance.
        // Use a positive interval even for a zero truespeed delay, so the
        // caller can sample a finite trajectory at its paint cadence.
        let interval = self.interval.max(Duration::from_millis(1)).as_secs_f64();
        let run_time = (travel / f64::from(self.distance_px) * interval).max(1e-9);
        let phase = elapsed.as_secs_f64() / run_time;
        // Legacy browsers run a slide once when it has no explicit loop limit.
        let loops = self.loops.map(NonZeroU32::get)
            .or_else(|| (self.behavior == Behavior::Slide).then_some(1));
        if let Some(loops) = loops.filter(|loops| phase >= f64::from(*loops)) {
            let offset = if self.behavior == Behavior::Alternate && loops % 2 == 0 { from } else { to };
            return Sample { offset, moving: false, finished: true };
        }
        let reversed = self.behavior == Behavior::Alternate && phase.floor() % 2.0 == 1.0;
        let progress = if reversed { 1.0 - phase.fract() } else { phase.fract() };
        Sample { offset: from + (to - from) * progress, moving: true, finished: false }
    }
}

/// Stores playing time across pauses without counting time spent stopped.
#[derive(Clone, Copy, Debug, Default)]
pub struct Playback {
    played: Duration,
    since: Option<Instant>,
}

impl Playback {
    pub fn set_running(&mut self, now: Instant, running: bool) {
        if running {
            self.since.get_or_insert(now);
        } else if let Some(since) = self.since.take() {
            self.played = self.played.saturating_add(now.saturating_duration_since(since));
        }
    }

    pub fn elapsed(self, now: Instant) -> Duration {
        self.played.saturating_add(
            self.since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since)),
        )
    }
}

/// The two physical extents are measured in the ordinary, unshifted layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarqueeGeometry {
    pub viewport: [f64; 2],
    pub content: [f64; 2],
    pub content_start: [f64; 2],
}

/// Find visible marquee boxes and the bounds that their content occupies.
pub fn geometries(doc: &Document, tree: &BoxTree) -> Vec<(NodeId, MarqueeGeometry)> {
    fn visit(
        doc: &Document, node: &BoxNode, containing_width: f64, root_font: f64,
        out: &mut Vec<(NodeId, MarqueeGeometry)>,
    ) {
        let props = &node.props;
        let edges: [f64; 4] = std::array::from_fn(|side| {
            props.border_width[side].to_px(props.font.size_px, root_font, None)
                + props.padding[side].to_px(props.font.size_px, root_font, Some(containing_width))
        });
        let viewport = [(node.width - edges[1] - edges[3]).max(0.0), (node.height - edges[0] - edges[2]).max(0.0)];
        if let Some(element) = node.element.filter(|&element| {
            node.props.visibility == Visibility::Visible && doc.is_html_element(element, "marquee")
        }) {
            if let Some(bounds) = child_bounds(node) {
                let origin = [node.x + edges[3], node.y + edges[0]];
                out.push((element, MarqueeGeometry {
                    viewport,
                    content: [bounds[2] - bounds[0], bounds[3] - bounds[1]],
                    content_start: [bounds[0] - origin[0], bounds[1] - origin[1]],
                }));
            }
        }
        for child in &node.children {
            visit(doc, child, viewport[0], root_font, out);
        }
    }

    let mut found = Vec::new();
    visit(doc, &tree.root, tree.root.width, tree.root.props.font.size_px, &mut found);
    found
}

fn child_bounds(node: &BoxNode) -> Option<[f64; 4]> {
    // Lines and anonymous block wrappers can occupy the whole containing
    // width. Measure their laid-out contents, not that allocated width.
    node.children.iter().filter_map(|child| {
        if matches!(child.kind, BoxKind::Line | BoxKind::AnonymousBlock | BoxKind::Inline) {
            child_bounds(child)
        } else if child.width > 0.0 && child.height > 0.0 {
            Some([child.x, child.y, child.x + child.width, child.y + child.height])
        } else {
            None
        }
    }).reduce(|first, second| [
        first[0].min(second[0]), first[1].min(second[1]),
        first[2].max(second[2]), first[3].max(second[3]),
    ])
}

/// Move marquee descendants while preserving the viewport and its clip.
/// Call once on a fresh copy of the unshifted tree.
pub fn apply_offsets(tree: &mut BoxTree, offsets: &HashMap<NodeId, [f64; 2]>) {
    fn visit(node: &mut BoxNode, offsets: &HashMap<NodeId, [f64; 2]>) {
        let offset = node.element.and_then(|element| offsets.get(&element)).copied();
        for child in &mut node.children {
            if let Some([x, y]) = offset {
                translate(child, x, y);
            }
            visit(child, offsets);
        }
    }
    if !offsets.is_empty() {
        visit(&mut tree.root, offsets);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn motion(behavior: Behavior, toward_start: bool) -> Motion {
        Motion {
            behavior, viewport: 100.0, content: 30.0, toward_start,
            distance_px: 10, interval: Duration::from_millis(100),
            loops: NonZeroU32::new(1),
        }
    }

    #[test]
    fn scrolling_exits_the_viewport_while_sliding_stops_at_its_edge() {
        for (toward_start, scroll_edges, slide_edges) in [
            (true, [100.0, -30.0], [100.0, 0.0]),
            (false, [-30.0, 100.0], [-30.0, 70.0]),
        ] {
            for (behavior, [start, end]) in [(Behavior::Scroll, scroll_edges), (Behavior::Slide, slide_edges)] {
                let motion = motion(behavior, toward_start);
                assert_eq!(motion.sample(Duration::ZERO).offset, start);
                let middle = motion.sample(Duration::from_millis(500));
                assert!((middle.offset - (start + 50.0 * (end - start).signum())).abs() < 0.001);
                assert!(middle.moving && !middle.finished);
                assert_eq!(motion.sample(Duration::from_secs(2)), Sample { offset: end, moving: false, finished: true });
            }
        }

        let scroll = Motion { loops: None, ..motion(Behavior::Scroll, true) };
        let slide = Motion { behavior: Behavior::Slide, ..scroll };
        assert!((scroll.sample(Duration::from_millis(1400)).offset - 90.0).abs() < 0.001);
        assert_eq!(slide.sample(Duration::from_millis(1400)).offset, 0.0);
        assert!(slide.sample(Duration::from_millis(1400)).finished);
    }

    #[test]
    fn alternate_stays_inside_the_extent_and_reverses_every_run() {
        for (content, edges) in [(30.0, [70.0, 0.0]), (150.0, [0.0, -50.0])] {
            let alternate = Motion { content, loops: NonZeroU32::new(2), ..motion(Behavior::Alternate, true) };
            let travel = (edges[0] - edges[1]) as u64;
            assert_eq!(alternate.sample(Duration::ZERO).offset, edges[0]);
            let first_turn = alternate.sample(Duration::from_millis(travel * 10));
            assert!((first_turn.offset - edges[1]).abs() < 0.001);
            assert_eq!(alternate.sample(Duration::from_secs(2)).offset, edges[0]);
            assert!(alternate.sample(Duration::from_secs(2)).finished);
        }
        let stationary = Motion { distance_px: 0, ..motion(Behavior::Scroll, true) };
        assert_eq!(stationary.sample(Duration::from_secs(2)), Sample { offset: 0.0, moving: false, finished: false });
        assert!(!Motion { content: 100.0, ..motion(Behavior::Alternate, true) }.sample(Duration::ZERO).moving);
    }

    #[test]
    fn pausing_and_resuming_preserves_played_time() {
        let now = Instant::now();
        let mut playback = Playback::default();
        playback.set_running(now, true);
        playback.set_running(now + Duration::from_millis(120), true);
        let stop = now + Duration::from_millis(200);
        playback.set_running(stop, false);
        let resume = now + Duration::from_millis(500);
        assert_eq!(playback.elapsed(resume), Duration::from_millis(200));
        playback.set_running(resume, true);
        assert_eq!(playback.elapsed(resume + Duration::from_millis(50)), Duration::from_millis(250));
    }

    #[test]
    fn marquee_motion_keeps_the_viewport_and_following_sibling_fixed() {
        let doc = donnatella_html::parse(
            "<marquee id=marquee><span id=content></span></marquee><div id=after></div>",
        );
        let mut tree = crate::build_and_layout(&doc,
            "marquee {display:block;width:100px;height:50px;padding:5px;border:2px solid}
             span {display:inline-block;width:30px;height:20px} #after {height:10px}",
            360.0, &crate::MockMetrics);
        fn rect(box_node: &BoxNode, element: NodeId) -> Option<[f64; 4]> {
            if box_node.element == Some(element) {
                Some([box_node.x, box_node.y, box_node.width, box_node.height])
            } else {
                box_node.children.iter().find_map(|child| rect(child, element))
            }
        }
        let marquee = doc.get_element_by_id("marquee").unwrap();
        let content = doc.get_element_by_id("content").unwrap();
        let after = doc.get_element_by_id("after").unwrap();
        let before = [marquee, content, after].map(|node| rect(&tree.root, node).unwrap());
        let measures = geometries(&doc, &tree);
        assert_eq!(measures.len(), 1);
        assert_eq!(measures[0].0, marquee);
        assert_eq!(measures[0].1.viewport, [100.0, 50.0]);
        assert_eq!(measures[0].1.content, [30.0, 20.0]);

        apply_offsets(&mut tree, &[(marquee, [14.0, -3.0])].into());
        assert_eq!(rect(&tree.root, marquee), Some(before[0]));
        assert_eq!(rect(&tree.root, after), Some(before[2]));
        assert_eq!(rect(&tree.root, content), Some([before[1][0] + 14.0, before[1][1] - 3.0, 30.0, 20.0]));
    }

    #[test]
    fn horizontal_marquee_measures_content_beyond_its_clip() {
        let doc = donnatella_html::parse(
            "<marquee>the marquee text can continue past the viewport</marquee>",
        );
        let css = "marquee {display:block;overflow:hidden;width:80px;font-size:16px;line-height:16px}";
        let tree = crate::build_and_layout(&doc, css, 320.0, &crate::MockMetrics);
        let geometry = geometries(&doc, &tree)[0].1;
        let short = donnatella_html::parse("<marquee>text</marquee>");
        let short_tree = crate::build_and_layout(&short, css, 320.0, &crate::MockMetrics);
        assert_eq!(geometry.viewport, geometries(&short, &short_tree)[0].1.viewport);
        assert_eq!(geometry.viewport[0], 80.0);
        assert!(geometry.content[0] > geometry.viewport[0]);
    }
}
