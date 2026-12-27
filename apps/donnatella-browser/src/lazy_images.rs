//! Resumption of deferred image requests near the visible document viewport.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use donnatella_dom::NodeId;
use donnatella_layout::{BoxKind, BoxNode};

use crate::frame_scroll::Rect;
use crate::frames::FrameState;

pub(crate) type VisibleImages = HashMap<NodeId, String>;
pub(crate) type ChildVisibility = HashMap<NodeId, (Arc<()>, VisibleImages)>;

// Preload distance in CSS pixels at a document viewport.
const LOAD_MARGIN: f64 = 256.0;

pub(crate) type LazyImages = LazyLoads<String>;
pub(crate) type DeferredImage = DeferredLoad<String>;

#[derive(Default)]
pub(crate) struct LazyLoads<T> {
    pub(crate) deferred: Vec<DeferredLoad<T>>,
    pub(crate) visible_requests: HashMap<NodeId, T>,
}

pub(crate) struct DeferredLoad<T> {
    node: NodeId,
    request: T,
    bounds: Rect,
}

impl<T: Clone + Eq> LazyLoads<T> {
    pub(crate) fn resume_near_viewport(&mut self, (x, y, width, height): Rect) -> bool {
        if width <= 0.0 || height <= 0.0 {
            return false;
        }
        let mut changed = false;
        self.deferred.retain(|image| {
            let (left, top, image_width, image_height) = image.bounds;
            if left <= x + width + LOAD_MARGIN
                && left + image_width >= x - LOAD_MARGIN
                && top <= y + height + LOAD_MARGIN
                && top + image_height >= y - LOAD_MARGIN
            {
                if self.visible_requests.get(&image.node) != Some(&image.request) {
                    self.visible_requests
                        .insert(image.node, image.request.clone());
                    changed = true;
                }
                return false;
            }
            true
        });
        changed
    }
}

fn intersection((x, y, w, h): Rect, (left, top, width, height): Rect) -> Option<Rect> {
    let right = (x + w).min(left + width);
    let bottom = (y + h).min(top + height);
    let x = x.max(left);
    let y = y.max(top);
    (right >= x && bottom >= y).then_some((x, y, right - x, bottom - y))
}

/// Test the last presented frame geometry. Child offsets are independent
/// of the outer viewport and may change without a new document paint.
pub(crate) fn resume_child_images(state: &mut FrameState, viewport: Rect) -> bool {
    let (x, y, width, height) = viewport;
    if state.presented != state.generation || width <= 0.0 || height <= 0.0 {
        return false;
    }
    let candidates: HashSet<_> = state
        .content
        .iter()
        .filter(|frame| !frame.paint.lazy_images.deferred.is_empty())
        .map(|frame| frame.slot.node)
        .collect();
    if candidates.is_empty() {
        return false;
    }
    let bounds: HashMap<_, _> =
        if let Some(page) = state.scene.as_ref().and_then(|scene| scene.page.as_ref()) {
            replaced_bounds(&page.tree.root, candidates, false)
                .into_iter()
                .collect()
        } else {
            state
                .content
                .iter()
                .filter(|frame| candidates.contains(&frame.slot.node))
                .map(|frame| {
                    let [x, y, width, height] = frame.slot.bounds;
                    (frame.slot.node, (x, y, width, height))
                })
                .collect()
        };
    let outer = (
        x - LOAD_MARGIN,
        y - LOAD_MARGIN,
        width + 2.0 * LOAD_MARGIN,
        height + 2.0 * LOAD_MARGIN,
    );
    let mut changed = false;
    for frame in &mut state.content {
        let Some(clip) = bounds
            .get(&frame.slot.node)
            .and_then(|&bounds| intersection(bounds, outer))
        else {
            continue;
        };
        let [x, y, width, height] = frame.slot.bounds;
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        let sx = f64::from(frame.image.width) / width;
        let sy = f64::from(frame.image.height) / height;
        let local = (
            (clip.0 - x) * sx + frame.offset[0],
            (clip.1 - y) * sy + frame.offset[1],
            clip.2 * sx,
            clip.3 * sy,
        );
        changed |= frame.paint.lazy_images.resume_near_viewport(local);
    }
    changed
}

pub(crate) fn child_visibility(state: &FrameState) -> ChildVisibility {
    state
        .content
        .iter()
        .filter_map(|frame| {
            let requests = &frame.paint.lazy_images.visible_requests;
            (!requests.is_empty()).then(|| {
                (
                    frame.slot.node,
                    (frame.document_token.clone(), requests.clone()),
                )
            })
        })
        .collect()
}

pub(crate) fn laid_out_loads<T>(
    root: &BoxNode,
    deferred: &mut HashMap<NodeId, T>,
) -> Vec<DeferredLoad<T>> {
    replaced_bounds(root, deferred.keys().copied().collect(), true)
        .into_iter()
        .filter_map(|(node, bounds)| {
            Some(DeferredLoad {
                node,
                request: deferred.remove(&node)?,
                bounds,
            })
        })
        .collect()
}

fn replaced_bounds(
    root: &BoxNode,
    mut wanted: HashSet<NodeId>,
    preload: bool,
) -> Vec<(NodeId, Rect)> {
    type AxisClips = [Option<(f64, f64)>; 2];

    fn collect(
        node: &BoxNode,
        wanted: &mut HashSet<NodeId>,
        clip: AxisClips,
        preload: bool,
        out: &mut Vec<(NodeId, Rect)>,
    ) {
        if wanted.is_empty() || node.table_cell_fully_collapsed {
            return;
        }
        let axes = [
            (node.x, node.x + node.width),
            (node.y, node.y + node.height),
        ];
        let visible: [(f64, f64); 2] = std::array::from_fn(|axis| {
            let (start, end) = axes[axis];
            clip[axis].map_or((start, end), |(min, max)| (start.max(min), end.min(max)))
        });
        if let Some(id) = node.element.filter(|_| node.kind == BoxKind::Replaced) {
            let [(left, right), (top, bottom)] = visible;
            if left <= right && top <= bottom {
                if wanted.remove(&id) {
                    out.push((id, (left, top, right - left, bottom - top)));
                }
            }
        }
        let clipped = node.overflow_clip_axes();
        let clip: AxisClips = std::array::from_fn(|axis| {
            if !clipped[axis] {
                return clip[axis];
            }
            let (start, end) = axes[axis];
            let margin = if preload
                && !node.table_cell_clip
                && node.props.overflow[axis].user_scrollable()
            {
                LOAD_MARGIN
            } else {
                0.0
            };
            let (start, end) = (start - margin, end + margin);
            Some(clip[axis].map_or((start, end), |(min, max)| (start.max(min), end.min(max))))
        });
        if clip.iter().flatten().any(|&(min, max)| min > max) {
            return;
        }
        for child in &node.children {
            collect(child, wanted, clip, preload, out);
        }
    }
    let mut images = Vec::new();
    collect(root, &mut wanted, [None; 2], preload, &mut images);
    images
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumption_uses_both_scroll_offsets() {
        let mut images = LazyImages {
            deferred: vec![
                DeferredImage {
                    node: 1,
                    request: "near".into(),
                    bounds: (0.0, 700.0, 40.0, 40.0),
                },
                DeferredImage {
                    node: 2,
                    request: "far".into(),
                    bounds: (0.0, 8000.0, 40.0, 40.0),
                },
                DeferredImage {
                    node: 3,
                    request: "right".into(),
                    bounds: (2000.0, 8000.0, 40.0, 40.0),
                },
            ],
            ..Default::default()
        };
        assert!(!images.resume_near_viewport((0.0, 0.0, 0.0, 0.0)));
        assert!(images.resume_near_viewport((0.0, 0.0, 800.0, 600.0)));
        assert_eq!(images.visible_requests, HashMap::from([(1, "near".into())]));
        assert!(!images.resume_near_viewport((0.0, 0.0, 800.0, 600.0)));
        assert!(images.resume_near_viewport((0.0, 7600.0, 800.0, 600.0)));
        assert!(
            images.visible_requests.contains_key(&2) && !images.visible_requests.contains_key(&3)
        );
        assert!(images.resume_near_viewport((1500.0, 7600.0, 800.0, 600.0)));
        assert!(images.visible_requests.contains_key(&3));
    }
}
