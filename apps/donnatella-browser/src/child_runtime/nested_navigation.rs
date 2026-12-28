//! Navigation and session history scoped to one containing child document.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, NavigationRequest};

use super::ChildDocuments;
use crate::child_history::{Commit, Entry, Histories, Update};
use crate::embedded::{
    self, EmbeddedDocument, EmbeddedKind, EmbeddedResponse, ObjectResourceCache,
};
use crate::frames::InlineTarget;
use crate::{ControlAction, Submission};

#[derive(Default)]
pub(super) struct NestedNavigation {
    pub(super) history: Histories,
    pub(super) epochs: HashMap<NodeId, u64>,
    revisions: HashMap<NodeId, u64>,
    posts: HashMap<NodeId, PendingPost>,
    completed_posts: Arc<Mutex<Vec<CompletedPost>>>,
    next_post: u64,
}

struct PendingPost {
    ticket: u64,
    token: Arc<()>,
    revision: u64,
}
struct CompletedPost {
    node: NodeId,
    ticket: u64,
    response: Option<EmbeddedResponse>,
}

impl NestedNavigation {
    pub(super) fn post_pending(&self) -> bool {
        !self.posts.is_empty()
    }
    pub(super) fn post_completed(&self) -> bool {
        let mut completed = self.completed_posts.lock().unwrap();
        completed.retain(|result| {
            self.posts
                .get(&result.node)
                .is_some_and(|post| post.ticket == result.ticket)
        });
        !completed.is_empty()
    }

    /// Restart an activated declaration while retaining its fetched resource.
    pub(super) fn restart_declaration(&mut self, node: NodeId, revision: u64) -> u64 {
        self.history.forget_document(node);
        self.posts.remove(&node);
        self.revisions.insert(node, revision);
        let epoch = self.epochs.entry(node).or_default();
        *epoch = epoch.wrapping_add(1);
        *epoch
    }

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
        self.posts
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
        for mut navigation in outputs {
            let node = navigation.node;
            let current = if let Some(engine) = agent.as_ref() {
                self.current(&engine.host.doc.borrow(), node)
            } else {
                self.current(document, node)
            };
            if !current {
                continue;
            }
            // A later navigation supersedes an outstanding POST response.
            if navigation.output.request.is_some() {
                self.posts.remove(&node);
            }
            if navigation.output.request.is_none() {
                if let Some(ControlAction::Navigate {
                    request:
                        Submission::Post {
                            url,
                            content_type,
                            body,
                        },
                    target,
                }) = navigation.output.action.take()
                {
                    let allowed_target = target
                        .as_deref()
                        .is_none_or(|name| name.is_empty() || name.eq_ignore_ascii_case("_self"));
                    let Some(child) = children.slots.get(&node) else {
                        continue;
                    };
                    if allowed_target
                        && child.scripts.forms_allowed
                        && Arc::ptr_eq(&child.token, &navigation.token)
                        && embedded::allowed_from(security_url, &url)
                        && embedded::allowed_from(&child.security_url, &url)
                    {
                        let kind = EmbeddedKind::of(document, node).expect("current embedded node");
                        let revision = kind.revision(document, node);
                        self.next_post = self.next_post.wrapping_add(1);
                        let ticket = self.next_post;
                        self.posts.insert(
                            node,
                            PendingPost {
                                ticket,
                                token: navigation.token.clone(),
                                revision,
                            },
                        );
                        let completed = self.completed_posts.clone();
                        let security_url = security_url.to_owned();
                        crate::spawn_worker(move || {
                            let response = crate::post_navigation(&url, &content_type, &body)
                                .ok()
                                .and_then(|response| {
                                    if matches!(response.status, 204 | 205)
                                        || kind == EmbeddedKind::Object
                                            && !(200..300).contains(&response.status)
                                        || !embedded::allowed_from(
                                            &security_url,
                                            &response.final_url.to_string(),
                                        )
                                    {
                                        return None;
                                    }
                                    Some(EmbeddedResponse::from_fetch(response, "text/html"))
                                });
                            completed.lock().unwrap().push(CompletedPost {
                                node,
                                ticket,
                                response,
                            });
                        });
                    }
                }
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
                        let same_url = url == *current;
                        self.history.commit_fragment(node, url.clone(), update);
                        let activated = self.commit_same_document(
                            children,
                            node,
                            &navigation.token,
                            url,
                            false,
                            agent.as_deref_mut(),
                        );
                        changed |= !same_url || activated;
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
        let completed = std::mem::take(&mut *self.completed_posts.lock().unwrap());
        for result in completed {
            let Some(pending) = self.posts.get(&result.node) else {
                continue;
            };
            if pending.ticket != result.ticket {
                continue;
            }
            let Some(child) = children.slots.get(&result.node) else {
                self.posts.remove(&result.node);
                continue;
            };
            let current = if let Some(engine) = agent.as_ref() {
                let doc = engine.host.doc.borrow();
                self.current(&doc, result.node)
                    && EmbeddedKind::of(&doc, result.node)
                        .is_some_and(|kind| kind.revision(&doc, result.node) == pending.revision)
            } else {
                self.current(document, result.node)
                    && EmbeddedKind::of(document, result.node).is_some_and(|kind| {
                        kind.revision(document, result.node) == pending.revision
                    })
            };
            let token_matches = Arc::ptr_eq(&child.token, &pending.token);
            let child_security = child.security_url.clone();
            self.posts.remove(&result.node);
            let Some(response) = result.response else {
                continue;
            };
            if !current || !token_matches || !embedded::allowed_from(&child_security, &response.url)
            {
                continue;
            }
            let Some(kind) = EmbeddedKind::of(document, result.node) else {
                continue;
            };
            if let Some(entry) =
                embedded::load_nested_post_response(document, security_url, kind, &response)
            {
                self.begin_document(result.node, Update::Push, entry);
                changed = true;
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
    ) -> bool {
        let Some(child) = children.slots.get_mut(&node) else {
            return false;
        };
        let same_url = child.committed_url == url;
        let update_fragment_target =
            !traversal || super::fragment(&child.committed_url) != super::fragment(&url);
        let changed = children.commit_fragment(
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
        if update_fragment_target && (!same_url || changed) {
            if let Some(child) = children.slots.get_mut(&node) {
                child.nested_scroll_offset = None;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_tickets_reject_superseded_and_disconnected_sources() {
        let mut doc = donnatella_html::parse("<object id=o data=/first></object>");
        let node = doc.get_element_by_id("o").unwrap();
        let revision = EmbeddedKind::Object.revision(&doc, node);
        let mut navigation = NestedNavigation::default();
        navigation.revisions.insert(node, revision);
        navigation.posts.insert(
            node,
            PendingPost {
                ticket: 2,
                token: Arc::new(()),
                revision,
            },
        );
        navigation
            .completed_posts
            .lock()
            .unwrap()
            .push(CompletedPost {
                node,
                ticket: 1,
                response: None,
            });
        assert!(
            !navigation.post_completed(),
            "an older request cannot wake or replace the newer request"
        );
        navigation
            .completed_posts
            .lock()
            .unwrap()
            .push(CompletedPost {
                node,
                ticket: 2,
                response: None,
            });
        assert!(navigation.post_completed());
        doc.set_attribute(node, "data", "/replacement");
        navigation.retain_sources(&doc);
        assert!(!navigation.post_pending());
        assert!(
            !navigation.post_completed(),
            "a changed source discards its queued response"
        );
    }
}
