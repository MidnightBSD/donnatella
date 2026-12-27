//! Session history for individual HTML frame and iframe browsing contexts.

use std::collections::HashMap;
use std::sync::Arc;

use donnatella_dom::{Document, NodeId};

use crate::frames::{FrameContent, InlinePosts, InlineTarget};

#[derive(Clone, Copy)]
pub(crate) enum Update {
    Push,
    Replace,
    Traverse(usize),
}

/// Parsed response before its scripts run. In particular, restoring a POST
/// response never requires issuing another request or retaining the submitted body.
pub(crate) struct Response {
    pub document: Document,
    pub markup: Arc<str>,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub response: Arc<Response>,
    pub url: String,
}

#[derive(Clone)]
pub(crate) struct RenderHistory {
    pub host: InlineTarget,
    pub restored: Option<Entry>,
    pub length: usize,
}

struct Timeline {
    host: InlineTarget,
    entries: Vec<Entry>,
    current: usize,
    pending: Option<Update>,
    restored: Option<Entry>,
}

impl Timeline {
    fn update(&mut self, entry: Entry, update: Update) {
        match update {
            Update::Push => {
                self.entries.truncate(self.current + 1);
                self.current = self.entries.len();
                self.entries.push(entry);
            }
            Update::Replace => self.entries[self.current] = entry,
            Update::Traverse(index) => self.current = index,
        }
    }
}

#[derive(Default)]
pub(crate) struct Histories {
    slots: HashMap<NodeId, Timeline>,
}

impl Histories {
    pub fn publish(&mut self, targets: &InlinePosts, children: &[FrameContent]) {
        self.slots
            .retain(|node, timeline| targets.target(*node) == Some(&timeline.host));
        for frame in children {
            let node = frame.slot.node;
            let Some(host) = targets.target(node).filter(|host| !host.is_object()) else {
                continue;
            };
            let Some(entry) = &frame.history_entry else {
                continue;
            };
            if let Some(timeline) = self.slots.get_mut(&node) {
                if let Some(update) = timeline.pending.take() {
                    timeline.update(entry.clone(), update);
                }
            } else {
                self.slots.insert(
                    node,
                    Timeline {
                        host: host.clone(),
                        entries: vec![entry.clone()],
                        current: 0,
                        pending: None,
                        restored: None,
                    },
                );
            }
        }
    }

    pub fn begin_document(&mut self, node: NodeId, update: Update, restored: Option<Entry>) {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.pending = Some(update);
            timeline.restored = restored;
        }
    }

    pub fn commit_fragment(&mut self, node: NodeId, url: String, update: Update) {
        let Some(timeline) = self.slots.get_mut(&node) else {
            return;
        };
        let current = &timeline.entries[timeline.current];
        if current.url == url && matches!(update, Update::Push | Update::Replace) {
            return;
        }
        let entry = Entry {
            response: current.response.clone(),
            url,
        };
        timeline.update(entry, update);
    }

    pub fn traversal(&self, node: NodeId, delta: i32) -> Option<(usize, Entry, bool)> {
        let timeline = self.slots.get(&node)?;
        let index = timeline.current.checked_add_signed(delta as isize)?;
        let destination = timeline.entries.get(index)?;
        let same_response = Arc::ptr_eq(
            &timeline.entries[timeline.current].response,
            &destination.response,
        );
        Some((index, destination.clone(), same_response))
    }

    pub fn length(&self, node: NodeId) -> usize {
        self.slots
            .get(&node)
            .map_or(1, |timeline| timeline.entries.len())
    }

    pub fn render_snapshot(&self) -> HashMap<NodeId, RenderHistory> {
        self.slots
            .iter()
            .map(|(&node, timeline)| {
                let length = match timeline.pending {
                    Some(Update::Push) => timeline.current + 2,
                    _ => timeline.entries.len(),
                };
                (
                    node,
                    RenderHistory {
                        host: timeline.host.clone(),
                        restored: timeline.restored.clone(),
                        length,
                    },
                )
            })
            .collect()
    }
}
