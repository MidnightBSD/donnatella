//! Session history for individual embedded document browsing contexts.

use std::collections::HashMap;
use std::sync::Arc;

use donnatella_dom::{Document, NodeId};
use donnatella_js::{HistoryEdit, HistoryPosition, HistoryScrollRestoration, HistoryState, NavigationInitiator};

use crate::{frames::{FrameContent, InlinePosts, InlineTarget}, history_regions::ScrollRegions};

pub(crate) type ScriptEdit = (HistoryEdit, Arc<ScrollRegions>);

#[derive(Clone, Copy)]
pub(crate) enum Update {
    Push,
    Replace,
    Traverse(usize),
    Reload,
}

/// Parsed response before its scripts run. In particular, restoring a POST
/// response never requires issuing another request or retaining the submitted body.
pub(crate) struct Response {
    pub document: Document,
    pub markup: Arc<str>,
    pub refresh_header: Option<String>,
    pub image_preloads: donnatella_render::ResponseImagePreloads,
    pub inherited_origin: bool,
    pub blank_initiator: Option<NavigationInitiator>,
    pub network_get: bool,
    pub initial_blank: bool,
    pub navigation_image: Option<(String, donnatella_render::DecodedImageResource)>,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub response: Arc<Response>,
    pub url: String,
    pub state: Option<HistoryState>,
    pub viewport_offset: Option<[f64; 2]>,
    pub element_scroll: Option<Arc<ScrollRegions>>,
    pub scroll_restoration: HistoryScrollRestoration,
}

impl Entry {
    pub fn is_srcdoc(&self) -> bool {
        self.response.inherited_origin && !self.response.network_get
            && self.response.document.url.as_deref() == Some("about:srcdoc")
            && crate::fragment::same_document(&self.url, "about:srcdoc")
    }

    pub fn restored_viewport(&self) -> Option<[f64; 2]> {
        (self.scroll_restoration == HistoryScrollRestoration::Auto)
            .then_some(self.viewport_offset).flatten()
    }

    pub fn restored_regions(&self) -> Option<Arc<ScrollRegions>> {
        if self.scroll_restoration == HistoryScrollRestoration::Auto {
            self.element_scroll.clone()
        } else {
            None
        }
    }
}

#[derive(Clone)]
pub(crate) struct RenderHistory {
    pub host: InlineTarget,
    pub restored: Option<Entry>,
    pub blank_initiator: Option<NavigationInitiator>,
    pub position: HistoryPosition,
    pub refresh_referrer: Option<crate::refresh_referrer::RefreshReferrer>,
}

pub(crate) struct Commit {
    pub url: String,
    pub position: HistoryPosition,
    pub traversal: bool,
    pub new_document: bool,
    pub update_fragment_target: bool,
    pub restored_regions: Option<Arc<ScrollRegions>>,
}

struct Timeline {
    host: InlineTarget,
    entries: Vec<Entry>,
    current: usize,
    pending: Option<Update>,
    restored: Option<Entry>,
    blank_initiator: Option<NavigationInitiator>,
    refresh_referrer: Option<crate::refresh_referrer::RefreshReferrer>,
}

impl Timeline {
    fn position(&self) -> HistoryPosition {
        HistoryPosition {
            length: self.entries.len(),
            index: self.current,
            state: self.entries[self.current].state.clone(),
            scroll_restoration: self.entries[self.current].scroll_restoration,
        }
    }

    fn update(&mut self, entry: Entry, update: Update) {
        match update {
            Update::Push => {
                self.entries.truncate(self.current + 1);
                self.current = self.entries.len();
                self.entries.push(entry);
            }
            Update::Replace => self.entries[self.current] = entry,
            Update::Traverse(index) => self.current = index,
            Update::Reload => {
                let current = &self.entries[self.current];
                // A redirect can change the document URL and origin. Keep
                // the original response in sibling entries in that case.
                if crate::fragment::same_document(&current.url, &entry.url) {
                    let old_response = current.response.clone();
                    for related in &mut self.entries {
                        if Arc::ptr_eq(&related.response, &old_response) {
                            related.response.clone_from(&entry.response);
                        }
                    }
                }
                let current = &self.entries[self.current];
                self.entries[self.current] = Entry {
                    state: current.state.clone(), element_scroll: current.element_scroll.clone(),
                    scroll_restoration: current.scroll_restoration, ..entry
                };
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Histories {
    slots: HashMap<NodeId, Timeline>,
}

impl Histories {
    pub fn publish(
        &mut self,
        targets: &InlinePosts,
        children: &[FrameContent],
    ) -> Vec<(NodeId, Arc<()>, Commit)> {
        let mut commits = Vec::new();
        self.slots
            .retain(|node, timeline| targets.target(*node) == Some(&timeline.host));
        for frame in children {
            let node = frame.slot.node;
            let Some(host) = targets.target(node) else {
                continue;
            };
            let Some(entry) = &frame.history_entry else {
                continue;
            };
            if let Some(commit) = self.publish_entry(node, host.clone(), entry) {
                commits.push((node, frame.document_token.clone(), commit));
            }
        }
        commits
    }

    pub fn publish_entry(
        &mut self, node: NodeId, host: InlineTarget, entry: &Entry,
    ) -> Option<Commit> {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.host = host;
            let current = &timeline.entries[timeline.current];
            if timeline.pending.is_some() && entry.url == current.url
                && Arc::ptr_eq(&entry.response, &current.response)
                && timeline.restored.is_none()
            {
                // The worker retained the active document after the request was canceled.
                timeline.pending = None;
                timeline.refresh_referrer = None;
                return None;
            }
            let update = timeline.pending.take().or_else(|| {
                // The placeholder of a deferred frame shares its host with
                // the eventual authored document but is replaced on commit.
                let current = &timeline.entries[timeline.current];
                (current.response.initial_blank && !entry.response.initial_blank).then_some(Update::Replace)
            })?;
            timeline.refresh_referrer = None;
            timeline.update(entry.clone(), update);
            return matches!(update, Update::Traverse(_)).then(|| Commit {
                url: entry.url.clone(),
                position: timeline.position(),
                traversal: true,
                new_document: true,
                update_fragment_target: false,
                restored_regions: None,
            });
        }
        self.slots.insert(node, Timeline {
            host,
            entries: vec![entry.clone()],
            current: 0,
            pending: None,
            restored: None,
            blank_initiator: None,
            refresh_referrer: None,
        });
        None
    }

    /// A retained runtime may have moved in its parent's tree without
    /// changing the source or losing its browsing context.
    pub fn rebind(&mut self, node: NodeId, host: InlineTarget) {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.host = host;
        }
    }

    pub fn begin_document(
        &mut self, node: NodeId, update: Update, restored: Option<Entry>,
        blank_initiator: Option<NavigationInitiator>,
    ) {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.pending = Some(update);
            timeline.restored = restored;
            timeline.blank_initiator = blank_initiator;
            timeline.refresh_referrer = None;
        }
    }

    pub fn set_refresh_referrer(&mut self, node: NodeId, referrer: Option<crate::refresh_referrer::RefreshReferrer>) {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.refresh_referrer = referrer;
        }
    }

    pub fn pending_response(&self, node: NodeId) -> Option<&Entry> {
        let timeline = self.slots.get(&node)?;
        timeline.pending?;
        timeline.restored.as_ref()
    }

    pub fn retain_nodes(&mut self, mut keep: impl FnMut(NodeId) -> bool) {
        self.slots.retain(|&node, _| keep(node));
    }

    pub fn forget_document(&mut self, node: NodeId) {
        self.slots.remove(&node);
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
            state: None,
            viewport_offset: None,
            element_scroll: current.element_scroll.clone(),
            scroll_restoration: current.scroll_restoration,
        };
        timeline.update(entry, update);
    }

    pub fn save_viewport_offset(&mut self, node: NodeId, offset: Option<[f64; 2]>) {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.entries[timeline.current].viewport_offset = offset;
        }
    }

    pub fn save_element_scroll(&mut self, node: NodeId, regions: Arc<ScrollRegions>) {
        if let Some(timeline) = self.slots.get_mut(&node) {
            timeline.entries[timeline.current].element_scroll = Some(regions);
        }
    }

    pub fn entry_at(&self, node: NodeId, index: usize) -> Option<&Entry> {
        self.slots.get(&node)?.entries.get(index)
    }

    pub fn update_scroll_restoration(&mut self, node: NodeId, index: usize, mode: HistoryScrollRestoration) {
        if let Some(entry) = self.slots.get_mut(&node).and_then(|timeline| timeline.entries.get_mut(index)) {
            entry.scroll_restoration = mode;
        }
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

    pub fn position(&self, node: NodeId) -> HistoryPosition {
        self.slots.get(&node).map_or_else(
            || HistoryPosition {
                length: 1,
                ..Default::default()
            },
            Timeline::position,
        )
    }

    pub fn edit(&mut self, node: NodeId, (edit, regions): ScriptEdit) {
        let Some(timeline) = self.slots.get_mut(&node) else {
            return;
        };
        let current = &mut timeline.entries[timeline.current];
        current.viewport_offset = Some(edit.viewport_offset);
        current.element_scroll = Some(regions.clone());
        let entry = Entry {
            response: current.response.clone(),
            url: edit.url,
            state: Some(edit.state),
            viewport_offset: Some(edit.viewport_offset),
            element_scroll: Some(regions),
            scroll_restoration: edit.scroll_restoration.unwrap_or(current.scroll_restoration),
        };
        timeline.update(
            entry,
            if edit.replace {
                Update::Replace
            } else {
                Update::Push
            },
        );
    }

    pub fn render_snapshot(&self) -> HashMap<NodeId, RenderHistory> {
        self.slots
            .iter()
            .map(|(&node, timeline)| {
                let position = match timeline.pending {
                    Some(Update::Push) => HistoryPosition {
                        length: timeline.current + 2,
                        index: timeline.current + 1,
                        state: None,
                        scroll_restoration: HistoryScrollRestoration::Auto,
                    },
                    Some(Update::Replace) => HistoryPosition {
                        state: None,
                        scroll_restoration: HistoryScrollRestoration::Auto,
                        ..timeline.position()
                    },
                    Some(Update::Traverse(index)) => HistoryPosition {
                        index,
                        length: timeline.entries.len(),
                        state: timeline.entries[index].state.clone(),
                        scroll_restoration: timeline.entries[index].scroll_restoration,
                    },
                    Some(Update::Reload) | None => timeline.position(),
                };
                (
                    node,
                    RenderHistory {
                        host: timeline.host.clone(),
                        restored: timeline.restored.clone(),
                        blank_initiator: timeline.blank_initiator.clone(),
                        position,
                        refresh_referrer: timeline.refresh_referrer.clone(),
                    },
                )
            })
            .collect()
    }
}
