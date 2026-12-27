//! Resumption of deferred image requests near the visible document viewport.

use std::collections::HashMap;

use donnatella_dom::NodeId;
use donnatella_layout::{BoxKind, BoxNode};

use crate::frame_scroll::Rect;

#[derive(Default)]
pub(crate) struct LazyImages {
    pub(crate) deferred: Vec<DeferredImage>,
    pub(crate) visible_requests: HashMap<NodeId, String>,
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
        // The preload distance is in CSS pixels in all four directions.
        const LOAD_MARGIN: f64 = 256.0;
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

pub(crate) fn laid_out_images(
    root: &BoxNode,
    deferred: &mut HashMap<NodeId, String>,
) -> Vec<DeferredImage> {
    fn intersection((x, y, w, h): Rect, (left, top, width, height): Rect) -> Option<Rect> {
        let right = (x + w).min(left + width);
        let bottom = (y + h).min(top + height);
        let x = x.max(left);
        let y = y.max(top);
        (right >= x && bottom >= y).then_some((x, y, right - x, bottom - y))
    }

    fn collect(
        node: &BoxNode,
        deferred: &mut HashMap<NodeId, String>,
        clip: Option<Rect>,
        out: &mut Vec<DeferredImage>,
    ) {
        if deferred.is_empty() || node.table_cell_fully_collapsed {
            return;
        }
        let bounds = (node.x, node.y, node.width, node.height);
        let visible_bounds = clip.map_or(Some(bounds), |clip| intersection(bounds, clip));
        if let Some(id) = node.element.filter(|_| node.kind == BoxKind::Replaced) {
            if let Some(bounds) = visible_bounds {
                if let Some(url) = deferred.remove(&id) {
                    out.push(DeferredImage {
                        node: id,
                        url,
                        bounds,
                    });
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
            collect(child, deferred, clip, out);
        }
    }
    let mut images = Vec::new();
    collect(root, deferred, None, &mut images);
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
