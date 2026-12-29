//! Document-local scroll state shared by CSSOM geometry and front ends.

use std::collections::HashMap;

use boa_engine::{Context, JsResult};
use donnatella_dom::{AncestorReveal, DOCUMENT_NODE, Document, IndicatedPart, NodeId, QuirksMode};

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
    scrolling_element_in(doc, donnatella_dom::DOCUMENT_NODE)
}

pub(crate) fn scrolling_element_in(doc: &Document, root: NodeId) -> Option<NodeId> {
    let tag = if root == donnatella_dom::DOCUMENT_NODE && doc.quirks_mode == QuirksMode::Quirks {
        "body"
    } else {
        "html"
    };
    doc.get_elements_by_tag_name_in_tree(root, tag)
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
        let mut child = node;
        let mut parent = self.doc.borrow().flat_parent(node);
        while let Some(id) = parent {
            let from_legend = boxes.get(&child).is_some_and(|b| b.rendered_legend);
            if !from_legend && self.geometry.borrow().scrollports.contains_key(&id) {
                let picker = self.geometry.borrow().pseudo_boxes
                    .get(&(id, donnatella_css::PseudoElement::SelectPicker)).copied();
                if let Some(port) = picker.or_else(|| boxes.get(&id).copied()) {
                    let [px, py, pw, ph] = port.fieldset_content_viewport.unwrap_or([
                        port.x + port.border[3],
                        port.y + port.border[0],
                        port.width - port.border[1] - port.border[3],
                        port.height - port.border[0] - port.border[2],
                    ]);
                    let [left, top] = self.scroll_position(id);
                    let target = [
                        left + inline.delta(x - px, width, pw),
                        top + block.delta(y - py, height, ph),
                    ];
                    let offset = self.scroll_to(id, target);
                    x -= offset[0] - left;
                    y -= offset[1] - top;
                    if nearest_container {
                        return;
                    }
                }
            }
            child = id;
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

pub(crate) fn reveal_fragment_ancestors(
    host: &std::rc::Rc<DomHost>,
    url: &str,
    ctx: &mut Context,
) -> JsResult<Option<NodeId>> {
    let Some((_, fragment)) = url.split_once('#') else { return Ok(None) };
    let (target, steps) = {
        let doc = host.doc.borrow();
        let Some(IndicatedPart::Element(target)) = doc.indicated_part(fragment) else { return Ok(None) };
        (target, doc.ancestor_reveal_steps(target))
    };
    let mut changed = false;
    for step in steps {
        let node = match step {
            AncestorReveal::Details(node) | AncestorReveal::HiddenUntilFound(node) => node,
        };
        if host.doc.borrow().url.as_deref() != Some(url) || !host.doc.borrow().is_connected(node) {
            break;
        }
        match step {
            AncestorReveal::Details(_) => {
                let mut doc = host.doc.borrow_mut();
                if doc.has_attribute(node, "open") {
                    break;
                }
                doc.set_attribute(node, "open", "");
            }
            AncestorReveal::HiddenUntilFound(_) => {
                if !host.doc.borrow().is_hidden_until_found(node) {
                    break;
                }
                crate::events::dispatch(ctx, host, node, UiEvent::notification("beforematch"), crate::events::EventDetail::None)?;
                let mut doc = host.doc.borrow_mut();
                if doc.url.as_deref() != Some(url) || !doc.is_connected(node) || !doc.is_hidden_until_found(node) {
                    break;
                }
                doc.remove_attribute(node, "hidden");
            }
        }
        changed = true;
        // Later beforematch handlers can measure the already revealed boxes.
        host.mark_dirty();
    }
    let doc = host.doc.borrow();
    Ok((changed && doc.url.as_deref() == Some(url) && doc.is_connected(target)).then_some(target))
}

impl JsEngine {
    pub fn reveal_fragment_ancestors(&mut self, url: &str) -> JsResult<Option<NodeId>> {
        reveal_fragment_ancestors(&self.host, url, &mut self.ctx)
    }

    pub fn reveal_committed_fragment_ancestors(&mut self, url: &str, reveal: bool) -> JsResult<Option<NodeId>> {
        // A Location hash assignment already ran the reveal, including any
        // decision to stop after a beforematch listener changed the document.
        let scripted = self.host.scripted_fragment_reveal.take();
        if !reveal || scripted.as_deref() == Some(url) {
            return Ok(None);
        }
        self.reveal_fragment_ancestors(url)
    }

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

    /// Apply native CSS scrollport input in this realm, using current geometry
    /// so successive wheel input advances even before the next paint.
    /// A missing viewport flag leaves all viewport work to the frontend.
    pub fn scroll_child_wheel(
        &self, hit: NodeId, mut delta: [f64; 2], viewport: Option<bool>, discrete: bool,
    ) -> Option<[f64; 2]> {
        let doc = self.host.doc.borrow();
        if !doc.is_connected(hit) || !doc.dialog_allows_interaction(hit) {
            return None;
        }
        let chain: Vec<_> = std::iter::successors(Some(hit), |&node| doc.flat_parent(node)).collect();
        drop(doc);
        self.host.element_boxes();
        for node in chain {
            let port = self.host.geometry.borrow().scrollports.get(&node).copied();
            if let Some(port) = port {
                let offset = self.host.scroll_position(node);
                let target = port.wheel_target(offset, &mut delta);
                if target != offset {
                    self.host.scroll_to(node, target);
                }
                if delta == [0.0; 2] {
                    return None;
                }
            }
        }
        if let Some(enabled) = viewport {
            delta = self.scroll_viewport_wheel(delta, discrete, enabled);
        }
        (delta != [0.0; 2]).then_some(delta)
    }

    fn scroll_viewport_wheel(&self, delta: [f64; 2], discrete: bool, enabled: bool) -> [f64; 2] {
        let stop_scroll_chain = self.host.geometry.borrow().viewport_scroll_chain_stop();
        let offset = self.host.scroll_position(DOCUMENT_NODE);
        let target = if enabled {
            self.host.scroll_to(DOCUMENT_NODE, std::array::from_fn(|axis| offset[axis] + delta[axis]))
        } else {
            offset
        };
        std::array::from_fn(|axis| {
            if stop_scroll_chain[axis] || discrete && target[axis] != offset[axis] {
                0.0
            } else {
                delta[axis] - (target[axis] - offset[axis])
            }
        })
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
