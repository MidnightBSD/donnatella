//! Navigation and session history scoped to one containing child document.

use std::collections::HashMap;
use std::sync::Arc;

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, NavigationRequest};

use super::ChildDocuments;
use crate::child_history::{Commit, Entry, Histories, Update};
use crate::embedded::{
    self, EmbeddedDocument, EmbeddedKind, EmbeddedResponse, ObjectResourceCache,
};
use crate::frames::InlineTarget;

#[derive(Default)]
pub(super) struct NestedNavigation {
    pub(super) history: Histories,
    pub(super) epochs: HashMap<NodeId, u64>,
    revisions: HashMap<NodeId, u64>,
}

impl NestedNavigation {
    pub(super) fn has_documents(&self) -> bool {
        !self.revisions.is_empty()
    }

    pub(super) fn current(&self, parent: &Document, node: NodeId) -> bool {
        parent.is_live_node(node)
            && parent.is_connected(node)
            && !parent.in_dormant_object_declaration(node)
            && EmbeddedKind::of(parent, node).is_some_and(|kind| {
                (kind != EmbeddedKind::Embed || !parent.embed_represents_nothing(node))
                    && self.revisions.get(&node) == Some(&kind.revision(parent, node))
            })
    }

    pub(super) fn retain_sources(&mut self, document: &Document) {
        self.revisions.retain(|&node, revision| {
            if !document.is_live_node(node) || !document.is_connected(node) {
                return false;
            }
            let Some(kind) = EmbeddedKind::of(document, node) else {
                return false;
            };
            if kind.revision(document, node) != *revision {
                return false;
            }
            let Some(host) = InlineTarget::from_document(document, node) else {
                return false;
            };
            self.history.rebind(node, host);
            true
        });
        self.history
            .retain_nodes(|node| self.revisions.contains_key(&node));
        self.epochs
            .retain(|node, _| self.revisions.contains_key(node));
    }

    pub(super) fn publish(
        &mut self,
        display: &EmbeddedDocument,
        children: &mut ChildDocuments,
        mut agent: Option<&mut JsEngine>,
    ) -> Vec<NodeId> {
        let mut loads = Vec::new();
        self.revisions
            .retain(|node, _| display.nested.contains_key(node));
        self.history
            .retain_nodes(|node| self.revisions.contains_key(&node));
        self.epochs
            .retain(|node, _| self.revisions.contains_key(node));
        for (&node, child) in &display.nested {
            let Some(kind) = EmbeddedKind::of(&display.document, node) else {
                continue;
            };
            let Some(entry) = &child.history_entry else {
                continue;
            };
            let Some(host) = InlineTarget::from_document(&display.document, node) else {
                continue;
            };
            self.revisions
                .insert(node, kind.revision(&display.document, node));
            if let Some(expected) = self.history.pending_response(node) {
                if !Arc::ptr_eq(&expected.response, &entry.response) {
                    continue;
                }
                loads.push(node);
            }
            if let Some(commit) = self.history.publish_entry(node, host, entry) {
                let already_dirty = agent.as_ref().is_some_and(|engine| engine.host.dirty.get());
                let dirty = children.commit_fragment(
                    node,
                    &child.document_token,
                    commit,
                    agent.as_deref_mut(),
                );
                if let Some(engine) = agent.as_deref_mut() {
                    engine.host.dirty.set(already_dirty || dirty);
                }
            }
        }
        loads.sort_unstable();
        loads
    }

    pub(super) fn process(
        &mut self,
        children: &mut ChildDocuments,
        document: &Document,
        security_url: &str,
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        cache: &ObjectResourceCache,
        mut agent: Option<&mut JsEngine>,
    ) -> bool {
        self.retain_sources(document);
        // A child script may queue navigation while the initial load event
        // is still waiting for the containing document to finish layout.
        let scripted_parent = agent.is_some();
        let outputs = children.take_navigations(
            |node, _| {
                self.revisions.contains_key(&node)
                    && (!scripted_parent || !cache.completion_pending(node))
            },
            agent.as_deref_mut(),
        );
        self.apply_outputs(children, document, security_url, fetch, outputs, agent)
    }

    pub(super) fn apply_outputs(
        &mut self,
        children: &mut ChildDocuments,
        document: &Document,
        security_url: &str,
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        outputs: impl IntoIterator<Item = super::Navigation>,
        mut agent: Option<&mut JsEngine>,
    ) -> bool {
        let mut changed = false;
        for navigation in outputs {
            let node = navigation.node;
            let current = if let Some(engine) = agent.as_ref() {
                self.current(&engine.host.doc.borrow(), node)
            } else {
                self.current(document, node)
            };
            if !current {
                continue;
            }
            for edit in navigation.output.edits {
                self.history.edit(node, edit);
                changed = true;
            }
            let Some(request) = navigation.output.request else {
                continue;
            };
            match request {
                NavigationRequest::Load {
                    url,
                    replace,
                    initiator,
                } => {
                    let update = if replace {
                        Update::Replace
                    } else {
                        Update::Push
                    };
                    let Some(child) = children.slots.get(&node) else {
                        continue;
                    };
                    let current = &child.committed_url;
                    if url.contains('#') && crate::fragment::same_document(current, &url) {
                        if url == *current {
                            continue;
                        }
                        self.history.commit_fragment(node, url.clone(), update);
                        self.commit_same_document(
                            children,
                            node,
                            &navigation.token,
                            url,
                            false,
                            agent.as_deref_mut(),
                        );
                        changed = true;
                    } else if let Some(entry) = embedded::load_nested_navigation(
                        document,
                        security_url,
                        url,
                        initiator,
                        fetch,
                    ) {
                        self.begin_document(node, update, entry);
                        changed = true;
                    }
                }
                NavigationRequest::Traverse(delta) => {
                    let Some((index, entry, same_response)) = self.history.traversal(node, delta)
                    else {
                        continue;
                    };
                    if same_response && delta != 0 {
                        self.history.commit_fragment(
                            node,
                            entry.url.clone(),
                            Update::Traverse(index),
                        );
                        self.commit_same_document(
                            children,
                            node,
                            &navigation.token,
                            entry.url,
                            true,
                            agent.as_deref_mut(),
                        );
                    } else {
                        self.begin_document(node, Update::Traverse(index), entry);
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    fn begin_document(&mut self, node: NodeId, update: Update, entry: Entry) {
        self.history.begin_document(node, update, Some(entry), None);
        *self.epochs.entry(node).or_default() += 1;
    }

    fn commit_same_document(
        &self,
        children: &mut ChildDocuments,
        node: NodeId,
        token: &Arc<()>,
        url: String,
        traversal: bool,
        agent: Option<&mut JsEngine>,
    ) {
        let Some(child) = children.slots.get_mut(&node) else {
            return;
        };
        let update_fragment_target =
            !traversal || super::fragment(&child.committed_url) != super::fragment(&url);
        if update_fragment_target {
            child.nested_scroll_offset = None;
        }
        children.commit_fragment(
            node,
            token,
            Commit {
                url,
                position: self.history.position(node),
                traversal,
                new_document: false,
                update_fragment_target,
            },
            agent,
        );
    }
}
