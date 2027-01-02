//! Navigation and session history scoped to one containing child document.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, NavigationRequest};

use super::{Child, ChildDocuments, Navigation};
use crate::child_events::RoutedExternalNavigation;
use crate::child_history::{Commit, Entry, Histories, Update};
use crate::embedded::{
    self, EmbeddedDocument, EmbeddedKind, EmbeddedResponse, LiveSource, ObjectResourceCache,
};
use crate::frames::InlineTarget;
use crate::{ControlAction, Submission};

#[derive(Default)]
pub(super) struct NestedNavigation {
    pub(super) history: Histories,
    pub(super) epochs: HashMap<NodeId, u64>,
    sources: HashMap<NodeId, LiveSource>,
    context_names: HashMap<NodeId, Option<String>>,
    parent_request: Option<ParentRequest>,
    validation: Option<crate::child_events::NestedValidation>,
    external: Vec<RoutedExternalNavigation>,
    posts: HashMap<NodeId, PendingPost>,
    completed_posts: Arc<Mutex<Vec<CompletedPost>>>,
    next_post: u64,
}

struct ParentRequest {
    node: NodeId,
    token: Arc<()>,
    payload: ParentPayload,
}

pub(super) enum ParentPayload {
    Get(NavigationRequest, Option<crate::refresh_referrer::RefreshReferrer>),
    Post(super::ParentPost),
}

struct PendingPost {
    ticket: u64,
    token: Arc<()>,
    owner: LiveSource,
    source: Option<PostSource>,
}
enum PostSource {
    Descendant(super::ParentPostSource),
    Sibling(super::ParentPostSource),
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
        self.sources.insert(node, LiveSource::Resource(EmbeddedKind::Object, revision));
        let epoch = self.epochs.entry(node).or_default();
        *epoch = epoch.wrapping_add(1);
        *epoch
    }

    pub(super) fn has_documents(&self) -> bool {
        !self.sources.is_empty()
    }

    pub(super) fn context_name<'a>(&'a self, document: &'a Document, node: NodeId) -> Option<&'a str> {
        if document.is_frame_element(node) {
            document.frame_target_name(node).filter(|name| !name.is_empty() && !name.starts_with('_'))
        } else {
            self.context_names.get(&node).and_then(Option::as_deref)
        }
    }

    pub(super) fn has_pending_output(&self) -> bool {
        self.parent_request.is_some() || self.validation.is_some() || !self.external.is_empty()
    }

    pub(super) fn take_external(&mut self, document: &Document, children: &ChildDocuments) -> Vec<RoutedExternalNavigation> {
        let mut pending = std::mem::take(&mut self.external);
        pending.retain(|entry| {
            let Some(hop) = entry.path.first() else { return false };
            self.current(document, hop.node) && hop.matches(document)
                && children.slots.get(&hop.node).is_some_and(|child| Arc::ptr_eq(&child.token, &hop.token))
        });
        pending
    }

    pub(super) fn take_validation(&mut self, document: &Document, children: &ChildDocuments) -> Option<crate::child_events::NestedValidation> {
        let validation = self.validation.take()?;
        let hop = validation.path.first()?;
        (self.current(document, hop.node) && hop.matches(document)
            && children.slots.get(&hop.node).is_some_and(|child| Arc::ptr_eq(&child.token, &hop.token)))
            .then_some(validation)
    }

    pub(super) fn queue_parent_request(&mut self, node: NodeId, token: Arc<()>, request: NavigationRequest, referrer: Option<crate::refresh_referrer::RefreshReferrer>) {
        self.parent_request = Some(ParentRequest { node, token, payload: ParentPayload::Get(request, referrer) });
    }

    pub(super) fn take_parent_request(&mut self, document: &Document, children: &ChildDocuments) -> Option<ParentPayload> {
        let pending = self.parent_request.take()?;
        (self.current(document, pending.node) && children.slots.get(&pending.node)
            .is_some_and(|child| Arc::ptr_eq(&child.token, &pending.token))).then_some(pending.payload)
    }

    pub(super) fn current(&self, parent: &Document, node: NodeId) -> bool {
        self.sources.get(&node).is_some_and(|source| source.matches(parent, node))
    }

    pub(super) fn retain_sources(&mut self, document: &Document) {
        self.sources.retain(|&node, source| {
            if !source.matches(document, node) {
                return false;
            }
            let Some(host) = InlineTarget::from_document(document, node) else {
                return false;
            };
            self.history.rebind(node, host);
            true
        });
        self.context_names.retain(|node, _| self.sources.contains_key(node));
        self.history.retain_nodes(|node| self.sources.contains_key(&node));
        self.epochs.retain(|node, _| self.sources.contains_key(&node));
        self.posts.retain(|node, _| self.sources.contains_key(&node));
    }

    pub(super) fn publish(
        &mut self,
        display: &EmbeddedDocument,
        children: &mut ChildDocuments,
        mut agent: Option<&mut JsEngine>,
    ) -> Vec<NodeId> {
        let mut loads = Vec::new();
        self.sources
            .retain(|node, _| display.nested.contains_key(node));
        self.history
            .retain_nodes(|node| self.sources.contains_key(&node));
        self.epochs
            .retain(|node, _| self.sources.contains_key(node));
        for (&node, child) in &display.nested {
            let Some(source) = LiveSource::of(&display.document, node) else {
                continue;
            };
            let Some(entry) = &child.history_entry else {
                continue;
            };
            let Some(host) = InlineTarget::from_document(&display.document, node) else {
                continue;
            };
            self.context_names.entry(node).or_insert_with(|| {
                super::nested_input::current_context_name(&display.document, node)
            });
            let frame = source.is_frame();
            self.sources.insert(node, source);
            if let Some(expected) = self.history.pending_response(node) {
                if child.load_pending || !Arc::ptr_eq(&expected.response, &entry.response) {
                    continue;
                }
                if !frame { loads.push(node); }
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
        containing_name: Option<&str>,
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        cache: &ObjectResourceCache,
        mut agent: Option<&mut JsEngine>,
    ) -> bool {
        self.retain_sources(document);
        // A script can navigate away while a resource blocks its document's
        // load. Retain the usual layout-before-navigation order otherwise.
        let scripted_parent = agent.is_some();
        let loading: std::collections::HashSet<_> = children.slots.iter().filter_map(|(&node, child)| {
            child.pending_window_load.then_some(node)
        }).collect();
        let outputs = children.take_navigations(
            |node, _| {
                self.sources.contains_key(&node)
                    && (!scripted_parent || !cache.completion_pending(node) || loading.contains(&node))
            },
            agent.as_deref_mut(),
        );
        self.apply_outputs(children, document, security_url, containing_name, fetch, outputs, agent)
    }

    fn route_external_navigation(&mut self, document: &Document, child: &Child, navigation: &mut Navigation) -> bool {
        let target = match navigation.output.action.as_ref() {
            Some(ControlAction::FollowLink(link)) => link.target.as_deref(),
            Some(ControlAction::Navigate { target, .. }) => target.as_deref(),
            _ => None,
        };
        let own = super::nested_input::external_destination(target).and_then(|_| {
            match navigation.output.action.take()? {
                ControlAction::FollowLink(link) => super::nested_input::scripted_external_link(
                    &link, navigation.node, &child.security_url, child.scripts.link_policy,
                ),
                ControlAction::Navigate { request, target, user_activation } => super::nested_input::external_form(
                    request, target.as_deref(), navigation.node, &child.security_url, child.scripts, user_activation,
                ),
                _ => None,
            }
        });
        let pending = &mut navigation.output.nested_external;
        if own.is_none() && pending.is_empty() {
            return false;
        }
        let Some(hop) = embedded::LiveHop::from_runtime(document, navigation.node, navigation.token.clone()) else {
            return false;
        };
        self.external.extend(pending.drain(..).map(|mut entry| {
            entry.path.insert(0, hop.clone());
            entry
        }));
        if let Some(navigation) = own {
            self.external.push(RoutedExternalNavigation { path: vec![hop], navigation });
        }
        true
    }

    pub(super) fn apply_outputs(
        &mut self,
        children: &mut ChildDocuments,
        document: &Document,
        security_url: &str,
        containing_name: Option<&str>,
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        outputs: impl IntoIterator<Item = super::Navigation>,
        mut agent: Option<&mut JsEngine>,
    ) -> bool {
        let _policy = crate::DocumentPolicy::enter(security_url);
        let _csp = crate::DocumentPolicy::with_csp(&document.policy);
        let mut changed = false;
        for mut navigation in outputs {
            let node = navigation.node;
            let current = if let Some(engine) = agent.as_ref() {
                self.current(&engine.host.doc.borrow(), node)
            } else {
                self.current(document, node)
            };
            if !current
                || !children
                    .slots
                    .get(&node)
                    .is_some_and(|child| Arc::ptr_eq(&child.token, &navigation.token))
            {
                continue;
            }
            if navigation.output.request.is_none() && matches!(&navigation.output.action,
                Some(ControlAction::Validation { .. } | ControlAction::NestedValidation(_))) {
                let action = navigation.output.action.take().expect("validation action checked");
                let current_doc = agent.as_ref().map_or_else(|| document.clone(), |engine| engine.host.doc.borrow().clone());
                if let Some(hop) = crate::embedded::LiveHop::from_runtime(&current_doc, node, navigation.token.clone()) {
                    let validation = match action {
                        ControlAction::Validation { node } => navigation.output.validation_snapshot.take()
                            .map(|(revision, document, stamp)| crate::child_events::NestedValidation { path: vec![hop], node, revision, document, stamp }),
                        ControlAction::NestedValidation(mut validation) => {
                            validation.path.insert(0, hop);
                            Some(validation)
                        }
                        _ => None,
                    };
                    if validation.is_some() { self.validation = validation; changed = true; }
                }
            }
            if navigation.output.request.is_none() {
                let child = &children.slots[&node];
                changed |= if let Some(engine) = agent.as_ref() {
                    self.route_external_navigation(&engine.host.doc.borrow(), child, &mut navigation)
                } else {
                    self.route_external_navigation(document, child, &mut navigation)
                };
            }
            let mut post_source = None;
            if navigation.output.request.is_none() && navigation.output.action.is_none() {
                if let Some(post) = navigation.output.parent_post.take() {
                    post_source = Some(post.source);
                    navigation.output.action = Some(ControlAction::Navigate { request: post.request, target: None, user_activation: false });
                }
            }
            let sibling = navigation.output.request.is_none().then(|| {
                let action = navigation.output.action.as_ref()?;
                let resolve = |doc: &Document| {
                    super::nested_targets::sibling_target(
                        self, children, doc, node, security_url, containing_name, action,
                    )
                };
                if let Some(engine) = agent.as_ref() {
                    resolve(&engine.host.doc.borrow())
                } else {
                    resolve(document)
                }
            }).flatten();
            let destination = sibling.as_ref().map_or(node, |target| target.node);
            let destination_token = sibling.as_ref().map_or(&navigation.token, |target| &target.token);
            let source_name = if let Some(engine) = agent.as_ref() {
                self.context_name(&engine.host.doc.borrow(), node).map(str::to_owned)
            } else {
                self.context_name(document, node).map(str::to_owned)
            };
            let context_name = sibling.as_ref().map(|target| target.name.as_str()).or(source_name.as_deref());
            // Scripted links and GET forms may originate in a timer or job
            // instead of a native interaction. Use the same leaf policy.
            if navigation.output.request.is_none() {
                let is_get = matches!(
                    &navigation.output.action,
                    Some(
                        ControlAction::FollowLink(_)
                            | ControlAction::Navigate {
                                request: Submission::Get { .. },
                                ..
                            }
                    )
                );
                if is_get {
                    let Some((action, child)) = navigation
                        .output
                        .action
                        .take()
                        .zip(children.slots.get_mut(&node))
                    else {
                        continue;
                    };
                    let effect = crate::child_events::Effect::Control(action);
                    let form_referrer = super::nested_input::form_navigation_policy(&effect).cloned()
                        .map(crate::refresh_referrer::RefreshReferrer::for_form);
                    let (request, parent) = child.document.with_engine(agent.as_deref_mut(), |engine| {
                        (super::nested_input::default_request(
                            &effect, &engine.host, engine.navigation_initiator(), &child.security_url,
                            child.scripts.forms_allowed, context_name,
                        ), super::nested_input::parent_request(
                            &effect, &engine.host, engine.navigation_initiator(), &child.security_url,
                            child.scripts.forms_allowed, child.scripts.link_policy,
                            source_name.as_deref(), containing_name,
                        ))
                    }).unwrap_or((None, None));
                    navigation.output.request = request;
                    if navigation.output.request.is_some() {
                        navigation.output.refresh_referrer = form_referrer.clone();
                    }
                    if let Some(parent) = parent {
                        let allowed = matches!(&parent, NavigationRequest::Load { url, .. }
                            if embedded::allowed_from(security_url, url));
                        if allowed {
                            self.queue_parent_request(node, navigation.token.clone(), parent, form_referrer);
                            changed = true;
                        }
                    }
                }
            }
            // A later navigation supersedes an outstanding POST response.
            if navigation.output.request.is_some() {
                self.posts.remove(&destination);
            }
            if navigation.output.request.is_none() {
                if let Some(ControlAction::Navigate {
                    request:
                        Submission::Post {
                            form_policy,
                            url,
                            content_type,
                            body,
                        },
                    target,
                    ..
                }) = navigation.output.action.take()
                {
                    let allowed_target = super::nested_input::targets_current_context(
                        target.as_deref(), context_name,
                    );
                    let destination_allowed = children.slots.get(&destination)
                        .is_some_and(|target| embedded::allowed_from(&target.security_url, &url));
                    let Some(child) = children.slots.get_mut(&node) else {
                        continue;
                    };
                    if post_source.as_ref().is_some_and(|source| !child.parent_post_source_is_current(source, agent.as_deref_mut())) {
                        continue;
                    }
                    let parent_target = super::nested_targets::targets_parent_context(
                        target.as_deref(), source_name.as_deref(), containing_name,
                    );
                    let Some(initiator) = self.sources.get(&node) else { continue };
                    let Some(owner) = self.sources.get(&destination).cloned() else { continue };
                    if parent_target && child.scripts.forms_allowed
                        && child.scripts.link_policy == crate::page_runtime::LinkPolicy::Unrestricted
                        && embedded::allowed_from(security_url, &url)
                        && embedded::allowed_from(&child.security_url, &url)
                    {
                        let post = super::ParentPost {
                            request: Submission::Post { url, content_type, body, form_policy },
                            source: super::ParentPostSource {
                                node, token: navigation.token.clone(), owner: initiator.clone(), security_url: child.security_url.clone(),
                            },
                        };
                        self.parent_request = Some(ParentRequest { node, token: navigation.token.clone(), payload: ParentPayload::Post(post) });
                        changed = true;
                    } else if allowed_target
                        && child.scripts.forms_allowed
                        && embedded::allowed_from(security_url, &url)
                        && embedded::allowed_from(&child.security_url, &url)
                        && destination_allowed
                    {
                        let directive = embedded::navigation_directive(document, destination);
                        if !document.policy.allows(directive, &url) {
                            continue;
                        }
                        let reject_http_error = matches!(owner, LiveSource::Resource(EmbeddedKind::Object, _));
                        let source = if sibling.is_some() {
                            Some(PostSource::Sibling(super::ParentPostSource {
                                node,
                                token: navigation.token.clone(),
                                owner: initiator.clone(),
                                security_url: child.security_url.clone(),
                            }))
                        } else {
                            post_source.map(PostSource::Descendant)
                        };
                        self.next_post = self.next_post.wrapping_add(1);
                        let ticket = self.next_post;
                        self.posts.insert(
                            destination,
                            PendingPost {
                                ticket,
                                token: destination_token.clone(),
                                owner,
                                source,
                            },
                        );
                        let completed = self.completed_posts.clone();
                        let security_url = security_url.to_owned();
                        let mut client = crate::page_client();
                        client.policy = client.policy.for_document(&security_url).for_document(&child.security_url).with_csp(&document.policy).destination(directive);
                        if let Some(form_policy) = &form_policy {
                            client.policy = client.policy.with_form_action(form_policy);
                        }
                        crate::spawn_worker(move || {
                            let response = donnatella_net::post_with(&client, &url, &content_type, &body)
                                .ok()
                                .and_then(|response| {
                                    if matches!(response.status, 204 | 205)
                                        || reject_http_error && !(200..300).contains(&response.status)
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
                                node: destination,
                                ticket,
                                response,
                            });
                        });
                    }
                }
            }
            if let Some((edit, _)) = navigation.output.edits.last() {
                if let Some(child) = children.slots.get_mut(&node) {
                    child.committed_url.clone_from(&edit.url);
                }
            }
            for edit in navigation.output.edits {
                self.history.edit(node, edit);
                changed = true;
            }
            for (index, mode) in navigation.output.scroll_updates {
                self.history.update_scroll_restoration(node, index, mode);
            }
            let Some(request) = navigation.output.request else {
                continue;
            };
            let node = destination;
            let child = children.slots.get_mut(&node).expect("validated navigation destination");
            self.history.save_viewport_offset(node, child.viewport_offset);
            if let Some(regions) = child.history_regions(agent.as_deref_mut()) {
                self.history.save_element_scroll(node, regions);
            }
            match request {
                NavigationRequest::Reload => {
                    let Some((_, current, _)) = self.history.traversal(node, 0) else {
                        continue;
                    };
                    if current.is_srcdoc() {
                        self.begin_document(node, Update::Reload, current);
                        changed = true;
                        continue;
                    }
                    let child = &children.slots[&node];
                    let directive = embedded::navigation_directive(document, node);
                    let reload_client = children.image_client.as_ref().map(|client| {
                        let mut client = navigation.output.refresh_referrer.as_ref().map_or_else(
                            || donnatella_net::Client { referer: Some(current.url.clone()), ..client.clone() },
                            |referrer| referrer.client(client),
                        );
                        client.policy = client.policy.with_csp(&document.policy).destination(directive);
                        client
                    });
                    if let Some(entry) = reload_entry(
                        document,
                        security_url,
                        &child.security_url,
                        directive,
                        current,
                        reload_client.as_ref(),
                        fetch,
                    ) {
                        self.begin_document(node, Update::Reload, entry);
                        changed = true;
                    }
                }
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
                    if replace && current == &url {
                        if let Some((_, inline, _)) = self.history.traversal(node, 0).filter(|(_, entry, _)| entry.is_srcdoc()) {
                            self.begin_document(node, Update::Replace, inline);
                            changed = true;
                            continue;
                        }
                    }
                    if url.contains('#') && crate::fragment::same_document(current, &url) {
                        let same_url = url == *current;
                        self.history.commit_fragment(node, url.clone(), update);
                        let activated = self.commit_same_document(
                            children,
                            node,
                            destination_token,
                            url,
                            false,
                            None,
                            agent.as_deref_mut(),
                        );
                        changed |= !same_url || activated;
                    } else if let Some(entry) = embedded::load_nested_navigation(
                        document,
                        security_url,
                        embedded::navigation_directive(document, node),
                        url,
                        initiator,
                        child.scripts.enabled,
                        &|url| {
                            let directive = embedded::navigation_directive(document, node);
                            let response = if let Some(referrer) = navigation.output.refresh_referrer.as_ref() {
                                referrer.fetch_navigation(url, directive, children.image_client.is_some(), fetch)
                            } else if children.image_client.is_some() && embedded::is_http_url(url) && directive == "object-src" {
                                crate::fetch_kind(url, directive).map(|response| EmbeddedResponse::from_fetch(response, "text/html"))
                            } else {
                                fetch(url)
                            }?;
                            sibling.as_ref().is_none_or(|target| target.allows(&response.url)).then_some(response)
                        },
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
                    if same_response {
                        let viewport = if entry.scroll_restoration == donnatella_js::HistoryScrollRestoration::Manual {
                            children.slots[&node].viewport_offset
                        } else {
                            entry.restored_viewport()
                        };
                        self.history.commit_fragment(
                            node,
                            entry.url.clone(),
                            Update::Traverse(index),
                        );
                        self.commit_same_document(
                            children,
                            node,
                            destination_token,
                            entry.url.clone(),
                            true,
                            entry.restored_regions(),
                            agent.as_deref_mut(),
                        );
                        if let Some(child) = children.slots.get_mut(&node) {
                            child.viewport_offset = viewport;
                        }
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
            let source_current = match &pending.source {
                Some(PostSource::Descendant(source)) => children.slots.get_mut(&result.node)
                    .is_some_and(|child| child.parent_post_source_is_current(source, agent.as_deref_mut())),
                Some(PostSource::Sibling(source)) => {
                    let current = |doc: &Document| self.current(doc, source.node)
                        && source.owner.matches(doc, source.node);
                    let source_current = if let Some(engine) = agent.as_ref() {
                        current(&engine.host.doc.borrow())
                    } else {
                        current(document)
                    };
                    source_current && children.slots.get(&source.node)
                        .is_some_and(|child| Arc::ptr_eq(&child.token, &source.token))
                }
                None => true,
            };
            let source_security = pending.source.as_ref().map(|source| match source {
                PostSource::Descendant(source) | PostSource::Sibling(source) => source.security_url.clone(),
            });
            let Some(child) = children.slots.get(&result.node) else {
                self.posts.remove(&result.node);
                continue;
            };
            let current = |doc: &Document| self.current(doc, result.node) && pending.owner.matches(doc, result.node);
            let owner_current = if let Some(engine) = agent.as_ref() {
                current(&engine.host.doc.borrow())
            } else {
                current(document)
            };
            let token_matches = Arc::ptr_eq(&child.token, &pending.token);
            let child_security = child.security_url.clone();
            let viewport_offset = child.viewport_offset;
            let scripts = child.scripts;
            let owner = pending.owner.clone();
            self.posts.remove(&result.node);
            let Some(response) = result.response else {
                continue;
            };
            if !owner_current || !token_matches || !source_current
                || !embedded::allowed_from(&child_security, &response.url)
                || source_security.as_deref().is_some_and(|source| !embedded::allowed_from(source, &response.url))
            {
                continue;
            }
            let entry = match owner {
                LiveSource::Resource(kind, _) => embedded::load_nested_post_response(document, security_url, kind, &response),
                LiveSource::Frame(_) => embedded::frame_history_response(
                    document, result.node, response, scripts, false,
                ),
            };
            if let Some(entry) = entry {
                self.history.save_viewport_offset(result.node, viewport_offset);
                if let Some(regions) = children.slots.get_mut(&result.node)
                    .and_then(|child| child.history_regions(agent.as_deref_mut()))
                {
                    self.history.save_element_scroll(result.node, regions);
                }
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
        restored_regions: Option<Arc<crate::history_regions::ScrollRegions>>,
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
                restored_regions,
            },
            agent,
        );
        if update_fragment_target && (!same_url || changed) {
            if let Some(child) = children.slots.get_mut(&node) {
                child.viewport_offset = None;
            }
        }
        changed
    }
}

pub(crate) fn reload_entry(
    parent: &Document,
    parent_security: &str,
    child_security: &str,
    destination: &'static str,
    current: Entry,
    client: Option<&donnatella_net::Client>,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
) -> Option<Entry> {
    if !parent.policy.allows(destination, &current.url) { return None; }
    let response = reload_response(parent_security, child_security, &current, client, fetch)?;
    embedded::load_nested_navigation(
        parent,
        parent_security,
        destination,
        response.url.clone(),
        None,
        current.response.document.scripting_enabled,
        &|_| Some(response.clone()),
    )
    .map(|mut entry| {
        entry.viewport_offset = current.viewport_offset;
        entry.element_scroll = current.element_scroll;
        entry
    })
}

pub(crate) fn reload_response(
    parent_security: &str,
    child_security: &str,
    current: &Entry,
    client: Option<&donnatella_net::Client>,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
) -> Option<EmbeddedResponse> {
    let allowed = |url: &str| {
        embedded::is_http_url(url)
            && embedded::allowed_from(parent_security, url)
            && embedded::allowed_from(child_security, url)
    };
    if !current.response.network_get || !allowed(&current.url) {
        return None;
    }

    let mut requested = donnatella_net::Url::parse(&current.url).ok()?;
    let fragment = requested.fragment.take();
    let url = requested.to_string();
    let mut response = if let Some(client) = client {
        let client = donnatella_net::Client { revalidate: true, ..client.clone() };
        let response = donnatella_net::fetch_http_with(&client, &url).ok()?;
        if !(200..300).contains(&response.status) || matches!(response.status, 204 | 205) {
            return None;
        }
        EmbeddedResponse::from_fetch(response, "text/html")
    } else {
        fetch(&url)?
    };
    if !allowed(&response.url) {
        return None;
    }
    let mut final_url = donnatella_net::Url::parse(&response.url).ok()?;
    if final_url.fragment.is_none() {
        final_url.fragment = fragment;
    }
    response.url = final_url.to_string();
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_get_checks_form_policy_at_redirects_without_an_image_client() {
        let (start, finish, referrer, server) = super::super::form_redirect_server();
        let parent_url = start.as_str();
        let mut doc = donnatella_html::parse("<iframe id=child></iframe>");
        doc.set_url(Some(parent_url.into()));
        let node = doc.get_element_by_id("child").unwrap();
        let mut navigation = NestedNavigation::default();
        navigation.sources.insert(node, LiveSource::of(&doc, node).unwrap());
        let mut children = ChildDocuments::default();
        let token = children.render(
            node, 0, super::super::Source::Inline { markup: "<p>Initial</p>", inherited_base: parent_url },
            parent_url, None, super::super::ScriptSettings::for_frame(false, None),
            [160, 100], (None, None), &|_| None, &|_| None,
        ).unwrap().document_token;
        let mut navigate = |url: &str| {
            navigation.apply_outputs(
                &mut children, &doc, parent_url, None,
                &|_| panic!("form bypassed policy-aware fetch"),
                [super::super::Navigation {
                    node,
                    token: token.clone(),
                    output: super::super::HistoryOutput {
                        request: Some(NavigationRequest::Load { url: url.into(), replace: false, initiator: None }),
                        refresh_referrer: Some(referrer.clone()),
                        ..Default::default()
                    },
                }],
                None,
            )
        };

        assert!(!navigate(&start));
        assert!(navigate(&finish));
        server.join().unwrap();
    }

    #[test]
    fn reload_skips_post_resubmission_and_rejects_non_http_redirects() {
        let url = "https://example.test/document";
        let make_response = |url: &str| EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: url.to_owned(),
            content_type: "text/html".into(),
            body: b"<p>Loaded</p>".to_vec(),
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
        };
        let parent = donnatella_html::parse("<object data=/document></object>");
        let posted = embedded::load_nested_post_response(
            &parent,
            url,
            EmbeddedKind::Object,
            &make_response(url),
        )
        .unwrap();
        assert!(reload_entry(&parent, url, url, "frame-src", posted, None, &|_| {
            panic!("a POST response cannot issue a reload GET")
        })
        .is_none());

        let loaded = embedded::load_nested_navigation(&parent, url, "frame-src", url.to_owned(), None, true, &|url| {
            Some(make_response(url))
        })
        .unwrap();
        assert!(
            reload_entry(&parent, url, "about:blank", "frame-src", loaded, None, &|_| {
                Some(make_response("file:///sandboxed"))
            })
            .is_none()
        );
    }

    #[test]
    fn target_name_is_retained_for_the_live_nested_context() {
        let mut doc = donnatella_html::parse("<object id=o name=original data=/first></object>");
        let node = doc.get_element_by_id("o").unwrap();
        let mut navigation = NestedNavigation::default();
        navigation.context_names.insert(node, Some("original".into()));
        navigation.sources.insert(node, LiveSource::of(&doc, node).unwrap());
        doc.set_attribute(node, "name", "new-name");
        navigation.retain_sources(&doc);
        assert_eq!(navigation.context_name(&doc, node), Some("original"));
        let parent = doc.parent(node).unwrap();
        doc.remove_child(parent, node);
        doc.append_child(parent, node);
        navigation.retain_sources(&doc);
        assert_eq!(navigation.context_name(&doc, node), None);
    }

    #[test]
    fn parent_request_rejects_missing_or_replaced_leaf() {
        let doc = donnatella_html::parse("<object id=o data=/first></object>");
        let node = doc.get_element_by_id("o").unwrap();
        let mut navigation = NestedNavigation::default();
        navigation.sources.insert(node, LiveSource::of(&doc, node).unwrap());
        navigation.queue_parent_request(node, Arc::new(()), NavigationRequest::Load {
            url: "https://example.test/next".into(), replace: false, initiator: None,
        }, None);
        assert!(navigation.take_parent_request(&doc, &ChildDocuments::default()).is_none());
        assert!(!navigation.has_pending_output());
    }

    #[test]
    fn reserved_link_output_requires_the_current_child_document() {
        let mut doc = donnatella_html::parse("<iframe id=child src=/first></iframe>");
        let node = doc.get_element_by_id("child").unwrap();
        let url = "https://example.test/first";
        let mut navigation = NestedNavigation::default();
        navigation.sources.insert(node, LiveSource::of(&doc, node).unwrap());
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments, epoch| {
            children.render(
                node, epoch, super::super::Source::Inline { markup: "<p>child", inherited_base: url },
                url, None, super::super::ScriptSettings::for_frame(false, None), [160, 100],
                (None, None), &|_| None, &|_| None,
            ).unwrap().document_token
        };
        let first = render(&mut children, 0);
        let queued = |document: &Document, token: Arc<()>| RoutedExternalNavigation {
            path: vec![embedded::LiveHop::from_runtime(document, node, token).unwrap()],
            navigation: crate::child_events::ExternalNavigation {
                policy: crate::page_runtime::LinkPolicy::Unrestricted,
                request: Submission::Get { form_policy: None, url: url.into() },
                destination: crate::frames::Target::Top,
            },
        };
        navigation.external.push(queued(&doc, first.clone()));
        assert!(navigation.has_pending_output());
        assert_eq!(navigation.take_external(&doc, &children).len(), 1);

        navigation.external.push(queued(&doc, first.clone()));
        let current = render(&mut children, 1);
        assert!(!Arc::ptr_eq(&first, &current));
        assert!(navigation.take_external(&doc, &children).is_empty());

        navigation.external.push(queued(&doc, current));
        doc.set_attribute(node, "sandbox", "allow-scripts");
        assert!(navigation.take_external(&doc, &children).is_empty());
        assert!(!navigation.has_pending_output());
    }

    #[test]
    fn post_tickets_reject_superseded_and_disconnected_sources() {
        let mut doc = donnatella_html::parse("<object id=o data=/first></object>");
        let node = doc.get_element_by_id("o").unwrap();
        let revision = EmbeddedKind::Object.revision(&doc, node);
        let mut navigation = NestedNavigation::default();
        navigation.sources.insert(node, LiveSource::Resource(EmbeddedKind::Object, revision));
        navigation.posts.insert(
            node,
            PendingPost {
                ticket: 2,
                token: Arc::new(()),
                owner: LiveSource::Resource(EmbeddedKind::Object, revision),
                source: None,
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
