//! Document-local scroll state shared by CSSOM geometry and front ends.

use std::collections::HashMap;

use boa_engine::JsResult;
use donnatella_dom::{DOCUMENT_NODE, Document, NodeId, QuirksMode};

use crate::{JsEngine, UiEvent, geometry::ElementBox, host::DomHost};

#[derive(Clone, Copy, Debug)]
pub struct ViewportScroll {
    pub revision: u64,
    pub offset: [f64; 2],
}

#[derive(Clone, Copy)]
pub(crate) enum Alignment {
    Start,
    Center,
    End,
    Nearest,
}

impl Alignment {
    fn delta(self, start: f64, length: f64, port: f64) -> f64 {
        let end = start + length - port;
        match self {
            Self::Start => start,
            Self::Center => (start + end) / 2.0,
            Self::End => end,
            Self::Nearest if start < 0.0 && end > 0.0 => 0.0,
            Self::Nearest if start < 0.0 => {
                if length <= port {
                    start
                } else {
                    end
                }
            }
            Self::Nearest if end > 0.0 => {
                if length <= port {
                    end
                } else {
                    start
                }
            }
            Self::Nearest => 0.0,
        }
    }
}

pub(crate) fn scrolling_element(doc: &Document) -> Option<NodeId> {
    let tag = if doc.quirks_mode == QuirksMode::Quirks {
        "body"
    } else {
        "html"
    };
    doc.get_elements_by_tag_name(tag)
        .into_iter()
        .find(|&node| doc.is_html_element(node, tag))
}

impl DomHost {
    pub(crate) fn history_element_scroll(&self) -> Vec<(NodeId, [f64; 2])> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        geometry.scrollports.iter().map(|(&node, port)| {
            let offset = geometry.element_scroll.get(&node).copied().unwrap_or(port.offset);
            (node, offset)
        }).collect()
    }

    pub(crate) fn scroll_position(&self, node: NodeId) -> [f64; 2] {
        if node != DOCUMENT_NODE {
            self.element_boxes();
        }
        let geometry = self.geometry.borrow();
        if node == DOCUMENT_NODE {
            geometry.viewport_scroll
        } else {
            geometry
                .element_scroll
                .get(&node)
                .copied()
                .unwrap_or_default()
        }
    }

    pub(crate) fn scroll_limit(&self, node: NodeId) -> [f64; 2] {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        if node == DOCUMENT_NODE {
            return geometry.viewport_limit;
        }
        geometry
            .scrollports
            .get(&node)
            .map_or([0.0; 2], |port| port.maximum)
    }

    pub(crate) fn scroll_to(&self, node: NodeId, requested: [f64; 2]) -> [f64; 2] {
        let limit = self.scroll_limit(node);
        let current = self.scroll_position(node);
        let offset = std::array::from_fn(|axis| requested[axis].clamp(0.0, limit[axis]));
        if offset != current {
            let mut geometry = self.geometry.borrow_mut();
            geometry.scroll_events.insert(node);
            if node == DOCUMENT_NODE {
                geometry.viewport_scroll = offset;
                geometry.scroll_revision += 1;
                geometry.requested_viewport = Some(ViewportScroll {
                    revision: geometry.scroll_revision,
                    offset,
                });
            } else {
                geometry.element_scroll.insert(node, offset);
                if let Some(port) = geometry.scrollports.get_mut(&node) {
                    port.offset = offset;
                }
                geometry.move_cached_descendants(
                    &self.doc.borrow(),
                    node,
                    [offset[0] - current[0], offset[1] - current[1]],
                );
            }
            self.dirty.set(true);
        }
        offset
    }

    pub(crate) fn scroll_into_view(
        &self,
        node: NodeId,
        [inline, block]: [Alignment; 2],
        nearest_container: bool,
    ) {
        let boxes = self.element_boxes();
        let Some(ElementBox {
            mut x,
            mut y,
            width,
            height,
            ..
        }) = boxes.get(&node).copied()
        else {
            return;
        };
        let mut parent = self.doc.borrow().flat_parent(node);
        while let Some(id) = parent {
            if self.geometry.borrow().scrollports.contains_key(&id) {
                if let Some(port) = boxes.get(&id) {
                    let [left, top] = self.scroll_position(id);
                    let target = [
                        left + inline.delta(
                            x - port.x - port.border[3],
                            width,
                            port.width - port.border[1] - port.border[3],
                        ),
                        top + block.delta(
                            y - port.y - port.border[0],
                            height,
                            port.height - port.border[0] - port.border[2],
                        ),
                    ];
                    let offset = self.scroll_to(id, target);
                    x -= offset[0] - left;
                    y -= offset[1] - top;
                    if nearest_container {
                        return;
                    }
                }
            }
            parent = self.doc.borrow().flat_parent(id);
        }
        let [left, top] = self.scroll_position(DOCUMENT_NODE);
        let (vw, vh) = self.viewport();
        self.scroll_to(
            DOCUMENT_NODE,
            [
                left + inline.delta(x - left, width, vw),
                top + block.delta(y - top, height, vh),
            ],
        );
    }
}

impl JsEngine {
    pub fn history_element_scroll(&self) -> Vec<(NodeId, [f64; 2])> {
        self.host.history_element_scroll()
    }

    pub fn restore_history_element_scroll(&self, offsets: HashMap<NodeId, [f64; 2]>) {
        for (node, offset) in offsets {
            if self.host.doc.borrow().is_connected(node) {
                self.host.scroll_to(node, offset);
            }
        }
    }

    pub fn element_scroll_offsets(&self) -> HashMap<NodeId, [f64; 2]> {
        self.host.geometry.borrow().element_scroll.clone()
    }

    pub fn sync_element_scroll(&self, offsets: HashMap<NodeId, [f64; 2]>) {
        let mut geometry = self.host.geometry.borrow_mut();
        for (node, offset) in offsets {
            if geometry
                .element_scroll
                .get(&node)
                .copied()
                .unwrap_or_default()
                != offset
            {
                geometry.element_scroll.insert(node, offset);
                geometry.scroll_events.insert(node);
                self.host.invalidate_layout();
            }
        }
    }

    pub fn requested_viewport_scroll(&self) -> Option<ViewportScroll> {
        self.host.geometry.borrow().requested_viewport
    }

    /// Reflect the presented native scroll position. A stale acknowledgment
    /// must not replace a newer script request, but the user's scrolling does:
    /// the next paint can be seconds away and would pull them back.
    pub fn sync_viewport_scroll(&self, offset: [f64; 2], revision: Option<u64>) {
        let mut geometry = self.host.geometry.borrow_mut();
        let moved = std::mem::replace(&mut geometry.native_scroll, offset) != offset;
        let user_scrolled = revision.is_none() && moved;
        if !user_scrolled && geometry.requested_viewport.map(|request| request.revision) != revision {
            return;
        }
        geometry.requested_viewport = None;
        if geometry.viewport_scroll != offset {
            geometry.viewport_scroll = offset;
            geometry.scroll_events.insert(DOCUMENT_NODE);
        }
    }

    pub(crate) fn pump_scroll_events(&mut self) -> JsResult<()> {
        let events = std::mem::take(&mut self.host.geometry.borrow_mut().scroll_events);
        for node in events {
            if !self.host.doc.borrow().is_connected(node) {
                continue;
            }
            self.dispatch_ui_event(
                node,
                UiEvent {
                    kind: "scroll",
                    bubbles: node == DOCUMENT_NODE,
                    cancelable: false,
                },
            )?;
        }
        Ok(())
    }
}
