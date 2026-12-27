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

#[derive(Default)]
pub(crate) struct LazyImages {
    pub(crate) deferred: Vec<DeferredImage>,
    pub(crate) visible_requests: VisibleImages,
}

pub(crate) struct DeferredImage {
    node: NodeId,
    url: String,
    bounds: Rect,
}

impl LazyImages {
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
                if self.visible_requests.get(&image.node) != Some(&image.url) {
                    self.visible_requests.insert(image.node, image.url.clone());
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
            replaced_bounds(&page.tree.root, candidates)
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

pub(crate) fn laid_out_images(
    root: &BoxNode,
    deferred: &mut HashMap<NodeId, String>,
) -> Vec<DeferredImage> {
    replaced_bounds(root, deferred.keys().copied().collect())
        .into_iter()
        .filter_map(|(node, bounds)| {
            Some(DeferredImage {
                node,
                url: deferred.remove(&node)?,
                bounds,
            })
        })
        .collect()
}

fn replaced_bounds(root: &BoxNode, mut wanted: HashSet<NodeId>) -> Vec<(NodeId, Rect)> {
    fn collect(
        node: &BoxNode,
        wanted: &mut HashSet<NodeId>,
        clip: Option<Rect>,
        out: &mut Vec<(NodeId, Rect)>,
    ) {
        if wanted.is_empty() || node.table_cell_fully_collapsed {
            return;
        }
        let bounds = (node.x, node.y, node.width, node.height);
        let visible_bounds = clip.map_or(Some(bounds), |clip| intersection(bounds, clip));
        if let Some(id) = node.element.filter(|_| node.kind == BoxKind::Replaced) {
            if let Some(bounds) = visible_bounds {
                if wanted.remove(&id) {
                    out.push((id, bounds));
                }
            }
        }
        let clip = if node.table_cell_clip
            || (node.props.overflow_hidden && node.control_label.is_none())
        {
            let Some(visible) = visible_bounds else {
                return;
            };
            Some(visible)
        } else {
            clip
        };
        for child in &node.children {
            collect(child, wanted, clip, out);
        }
    }
    let mut images = Vec::new();
    collect(root, &mut wanted, None, &mut images);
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
                    url: "near".into(),
                    bounds: (0.0, 700.0, 40.0, 40.0),
                },
                DeferredImage {
                    node: 2,
                    url: "far".into(),
                    bounds: (0.0, 8000.0, 40.0, 40.0),
                },
                DeferredImage {
                    node: 3,
                    url: "right".into(),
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
