//! Live documents for the iframe and frame slots owned by one page worker.
//! Boa contexts stay on that worker alongside the parent context.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use donnatella_dom::{DOCUMENT_NODE, Document, NodeId};
use donnatella_js::{JsEngine, NavigationRequest, UiEvent};

use crate::embedded::{self, EmbeddedDocument, EmbeddedResponse, ObjectSource};
use crate::{child_events, child_history};

pub(crate) enum Source<'a> {
    Blank,
    Inline {
        markup: &'a str,
        inherited_base: &'a str,
    },
    Url(&'a str),
    Posted(&'a EmbeddedResponse),
    Object(&'a ObjectSource),
    History(&'a child_history::Entry),
}

#[derive(PartialEq, Eq)]
enum SourceKey {
    Blank,
    Inline(String),
    Url(String),
    Posted,
    Object(u64),
    History,
}

impl From<&Source<'_>> for SourceKey {
    fn from(source: &Source<'_>) -> Self {
        match source {
            Source::Blank => Self::Blank,
            Source::Inline { markup, .. } => Self::Inline((*markup).to_owned()),
            Source::Url(url) => Self::Url((*url).to_owned()),
            Source::Posted(_) => Self::Posted,
            Source::Object(source) => Self::Object(source.revision),
            Source::History(_) => Self::History,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScriptSettings {
    pub(crate) enabled: bool,
    pub(crate) opaque_origin: bool,
}

#[derive(PartialEq, Eq)]
struct ChildKey {
    epoch: u64,
    source: SourceKey,
    scripts: ScriptSettings,
    parent_url: String,
}

struct Child {
    key: ChildKey,
    source: Arc<str>,
    history_response: Option<Arc<child_history::Response>>,
    document: ChildDocument,
    viewport: [u32; 2],
    /// Last URL accepted by the browser. The live DOM may already have a
    /// different hash when a script assigns Location.hash.
    committed_url: String,
    token: Arc<()>,
    events: child_events::State,
}

enum ChildDocument {
    Static(Document),
    Scripted(JsEngine),
}

impl ChildDocument {
    fn engine(&self) -> Option<&JsEngine> {
        match self {
            Self::Scripted(engine) => Some(engine),
            Self::Static(_) => None,
        }
    }

    fn engine_mut(&mut self) -> Option<&mut JsEngine> {
        match self {
            Self::Scripted(engine) => Some(engine),
            Self::Static(_) => None,
        }
    }
}

pub(crate) struct Navigation {
    pub(crate) node: NodeId,
    pub(crate) token: Arc<()>,
    pub(crate) request: NavigationRequest,
}

impl Child {
    fn new(
        key: ChildKey,
        source: Source<'_>,
        margins: (Option<&str>, Option<&str>),
        viewport: [u32; 2],
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        history_length: usize,
    ) -> Option<Self> {
        let (document, markup) = if let Source::History(entry) = source {
            if !embedded::allowed_from(&key.parent_url, &entry.url) {
                return None;
            }
            let mut document = entry.response.document.clone();
            document.set_url(Some(entry.url.clone()));
            (document, entry.response.markup.clone())
        } else if let Source::Object(source) = source {
            (source.document.clone(), source.markup.clone())
        } else {
            let parent = key.parent_url.as_str();
            let fetched;
            let response = match source {
                Source::Url(url) => {
                    if !embedded::allowed_from(parent, url) {
                        return None;
                    }
                    fetched = fetch(url)?;
                    Some(&fetched)
                }
                Source::Posted(response) => Some(response),
                _ => None,
            };
            let (markup, url, base, content_type): (Arc<str>, _, _, _) =
                if let Some(response) = response {
                    if !embedded::allowed_from(parent, &response.url) {
                        return None;
                    }
                    (
                        Arc::from(String::from_utf8_lossy(&response.body).as_ref()),
                        response.url.as_str(),
                        response.url.as_str(),
                        response.content_type.as_str(),
                    )
                } else if let Source::Inline {
                    markup,
                    inherited_base,
                } = source
                {
                    (Arc::from(markup), parent, inherited_base, "text/html")
                } else {
                    (
                        Arc::from("<!doctype html><html><body></body></html>"),
                        "about:blank",
                        "about:blank",
                        "text/html",
                    )
                };

            let document = embedded::parse_embedded_document(
                &markup,
                url,
                base,
                content_type,
                key.scripts.enabled,
                margins,
            );
            (document, markup)
        };
        let history_response = match source {
            Source::History(entry) => Some(entry.response.clone()),
            Source::Object(_) => None,
            _ => Some(Arc::new(child_history::Response {
                document: document.clone(),
                markup: markup.clone(),
            })),
        };
        let committed_url = document.url.clone().unwrap_or_default();
        let security_url = committed_url.clone();
        let engine = key
            .scripts
            .enabled
            .then(|| {
                JsEngine::for_embedded_document(
                    document.clone(),
                    Some(Rc::new(move |url| {
                        if !embedded::allowed_from(&security_url, url) {
                            return None;
                        }
                        let response = crate::fetch_url(url)?;
                        embedded::allowed_from(&security_url, &response.final_url.to_string())
                            .then_some(response.body)
                    })),
                    key.scripts.opaque_origin,
                )
                .ok()
            })
            .flatten();
        let document = if let Some(mut engine) = engine {
            if history_response.is_some() {
                engine.set_child_history_length(history_length);
            }
            engine.set_viewport(f64::from(viewport[0]), Some(f64::from(viewport[1])));
            let _ = engine.run_document_scripts();
            let _ = engine.pump_jobs();
            let _ = engine.dispatch_event(DOCUMENT_NODE, "DOMContentLoaded");
            let _ = engine.pump_jobs();
            let _ = engine.dispatch_event(DOCUMENT_NODE, "load");
            let _ = engine.pump_jobs();
            ChildDocument::Scripted(engine)
        } else {
            ChildDocument::Static(document)
        };
        Some(Self {
            key,
            source: markup,
            history_response,
            document,
            viewport,
            committed_url,
            token: Arc::default(),
            events: child_events::State::default(),
        })
    }

    fn take_navigation(&self) -> Option<NavigationRequest> {
        let engine = self.document.engine()?;
        let request = engine.take_navigation_request()?;
        let NavigationRequest::Load { url, .. } = &request else {
            return Some(request);
        };
        let doc = engine.host.doc.borrow();
        let security_url = if self.key.scripts.opaque_origin {
            "about:blank"
        } else {
            doc.url.as_deref()?
        };
        embedded::allowed_from(security_url, url).then_some(request)
    }

    fn snapshot(&mut self, viewport: [u32; 2], margins: (Option<&str>, Option<&str>)) -> Document {
        let mut document = match &mut self.document {
            ChildDocument::Scripted(engine) => {
                if self.viewport != viewport {
                    engine.set_viewport(f64::from(viewport[0]), Some(f64::from(viewport[1])));
                    let _ =
                        engine.dispatch_ui_event(DOCUMENT_NODE, UiEvent::notification("resize"));
                }
                let _ = engine.pump_timers_until_quiet(50);
                let _ = engine.pump_animation_frame();
                report(engine);
                engine.take_dirty();
                self.events.sync_script_values(engine);
                engine.host.doc.borrow().clone()
            }
            ChildDocument::Static(document) => document.clone(),
        };
        self.viewport = viewport;
        document.container_frame_margin_width = margins.0.map(str::to_owned);
        document.container_frame_margin_height = margins.1.map(str::to_owned);
        document
    }
}

fn fragment(url: &str) -> Option<&str> {
    url.split_once('#').map(|(_, fragment)| fragment)
}

fn report(engine: &JsEngine) {
    let console = engine.host.take_console();
    if !console.is_empty() {
        crate::devtools::console_inbox()
            .lock()
            .unwrap()
            .extend(console);
    }
}

/// One slot keeps the same response and runtime until it navigates or its
/// owning element changes source. The page worker drops this set on unload.
#[derive(Default)]
pub(crate) struct ChildDocuments {
    slots: HashMap<NodeId, Child>,
    history: HashMap<NodeId, child_history::RenderHistory>,
}

impl ChildDocuments {
    pub(crate) fn set_history(
        &mut self,
        history: HashMap<NodeId, child_history::RenderHistory>,
        parent: &Document,
    ) {
        self.history = history
            .into_iter()
            .filter(|(node, view)| view.host.resolve(parent) == Some(*node))
            .collect();
    }

    pub(crate) fn retain(&mut self, mut active: impl FnMut(NodeId) -> bool) {
        self.slots.retain(|&node, _| active(node));
    }

    pub(crate) fn next_timer_delay(&self) -> Option<Duration> {
        self.slots
            .values()
            .filter_map(|child| {
                let engine = child.document.engine()?;
                let next_frame = engine
                    .has_animation_frames()
                    .then_some(Duration::from_millis(16));
                engine
                    .next_timer_delay()
                    .into_iter()
                    .chain(next_frame)
                    .min()
            })
            .min()
    }

    pub(crate) fn pump_timers(&mut self) -> bool {
        let mut dirty = false;
        for engine in self
            .slots
            .values_mut()
            .filter_map(|child| child.document.engine_mut())
        {
            let _ = engine.pump_timers_until_quiet(50);
            let _ = engine.pump_animation_frame();
            report(engine);
            dirty |= engine.take_dirty();
        }
        dirty
    }

    pub(crate) fn interact(
        &mut self,
        source: NodeId,
        token: &Arc<()>,
        action: child_events::Action,
    ) -> Option<(child_events::Result, Option<NavigationRequest>)> {
        let child = self.slots.get_mut(&source)?;
        if !Arc::ptr_eq(&child.token, token) {
            return None;
        }
        let engine = child.document.engine_mut()?;
        let result = child.events.interact(engine, action);
        Some((result, child.take_navigation()))
    }

    pub(crate) fn take_navigations(
        &self,
        mut accepted: impl FnMut(NodeId, &Arc<()>) -> bool,
    ) -> Vec<Navigation> {
        self.slots
            .iter()
            .filter_map(|(&node, child)| {
                if !accepted(node, &child.token) {
                    return None;
                }
                Some(Navigation {
                    node,
                    token: child.token.clone(),
                    request: child.take_navigation()?,
                })
            })
            .collect()
    }

    /// Deliver the fragment change acknowledged by the UI, still on the
    /// original document. The view may have repainted before this task ran.
    pub(crate) fn commit_fragment(
        &mut self,
        node: NodeId,
        token: &Arc<()>,
        url: String,
        length: usize,
    ) -> bool {
        let Some(child) = self.slots.get_mut(&node) else {
            return false;
        };
        if !Arc::ptr_eq(&child.token, token)
            || !crate::fragment::same_document(&child.committed_url, &url)
        {
            return false;
        }
        let Some(engine) = child.document.engine_mut() else {
            return false;
        };
        if child.history_response.is_some() {
            engine.set_child_history_length(length);
        }
        let old_url = std::mem::replace(&mut child.committed_url, url);
        let new_url = &child.committed_url;
        engine.host.doc.borrow_mut().set_url(Some(new_url.clone()));
        if fragment(&old_url) == fragment(new_url) {
            return false;
        }
        let _ = engine.dispatch_hashchange(&old_url, new_url);
        report(engine);
        engine.take_dirty()
    }

    pub(crate) fn render(
        &mut self,
        node: NodeId,
        epoch: u64,
        source: Source<'_>,
        parent_url: &str,
        scripts: ScriptSettings,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Option<EmbeddedDocument> {
        let history = self
            .history
            .get(&node)
            .filter(|_| !matches!(source, Source::Object(_)));
        let history_length = history.map_or(1, |history| history.length);
        let source = history
            .and_then(|history| history.restored.as_ref())
            .map_or(source, Source::History);
        let viewport = viewport.map(|dimension| dimension.clamp(1, 4096));
        let key = ChildKey {
            epoch,
            source: SourceKey::from(&source),
            scripts,
            parent_url: parent_url
                .split('#')
                .next()
                .unwrap_or(parent_url)
                .to_owned(),
        };
        let child = match self.slots.entry(node) {
            std::collections::hash_map::Entry::Occupied(entry) if entry.get().key == key => {
                entry.into_mut()
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let Some(child) = Child::new(key, source, margins, viewport, fetch, history_length)
                else {
                    entry.remove();
                    return None;
                };
                entry.insert(child);
                entry.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(Child::new(
                key,
                source,
                margins,
                viewport,
                fetch,
                history_length,
            )?),
        };
        if child.history_response.is_some() {
            if let Some(engine) = child.document.engine() {
                engine.set_child_history_length(history_length);
            }
        }
        let document = child.snapshot(viewport, margins);
        let body = child.source.clone();
        let security_url = document.url.clone().unwrap_or_default();
        let mut snapshot =
            embedded::paint_embedded_document(document, body, viewport, &security_url, load)?;
        if child.document.engine().is_some() {
            snapshot.runtime = Some(child_events::Snapshot {
                token: child.token.clone(),
                forms: child.events.forms.clone(),
                revision: child.events.revision,
            });
        }
        snapshot.history_entry =
            child
                .history_response
                .as_ref()
                .map(|response| child_history::Entry {
                    response: response.clone(),
                    url: child.committed_url.clone(),
                });
        Some(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn navigation_waits_for_its_child_and_fragment_commits_use_the_runtime_token() {
        let mut children = ChildDocuments::default();
        let scripting = ScriptSettings {
            enabled: true,
            opaque_origin: false,
        };
        let fetch = |url: &str| {
            Some(EmbeddedResponse {
                url: url.to_owned(),
                content_type: "text/html".to_owned(),
                body: br#"<div id=next></div><script>
                let seen = [];
                window.onhashchange = event => seen.push([event.oldURL, event.newURL, location.hash]);
                location.hash = '#next';
            </script>"#.to_vec(),
            })
        };
        let request = "https://example.test/child";
        let render = |children: &mut ChildDocuments, epoch| {
            let snapshot = children
                .render(
                    1,
                    epoch,
                    Source::Url(request),
                    "https://example.test/parent",
                    scripting,
                    [120, 80],
                    (None, None),
                    &fetch,
                    &|_| None,
                )
                .unwrap();
            snapshot.runtime.unwrap().token
        };
        let token = render(&mut children, 0);
        assert!(children.take_navigations(|_, _| false).is_empty());
        let pending =
            children.take_navigations(|node, current| node == 1 && Arc::ptr_eq(current, &token));
        assert_eq!(
            pending[0].request,
            NavigationRequest::Load {
                url: "https://example.test/child#next".into(),
                replace: false
            }
        );
        assert!(children.take_navigations(|_, _| true).is_empty());

        let engine = children
            .slots
            .get_mut(&1)
            .unwrap()
            .document
            .engine_mut()
            .unwrap();
        assert!(engine.eval("seen.length === 0").unwrap().to_boolean());
        children.commit_fragment(1, &token, "https://example.test/child#next".into(), 2);
        children.commit_fragment(1, &token, "https://example.test/child#next".into(), 2);
        let engine = children
            .slots
            .get_mut(&1)
            .unwrap()
            .document
            .engine_mut()
            .unwrap();
        assert!(engine.host.doc.borrow().fragment_target().is_some());
        assert!(engine.eval("seen.length === 1 &&
            seen[0].join(' ') === 'https://example.test/child https://example.test/child#next #next'")
            .unwrap().to_boolean());
        let replacement = render(&mut children, 1);
        assert!(!Arc::ptr_eq(&replacement, &token));
        children.commit_fragment(1, &token, "https://example.test/child#next".into(), 2);
        let engine = children
            .slots
            .get_mut(&1)
            .unwrap()
            .document
            .engine_mut()
            .unwrap();
        assert!(engine.eval("seen.length === 0").unwrap().to_boolean());
    }

    #[test]
    fn runtime_and_fetched_document_survive_resize_but_restart_on_navigation() {
        let mut children = ChildDocuments::default();
        let fetches = Cell::new(0);
        let fetch = |url: &str| {
            fetches.set(fetches.get() + 1);
            Some(EmbeddedResponse {
                url: url.to_owned(),
                content_type: "text/html".to_owned(),
                body: br#"<p id=status>initial</p><script>
                    const marker = document.getElementById('status');
                    let counter = 1;
                    marker.textContent = 'boot ' + counter;
                    window.addEventListener('resize', () => {
                        marker.textContent = 'resize ' + ++counter;
                    });
                </script>"#
                    .to_vec(),
            })
        };
        let mut render = |epoch, width, scripting| {
            let child = children
                .render(
                    1,
                    epoch,
                    Source::Url("https://example.test/frame"),
                    "https://example.test/parent",
                    ScriptSettings {
                        enabled: scripting,
                        opaque_origin: false,
                    },
                    [width, 150],
                    (None, None),
                    &fetch,
                    &|_| None,
                )
                .unwrap();
            child
                .document
                .text_content(child.document.get_element_by_id("status").unwrap())
        };

        assert_eq!(render(0, 200, true), "boot 1");
        assert_eq!(render(0, 250, true), "resize 2");
        assert_eq!(render(0, 300, true), "resize 3");
        assert_eq!(fetches.get(), 1);
        assert_eq!(render(1, 300, true), "boot 1");
        assert_eq!(fetches.get(), 2);
        assert_eq!(render(1, 300, false), "initial");
    }
}
