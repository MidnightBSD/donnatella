//! Live documents for the iframe and frame slots owned by one page worker.
//! Inline object documents can share the parent context on that worker.

mod nested_navigation;
pub(crate) use nested_navigation::{reload_entry, reload_response};
mod nested_targets;
mod nested_input;


use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use donnatella_dom::{DOCUMENT_NODE, Document, NodeId};
use donnatella_js::{DeclarativeRefresh, DocumentRealm, HistoryPosition, HistoryScrollRestoration, InitialFrame, JsEngine, NavigationInitiator, NavigationRequest, UiEvent, WindowProxy};
use donnatella_render::{DecodedImageResource, ImageRequestOptions, ImageViewport};

use crate::embedded::{self, EmbeddedDocument, EmbeddedKind, EmbeddedResponse, ObjectSource};
use crate::{child_events, child_history, refresh_referrer::{self, RefreshReferrer}};

pub(crate) enum Source<'a> {
    Blank { url: &'a str, inherited_base: &'a str, initiator: Option<&'a NavigationInitiator> },
    InitialBlank { inherited_base: &'a str },
    Inline {
        markup: &'a str,
        inherited_base: &'a str,
    },
    Url(&'a str),
    Refresh(&'a str, &'a RefreshReferrer),
    Posted(&'a EmbeddedResponse),
    Object(&'a ObjectSource),
    History(&'a child_history::Entry),
}

#[derive(PartialEq, Eq)]
enum SourceKey {
    Blank(String),
    InitialBlank,
    Inline(String),
    Url(String),
    Posted,
    Object(u64),
    History,
}

impl From<&Source<'_>> for SourceKey {
    fn from(source: &Source<'_>) -> Self {
        match source {
            Source::Blank { url, .. } => Self::Blank((*url).to_owned()),
            Source::InitialBlank { .. } => Self::InitialBlank,
            Source::Inline { markup, .. } => Self::Inline((*markup).to_owned()),
            Source::Url(url) | Source::Refresh(url, _) => Self::Url((*url).to_owned()),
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
    pub(crate) forms_allowed: bool,
    pub(crate) meta_refresh_allowed: bool,
    pub(crate) link_policy: crate::page_runtime::LinkPolicy,
}

#[derive(Clone, Copy)]
pub(crate) struct ChildViewport {
    pub(crate) size: [u32; 2],
    zoom: f64,
}

impl From<[u32; 2]> for ChildViewport {
    fn from(size: [u32; 2]) -> Self {
        Self { size, zoom: 1.0 }
    }
}

impl ChildViewport {
    pub(crate) fn from_box(node: &donnatella_layout::BoxNode) -> Self {
        let zoom = node.props.iframe_zoom;
        let size = donnatella_layout::box_tree::embedded_viewport_size([node.width, node.height], zoom);
        Self { size, zoom }
    }

    pub(crate) fn device_pixel_ratio(self, parent: Option<f64>) -> f64 {
        let ratio = parent.unwrap_or(1.0) * self.zoom;
        if ratio.is_finite() && ratio > 0.0 { ratio } else { 1.0 }
    }
}

impl ScriptSettings {
    pub(crate) fn for_frame(scripting: bool, sandbox: Option<&str>) -> Self {
        let permits = |flag: &str| sandbox.is_none_or(|value| {
            value.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case(flag))
        });
        Self {
            enabled: scripting && permits("allow-scripts"),
            opaque_origin: !permits("allow-same-origin"),
            forms_allowed: permits("allow-forms"),
            meta_refresh_allowed: permits("allow-scripts"),
            link_policy: crate::page_runtime::LinkPolicy::from_sandbox(sandbox),
        }
    }

    pub(crate) fn for_descendant_frame(self, sandbox: Option<&str>) -> Self {
        let child = Self::for_frame(self.enabled, sandbox);
        Self {
            opaque_origin: self.opaque_origin || child.opaque_origin,
            forms_allowed: self.forms_allowed && child.forms_allowed,
            meta_refresh_allowed: self.meta_refresh_allowed && child.meta_refresh_allowed,
            link_policy: self.link_policy.intersect(child.link_policy),
            ..child
        }
    }

}

#[derive(PartialEq, Eq)]
struct ChildKey {
    epoch: u64,
    frame_connection: Option<u64>,
    embed_revision: Option<u64>,
    object_revision: Option<u64>,
    nested_context: bool,
    blank_initiator: Option<NavigationInitiator>,
    source: SourceKey,
    scripts: ScriptSettings,
    parent_url: String,
    parent_encoding: Option<&'static str>,
}

struct Child {
    key: ChildKey,
    scripts: ScriptSettings,
    source: Arc<str>,
    history_response: Arc<child_history::Response>,
    document: ChildDocument,
    static_refresh: DeclarativeRefresh,
    viewport: [u32; 2],
    iframe_zoom: f64,
    /// Last URL accepted by the browser. The live DOM may already have a
    /// different hash when a script assigns Location.hash.
    committed_url: String,
    security_url: String,
    context_name: Option<String>,
    token: Arc<()>,
    events: child_events::State,
    pending_window_load: bool,
    pending_repaint: bool,
    object_cache: embedded::ObjectResourceCache,
    embedded_objects: ChildDocuments,
    nested_navigation: nested_navigation::NestedNavigation,
    viewport_offset: Option<[f64; 2]>,
    pending_regions: Option<Arc<crate::history_regions::ScrollRegions>>,
    nested_responses: embedded::NestedResponseCache,
    nested_iframes: crate::nested_iframes::NestedIframes,
    live_iframes: crate::frame_loading::FrameLoads,
    image_cache: ImageCache,
    marquees: Option<Box<crate::marquee_animation::Animations>>,
}

pub(crate) struct MarqueeUpdate {
    pub(crate) node: NodeId,
    pub(crate) token: Arc<()>,
    pub(crate) offsets: Option<HashMap<NodeId, [f64; 2]>>,
    pub(crate) nested: Vec<MarqueeUpdate>,
    pub(crate) previews: HashMap<u64, HashMap<NodeId, [f64; 2]>>,
}

enum ChildDocument {
    Static(Document),
    Scripted(ScriptRuntime),
}

enum ScriptRuntime {
    Independent(Box<JsEngine>),
    Shared(DocumentRealm),
}

impl ScriptRuntime {
    fn with_engine<T>(
        &mut self, agent: Option<&mut JsEngine>, action: impl FnOnce(&mut JsEngine) -> T,
    ) -> T {
        match self {
            Self::Independent(engine) => action(engine),
            Self::Shared(document) => agent.expect("shared embedded document uses the parent engine")
                .with_document(document, action),
        }
    }
}

impl ChildDocument {
    #[cfg(test)]
    fn engine_mut(&mut self) -> Option<&mut JsEngine> {
        match self {
            Self::Scripted(ScriptRuntime::Independent(engine)) => Some(engine),
            _ => None,
        }
    }

    fn with_engine<T>(
        &mut self, agent: Option<&mut JsEngine>, action: impl FnOnce(&mut JsEngine) -> T,
    ) -> Option<T> {
        match self {
            Self::Scripted(runtime) => Some(runtime.with_engine(agent, action)),
            Self::Static(_) => None,
        }
    }
}

pub(crate) struct Navigation {
    pub(crate) node: NodeId,
    pub(crate) token: Arc<()>,
    pub(crate) output: HistoryOutput,
}

#[derive(Clone)]
pub(crate) struct ParentPostSource {
    pub(crate) node: NodeId,
    pub(crate) token: Arc<()>,
    pub(crate) owner: embedded::LiveSource,
    pub(crate) security_url: String,
}

pub(crate) struct ParentPost {
    pub(crate) request: crate::Submission,
    pub(crate) source: ParentPostSource,
}

#[derive(Default)]
pub(crate) struct HistoryOutput {
    pub(crate) edits: Vec<child_history::ScriptEdit>,
    pub(crate) scroll_updates: Vec<(usize, HistoryScrollRestoration)>,
    pub(crate) request: Option<NavigationRequest>,
    pub(crate) refresh_referrer: Option<RefreshReferrer>,
    pub(crate) action: Option<crate::ControlAction>,
    pub(crate) additional_actions: Vec<crate::ControlAction>,
    pub(crate) nested_external: Vec<child_events::RoutedExternalNavigation>,
    pub(crate) validation_snapshot: Option<(u64, Document, donnatella_js::ValidationStamp)>,
    pub(crate) parent_post: Option<ParentPost>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ChildLoadError {
    Failed,
    Canceled,
}

impl Child {
    fn new(
        node: NodeId,
        key: ChildKey,
        source: Source<'_>,
        margins: (Option<&str>, Option<&str>),
        viewport: [u32; 2],
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        mut history: HistoryPosition,
        images: Option<&donnatella_net::Client>,
        dpr: f64,
        mut agent: Option<&mut JsEngine>,
        window: Option<WindowProxy>,
        context_name: Option<String>,
    ) -> Result<Self, ChildLoadError> {
        let parent_csp = crate::PAGE_POLICY.with_borrow(|policy| policy.csp().clone());
        let _parent_policy = crate::DocumentPolicy::enter(&key.parent_url);
        let inherited_origin = match source {
            Source::Blank { .. } | Source::InitialBlank { .. } | Source::Inline { .. } => true,
            Source::Object(object) => object.document.url.as_deref().is_some_and(embedded::is_about_blank),
            Source::History(entry) => entry.response.inherited_origin,
            Source::Url(_) | Source::Refresh(..) | Source::Posted(_) => false,
        };
        let (mut document, markup, refresh_header, image_preloads) = if let Source::History(entry) = source {
            if !embedded::allowed_from(&key.parent_url, &entry.url) {
                return Err(ChildLoadError::Failed);
            }
            let mut document = entry.response.document.clone();
            document.set_url(Some(entry.url.clone()));
            (document, entry.response.markup.clone(), entry.response.refresh_header.clone(), Default::default())
        } else if let Source::Object(source) = source {
            (source.document.clone(), source.markup.clone(), source.refresh_header.clone(), source.image_preloads.clone())
        } else {
            let parent = key.parent_url.as_str();
            let fetch_document = |url: &str| {
                if embedded::is_blob_url(url) {
                    let loader = agent.as_ref()?.blob_url_loader();
                    EmbeddedResponse::from_blob_url(&loader, url)
                } else {
                    fetch(url)
                }
            };
            let fetched;
            let response = match source {
                Source::Url(url) => {
                    if !embedded::allowed_from(parent, url) || !parent_csp.allows("frame-src", url) {
                        return Err(ChildLoadError::Failed);
                    }
                    fetched = fetch_document(url).ok_or(ChildLoadError::Failed)?;
                    Some(&fetched)
                }
                Source::Refresh(url, referrer) => {
                    if !embedded::allowed_from(parent, url) || !parent_csp.allows("frame-src", url) { return Err(ChildLoadError::Failed); }
                    fetched = referrer.fetch_navigation(url, "frame-src", images.is_some(), fetch_document)
                        .ok_or(ChildLoadError::Failed)?;
                    Some(&fetched)
                }
                Source::Posted(response) => Some(response),
                _ => None,
            };
            let (markup, url, base, content_type, encoding): (Arc<str>, _, _, _, _) =
                if let Some(response) = response {
                    if !embedded::allowed_from(parent, &response.url) || !parent_csp.allows("frame-src", &response.url) {
                        return Err(ChildLoadError::Failed);
                    }
                    if response.cancels_navigation() {
                        return Err(ChildLoadError::Canceled);
                    }
                    let parent_encoding = key.parent_encoding
                        .filter(|_| !key.scripts.opaque_origin)
                        .map(|encoding| (parent, encoding));
                    let decoded = response.decode_markup(&response.content_type, parent_encoding, key.scripts.enabled);
                    (
                        Arc::from(decoded.text),
                        response.url.as_str(),
                        response.url.as_str(),
                        response.content_type.as_str(),
                        decoded.encoding,
                    )
                } else if let Source::Inline {
                    markup,
                    inherited_base,
                } = source
                {
                    (Arc::from(markup), "about:srcdoc", inherited_base, "text/html", "UTF-8")
                } else if let Source::Blank { url, inherited_base, .. } = source {
                    (
                        Arc::from("<!doctype html><html><body></body></html>"),
                        url,
                        inherited_base,
                        "text/html",
                        "UTF-8",
                    )
                } else if let Source::InitialBlank { inherited_base } = source {
                    (
                        Arc::from(""),
                        "about:blank",
                        inherited_base,
                        "text/html",
                        "UTF-8",
                    )
                } else {
                    return Err(ChildLoadError::Failed);
                };

            let policy = if let Some(response) = response {
                response.policy.embedded(&parent_csp).ok_or(ChildLoadError::Failed)?
            } else {
                parent_csp.inherited()
            };
            let (mut document, alternate) = embedded::parse_embedded_document_with_fallback(
                &markup,
                url,
                base,
                content_type,
                key.scripts.enabled && policy.scripts_allowed(),
                margins,
            );
            let markup = alternate.map_or(markup, Arc::from);
            document.set_policy(policy);
            document.apply_meta_policy();
            document.character_encoding = encoding;
            document.initialize_preferred_stylesheet_set(response.and_then(|response| response.default_style.clone()));
            document.set_referrer_metadata(response.and_then(|response| response.referrer_policy).map(|policy| policy.as_str().to_owned()), None);
            if matches!(source, Source::Inline { .. }) {
                if let Some(parent) = agent.as_ref() {
                    refresh_referrer::inherit_for_srcdoc(&mut document, &parent.host.doc.borrow());
                } else {
                    document.set_referrer_metadata(None, Some(parent.to_owned()));
                }
            }
            let image_preloads = response.map(|response| response.image_preloads.clone()).unwrap_or_default();
            (document, markup, response.and_then(|response| response.refresh_header.clone()), image_preloads)
        };
        if let Some(initiator) = &key.blank_initiator {
            document.inherited_base_url = Some(initiator.base_url.clone());
        }
        // A history state edit can change the URL without navigating to its
        // fragment. An actual response's initial fragment reveals its target.
        let reveal_initial_fragment = !matches!(source, Source::History(entry) if document.url != entry.response.document.url);
        let initial = if let (Some(engine), Some(connection)) = (agent.as_deref_mut(), key.frame_connection) {
            engine.take_initial_frame(node, connection).ok().flatten()
        } else {
            None
        };
        let adopt_initial = initial.as_ref().zip(agent.as_ref()).is_some_and(|(initial, engine)| {
            match source {
                Source::InitialBlank { .. } => true,
                Source::Blank { .. } if key.blank_initiator.is_none() => {
                    let doc = engine.host.doc.borrow();
                    let snapshot = &initial.initialization;
                    snapshot.src.as_deref() == doc.get_attribute(node, "src")
                        && snapshot.srcdoc.as_deref() == doc.get_attribute(node, "srcdoc")
                }
                _ => false,
            }
        });
        let mut scripts = if let Some(initial) = initial.as_ref().filter(|_| adopt_initial) {
            let live_doc = initial.document.host().doc.borrow();
            document.inherited_base_url.clone_from(&live_doc.inherited_base_url);
            document.scripting_enabled = live_doc.scripting_enabled;
            if key.nested_context {
                key.scripts.for_descendant_frame(initial.initialization.sandbox.as_deref())
            } else {
                ScriptSettings::for_frame(live_doc.scripting_enabled, initial.initialization.sandbox.as_deref())
            }
        } else {
            key.scripts
        };
        scripts.enabled &= document.policy.scripts_allowed();
        scripts.forms_allowed &= document.policy.forms_allowed();
        scripts.opaque_origin |= document.policy.sandboxed_origin();
        scripts.meta_refresh_allowed &= document.policy.scripts_allowed();
        scripts.link_policy = scripts.link_policy.intersect(crate::page_runtime::LinkPolicy::from_document(&document));
        if let crate::page_runtime::LinkPolicy::Sandboxed(sandbox) = scripts.link_policy {
            document.policy.restrict_sandbox(sandbox);
        }
        document.scripting_enabled &= scripts.enabled;
        let history_response = match source {
            Source::History(entry) => entry.response.clone(),
            _ => Arc::new(child_history::Response {
                document: document.clone(),
                markup: markup.clone(),
                refresh_header: refresh_header.clone(),
                image_preloads,
                inherited_origin,
                blank_initiator: key.blank_initiator.clone(),
                navigation_image: match source {
                    Source::Object(source) => source.navigation_image.clone(),
                    _ => None,
                },
                initial_blank: matches!(source, Source::InitialBlank { .. }),
                network_get: match source {
                    Source::Object(source) => source.network_get,
                    Source::Url(_) | Source::Refresh(..) => document.url.as_deref().is_some_and(embedded::is_http_url),
                    _ => false,
                },
            }),
        };
        let committed_url = document.url.clone().unwrap_or_default();
        let _csp = crate::DocumentPolicy::with_csp(&document.policy);
        let _document_policy = crate::DocumentPolicy::enter(if inherited_origin {
            &key.parent_url
        } else {
            &committed_url
        });
        let security_url = if scripts.opaque_origin {
            "about:blank".to_owned()
        } else if let Some(initiator) = &key.blank_initiator {
            if initiator.allow_local_files { "file:///" } else { "about:blank" }.to_owned()
        } else if inherited_origin {
            key.parent_url.clone()
        } else {
            committed_url.clone()
        };
        let parent_origin = agent.as_ref().map(|engine| engine.origin().clone());
        let (adopted_realm, initial_window) = match initial {
            Some(InitialFrame { document, .. }) if adopt_initial => (Some(document), None),
            Some(initial) => (None, Some(initial)),
            None => (None, None),
        };
        let mut parser = None;
        let runtime = if let Some(document) = adopted_realm {
            Some(ScriptRuntime::Shared(document))
        } else if scripts.enabled || agent.is_some() {
            let mut runtime_document = document.clone();
            if scripts.enabled {
                parser = crate::live_html::start(&markup, &mut runtime_document, |_, _| {});
            }
            if let Some(engine) = agent.as_deref_mut() {
                let window = window.or_else(|| initial_window.as_ref()
                    .and_then(|initial| initial.document.window_proxy().cloned()));
                let realm = if let Some(initiator) = &key.blank_initiator {
                    engine.create_window_document_realm_with_initiator(
                        runtime_document, None, scripts.opaque_origin, initiator, window,
                    )
                } else {
                    let parent_origin = inherited_origin.then(|| engine.origin().clone());
                    engine.create_window_document_realm(
                        runtime_document, None, scripts.opaque_origin, parent_origin.as_ref(), window,
                    )
                };
                realm.ok().map(ScriptRuntime::Shared)
            } else {
                JsEngine::for_embedded_document(runtime_document, None, scripts.opaque_origin)
                    .ok().map(|engine| {
                        engine.set_requester(donnatella_js::network_requester(crate::page_client()));
                        ScriptRuntime::Independent(Box::new(engine))
                    })
            }
        } else {
            None
        };
        // A child script can call into its parent during its first evaluation.
        // The container's getters must already see the committed child then.
        if let (Some(engine), Some(ScriptRuntime::Shared(realm))) =
            (agent.as_deref_mut(), runtime.as_ref())
        {
            if let Some(connection) = key.frame_connection {
                if engine.host.doc.borrow().frame_connection_epoch(node) == connection {
                    engine.set_frame_document(node, Some(realm));
                }
            } else if let Some(revision) = key.object_revision {
                engine.set_object_document(node, revision, Some(realm));
            } else if let Some(revision) = key.embed_revision {
                engine.set_embed_document(node, revision, Some(realm));
            }
        }
        drop(initial_window);
        let events = child_events::State::default();
        let mut static_refresh = DeclarativeRefresh::default();
        let mut image_cache: HashMap<_, _> = history_response.navigation_image.clone()
            .into_iter().map(|(url, image)| ((url, ImageRequestOptions::default()), Some(image))).collect();
        let initial_image_viewport = image_viewport(viewport, dpr);
        // Use the committed response base even when a restored history entry
        // has a same-document URL changed by script.
        let preload_urls = history_response.image_preloads.requests(&history_response.document, initial_image_viewport);
        let preload = |cache: &mut HashMap<_, _>| {
            if !preload_urls.is_empty() {
                let client = image_client_for_document(images, &history_response.document, scripts.opaque_origin);
                if client.is_some() {
                    let origin = (!scripts.opaque_origin).then(|| donnatella_render::image_origin_for_document(&history_response.document)).flatten();
                    for (url, options) in &preload_urls {
                        let _ = cached_image(cache, client.as_deref(), &security_url, url, *options, origin.as_ref());
                    }
                }
            }
        };
        let mut pending_window_load = false;
        let document = if let Some(mut runtime) = runtime {
            runtime.with_engine(agent, |engine| {
                if let crate::page_runtime::LinkPolicy::Sandboxed(sandbox) = scripts.link_policy {
                    engine.set_navigation_sandbox(sandbox.top, sandbox.top_with_activation);
                }
                events.script_actions.attach(engine, scripts.forms_allowed, scripts.link_policy);
                // These callbacks can run long after initial layout, when
                // the worker has returned to the embedding document.
                let client = crate::page_client();
                let script_client = donnatella_net::Client { policy: client.policy.clone().destination("script-src-elem"), ..client.clone() };
                engine.set_script_cors_client(script_client.clone());
                let loader_origin = security_url.clone();
                engine.set_policy_script_loader(Rc::new(move |url, policy| {
                    if !embedded::allowed_from(&loader_origin, url) {
                        return None;
                    }
                    let mut client = script_client.clone();
                    client.policy = client.policy.with_csp(policy);
                    let response = donnatella_net::fetch_with(&client, url).ok()?;
                    ((200..300).contains(&response.status)
                        && embedded::allowed_from(&loader_origin, &response.final_url.to_string()))
                        .then(|| response.into())
                }));
                if images.is_some() {
                    engine.set_requester(donnatella_js::network_requester(donnatella_net::Client { policy: client.policy.clone().destination("connect-src"), ..client.clone() }));
                }
                let client = donnatella_net::Client { policy: client.policy.clone().destination("style-src-elem"), ..client };
                let stylesheet_page = security_url.clone();
                engine.set_stylesheet_request_loader(Rc::new(move |url, cors, opaque| {
                    if !embedded::allowed_from(&stylesheet_page, url) {
                        return None;
                    }
                    donnatella_render::fetch_stylesheet_resource(&client, &stylesheet_page, url, cors, opaque)
                }));
                let same_origin = if let Some(parent_origin) = &parent_origin {
                    parent_origin.same_origin(engine.origin())
                } else {
                    inherited_origin || donnatella_net::Url::parse(&key.parent_url).ok()
                        .zip(donnatella_net::Url::parse(&committed_url).ok())
                        .is_some_and(|(parent, child)| parent.same_http_origin(&child))
                };
                engine.set_picker_same_origin(!scripts.opaque_origin && same_origin);
                if adopt_initial {
                    history.scroll_restoration = engine.history_scroll_restoration().unwrap_or_default();
                }
                let _ = engine.set_child_history_position(&history, scripts.opaque_origin);
                engine.set_viewport(f64::from(viewport[0]), Some(f64::from(viewport[1])));
                engine.set_device_pixel_ratio(dpr);
                engine.enable_declarative_refresh_with_meta(refresh_header.as_deref(), scripts.meta_refresh_allowed);
                let image_viewport = initial_image_viewport;
                if images.is_some() {
                    engine.enable_lazy_image_loading(image_viewport);
                }
                if !adopt_initial {
                    let _ = match parser {
                        Some(parser) => engine.run_html_parser(parser),
                        None => engine.run_document_scripts(),
                    };
                    if reveal_initial_fragment {
                        let _ = engine.reveal_fragment_ancestors(&committed_url);
                    }
                    let _ = engine.pump_jobs();
                    let _ = engine.dispatch_event(DOCUMENT_NODE, "DOMContentLoaded");
                }
                let _ = engine.pump_jobs();
                preload(&mut image_cache);
                pump_images(engine, image_viewport, images, &security_url, scripts.opaque_origin, &mut image_cache);
                let _ = engine.pump_stylesheet_tasks();
                pending_window_load = !adopt_initial && {
                    let doc = engine.host.doc.borrow();
                    has_nested_objects(&doc)
                        || doc.document_tree_navigable_containers().any(|node| doc.is_frame_element(node))
                };
                if !pending_window_load {
                    finish_window_load(engine, !adopt_initial, image_viewport, images, &security_url, scripts.opaque_origin, &mut image_cache);
                }
                history.scroll_restoration = engine.history_scroll_restoration().unwrap_or_default();
            });
            ChildDocument::Scripted(runtime)
        } else {
            if reveal_initial_fragment {
                document.reveal_fragment_details();
            }
            preload(&mut image_cache);
            if let Some(header) = refresh_header.as_deref() {
                static_refresh.observe_header(&document, header);
            }
            if scripts.meta_refresh_allowed {
                static_refresh.observe_document(&document);
            }
            static_refresh.document_loaded();
            ChildDocument::Static(document)
        };
        let pending_regions = match source {
            Source::History(entry) if history.scroll_restoration == HistoryScrollRestoration::Auto => entry.element_scroll.clone(),
            _ => None,
        };
        let viewport_offset = match source {
            Source::History(entry) if history.scroll_restoration == HistoryScrollRestoration::Auto => entry.viewport_offset,
            _ => None,
        };
        Ok(Self {
            key,
            scripts,
            source: markup,
            history_response,
            document,
            static_refresh,
            viewport,
            iframe_zoom: 1.0,
            committed_url,
            security_url,
            context_name,
            token: Arc::default(),
            events,
            pending_window_load,
            pending_repaint: false,
            object_cache: embedded::ObjectResourceCache::default(),
            embedded_objects: if let Some(client) = images {
                ChildDocuments::with_image_client(client.clone())
            } else {
                ChildDocuments::default()
            },
            nested_navigation: nested_navigation::NestedNavigation::default(),
            viewport_offset,
            pending_regions,
            nested_responses: embedded::NestedResponseCache::default(),
            nested_iframes: crate::nested_iframes::NestedIframes::default(),
            live_iframes: crate::frame_loading::FrameLoads::default(),
            image_cache,
            marquees: None,
        })
    }

    fn navigate_static_fragment(
        &mut self, fragment: &crate::frames::NestedFragment, agent: Option<&mut JsEngine>,
    ) -> bool {
        let Some(&iframe) = fragment.path.first() else { return false };
        let Some(first_source) = fragment.sources.first() else { return false };
        let current = |document: &Document| {
            document.is_live_node(iframe) && document.is_connected(iframe)
                && document.is_frame_element(iframe)
                && document.dialog_allows_interaction(iframe)
                && crate::form_state::disclosure_visible(document, iframe)
                && embedded::NestedSource::for_element(document, iframe, &embedded::document_base_url(document))
                    .same_attributes(first_source)
        };
        let current = match &mut self.document {
            ChildDocument::Static(document) => current(document),
            ChildDocument::Scripted(runtime) => runtime.with_engine(agent, |engine| {
                current(&engine.host.doc.borrow())
            }),
        };
        current && self.nested_iframes.navigate_fragment(fragment)
    }

    fn parent_post_source_is_current(&mut self, source: &ParentPostSource, agent: Option<&mut JsEngine>) -> bool {
        self.document.with_engine(agent, |engine| {
            let doc = engine.host.doc.borrow();
            self.nested_navigation.current(&doc, source.node)
                && source.owner.matches(&doc, source.node)
                && self.embedded_objects.slots.get(&source.node)
                    .is_some_and(|child| Arc::ptr_eq(&child.token, &source.token))
        }).unwrap_or(false)
    }

    fn take_history_output(&mut self, agent: Option<&mut JsEngine>) -> HistoryOutput {
        let mut parent_post = None;
        let mut nested_external = Vec::new();
        let mut validation_snapshot = None;
        let mut refresh_referrer = None;
        let (edits, scroll_updates, request, picker) = self.document.with_engine(agent, |engine| {
            let validation = engine.take_validation_feedback().map(|node| {
                validation_snapshot = Some((self.events.revision, engine.host.doc.borrow().clone(), engine.host.validation_stamp()));
                crate::ControlAction::Validation { node }
            }).or_else(|| self.nested_navigation.take_validation(&engine.host.doc.borrow(), &self.embedded_objects)
                .map(crate::ControlAction::NestedValidation));
            let parent_request = match self.nested_navigation.take_parent_request(
                &engine.host.doc.borrow(), &self.embedded_objects,
            ) {
                Some(nested_navigation::ParentPayload::Get(request, referrer)) => Some((request, referrer)),
                Some(nested_navigation::ParentPayload::Post(post)) => { parent_post = Some(post); None },
                None => None,
            };
            nested_external = self.nested_navigation.take_external(&engine.host.doc.borrow(), &self.embedded_objects);
            let navigation = engine.take_navigation_request();
            if matches!(navigation, Some(NavigationRequest::Reload)) {
                refresh_referrer = Some(RefreshReferrer::capture(&engine.host.doc.borrow(), self.scripts.opaque_origin));
            }
            (
                engine.take_history_edits().into_iter().map(|mut edit| {
                    let offsets = std::mem::take(&mut edit.element_scroll);
                    let regions = crate::history_regions::ScrollRegions::capture_child(
                        &self.token, &engine.host.doc.borrow(), offsets,
                    );
                    (edit, Arc::new(regions))
                }).collect(),
                engine.take_history_scroll_updates(),
                navigation.or_else(|| engine.take_due_refresh()
                    .map(|url| {
                        refresh_referrer = Some(RefreshReferrer::capture(&engine.host.doc.borrow(), self.scripts.opaque_origin));
                        NavigationRequest::Load {
                            initiator: embedded::is_about_blank(&url).then(|| engine.navigation_initiator()),
                            url, replace: true,
                        }
                    })).or_else(|| parent_request.map(|(request, referrer)| {
                        refresh_referrer = referrer;
                        request
                    })),
                validation.or_else(|| engine.take_picker_request().and_then(|node| {
                    crate::script_picker_action(&engine.host.doc.borrow(), node)
                })),
            )
        }).unwrap_or_else(|| (
            Vec::new(),
            Vec::new(),
            self.static_refresh.take_due().map(|url| {
                if let ChildDocument::Static(document) = &self.document {
                    refresh_referrer = Some(RefreshReferrer::capture(document, self.scripts.opaque_origin));
                }
                NavigationRequest::Load { url, replace: true, initiator: None }
            }),
            None,
        ));
        if let Some((edit, _)) = edits.last() {
            self.committed_url = edit.url.clone();
        }
        let request = request.filter(|request| match request {
            NavigationRequest::Load { url, .. } => embedded::allowed_from(&self.security_url, url),
            NavigationRequest::Traverse(_) | NavigationRequest::Reload => true,
        });
        HistoryOutput {
            edits, scroll_updates, request, refresh_referrer,
            action: self.events.script_actions.take().or(picker), additional_actions: Vec::new(),
            nested_external, validation_snapshot, parent_post,
        }
    }

    fn history_regions(&mut self, agent: Option<&mut JsEngine>) -> Option<Arc<crate::history_regions::ScrollRegions>> {
        self.document.with_engine(agent, |engine| {
            let offsets = engine.history_element_scroll();
            Arc::new(crate::history_regions::ScrollRegions::capture_child(
                &self.token, &engine.host.doc.borrow(), offsets,
            ))
        })
    }

    fn snapshot(
        &mut self,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        images: Option<&donnatella_net::Client>,
        image_viewport: ImageViewport,
        visible: Option<&crate::lazy_images::ChildRequests>,
        agent: Option<&mut JsEngine>,
    ) -> Document {
        let mut document = match &mut self.document {
            ChildDocument::Scripted(runtime) => runtime.with_engine(agent, |engine| {
                engine.set_device_pixel_ratio(image_viewport.device_pixel_ratio);
                if self.viewport != viewport {
                    engine.set_viewport(f64::from(viewport[0]), Some(f64::from(viewport[1])));
                    let _ = engine.dispatch_viewport_resize();
                }
                engine.set_visible_lazy_images(visible.map_or_else(HashMap::new, |requests| requests.images.clone()));
                if images.is_none() {
                    let _ = engine.pump_timers_until_quiet(50);
                }
                let _ = engine.pump_animation_frame();
                let _ = engine.pump_stylesheet_tasks();
                pump_images(engine, image_viewport, images, &self.security_url,
                    self.scripts.opaque_origin, &mut self.image_cache);
                report(engine);
                engine.take_dirty();
                self.events.sync_script_values(engine);
                engine.host.doc.borrow().clone()
            }),
            ChildDocument::Static(document) => document.clone(),
        };
        self.viewport = viewport;
        document.container_frame_margin_width = margins.0.map(str::to_owned);
        document.container_frame_margin_height = margins.1.map(str::to_owned);
        document
    }
}

#[inline(never)]
fn prepare_child_marquees(
    clock: &mut Option<Box<crate::marquee_animation::Animations>>,
    document: &mut ChildDocument,
    snapshot: &mut EmbeddedDocument,
    agent: Option<&mut JsEngine>,
) {
    if snapshot.document.get_elements_by_tag_name("marquee").is_empty() {
        if clock.take().is_some() {
            document.with_engine(agent, |engine| engine.set_marquee_offsets(&HashMap::new()));
        }
        return;
    }
    let marquees = clock.get_or_insert_with(Default::default);
    marquees.prepare(&snapshot.document, &snapshot.tree, Instant::now());
    if !marquees.offsets().is_empty() {
        let offset = snapshot.viewport_offset();
        snapshot.paint.update_marquee_frame(
            &mut snapshot.tree, &mut snapshot.image, offset, marquees.offsets(),
            &donnatella_render::PangoMetrics::new(),
        );
    }
    document.with_engine(agent, |engine| engine.set_marquee_offsets(marquees.offsets()));
}

fn image_viewport([width, height]: [u32; 2], dpr: f64) -> ImageViewport {
    ImageViewport {
        width: f64::from(width),
        height: Some(f64::from(height)),
        device_pixel_ratio: dpr,
    }
}

fn pump_images(
    engine: &mut JsEngine,
    viewport: ImageViewport,
    client: Option<&donnatella_net::Client>,
    security_url: &str,
    opaque: bool,
    cache: &mut ImageCache,
) {
    if client.is_none() && cache.is_empty() { return; }
    let client = image_client_for_document(client, &engine.host.doc.borrow(), opaque);
    let cache = std::cell::RefCell::new(cache);
    let origin = engine.image_origin();
    let _ = engine.pump_selected_image_tasks(viewport, &|url, options| {
        cached_image(&mut cache.borrow_mut(), client.as_deref(), security_url, url, options, origin.as_ref())
    });
}

/// Embedded image loads belong to the child response, even when its
/// resource requests run on the containing document's worker thread.
pub(crate) fn image_client_for_document<'a>(
    client: Option<&'a donnatella_net::Client>,
    document: &Document,
    opaque: bool,
) -> Option<std::borrow::Cow<'a, donnatella_net::Client>> {
    let client = client?;
    let client = donnatella_net::Client { policy: client.policy.clone().with_csp(&document.policy).destination("img-src"), ..client.clone() };
    let url = document.url.as_deref().filter(|url| !opaque && embedded::is_http_url(url));
    let Some(url) = url else {
        // srcdoc and about:blank frames inherit, sandboxed ones send nothing;
        // neither borrows the worker's referrer
        return Some(std::borrow::Cow::Owned(RefreshReferrer::capture(document, opaque).client(&client)));
    };
    Some(std::borrow::Cow::Owned(donnatella_net::Client {
        policy: client.policy.for_document(url),
        referer: Some(url.to_owned()),
        referrer_policy: document.referrer_policy().and_then(donnatella_net::ReferrerPolicy::parse).unwrap_or_default(),
        ..client
    }))
}

type ImageCache = HashMap<(String, ImageRequestOptions), Option<DecodedImageResource>>;

fn cached_image(
    cache: &mut ImageCache,
    client: Option<&donnatella_net::Client>,
    security_url: &str,
    url: &str,
    options: ImageRequestOptions,
    origin: Option<&donnatella_net::Url>,
) -> Option<DecodedImageResource> {
    if !embedded::allowed_from(security_url, url) {
        return None;
    }
    cache.entry((url.to_owned(), options)).or_insert_with(|| {
        let allow_file = donnatella_net::Url::parse(security_url).is_ok_and(|url| url.scheme() == "file");
        donnatella_render::fetch_image_request(client?, url, allow_file, origin, origin.is_none(), options)
    }).clone()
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

fn has_nested_objects(document: &Document) -> bool {
    ["embed", "object"].iter().any(|tag| {
        document.get_elements_by_tag_name(tag).into_iter().any(|node| document.is_html_element(node, tag))
    })
}

fn finish_window_load(
    engine: &mut JsEngine, fire_load: bool, viewport: ImageViewport,
    images: Option<&donnatella_net::Client>, security_url: &str, opaque: bool,
    cache: &mut ImageCache,
) {
    if fire_load {
        let _ = engine.dispatch_event(DOCUMENT_NODE, "load");
    }
    engine.finish_initial_image_loading();
    pump_images(engine, viewport, images, security_url, opaque, cache);
    let _ = engine.pump_jobs();
    engine.refresh_document_loaded();
}

#[derive(Clone, Copy)]
pub(crate) struct LiveEmbedBudget {
    depth: usize,
    documents: usize,
    pixels: usize,
}

impl Default for LiveEmbedBudget {
    fn default() -> Self {
        Self {
            depth: 0,
            documents: embedded::MAX_NESTED_EMBED_DOCUMENTS,
            pixels: embedded::MAX_NESTED_EMBED_PIXELS,
        }
    }
}

impl LiveEmbedBudget {
    fn is_nested(&self) -> bool {
        self.depth > 0
    }

    fn available(&self) -> bool {
        self.depth < embedded::MAX_NESTED_EMBED_DEPTH && self.documents > 0 && self.pixels > 0
    }

    pub(crate) fn descend<T>(
        &mut self, viewport: [u32; 2], render: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        let pixels = viewport[0] as usize * viewport[1] as usize;
        if !self.available() || pixels > self.pixels {
            return None;
        }
        self.documents -= 1;
        self.pixels -= pixels;
        self.depth += 1;
        let result = render(self);
        self.depth -= 1;
        result
    }
}

/// One slot keeps the same response and runtime until it navigates or its
/// owning element changes source. The page worker drops this set on unload.
#[derive(Default)]
pub(crate) struct ChildDocuments {
    slots: HashMap<NodeId, Child>,
    history: HashMap<NodeId, child_history::RenderHistory>,
    image_client: Option<donnatella_net::Client>,
    object_wake: Option<embedded::ObjectWake>,
    dpr: Option<f64>,
    visible_images: Arc<crate::lazy_images::ChildVisibility>,
    viewport_offsets: crate::frame_scroll::Offsets,
}

impl ChildDocuments {
    pub(crate) fn with_image_client(image_client: donnatella_net::Client) -> Self {
        Self { image_client: Some(image_client), ..Self::default() }
    }

    /// Parent scripts can enqueue image work before the srcdoc navigation
    /// takes the initial realm away from the iframe.
    pub(crate) fn pump_initial_frame_images(
        &self, agent: &mut JsEngine, node: NodeId, connection: u64,
        viewport: ChildViewport, security_url: &str,
    ) {
        let Some(client) = self.image_client.as_ref() else { return };
        let viewport = image_viewport(viewport.size, viewport.device_pixel_ratio(self.dpr));
        let _ = agent.with_initial_frame(node, connection, |engine| {
            let security_url = if engine.allows_local_files() { security_url } else { "about:blank" };
            let client = image_client_for_document(
                Some(client), &engine.host.doc.borrow(), engine.origin().is_opaque(),
            );
            let cache = std::cell::RefCell::new(HashMap::new());
            let origin = engine.image_origin();
            let _ = engine.pump_image_tasks_before_navigation(viewport, &|url, options| {
                cached_image(&mut cache.borrow_mut(), client.as_deref(), security_url, url, options, origin.as_ref())
            });
        });
    }

    pub(crate) fn set_object_wake(&mut self, wake: embedded::ObjectWake) {
        self.object_wake = Some(wake);
    }

    pub(crate) fn set_visible_images(&mut self, dpr: f64, visible: crate::lazy_images::ChildVisibility) {
        self.dpr = Some(dpr);
        self.visible_images = Arc::new(visible);
    }

    pub(crate) fn retained_iframe_viewport(&self, node: NodeId, connection: u64) -> Option<ChildViewport> {
        let child = self.slots.get(&node)?;
        (child.key.frame_connection == Some(connection))
            .then_some(ChildViewport { size: child.viewport, zoom: child.iframe_zoom })
    }

    pub(crate) fn set_viewport_offsets(&mut self, offsets: crate::frame_scroll::Offsets) {
        self.viewport_offsets = offsets;
    }

    pub(crate) fn sync_viewport_offsets(
        &mut self, offsets: crate::frame_scroll::Offsets, mut agent: Option<&mut JsEngine>,
    ) {
        for (node, (_, token, offset)) in offsets {
            self.sync_viewport_offset(node, &token, offset, agent.as_deref_mut());
        }
    }
    pub(crate) fn sync_viewport_offset(
        &mut self, node: NodeId, token: &Arc<()>, offset: [f64; 2], agent: Option<&mut JsEngine>,
    ) {
        if let Some(child) = self.slots.get_mut(&node).filter(|child| Arc::ptr_eq(&child.token, token)) {
            child.document.with_engine(agent, |engine| engine.sync_viewport_scroll(offset, None));
        }
    }

    pub(crate) fn restored_document_matches(&self, node: NodeId, document: &Document) -> bool {
        self.history.get(&node).is_some_and(|history| history.restored.is_some()
            && history.host.resolve(document) == Some(node))
    }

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

    /// Finish a loaded object's document before publishing its replacement
    /// image or fallback. A style flush does not run this render-worker step.
    pub(crate) fn retain_represented(
        &mut self, mut active: impl FnMut(NodeId) -> bool, agent: &mut JsEngine,
    ) -> bool {
        let mut notified = false;
        self.slots.retain(|&node, child| {
            if active(node) {
                return true;
            }
            if let Some(previous_revision) = child.key.object_revision.filter(|_| !child.pending_window_load) {
                let replacement = {
                    let doc = agent.host.doc.borrow();
                    (doc.is_live_node(node) && doc.is_connected(node) && doc.is_html_element(node, "object"))
                        .then(|| doc.object_resource_revision(node)).filter(|&revision| revision != previous_revision)
                };
                if let Some(revision) = replacement {
                    notified |= child.document.with_engine(Some(agent), |engine| {
                        let _ = engine.dispatch_pagehide();
                    }).is_some();
                    agent.set_object_document(node, revision, None);
                }
            }
            false
        });
        notified
    }

    pub(crate) fn next_timer_delay(&mut self, mut agent: Option<&mut JsEngine>) -> Option<Duration> {
        self.slots.values_mut().filter_map(|child| {
            if child.pending_repaint || child.nested_navigation.post_completed()
                || child.nested_navigation.has_pending_output() || child.events.script_actions.has_pending() {
                return Some(Duration::ZERO);
            }
            let pending_post = child.nested_navigation.post_pending().then_some(Duration::from_millis(20));
            let preview_refresh = child.nested_iframes.next_refresh_delay();
            child.document.with_engine(agent.as_deref_mut(), |engine| {
                if engine.host.dirty.get() || engine.has_pending_child_navigation() {
                    return Some(Duration::ZERO);
                }
                let next_frame = engine.has_animation_frames().then_some(Duration::from_millis(16));
                let current = engine.next_timer_delay();
                let nested = child.embedded_objects.next_timer_delay(Some(engine));
                current.into_iter().chain(next_frame).chain(nested).chain(pending_post).chain(preview_refresh).min()
            }).unwrap_or_else(|| child.static_refresh.next_delay().into_iter().chain(pending_post).chain(preview_refresh).min())
        }).min()
    }

    pub(crate) fn next_marquee_frame(&self) -> Option<Instant> {
        self.slots.values().flat_map(|child| [
            child.marquees.as_deref().and_then(crate::marquee_animation::Animations::next_frame),
            child.embedded_objects.next_marquee_frame(),
            child.nested_iframes.next_marquee_frame(),
        ]).flatten().min()
    }

    pub(crate) fn sample_marquees(&mut self, now: Instant, mut agent: Option<&mut JsEngine>) -> Vec<MarqueeUpdate> {
        self.slots.iter_mut().filter_map(|(&node, child)| {
            let mut sample = |doc: &Document| {
                let clock = child.marquees.as_deref_mut()?;
                let deadline = clock.next_frame()?;
                (now >= deadline && clock.sample(doc, now)).then(|| clock.offsets().clone())
            };
            let descendants = &mut child.embedded_objects;
            let (offsets, nested) = match &mut child.document {
                ChildDocument::Scripted(runtime) => runtime.with_engine(agent.as_deref_mut(), |engine| {
                    let offsets = sample(&engine.host.doc.borrow());
                    if let Some(offsets) = &offsets { engine.set_marquee_offsets(offsets); }
                    (offsets, descendants.sample_marquees(now, Some(engine)))
                }),
                ChildDocument::Static(doc) => (
                    sample(doc), descendants.sample_marquees(now, None),
                ),
            };
            let previews = child.nested_iframes.sample_marquees(now);
            (offsets.is_some() || !nested.is_empty() || !previews.is_empty()).then(|| MarqueeUpdate {
                node, token: child.token.clone(), offsets, nested, previews,
            })
        }).collect()
    }

    pub(crate) fn delay_marquee_frames(&mut self, next: Instant) {
        for child in self.slots.values_mut() {
            if let Some(marquees) = &mut child.marquees {
                marquees.delay_next_frame(next);
            }
            child.embedded_objects.delay_marquee_frames(next);
            child.nested_iframes.delay_marquee_frames(next);
        }
    }

    pub(crate) fn pump_timers(&mut self, mut agent: Option<&mut JsEngine>) -> bool {
        let mut dirty = false;
        let images = self.image_client.as_ref();
        let dpr = self.dpr.unwrap_or(1.0);
        for child in self.slots.values_mut() {
            dirty |= child.pending_repaint || child.nested_navigation.post_completed()
                || child.nested_navigation.has_pending_output() || child.events.script_actions.has_pending()
                || child.nested_iframes.next_refresh_delay().is_some_and(|delay| delay.is_zero());
            dirty |= child.document.with_engine(agent.as_deref_mut(), |engine| {
                let _ = engine.pump_animation_frame();
                if images.is_none() {
                    let _ = engine.pump_timers_until_quiet(50);
                } else if !engine.host.dirty.get() {
                    let _ = engine.pump_timers();
                }
                if engine.host.dirty.get() {
                    pump_images(engine, image_viewport(child.viewport, dpr), images,
                        &child.security_url, child.scripts.opaque_origin, &mut child.image_cache);
                }
                let nested_dirty = child.embedded_objects.pump_timers(Some(engine));
                if let Some(marquees) = &mut child.marquees {
                    marquees.wake_for_control_changes(&engine.host.doc.borrow(), Instant::now());
                }
                report(engine);
                engine.take_dirty() | nested_dirty | child.events.script_actions.has_pending()
                    | engine.has_pending_child_navigation()
                    | engine.next_timer_delay().is_some_and(|delay| delay.is_zero())
            }).unwrap_or_else(|| child.static_refresh.next_delay().is_some_and(|delay| delay.is_zero()));
        }
        dirty
    }

    pub(crate) fn refresh_referrer(&self, node: NodeId) -> Option<RefreshReferrer> {
        self.history.get(&node)?.refresh_referrer.clone()
    }

    pub(crate) fn document_realm(&self, node: NodeId) -> Option<&DocumentRealm> {
        match &self.slots.get(&node)?.document {
            ChildDocument::Scripted(ScriptRuntime::Shared(document)) => Some(document),
            _ => None,
        }
    }

    pub(crate) fn interact(
        &mut self,
        source: NodeId,
        token: &Arc<()>,
        action: child_events::Action,
        input_time: Instant,
        mut agent: Option<&mut JsEngine>,
    ) -> Option<(child_events::Result, HistoryOutput)> {
        let child = self.slots.get_mut(&source)?;
        if !Arc::ptr_eq(&child.token, token) {
            return None;
        }
        let result = child.document.with_engine(agent.as_deref_mut(), |engine| {
            child.events.interact_at(engine, action, input_time)
        })?;
        let mut output = child.take_history_output(agent);
        let actions = child.events.script_actions.take_all();
        if output.request.is_none() {
            output.additional_actions = actions.collect();
        }
        Some((result, output))
    }

    pub(crate) fn parent_post_source_is_current(
        &mut self, node: NodeId, token: &Arc<()>, source: &ParentPostSource, agent: &mut JsEngine,
    ) -> bool {
        self.slots.get_mut(&node).filter(|child| Arc::ptr_eq(&child.token, token))
            .is_some_and(|child| child.parent_post_source_is_current(source, Some(agent)))
    }

    pub(crate) fn take_navigations(
        &mut self,
        mut accepted: impl FnMut(NodeId, &Arc<()>) -> bool,
        mut agent: Option<&mut JsEngine>,
    ) -> Vec<Navigation> {
        let mut pending = Vec::new();
        for (&node, child) in &mut self.slots {
            if !accepted(node, &child.token) {
                continue;
            }
            let output = child.take_history_output(agent.as_deref_mut());
            let explicit_navigation = output.request.is_some();
            if explicit_navigation || output.action.is_some() || output.parent_post.is_some()
                || !output.nested_external.is_empty() || !output.edits.is_empty() || !output.scroll_updates.is_empty()
            {
                pending.push(Navigation { node, token: child.token.clone(), output });
            }
            // Capture other planned actions before a request can replace this
            // document. They still undergo the usual source and target checks.
            let actions = child.events.script_actions.take_all();
            if !explicit_navigation {
                pending.extend(actions.map(|action| Navigation {
                    node,
                    token: child.token.clone(),
                    output: HistoryOutput { action: Some(action), ..HistoryOutput::default() },
                }));
            }
        }
        pending
    }

    pub(crate) fn activate_static_declaration(
        &mut self, node: NodeId, token: &Arc<()>, fragment: &crate::frames::NestedFragment,
        agent: Option<&mut JsEngine>,
    ) -> bool {
        fragment.activates_declaration && self.slots.get_mut(&node)
            .filter(|child| Arc::ptr_eq(&child.token, token))
            .is_some_and(|child| child.navigate_static_fragment(fragment, agent))
    }

    pub(crate) fn commit_fragment(
        &mut self,
        node: NodeId,
        token: &Arc<()>,
        change: child_history::Commit,
        agent: Option<&mut JsEngine>,
    ) -> bool {
        let Some(child) = self.slots.get_mut(&node) else {
            return false;
        };
        if !Arc::ptr_eq(&child.token, token) {
            return false;
        }
        let same_url = child.committed_url == change.url;
        let old_url = std::mem::replace(&mut child.committed_url, change.url);
        let new_url = &child.committed_url;
        let activate = !change.new_document && !change.traversal && change.update_fragment_target;
        let (dirty, declaration) = match &mut child.document {
            ChildDocument::Static(doc) => {
                let declaration = activate
                    .then(|| crate::fragment::activate_declared_object(doc, new_url))
                    .flatten()
                    .map(|node| (node, doc.object_resource_revision(node)));
                if (!same_url || change.traversal) && !change.new_document {
                    if change.update_fragment_target {
                        doc.set_url(Some(new_url.clone()));
                    } else {
                        doc.set_url_without_fragment_target(Some(new_url.clone()));
                    }
                }
                let revealed = activate && crate::fragment::reveal_details(doc, new_url);
                (revealed || declaration.is_some(), declaration)
            }
            ChildDocument::Scripted(runtime) => runtime.with_engine(agent, |engine| {
                let declaration = {
                    let mut doc = engine.host.doc.borrow_mut();
                    let declaration = activate
                        .then(|| crate::fragment::activate_declared_object(&mut doc, new_url))
                        .flatten()
                        .map(|node| (node, doc.object_resource_revision(node)));
                    if (!same_url || change.traversal) && !change.new_document {
                        if change.update_fragment_target {
                            doc.set_url(Some(new_url.clone()));
                        } else {
                            doc.set_url_without_fragment_target(Some(new_url.clone()));
                        }
                    }
                    declaration
                };
                let revealed = !change.new_document && engine.reveal_committed_fragment_ancestors(new_url, activate)
                    .is_ok_and(|target| target.is_some());
                if same_url && !change.traversal && declaration.is_none() && !revealed {
                    return (false, None);
                }
                if !change.new_document {
                    let _ = engine.set_child_history_position(&change.position, child.scripts.opaque_origin);
                }
                if change.traversal {
                    let _ = engine.dispatch_popstate();
                }
                if let Some(regions) = &change.restored_regions {
                    if engine.history_scroll_restoration() == Some(HistoryScrollRestoration::Auto) {
                        let offsets = regions.resolve_child(token, &engine.host.doc.borrow());
                        engine.restore_history_element_scroll(offsets);
                    } else {
                        // The native same-document preview used the saved mode.
                        // Repaint if a popstate handler opted out of restoration.
                        engine.host.mark_dirty();
                    }
                }
                if !change.new_document && fragment(&old_url) != fragment(new_url) {
                    let _ = engine.dispatch_hashchange(&old_url, new_url);
                }
                // Hashchange listeners can remove, retarget or replace the
                // declaration before the queued restart is applied.
                let declaration = declaration.filter(|&(node, revision)| {
                    let doc = engine.host.doc.borrow();
                    let fragment = new_url.split_once('#').map(|(_, fragment)| fragment);
                    doc.is_connected(node) && doc.is_legacy_object_declaration(node)
                        && doc.object_resource_revision(node) == revision
                        && fragment.and_then(|fragment| doc.indicated_part(fragment))
                            == Some(donnatella_dom::IndicatedPart::Element(node))
                });
                report(engine);
                (engine.take_dirty() || declaration.is_some(), declaration)
            }),
        };
        if let Some((node, revision)) = declaration {
            let epoch = child.nested_navigation.restart_declaration(node, revision);
            child.object_cache.restart(node, epoch);
            child.pending_repaint = true;
        }
        dirty
    }

    #[cfg(test)]
    pub(crate) fn render(
        &mut self,
        node: NodeId,
        epoch: u64,
        source: Source<'_>,
        parent_url: &str,
        parent_encoding: Option<&'static str>,
        scripts: ScriptSettings,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Option<EmbeddedDocument> {
        self.render_with_agent(node, epoch, None, source, parent_url, parent_encoding, scripts, viewport, margins, fetch, load, None)
    }

    pub(crate) fn render_with_agent(
        &mut self,
        node: NodeId,
        epoch: u64,
        frame_connection: Option<u64>,
        source: Source<'_>,
        parent_url: &str,
        parent_encoding: Option<&'static str>,
        scripts: ScriptSettings,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        agent: Option<&mut JsEngine>,
    ) -> Option<EmbeddedDocument> {
        self.render_with_budget(
            node, epoch, frame_connection, source, parent_url, parent_encoding, scripts, viewport.into(),
            margins, fetch, load, agent, &mut LiveEmbedBudget::default(),
        ).ok()
    }

    pub(crate) fn render_with_budget(
        &mut self,
        node: NodeId,
        epoch: u64,
        frame_connection: Option<u64>,
        source: Source<'_>,
        parent_url: &str,
        parent_encoding: Option<&'static str>,
        scripts: ScriptSettings,
        viewport: ChildViewport,
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        mut agent: Option<&mut JsEngine>,
        budget: &mut LiveEmbedBudget,
    ) -> Result<EmbeddedDocument, ChildLoadError> {
        let history = self.history.get(&node);
        let history_position = history.map_or_else(
            || HistoryPosition {
                length: 1,
                ..Default::default()
            },
            |history| history.position.clone(),
        );
        let source = history
            .and_then(|history| history.restored.as_ref())
            .map_or(source, Source::History);
        let dpr = viewport.device_pixel_ratio(self.dpr);
        let zoom = viewport.zoom;
        let viewport = viewport.size.map(|dimension| dimension.clamp(1, 4096));
        let images = self.image_client.as_ref();
        let blank_initiator = match source {
            Source::History(entry) => entry.response.blank_initiator.clone(),
            Source::Blank { initiator, .. } => initiator.cloned()
                .or_else(|| history.and_then(|history| history.blank_initiator.clone())),
            Source::Object(source) if source.document.url.as_deref().is_some_and(embedded::is_about_blank) => {
                history.and_then(|history| history.blank_initiator.clone())
            }
            _ => None,
        };
        let (embed_revision, object_revision, context_name) = agent.as_ref().map_or_else(
            || (None, None, None),
            |engine| {
                let doc = engine.host.doc.borrow();
                if !doc.is_live_node(node) { return (None, None, None); }
                (
                    doc.is_html_element(node, "embed").then(|| doc.embed_resource_revision(node)),
                    doc.is_html_element(node, "object").then(|| doc.object_resource_revision(node)),
                    nested_input::current_context_name(&doc, node),
                )
            },
        );
        let key = ChildKey {
            epoch,
            blank_initiator,
            frame_connection,
            embed_revision,
            object_revision,
            nested_context: budget.is_nested(),
            source: SourceKey::from(&source),
            scripts,
            parent_encoding,
            parent_url: parent_url
                .split('#')
                .next()
                .unwrap_or(parent_url)
                .to_owned(),
        };
        if self.slots.get(&node).is_none_or(|child| child.key != key) {
            let same_connection = self.slots.get(&node).is_some_and(|child| {
                child.key.frame_connection == frame_connection
                    && child.key.embed_revision == embed_revision
            });
            let window = same_connection.then(|| self.document_realm(node))
                .flatten().and_then(DocumentRealm::window_proxy).cloned();
            // Retain the creation name across navigations of the same embedding source.
            let context_name = self.slots.get(&node)
                .filter(|child| same_connection && child.key.object_revision == object_revision)
                .map_or(context_name, |child| child.context_name.clone());
            let child = Child::new(
                node, key, source, margins, viewport, fetch, history_position, images, dpr,
                agent.as_deref_mut(), window, context_name,
            )?;
            self.slots.insert(node, child);
        }
        let child = self.slots.get_mut(&node).ok_or(ChildLoadError::Failed)?;
        child.iframe_zoom = zoom;
        child.embedded_objects.object_wake = self.object_wake.clone();
        Self::paint_child(
            child, viewport, margins, fetch, load, images, dpr,
            self.viewport_offsets.get(&node), self.visible_images.get(&node), agent, budget,
        ).ok_or(ChildLoadError::Failed)
    }

    /// A deferred or failed navigation keeps its current document. If it
    /// has never been painted, bring the initial blank realm to the worker.
    pub(crate) fn render_frame_fallback(
        &mut self, node: NodeId, epoch: u64, connection: u64,
        parent: &Document, base: &str, viewport: [u32; 2], margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        agent: Option<&mut JsEngine>,
    ) -> Option<EmbeddedDocument> {
        let _csp = crate::DocumentPolicy::with_csp(&parent.policy);
        self.render_frame_fallback_with_budget(
            node, epoch, connection, parent.url.as_deref().unwrap_or("about:blank"), base,
            parent.character_encoding, ScriptSettings::for_frame(parent.scripting_enabled, parent.get_attribute(node, "sandbox")),
            viewport.into(), margins, fetch, load, agent, &mut LiveEmbedBudget::default(),
        )
    }

    pub(crate) fn render_frame_fallback_with_budget(
        &mut self, node: NodeId, epoch: u64, frame_connection: u64,
        parent_url: &str, base: &str, encoding: &'static str, scripts: ScriptSettings,
        viewport: ChildViewport, margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        agent: Option<&mut JsEngine>,
        budget: &mut LiveEmbedBudget,
    ) -> Option<EmbeddedDocument> {
        if let Some(child) = self.slots.get_mut(&node)
            .filter(|child| child.key.frame_connection == Some(frame_connection))
        {
            child.iframe_zoom = viewport.zoom;
            child.embedded_objects.object_wake = self.object_wake.clone();
            return Self::paint_child(
                child, viewport.size.map(|dimension| dimension.clamp(1, 4096)), margins,
                fetch, load, self.image_client.as_ref(), viewport.device_pixel_ratio(self.dpr),
                self.viewport_offsets.get(&node), self.visible_images.get(&node), agent, budget,
            );
        }
        self.render_with_budget(
            node, epoch, Some(frame_connection), Source::InitialBlank { inherited_base: base },
            parent_url, Some(encoding), scripts, viewport, margins, fetch, load, Some(agent?), budget,
        ).ok()
    }

    fn paint_child(
        child: &mut Child,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        images: Option<&donnatella_net::Client>,
        dpr: f64,
        viewport_offset: Option<&(Option<String>, Arc<()>, [f64; 2])>,
        visible: Option<&crate::lazy_images::ChildRequests>,
        mut agent: Option<&mut JsEngine>,
        budget: &mut LiveEmbedBudget,
    ) -> Option<EmbeddedDocument> {
        let budget_at_entry = *budget;
        let mut last = None;
        for _ in 0..8 {
            // The budget limits each presented subtree. Reflow after a load
            // handler can reuse responses and lay out the same slots again.
            *budget = budget_at_entry;
            // The pass can recurse through live objects before returning a
            // snapshot. Keep its result slot small at every level.
            let (snapshot, dirty) = Self::paint_child_pass(
                child, viewport, margins, fetch, load, images, dpr,
                viewport_offset, visible, agent.as_deref_mut(), budget,
            )?;
            last = Some(snapshot);
            child.pending_repaint = dirty;
            if !dirty {
                break;
            }
        }
        last.map(|snapshot| *snapshot)
    }

    fn paint_child_pass(
        child: &mut Child,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        images: Option<&donnatella_net::Client>,
        dpr: f64,
        viewport_offset: Option<&(Option<String>, Arc<()>, [f64; 2])>,
        visible: Option<&crate::lazy_images::ChildRequests>,
        mut agent: Option<&mut JsEngine>,
        budget: &mut LiveEmbedBudget,
    ) -> Option<(Box<EmbeddedDocument>, bool)> {
        let image_viewport = image_viewport(viewport, dpr);
        let presented_offset = viewport_offset.filter(|(_, token, _)| Arc::ptr_eq(token, &child.token));
        if let Some((_, _, offset)) = presented_offset {
            child.document.with_engine(agent.as_deref_mut(), |engine| engine.sync_viewport_scroll(*offset, None));
        }
        let visible = visible.filter(|requests| Arc::ptr_eq(&requests.token, &child.token));
        let document = child.snapshot(viewport, margins, images, image_viewport, visible, agent.as_deref_mut());
        let _csp = crate::DocumentPolicy::with_csp(&document.policy);
        let body = child.source.clone();
        let security_url = &child.security_url;
        let load_images = images.is_some() || child.history_response.navigation_image.is_some();
        let script = child.document.with_engine(agent.as_deref_mut(), |engine| {
            let css = engine.author_stylesheets(&document, image_viewport);
            let viewport_scroll = engine.requested_viewport_scroll();
            let elements = engine.element_scroll_offsets();
            let images = load_images.then(|| {
                let sources = engine.selected_images(&document, image_viewport);
                let deferred = engine.deferred_images(&document, &sources);
                let requests = engine.host.image_requests.borrow();
                let mut snapshot = embedded::EmbeddedImageRequests { deferred, ..Default::default() };
                for (node, source) in sources {
                    let Some(request) = requests.get(&node).filter(|request| request.url == source.url && request.options == source.options) else { continue };
                    if let (Some(bitmap), Some(size)) = (&request.bitmap, request.natural_size) {
                        snapshot.images.insert(node, bitmap.clone());
                        snapshot.natural.insert(node, size);
                    }
                }
                snapshot
            });
            (css, images, viewport_scroll, elements, engine.navigation_initiator(), engine.frameset_track_overrides())
        });
        let (css, images_from_script, viewport_scroll, mut elements, initiator, frameset_tracks) = script.map_or_else(
            || (None, None, None, HashMap::new(), None, HashMap::new()),
            |(css, images, viewport_scroll, elements, initiator, frameset_tracks)| {
                (Some(css), images, viewport_scroll, elements, Some(initiator), frameset_tracks)
            },
        );
        let css = css.unwrap_or_else(|| {
            donnatella_render::collect_author_css_with_request(&document, image_viewport, &|url, cors| {
                embedded::fetch_stylesheet(security_url, url, cors, child.scripts.opaque_origin)
            })
        });
        let image_requests = if images_from_script.is_some() {
            images_from_script
        } else if load_images {
            let sources = donnatella_render::select_images_for_layout(
                &document, &css, image_viewport, &donnatella_render::PangoMetrics::new(),
            );
            let client = image_client_for_document(images, &document, child.scripts.opaque_origin);
            let cache = std::cell::RefCell::new(&mut child.image_cache);
            let origin = (!child.scripts.opaque_origin).then(|| donnatella_render::image_origin_for_document(&document)).flatten();
            let decoded = donnatella_render::load_selected_image_requests(&sources, &|source| {
                cached_image(&mut cache.borrow_mut(), client.as_deref(), security_url, &source.url, source.options, origin.as_ref())
                    .map(|resource| resource.image)
            });
            let natural = donnatella_render::image_intrinsic_sizes(&decoded, &sources);
            Some(embedded::EmbeddedImageRequests { images: decoded, natural, ..Default::default() })
        } else {
            None
        };
        let restored_regions = child.pending_regions.take().map(|regions| {
            regions.resolve_child(&child.token, &document)
        });
        if let Some(restored) = &restored_regions {
            for (&node, &offset) in restored {
                elements.entry(node).or_insert(offset);
            }
        }
        let restored_offset = child.viewport_offset.filter(|_| presented_offset.is_none());
        let scroll = embedded::EmbeddedScroll {
            elements,
            viewport: viewport_scroll.map(|request| request.offset).or(restored_offset),
            frameset_tracks,
        };
        child.nested_iframes.begin_paint(visible.map_or_else(Default::default, |requests| requests.iframes.clone()));
        let safe_fetch = |url: &str| {
            if !embedded::allowed_from(security_url, url) { return None; }
            let response = fetch(url)?;
            embedded::allowed_from(security_url, &response.url).then_some(response)
        };
        child.nested_navigation.retain_sources(&document);
        let history = child.nested_navigation.history.render_snapshot();
        child.embedded_objects.set_history(history.clone(), &document);
        let has_objects = has_nested_objects(&document);
        if !has_objects {
            child.object_cache = embedded::ObjectResourceCache::default();
        }
        let mut objects = if budget.available() && has_objects {
            child.object_cache.set_nested_request_limit(budget.documents);
            let styles = donnatella_layout::style_page(&document, &css, Some(image_viewport.width), image_viewport.height);
            let blob_urls = child.document.with_engine(agent.as_deref_mut(), |engine| engine.blob_url_loader());
            let object_client = images.map(|client| donnatella_net::Client { policy: client.policy.clone().with_csp(&document.policy).destination("object-src"), ..client.clone() });
            let load_object = |kind, url: &str| {
                if !embedded::allowed_from(security_url, url) { return None; }
                let response = if embedded::is_blob_url(url) {
                    EmbeddedResponse::from_blob_url(blob_urls.as_ref()?, url)?
                } else if let Some(client) = object_client.as_ref() {
                    embedded::fetch_object_response(client, kind, url)?
                } else {
                    fetch(url)?
                };
                embedded::allowed_from(security_url, &response.url).then_some(response)
            };
            let background = child.embedded_objects.object_wake.as_ref().zip(object_client.as_ref())
                .filter(|_| initiator.is_some());
            embedded::load_object_resources_with_fetch(
                &document, Some(&styles), &|node, kind, url| {
                    if let Some((wake, client)) = background {
                        if embedded::is_http_url(url) && embedded::allowed_from(security_url, url)
                            && document.legacy_object_standby(node).is_some()
                        {
                            return embedded::ObjectFetch::Pending(embedded::fetch_object_in_background(
                                client, kind, url, document.url.as_deref(), security_url, wake.clone(),
                            ));
                        }
                    }
                    embedded::ObjectFetch::Complete(load_object(kind, url))
                },
                &HashMap::new(), &HashMap::new(), &child.nested_navigation.epochs, &history,
                &mut child.object_cache,
            )
        } else {
            embedded::ObjectResources::default()
        };
        let embed_sizes = objects.images.iter().map(|(&node, image)| (node, image.natural_size()))
            .chain(objects.documents.iter().map(|(&node, child)| (node, child.natural_size)))
            .filter_map(|(node, size)| document.is_html_element(node, "embed")
                .then(|| (node, (document.embed_resource_revision(node), size))))
            .collect();
        child.document.with_engine(agent.as_deref_mut(), |engine| {
            engine.set_embed_intrinsic_sizes(embed_sizes);
            engine.set_object_intrinsic_sizes(
                &document, embedded::object_intrinsic_sizes(&objects.images, &objects.documents),
            );
        });
        let object_completions = std::mem::take(&mut objects.completions);
        let parent_url = document.url.as_deref().unwrap_or("about:blank").to_owned();
        let scripts = child.scripts;
        let preview_wake = child.embedded_objects.object_wake.clone();
        let embedded_objects = &mut child.embedded_objects;
        embedded_objects.dpr = Some(dpr);
        embedded_objects.visible_images = visible.map_or_else(Arc::default, |requests| requests.nested.clone());
        let parent_runtime = &mut child.document;
        // A sandbox can disable author scripts while retaining the document
        // realm that its same-origin ancestors use to access child frames.
        let allow_live_frames = matches!(parent_runtime, ChildDocument::Scripted(_));
        let live_iframes = &mut child.live_iframes;
        let epochs = &child.nested_navigation.epochs;
        live_iframes.window_loaded = !child.pending_window_load;
        live_iframes.begin_pass(
            &document,
            visible.map_or_else(HashMap::new, |requests| requests.live_iframes.clone()),
        );
        let mut render_child = |parent: &Document, node, source, viewport: ChildViewport| {
            let render = |engine: Option<&mut JsEngine>| match source {
                embedded::LiveChild::Resource(object) => object.render_nested(
                    node, &parent_url, viewport.size, scripts, &safe_fetch, load,
                    embedded_objects, engine, budget,
                ),
                embedded::LiveChild::Frame => budget.descend(viewport.size, |budget| {
                    embedded::render_child_frame(
                        parent, node, &embedded::document_base_url(parent), Some((security_url, scripts)),
                        viewport, epochs.get(&node).copied().unwrap_or_default(), None, None,
                        &safe_fetch, load, embedded_objects, live_iframes, engine, budget,
                    )
                }),
            };
            match parent_runtime {
                ChildDocument::Scripted(runtime) => runtime.with_engine(agent.as_deref_mut(), |engine| render(Some(engine))),
                ChildDocument::Static(_) => render(None),
            }
        };
        let mut snapshot = embedded::paint_embedded_document(
            document,
            body,
            viewport,
            dpr,
            security_url,
            &child.committed_url,
            Some(css),
            image_requests,
            scroll,
            fetch,
            load,
            &embedded::fetch_stylesheet,
            images,
            &mut child.nested_responses,
            &mut child.nested_iframes,
            child.scripts.enabled && images.is_some(),
            Some(embedded::EmbeddedObjectPaint { resources: objects, live_frames: allow_live_frames, render: &mut render_child }),
            preview_wake.as_ref(),
            embedded::PreviewPolicy { allow_meta_refresh: scripts.meta_refresh_allowed, opaque_origin: scripts.opaque_origin },
        )?;
        prepare_child_marquees(
            &mut child.marquees, &mut child.document, &mut snapshot, agent.as_deref_mut(),
        );
        snapshot.paint.lazy_live_iframes.deferred =
            crate::lazy_images::laid_out_loads(&snapshot.tree.root, live_iframes.deferred());
        snapshot.load_pending |= live_iframes.child_load_pending;
        if child.key.nested_context {
            child.viewport_offset = Some(snapshot.viewport_offset());
        }
        let completed_frames = child.nested_iframes.take_completed();
        let active = |node| snapshot.nested.contains_key(&node);
        if child.document.with_engine(agent.as_deref_mut(), |engine| {
            child.embedded_objects.retain_represented(active, engine)
        }).is_none() {
            child.embedded_objects.retain(active);
        }
        let pending_window_load = std::mem::take(&mut child.pending_window_load);
        let waiting_for_children = snapshot.load_pending;
        let dirty = child.document.with_engine(agent, |engine| {
            for tag in ["embed", "object"] {
                for node in snapshot.document.get_elements_by_tag_name(tag) {
                    if !snapshot.document.is_html_element(node, tag) { continue; }
                    let realm = child.embedded_objects.document_realm(node);
                    if tag == "embed" {
                        engine.set_embed_document(node, snapshot.document.embed_resource_revision(node), realm);
                    } else {
                        engine.set_object_document(node, snapshot.document.object_resource_revision(node), realm);
                    }
                }
            }
            let restored_loads = child.nested_navigation.publish(
                &snapshot, &mut child.embedded_objects, Some(engine),
            );
            for completion in object_completions {
                if engine.host.dirty.get() {
                    break;
                }
                if completion.needs_child && !snapshot.nested.get(&completion.node).is_some_and(|child| !child.load_pending) {
                    continue;
                }
                let current = child.object_cache.claim_completion(&completion, &engine.host.doc.borrow());
                if current {
                    let _ = engine.dispatch_ui_event(completion.node, UiEvent::notification(completion.kind));
                    let _ = engine.pump_jobs();
                }
            }
            crate::dispatch_frame_loads(engine, &mut child.live_iframes);
            for node in restored_loads {
                let current = {
                    let live = engine.host.doc.borrow();
                    live.is_live_node(node) && live.is_connected(node)
                        && !live.in_dormant_object_declaration(node)
                        && EmbeddedKind::of(&live, node).is_some_and(|kind| {
                            kind.revision(&live, node) == kind.revision(&snapshot.document, node)
                        })
                };
                if current {
                    let _ = engine.dispatch_ui_event(node, UiEvent::notification("load"));
                    let _ = engine.pump_jobs();
                }
            }
            let navigated = if child.nested_navigation.has_documents() {
                let live_parent = engine.host.doc.borrow().clone();
                let live_name = engine.frame_target_name();
                child.nested_navigation.process(
                    &mut child.embedded_objects, &live_parent, security_url,
                    live_name.as_deref().or(child.context_name.as_deref()),
                    &safe_fetch, &child.object_cache, Some(engine),
                )
            } else {
                false
            };
            if let Some(restored) = restored_regions {
                engine.sync_element_scroll(restored.keys().filter_map(|node| {
                    snapshot.paint.scrollports.get(node).map(|port| (*node, port.offset))
                }).collect());
            }
            if viewport_scroll.is_some() || restored_offset.is_some() || child.key.nested_context {
                engine.sync_viewport_scroll(
                    snapshot.viewport_offset(), viewport_scroll.map(|request| request.revision),
                );
            }
            for (node, id) in completed_frames {
                let current = {
                    let doc = engine.host.doc.borrow();
                    doc.is_connected(node) && doc.is_frame_element(node)
                        && child.nested_iframes.is_current(node, id, &embedded::NestedSource::for_element(
                            &doc, node, &embedded::document_base_url(&doc),
                        ))
                };
                if current {
                    let _ = engine.dispatch_ui_event(node, UiEvent {
                        kind: "load", bubbles: false, cancelable: false,
                    });
                    let _ = engine.pump_jobs();
                }
            }
            if pending_window_load {
                if waiting_for_children || navigated || engine.host.dirty.get() {
                    child.pending_window_load = true;
                } else {
                    finish_window_load(engine, true, image_viewport, images, security_url, child.scripts.opaque_origin, &mut child.image_cache);
                }
            }
            navigated || engine.host.dirty.get()
        }).unwrap_or_else(|| {
            child.nested_navigation.publish(&snapshot, &mut child.embedded_objects, None);
            child.nested_navigation.process(
                &mut child.embedded_objects, &snapshot.document, security_url, child.context_name.as_deref(),
                &safe_fetch, &child.object_cache, None,
            )
        });
        snapshot.document_token = child.token.clone();
        snapshot.load_pending |= child.pending_window_load;
        if matches!(child.document, ChildDocument::Scripted(_)) {
            snapshot.runtime = Some(child_events::Snapshot {
                forms: child.events.forms.clone(),
                revision: child.events.revision,
            });
        }
        snapshot.initiator = initiator;
        snapshot.history_entry = Some(child_history::Entry {
            response: child.history_response.clone(),
            url: child.committed_url.clone(),
            state: None,
            viewport_offset: child.viewport_offset,
            element_scroll: None,
            scroll_restoration: HistoryScrollRestoration::Auto,
        });
        Some((snapshot, dirty))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    #[test]
    fn frames_without_an_http_address_keep_the_inherited_referrer_policy() {
        let base = donnatella_net::Client::default();
        let mut document = donnatella_html::parse("");
        document.url = Some("about:srcdoc".into());
        document.set_referrer_metadata(Some("no-referrer".into()), Some("http://example.test/private".into()));
        let client = image_client_for_document(Some(&base), &document, false).unwrap();
        assert_eq!(client.referrer_policy, donnatella_net::ReferrerPolicy::NoReferrer);

        // a sandboxed frame sends nothing, whatever it or its parent asks for
        document.set_referrer_metadata(Some("unsafe-url".into()), Some("http://example.test/private".into()));
        for url in ["about:srcdoc", "http://example.test/frame"] {
            document.url = Some(url.into());
            let client = image_client_for_document(Some(&base), &document, true).unwrap();
            assert_eq!(client.referrer_policy, donnatella_net::ReferrerPolicy::NoReferrer, "{url}");
        }

        // with nothing to inherit, the page worker's address is not borrowed
        let client = image_client_for_document(Some(&base), &donnatella_html::parse(""), false).unwrap();
        assert_eq!(client.referrer_policy, donnatella_net::ReferrerPolicy::NoReferrer);
    }

    #[test]
    fn live_child_html_feeds_document_write_into_its_parser() {
        const PAGE: &str = "https://example.test/";
        let mut parent = donnatella_html::parse("<iframe id=host></iframe>");
        parent.set_url(Some(PAGE.into()));
        let node = parent.get_element_by_id("host").unwrap();
        let connection = parent.iframe_connection_epoch(node);
        let mut root = JsEngine::new(parent).unwrap();
        let mut children = ChildDocuments::default();
        let markup = r#"<!doctype html><body><section><script>
            const laterIsAbsent = document.getElementById('later') === null;
            document.write('<b id=written>child');
            document.write('</b>');
            document.body.dataset.progress = laterIsAbsent && parent.document.getElementById('host').contentDocument === document;
        </script><i id=later>later</i></section>"#;
        let child = children.render_with_agent(
            node, 0, Some(connection), Source::Inline { markup, inherited_base: PAGE },
            PAGE, None, ScriptSettings::for_frame(true, None), [320, 180],
            (None, None), &|_| None, &|_| None, Some(&mut root),
        ).unwrap();
        let doc = &child.document;
        let written = doc.get_element_by_id("written").unwrap();
        let later = doc.get_element_by_id("later").unwrap();
        assert_eq!(doc.text_content(written), "child");
        assert_eq!(doc.next_sibling(written), Some(later));
        assert_eq!(doc.get_attribute(doc.body().unwrap(), "data-progress"), Some("true"));
    }

    #[test]
    fn script_disabled_frame_ancestors_keep_live_child_documents() {
        const BASE: &str = "https://example.test/";
        const PARENT: &str = "https://example.test/parent";
        const LEAF: &str = "https://example.test/leaf";
        const SCRIPT_DISABLED: &str = r#"<body onload="this.dataset.handlerRan = 'yes'">
            <noscript><p id=fallback>Loaded without script</p></noscript>
            <script>document.body.dataset.scriptRan = 'yes';</script>"#;
        let markup = format!(
            "<body><div style='height:1200px'></div>
             <iframe id=network loading=lazy src=/leaf sandbox='allow-same-origin allow-scripts'></iframe>
             <iframe id=inline loading=lazy sandbox='allow-same-origin allow-scripts' srcdoc='{}'></iframe></body>",
            SCRIPT_DISABLED.replace('\'', "&#39;"),
        );
        for sandbox in ["allow-same-origin", ""] {
            let host = format!("<iframe id=host sandbox='{sandbox}' src=/parent></iframe>");
            let mut root_document = donnatella_html::parse(&host);
            root_document.set_url(Some(BASE.into()));
            let node = root_document.get_element_by_id("host").unwrap();
            let connection = root_document.iframe_connection_epoch(node);
            let mut root = JsEngine::new(root_document).unwrap();
            let mut children = ChildDocuments::default();
            let fetched = Cell::new(0);
            let parent = children.render_with_agent(
                node, 0, Some(connection), Source::Url(PARENT), BASE, None,
                ScriptSettings::for_frame(true, Some(sandbox)), [320, 180], (None, None),
                &|url| {
                    let source = match url {
                        PARENT => markup.as_str(),
                        LEAF => {
                            fetched.set(fetched.get() + 1);
                            SCRIPT_DISABLED
                        }
                        _ => panic!("unexpected document request {url}"),
                    };
                    Some(EmbeddedResponse {
                        policy: Default::default(),
                        status: 200,
                        url: url.into(), content_type: "text/html".into(), body: source.as_bytes().to_vec(),
                        refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                    })
                },
                &|_| None, Some(&mut root),
            ).unwrap();

            assert_eq!(fetched.get(), 1, "the offscreen child loads eagerly");
            for (id, url) in [("network", LEAF), ("inline", "about:srcdoc")] {
                let node = parent.document.get_element_by_id(id).unwrap();
                let child = &parent.nested[&node];
                assert_eq!(child.url, url);
                assert!(child.runtime.is_some());
                assert!(!child.document.scripting_enabled);
                assert!(child.document.get_element_by_id("fallback").is_some());
            }
            let check = if sandbox.is_empty() {
                "document.getElementById('host').contentDocument === null"
            } else {
                r#"
                const parentDoc = document.getElementById('host').contentDocument;
                ['network', 'inline'].every(id => {
                    const frame = parentDoc.getElementById(id);
                    const doc = frame.contentDocument;
                    return doc.getElementById('fallback') !== null &&
                        frame.contentWindow.document === doc &&
                        !doc.body.dataset.handlerRan && !doc.body.dataset.scriptRan;
                })
                "#
            };
            assert!(root.eval(check).unwrap().to_boolean());
        }
    }

    #[test]
    fn nested_iframe_zoom_scales_device_pixels_without_scaling_the_child_viewport() {
        const BASE: &str = "https://example.test/";
        let mut document = donnatella_html::parse("<iframe id=outer></iframe>");
        document.set_url(Some(BASE.into()));
        let outer = document.get_element_by_id("outer").unwrap();
        let connection = document.iframe_connection_epoch(outer);
        let mut root = JsEngine::new(document).unwrap();
        root.set_device_pixel_ratio(1.5);
        let markup = r#"<iframe id=inner style="width:120px;height:60px;border:0;zoom:50%"
            srcdoc="<script>window.startedAt = devicePixelRatio;</script>"></iframe>"#;
        let mut children = ChildDocuments { dpr: Some(1.5), ..Default::default() };
        children.render_with_budget(
            outer, 0, Some(connection), Source::Inline { markup, inherited_base: BASE }, BASE, None,
            ScriptSettings::for_frame(true, None),
            ChildViewport { size: [320, 180], zoom: 2.0 }, (None, None),
            &|url| panic!("unexpected document request {url}"), &|_| None,
            Some(&mut root), &mut LiveEmbedBudget::default(),
        ).unwrap();
        assert!(root.eval(r#"
            const outer = document.getElementById('outer');
            const inner = outer.contentDocument.getElementById('inner');
            devicePixelRatio === 1.5 && outer.contentWindow.devicePixelRatio === 3 &&
                inner.contentWindow.devicePixelRatio === 1.5 && inner.contentWindow.startedAt === 1.5 &&
                inner.contentWindow.innerWidth === 120 && inner.contentWindow.innerHeight === 60 &&
                inner.offsetWidth === 120 && inner.getBoundingClientRect().width === 60
        "#).unwrap().to_boolean());
    }

    #[test]
    fn fetched_frameset_commits_and_lays_out_its_child_frames() {
        const PAGE: &str = "https://example.test/legacy/frames.html";
        let markup = r#"<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Frameset//EN' 'http://www.w3.org/TR/html4/frameset.dtd'>
            <html><head><title>Frames</title><script>
                addEventListener('load', () => window.panesReady = [hidden, left, right].every(pane => pane.ready));
            </script></head><frameset cols='0,25%,*' frameborder='0'>
                <frame id=hidden name=hidden src='hidden.html'>
                <frame id=left name=left src='left.html' srcdoc='ignored' sandbox=''>
                <frame id=right name=right src='right.html'>
            </frameset></html>"#;
        let mut children = ChildDocuments::default();
        let rendered = children.render(
            1, 0, Source::Url(PAGE), PAGE, None, ScriptSettings::for_frame(true, None),
            [400, 180], (None, None), &|url| {
                let body = if url == PAGE { markup } else {
                    assert!(matches!(url, "https://example.test/legacy/hidden.html"
                        | "https://example.test/legacy/left.html" | "https://example.test/legacy/right.html"));
                    "<!doctype html><script>window.ready = true;</script><p id=loaded>Pane</p>"
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200, url: url.into(), content_type: "text/html".into(), body: body.as_bytes().to_vec(),
                    refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            }, &|_| None,
        ).unwrap();
        let hidden = rendered.document.get_element_by_id("hidden").unwrap();
        let left = rendered.document.get_element_by_id("left").unwrap();
        let right = rendered.document.get_element_by_id("right").unwrap();
        assert_eq!(embedded::nested_iframe_bounds(&rendered.tree.root, hidden), Some([0., 0., 0., 180.]));
        assert_eq!(embedded::nested_iframe_bounds(&rendered.tree.root, left), Some([0., 0., 100., 180.]));
        assert_eq!(embedded::nested_iframe_bounds(&rendered.tree.root, right), Some([100., 0., 300., 180.]));
        assert_eq!(rendered.nested[&left].url, "https://example.test/legacy/left.html");
        assert_eq!(rendered.nested[&right].url, "https://example.test/legacy/right.html");
        let engine = children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap();
        assert!(engine.eval(r#"
            frames.length === 3 && frames[0] === hidden && frames[1] === left && frames[2] === right &&
                left.document.getElementById('loaded') !== null &&
                left.innerWidth === 100 && right.innerWidth === 300 && panesReady === true
        "#).unwrap().to_boolean());
    }

    #[test]
    fn fetched_frameset_without_frames_runs_its_alternate_body() {
        const PAGE: &str = "https://example.test/legacy/frames.html";
        let markup = r#"<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01 Frameset//EN' 'http://www.w3.org/TR/html4/frameset.dtd'>
            <html><head><title>Frames</title><base href='/assets/'></head><frameset><noframes>
            <body id=fallback><script>window.fallbackRan = document.body.id;</script><p>Alternate</p></body>
            </noframes></frameset></html>"#;
        let mut children = ChildDocuments::default();
        let rendered = children.render(
            1, 0, Source::Url(PAGE), PAGE, None, ScriptSettings::for_frame(true, None),
            [400, 180], (None, None), &|url| {
                assert_eq!(url, PAGE);
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200, url: url.into(), content_type: "text/html".into(), body: markup.as_bytes().to_vec(),
                    refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            }, &|_| None,
        ).unwrap();
        assert!(rendered.nested.is_empty());
        let engine = children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap();
        assert!(engine.eval(r#"
            document.title === 'Frames' && document.baseURI === 'https://example.test/assets/' &&
                document.URL === 'https://example.test/legacy/frames.html' &&
                document.querySelector('frameset') === null && fallbackRan === 'fallback'
        "#).unwrap().to_boolean());
    }

    #[test]
    fn eager_nested_iframes_commit_live_srcdoc_and_inherit_sandbox() {
        let parent = "https://example.test/path/parent";
        let markup = r#"<!doctype html>
            <iframe id=live src=/ignored width=120 height=60
                srcdoc="<script>window.inside = 17;</script><p id=initial>Live</p>"></iframe>
            <iframe id=opaque sandbox="allow-scripts" width=120 height=60
                srcdoc="<body><script>try { parent.document; } catch (error) {
                    document.body.setAttribute('data-result', error.name);
                }</script>"></iframe>
            <iframe id=blocked sandbox="allow-same-origin" width=120 height=60
                srcdoc="<script>window.inside = 42;</script><noscript><p id=fallback>Blocked</p></noscript>"></iframe>"#;
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments| children.render(
            1, 0, Source::Url(parent),
            parent, None, ScriptSettings::for_frame(true, None), [480, 240], (None, None),
            &|url| {
                let document = match url {
                    url if url == parent => markup,
                    "https://example.test/path/next" => "<p id=next>Next</p>",
                    _ => panic!("unexpected child fetch: {url}"),
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.into(), content_type: "text/html".into(),
                    body: document.as_bytes().to_vec(), refresh_header: None,
                    default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            }, &|_| None,
        ).unwrap();
        let first = render(&mut children);
        let live = first.document.get_element_by_id("live").unwrap();
        let opaque = first.document.get_element_by_id("opaque").unwrap();
        let opaque = &first.nested[&opaque].document;
        assert_eq!(opaque.get_attribute(opaque.body().unwrap(), "data-result"), Some("SecurityError"));
        assert_eq!(first.nested[&live].url, "about:srcdoc");
        let parent_engine = children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap();
        assert!(parent_engine.eval(r#"
            const live = document.getElementById('live');
            const originalWindow = live.contentWindow;
            const originalDocument = live.contentDocument;
            const blocked = document.getElementById('blocked');
            originalWindow.inside === 17 && originalDocument.baseURI === 'https://example.test/path/parent' &&
                originalWindow.parent === window && document.getElementById('opaque').contentDocument === null &&
                blocked.contentDocument.getElementById('fallback') !== null && blocked.contentWindow.inside === undefined
        "#).unwrap().to_boolean());
        parent_engine.eval("originalWindow.location.assign('next')").unwrap();
        let second = render(&mut children);
        assert_eq!(second.nested[&live].url, "https://example.test/path/next");
        let parent_engine = children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap();
        assert!(parent_engine.eval(r#"
            live.contentWindow === originalWindow && live.contentDocument !== originalDocument &&
                live.contentDocument.getElementById('next') !== null &&
                live.contentWindow.history.length === 2
        "#).unwrap().to_boolean());
        parent_engine.eval("originalWindow.history.back()").unwrap();
        let restored = render(&mut children);
        assert_eq!(restored.nested[&live].url, "about:srcdoc");
        assert!(Arc::ptr_eq(&first.document_token, &restored.document_token));
        assert!(!Arc::ptr_eq(&first.nested[&live].document_token, &restored.nested[&live].document_token));
    }

    #[test]
    fn legacy_child_initial_fragment_activates_only_the_referenced_object() {
        let html = r#"<!doctype html public "-//W3C//DTD HTML 4.01 Transitional//EN">
            <object declare id=target data=/instance></object>
            <object declare id=dormant data=/unexpected></object>"#;
        let xhtml = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN"
            "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
            <html xmlns="http://www.w3.org/1999/xhtml"><body>
              <object declare="declare" id="target" data="/instance"></object>
              <object declare="declare" id="dormant" data="/unexpected"></object>
            </body></html>"#;
        for (mime, markup) in [("text/html", html), ("application/xhtml+xml", xhtml)] {
            let instance = "https://example.test/instance";
            let child_url = "https://example.test/child#target";
            let fetches = Cell::new(0);
            let fetch = |url: &str| {
                let (content_type, body) = if url == child_url {
                    (mime, markup)
                } else {
                    assert_eq!(url, instance);
                    fetches.set(fetches.get() + 1);
                    ("text/html", "<p>Instantiated</p>")
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.into(),
                    content_type: content_type.into(),
                    body: body.as_bytes().to_vec(),
                    refresh_header: None,
                    default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut children = ChildDocuments::default();
            let snapshot = children.render(
                1, 0, Source::Url(child_url), "https://example.test/",
                None, ScriptSettings::for_frame(true, None), [320, 180],
                (None, None), &fetch, &|_| None,
            ).expect("legacy child renders");
            let requested = snapshot.document.get_element_by_id("target").unwrap();
            let dormant = snapshot.document.get_element_by_id("dormant").unwrap();
            assert!(!snapshot.document.is_dormant_object_declaration(requested));
            assert!(snapshot.document.is_dormant_object_declaration(dormant));
            assert_eq!(snapshot.nested.get(&requested).map(|child| child.url.as_str()), Some(instance));
            assert_eq!(fetches.get(), 1);
        }
    }

    #[test]
    fn legacy_child_fragment_references_restart_only_the_declared_instance() {
        let html = r#"<!doctype html public "-//W3C//DTD HTML 4.01 Transitional//EN">
            <object declare id=target data=/instance></object>
            <object declare id=dormant data=/unexpected></object>"#;
        let xhtml = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN"
            "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
            <html xmlns="http://www.w3.org/1999/xhtml"><body>
              <object declare="declare" id="target" data="/instance"></object>
              <object declare="declare" id="dormant" data="/unexpected"></object>
            </body></html>"#;
        for (mime, markup) in [("text/html", html), ("application/xhtml+xml", xhtml)] {
            let fetches = Cell::new(0);
            let fetch = |url: &str| {
                let (content_type, body) = match url {
                    "https://example.test/child" => (mime, markup),
                    "https://example.test/instance" => { fetches.set(fetches.get() + 1); ("text/html", "<p>instance</p>") },
                    _ => panic!("unexpected resource {url}"),
                };
                Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.into(), content_type: content_type.into(), body: body.as_bytes().into(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
            };
            let mut children = ChildDocuments::default();
            let render = |children: &mut ChildDocuments| children.render(
                1, 0, Source::Url("https://example.test/child"), "https://example.test/",
                None, ScriptSettings::for_frame(true, None), [320, 180], (None, None), &fetch, &|_| None,
            ).expect("child renders");
            let initial = render(&mut children);
            let target = initial.document.get_element_by_id("target").unwrap();
            let dormant = initial.document.get_element_by_id("dormant").unwrap();
            assert!(initial.document.is_dormant_object_declaration(target));
            let token = initial.document_token.clone();
            let change = || child_history::Commit {
                url: "https://example.test/child#target".into(),
                position: HistoryPosition { length: 2, index: 1, state: None, ..Default::default() },
                traversal: false, new_document: false, update_fragment_target: true,
                restored_regions: None,
            };
            assert!(children.commit_fragment(1, &token, change(), None));
            let activated = render(&mut children);
            assert!(!activated.document.is_dormant_object_declaration(target));
            assert!(activated.document.is_dormant_object_declaration(dormant));
            let instance = activated.nested.get(&target).expect("activated instance");
            let first_token = instance.document_token.clone();
            assert_eq!(fetches.get(), 1);
            assert!(children.commit_fragment(1, &token, change(), None));
            let repeated = render(&mut children);
            assert!(!Arc::ptr_eq(&first_token, &repeated.nested[&target].document_token));
            assert_eq!(fetches.get(), 1, "repeat activation reuses response");
            assert!(!children.commit_fragment(1, &Arc::new(()), change(), None));
            assert_eq!(fetches.get(), 1);
        }
    }

    #[test]
    fn child_hashchange_can_cancel_a_stale_declaration_restart() {
        let fetches = Cell::new(0);
        let fetch = |url: &str| {
            let body: &[u8] = if url.ends_with("/child") {
                br#"<!doctype html public "-//W3C//DTD HTML 4.01 Transitional//EN">
                    <object declare id=target data=/instance></object>"#
            } else { fetches.set(fetches.get() + 1); b"<p>instance</p>" };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.into(), content_type: "text/html".into(), body: body.into(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
        };
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments| children.render(
            1, 0, Source::Url("https://example.test/child"), "https://example.test/", None,
            ScriptSettings::for_frame(true, None), [320,180], (None,None), &fetch, &|_| None,
        ).unwrap();
        let initial = render(&mut children);
        let token = initial.document_token.clone();
        children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap()
            .eval("window.onhashchange = () => document.getElementById('target').remove()").unwrap();
        let change = child_history::Commit { url: "https://example.test/child#target".into(),
            position: HistoryPosition { length: 2, index: 1, state: None, ..Default::default() }, traversal: false,
            new_document: false, update_fragment_target: true, restored_regions: None };
        assert!(children.commit_fragment(1, &token, change, None));
        let after = render(&mut children);
        assert!(after.document.get_element_by_id("target").is_none());
        assert_eq!(fetches.get(), 0);
    }

    #[test]
    fn static_iframe_fragment_activates_legacy_declarations_and_retains_them() {
        let outer = "https://example.test/outer";
        let preview = "https://example.test/preview";
        let markup = r##"<body>
            <a href="#first">First</a><a href="#second">Second</a>
            <object id="first" declare="declare" data="/first"><p>Fallback</p></object>
            <object id="second" declare="declare" data="/second"><p>Fallback</p></object>
            <object id="unused" declare="declare" data="/unused"><p>Fallback</p></object>
            </body>"##;
        for xhtml in [false, true] {
            let requests = std::cell::RefCell::new(Vec::new());
            let docs = if xhtml {
                format!(r#"<html xmlns="http://www.w3.org/1999/xhtml">{markup}</html>"#)
            } else {
                format!(r#"<!doctype html public "-//W3C//DTD HTML 4.01 Transitional//EN">{markup}"#)
            };
            let fetch = |url: &str| {
                requests.borrow_mut().push(url.to_owned());
                let (content_type, text) = match url {
                    url if url == outer => ("text/html", r#"<iframe id=preview src=/wrapper></iframe>"#),
                    "https://example.test/wrapper" => ("text/html", "<iframe id=inner src=/preview></iframe>"),
                    url if url == preview => (if xhtml { "application/xhtml+xml" } else { "text/html" }, docs.as_str()),
                    "https://example.test/first" => ("text/html", "<p id=resolved>First loaded</p>"),
                    "https://example.test/second" => ("text/html", "<p id=resolved>Second loaded</p>"),
                    _ => panic!("unexpected request {url}"),
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(), content_type: content_type.into(),
                    body: text.as_bytes().to_vec(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let render = |children: &mut ChildDocuments| {
                children.render(1, 0, Source::Url(outer), outer, None,
                    ScriptSettings::for_frame(false, None), [320, 200], (None, None), &fetch, &|_| None,
                ).unwrap()
            };
            let mut children = ChildDocuments::default();
            let first = render(&mut children);
            let wrapper_id = first.document.get_element_by_id("preview").unwrap();
            let inner_id = first.nested[&wrapper_id].document.get_element_by_id("inner").unwrap();
            let path = vec![wrapper_id, inner_id];
            let make_fragment = |snapshot: &EmbeddedDocument, name: &str| {
                let url = format!("{preview}#{name}");
                EmbeddedDocument::capture_nested_fragment(&snapshot.document, &snapshot.nested, path.clone(), url).unwrap()
            };
            let reference = make_fragment(&first, "first");
            assert!(reference.activates_declaration);
            assert!(!children.activate_static_declaration(1, &Arc::new(()), &reference, None));
            let mut stale = reference.clone();
            stale.preview_ids[1] += 1;
            assert!(!children.activate_static_declaration(1, &first.document_token, &stale, None));
            assert!(first.nested[&wrapper_id].nested[&inner_id].nested.is_empty());
            assert!(children.activate_static_declaration(1, &first.document_token, &reference, None));
            let second = render(&mut children);
            let leaf = &second.nested[&wrapper_id].nested[&inner_id];
            let first_object = leaf.document.get_element_by_id("first").unwrap();
            assert_eq!(leaf.url, format!("{preview}#first"));
            assert!(leaf.nested[&first_object].document.get_element_by_id("resolved").is_some());
            let reference = make_fragment(&second, "second");
            assert!(children.activate_static_declaration(1, &second.document_token, &reference, None));
            let third = render(&mut children);
            let leaf = &third.nested[&wrapper_id].nested[&inner_id];
            let second_object = leaf.document.get_element_by_id("second").unwrap();
            assert_eq!(leaf.url, format!("{preview}#second"));
            assert_eq!(leaf.nested.len(), 2);
            assert!(leaf.nested[&first_object].document.get_element_by_id("resolved").is_some());
            assert!(leaf.nested[&second_object].document.get_element_by_id("resolved").is_some());
            assert_eq!(requests.borrow().iter().filter(|url| url.ends_with("/first")).count(), 1);
            assert_eq!(requests.borrow().iter().filter(|url| url.ends_with("/second")).count(), 1);
        }
    }

    #[test]
    fn nested_embed_retargeting_completes_before_the_containing_window_load() {
        let fetch = |url: &str| {
            let (content_type, body) = match url {
                "https://example.test/document" => ("text/html", br#"
                    <!doctype html><body>
                    <embed id=preview src=/first.svg onload="loaded(this)">
                    <embed src=/hidden.svg style="display:none"><embed src="file:///tmp/nested-embed-forbidden.svg">
                    <script>
                    const events = [];
                    function loaded(embed) {
                        const root = embed.getSVGDocument().documentElement;
                        events.push(root.id + ':' + embed.getBoundingClientRect().width);
                        if (root.id === 'first') embed.src = '/second.svg';
                    }
                    window.onload = () => document.body.setAttribute('data-order', events.join(','));
                    </script>
                "#.as_slice()),
                "https://example.test/first.svg" => ("image/svg+xml",
                    br#"<svg xmlns="http://www.w3.org/2000/svg" id="first" width="40" height="20"/>"#.as_slice()),
                "https://example.test/second.svg" => ("image/svg+xml",
                    br#"<svg xmlns="http://www.w3.org/2000/svg" id="second" width="70" height="20"/>"#.as_slice()),
                _ => panic!("unexpected embedded resource request: {url}"),
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(), content_type: content_type.into(), body: body.into(),
                refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let mut children = ChildDocuments::default();
        let snapshot = children.render(
            1, 0, Source::Url("https://example.test/document"), "https://example.test/",
            None, ScriptSettings::for_frame(true, None), [240, 100], (None, None), &fetch, &|_| None,
        ).unwrap();
        let document = &snapshot.document;
        let body = document.get_elements_by_tag_name("body")[0];
        assert_eq!(document.get_attribute(body, "data-order"), Some("first:40,second:70"));
        let preview = document.get_element_by_id("preview").unwrap();
        let displayed = &snapshot.nested[&preview];
        assert_eq!(displayed.url, "https://example.test/second.svg");
        assert_eq!((displayed.image.width, displayed.image.height), (70, 20));
    }

    #[test]
    fn nested_raster_navigation_reuses_pixels_in_session_history() {
        const PARENT: &str = "https://example.test/parent";
        const FIRST: &str = "https://example.test/first";
        const IMAGE: &str = "https://example.test/raster";
        let raster_fetches = Cell::new(0);
        let fetch = |url: &str| {
            let (content_type, body) = match url {
                PARENT => ("text/html", b"<!doctype html><object id=child data=/first width=80 height=80></object>".to_vec()),
                FIRST => ("text/html", br#"<!doctype html><script>
                    if (history.length === 1) addEventListener('load', () => location.assign('/raster'));
                    </script>"#.to_vec()),
                IMAGE => {
                    raster_fetches.set(raster_fetches.get() + 1);
                    let png = [
                        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82,
                        0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0,
                        12, 73, 68, 65, 84, 120, 156, 99, 16, 124, 104, 4, 0, 2, 43, 1,
                        37, 57, 222, 207, 83, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
                    ];
                    ("image/png", png.to_vec())
                }
                _ => panic!("unexpected fetch: {url}"),
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(), content_type: content_type.into(), body,
                refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let mut children = ChildDocuments::default();
        for command in ["", "history.back()", "history.forward()"] {
            if !command.is_empty() {
                children.slots.get_mut(&1).unwrap().document.with_engine(None, |engine| {
                    engine.eval(&format!("document.getElementById('child').contentWindow.{command}")).unwrap();
                });
            }
            let snapshot = children.render(
                1, 0, Source::Url(PARENT), PARENT, None, ScriptSettings::for_frame(true, None),
                [240, 120], (None, None), &fetch, &|_| panic!("image navigation must not fetch a second time"),
            ).unwrap();
            let node = snapshot.document.get_element_by_id("child").unwrap();
            let child = &snapshot.nested[&node];
            if command == "history.back()" {
                assert_eq!(child.url, FIRST);
                continue;
            }
            assert_eq!(child.url, IMAGE);
            assert_eq!(child.document.content_type, Some("image/png"));
            let img = child.document.get_elements_by_tag_name("img")[0];
            assert_eq!(child.document.get_attribute(img, "src"), Some(IMAGE));
            assert_eq!(&child.image.rgba[..4], &[17, 225, 50, 255]);
            children.slots.get_mut(&1).unwrap().document.with_engine(None, |engine| {
                assert!(engine.eval("document.getElementById('child').contentDocument.querySelector('img').naturalWidth === 1").unwrap().to_boolean());
            });
        }
        assert_eq!(raster_fetches.get(), 1);
    }

    #[test]
    fn nested_object_history_restores_the_previous_response_without_refetching() {
        let first_fetches = Cell::new(0);
        let second_fetches = Cell::new(0);
        let parent = "https://example.test/parent";
        let first = "https://example.test/first";
        let second = "https://example.test/second";
        let fetch = |url: &str| {
            let body = match url {
                url if url == parent => br#"
                    <!doctype html><body>
                    <object id=child data=/first classid=/unsupported onload="loaded(this)"></object>
                    <script>
                    const urls = [];
                    const windowProxies = [];
                    const documents = [];
                    function loaded(object) {
                        urls.push(object.contentDocument.URL);
                        windowProxies.push(object.contentWindow);
                        documents.push(object.contentDocument);
                        if (urls.length === 3) {
                            document.body.setAttribute('data-history', urls.join(' '));
                            document.body.setAttribute('data-identity',
                                String(windowProxies.every(proxy => proxy === windowProxies[0])
                                    && new Set(documents).size === 3));
                        }
                    }
                    </script>
                "#.as_slice(),
                url if url == first => {
                    first_fetches.set(first_fetches.get() + 1);
                    br#"<!doctype html><script>
                        window.onload = () => {
                            if (history.length === 1) {
                                parent.document.body.setAttribute('data-dirty', '');
                                location.assign('/second');
                            }
                        };
                    </script>"#.as_slice()
                }
                url if url == second => {
                    second_fetches.set(second_fetches.get() + 1);
                    br#"<!doctype html><script>
                        window.onload = () => history.back();
                    </script>"#.as_slice()
                }
                _ => panic!("unexpected embedded navigation request: {url}"),
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(),
                content_type: "text/html".into(),
                body: body.into(),
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };

        let mut children = ChildDocuments::default();
        let snapshot = children.render(
            1, 0, Source::Url(parent), "https://example.test/",
            None, ScriptSettings::for_frame(true, None), [240, 100], (None, None), &fetch, &|_| None,
        ).unwrap();
        let document = &snapshot.document;
        let body = document.get_elements_by_tag_name("body")[0];
        let expected_history = format!("{first} {second} {first}");
        assert_eq!(document.get_attribute(body, "data-history"), Some(expected_history.as_str()));
        assert_eq!(document.get_attribute(body, "data-identity"), Some("true"));
        assert_eq!((first_fetches.get(), second_fetches.get()), (1, 1));
    }

    #[test]
    fn nested_history_restores_viewport_for_each_entry() {
        let parent = "https://example.test/parent";
        let first = "https://example.test/first";
        let second = "https://example.test/second";
        let fetch = |url: &str| {
            let markup = match url {
                url if url == parent => "<!doctype html><object id=leaf data=/first width=200 height=120></object>",
                url if url == first || url == second => "<!doctype html><div style='height:1400px'>Tall document</div>",
                _ => panic!("unexpected request: {url}"),
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(),
                content_type: "text/html".into(),
                body: markup.as_bytes().to_vec(),
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments| {
            children.render(
                1, 0, Source::Url(parent), "https://example.test/", None,
                ScriptSettings::for_frame(true, None), [240, 180], (None, None), &fetch, &|_| None,
            ).unwrap()
        };
        let parent_snapshot = render(&mut children);
        let node = parent_snapshot.document.get_element_by_id("leaf").unwrap();
        for (script, url, scroll_y) in [
            ("leaf.scrollTo(0, 200)", first, 200.0),
            ("leaf.history.pushState(null, '', '?entry=2'); leaf.scrollTo(0, 450)", "https://example.test/first?entry=2", 450.0),
            ("leaf.location.assign('/second')", second, 0.0),
            ("leaf.scrollTo(0, 280)", second, 280.0),
            ("leaf.history.back()", "https://example.test/first?entry=2", 450.0),
            ("leaf.history.back()", first, 200.0),
            ("leaf.history.forward()", "https://example.test/first?entry=2", 450.0),
            ("leaf.history.forward()", second, 280.0),
        ] {
            let child = children.slots.get_mut(&1).unwrap();
            child.document.with_engine(None, |engine| {
                engine.eval(&format!("{{ const leaf = document.getElementById('leaf').contentWindow; {script}; }}")).unwrap();
            }).unwrap();
            let snapshot = render(&mut children);
            let leaf = &snapshot.nested[&node];
            assert_eq!(leaf.url, url, "{script}");
            assert_eq!(leaf.viewport_offset(), [0.0, scroll_y], "{script}");
        }
    }

    #[test]
    fn nested_http_reload_preserves_history_and_window_proxy() {
        let parent = "https://example.test/parent";
        let leaf = "https://example.test/leaf";
        for tag in ["object", "embed"] {
            let fetches = Cell::new(0);
            let attribute = if tag == "object" { "data" } else { "src" };
            let fetch = |url: &str| {
                let markup = if url == parent {
                    format!("<!doctype html><body><{tag} {attribute}=/leaf></{tag}>")
                } else {
                    assert_eq!(url, leaf, "the network request omits the fragment");
                    fetches.set(fetches.get() + 1);
                    let script = match fetches.get() {
                        1 => r#"
                            parent.savedProxy = window;
                            parent.savedDocument = document;
                            history.pushState({value: 1}, '', '#middle');
                            history.pushState({value: 2}, '', '#forward');
                            addEventListener('popstate', () => location.reload(), {once:true});
                            history.back();
                        "#,
                        2 => r#"
                            const parentBody = parent.document.body;
                            parentBody.setAttribute('data-first', [
                                window === parent.savedProxy, document !== parent.savedDocument,
                                history.length, history.state.value, location.hash
                            ].join(':'));
                            addEventListener('popstate', () => {
                                parentBody.setAttribute('data-forward', history.state.value);
                                history.go(0);
                            }, {once:true});
                            history.forward();
                        "#,
                        3 => r#"
                            parent.document.body.setAttribute('data-second', [
                                window === parent.savedProxy, document !== parent.savedDocument,
                                history.length, history.state.value, location.hash
                            ].join(':'));
                        "#,
                        count => panic!("unexpected extra fetch {count}"),
                    };
                    format!("<!doctype html><p id=fresh>Fresh {}</p><script>onload = () => {{ {script} }}</script>", fetches.get())
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(), content_type: "text/html".into(),
                    body: markup.into_bytes(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut children = ChildDocuments::default();
            let snapshot = children.render(
                1, 0, Source::Url(parent), "https://example.test/", None,
                ScriptSettings::for_frame(true, None), [240, 150], (None, None), &fetch, &|_| None,
            ).unwrap();
            let body = snapshot.document.get_elements_by_tag_name("body")[0];
            assert_eq!(fetches.get(), 3, "{tag}");
            assert_eq!(snapshot.document.get_attribute(body, "data-first"), Some("true:true:3:1:#middle"), "{tag}");
            assert_eq!(snapshot.document.get_attribute(body, "data-forward"), Some("2"), "{tag}");
            assert_eq!(snapshot.document.get_attribute(body, "data-second"), Some("true:true:3:2:#forward"), "{tag}");
            let child = snapshot.nested.values().next().unwrap();
            assert_eq!(child.url, format!("{leaf}#forward"));
            let fresh = child.document.get_element_by_id("fresh").unwrap();
            assert_eq!(child.document.text_content(fresh), "Fresh 3");
        }
    }

    #[test]
    fn nested_reload_from_a_replaced_source_does_not_fetch_the_old_document() {
        let parent = "https://example.test/parent";
        let leaf = "https://example.test/leaf";
        let replacement = "https://example.test/replacement";
        let fetches = Cell::new(0);
        let fetch = |url: &str| {
            let markup = match url {
                url if url == parent => r#"<object id=child data=/leaf onload="
                    if (this.contentDocument.URL.endsWith('/leaf')) {
                        this.contentWindow.location.reload();
                        this.data = '/replacement';
                    }"></object>"#,
                url if url == leaf => {
                    fetches.set(fetches.get() + 1);
                    "<p>First</p>"
                }
                url if url == replacement => "<p>Replacement</p>",
                _ => panic!("unexpected fetch {url}"),
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.to_owned(), content_type: "text/html".into(),
                body: markup.as_bytes().to_vec(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let mut children = ChildDocuments::default();
        let snapshot = children.render(
            1, 0, Source::Url(parent), "https://example.test/", None,
            ScriptSettings::for_frame(true, None), [240, 150], (None, None), &fetch, &|_| None,
        ).unwrap();
        let child = snapshot.document.get_element_by_id("child").unwrap();
        assert_eq!(snapshot.nested[&child].url, replacement);
        assert_eq!(fetches.get(), 1);
    }

    #[test]
    fn nested_navigation_resumes_after_reaching_the_paint_pass_limit() {
        let parent = "https://example.test/parent";
        let fetch = |url: &str| {
            let markup = if url == parent {
                "<!doctype html><embed id=child src=/step/0>".to_owned()
            } else {
                let step: usize = url
                    .strip_prefix("https://example.test/step/")
                    .unwrap()
                    .parse()
                    .unwrap();
                if step < 9 {
                    format!(
                        "<!doctype html><script>onload = () => location.replace('/step/{}')</script>",
                        step + 1
                    )
                } else if step == 9 {
                    "<!doctype html><meta http-equiv=refresh content='0; url=/step/10'>".to_owned()
                } else {
                    assert_eq!(step, 10);
                    "<!doctype html><p>Completed</p>".to_owned()
                }
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(),
                content_type: "text/html".into(),
                body: markup.into_bytes(),
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let render = |children: &mut ChildDocuments| {
            children.render(
                1, 0, Source::Url(parent), "https://example.test/",
                None, ScriptSettings::for_frame(true, None), [240, 100], (None, None), &fetch, &|_| None,
            ).unwrap()
        };
        let mut children = ChildDocuments::default();
        let first = render(&mut children);
        let child = first.document.get_element_by_id("child").unwrap();
        assert_eq!(first.nested[&child].url, "https://example.test/step/7");
        assert_eq!(children.next_timer_delay(None), Some(Duration::ZERO));
        assert!(children.pump_timers(None));
        let completed = render(&mut children);
        assert_eq!(completed.nested[&child].url, "https://example.test/step/10");
        assert_eq!(children.next_timer_delay(None), None);
    }

    #[test]
    fn timer_driven_nested_get_actions_share_the_leaf_navigation_policy() {
        let parent = "https://example.test/parent";
        let initial = "https://example.test/first";
        let cases = [
            ("", "document.getElementById('form').requestSubmit()", Some("https://example.test/second?entry=filled")),
            ("", "document.getElementById('link').click()", Some("https://example.test/second?kind=link")),
            ("_blank", "document.getElementById('form').requestSubmit()", None),
        ];
        for (target, action, expected) in cases {
            let calls = Cell::new(0);
            let fetch = |url: &str| {
                let markup = if url == parent {
                    "<!doctype html><embed id=child src=/first>".to_owned()
                } else if url == initial {
                    format!("<!doctype html><body>
                        <form id=form action=/second target='{target}'><input name=entry value=filled></form>
                        <a id=link href='/second?kind=link'>Next</a>
                        <script>window.onload=()=>setTimeout(()=>{action},0)</script>")
                } else {
                    assert_eq!(Some(url), expected);
                    calls.set(calls.get() + 1);
                    "<!doctype html><p>Destination</p>".to_owned()
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.into(),
                    content_type: "text/html".into(),
                    body: markup.into_bytes(),
                    refresh_header: None,
                    default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut children = ChildDocuments::default();
            let child = children.render(
                1, 0, Source::Url(parent), "https://example.test/", None,
                ScriptSettings::for_frame(true, None), [240, 100], (None, None), &fetch, &|_| None,
            ).unwrap();
            let owner = child.document.get_element_by_id("child").unwrap();
            assert_eq!(child.nested[&owner].url, expected.unwrap_or(initial));
            assert_eq!(calls.get(), usize::from(expected.is_some()));
        }
    }

    #[test]
    fn nested_parent_post_source_validation_sees_mutation_before_the_next_paint() {
        for markup in [
            "<embed id=sender src=/sender width=70 height=60>",
            "<iframe id=sender src=/sender width=70 height=60></iframe>",
        ] {
            let origin = "https://example.test/";
            let mut document = donnatella_html::parse("<iframe id=ancestor src=/parent></iframe>");
            document.set_url(Some(origin.to_owned()));
            let ancestor = document.get_element_by_id("ancestor").unwrap();
            let mut engine = JsEngine::new(document).unwrap();
            let fetch = |url: &str| {
                let markup = match url.strip_prefix(origin).unwrap() {
                    "parent" => markup,
                    "sender" => "<p>Submitting child</p>",
                    _ => panic!("unexpected resource {url}"),
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(), content_type: "text/html".into(), body: markup.as_bytes().to_vec(),
                    refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut children = ChildDocuments::default();
            let displayed = children.render_with_agent(
                ancestor, 0, None, Source::Url("https://example.test/parent"), origin, None,
                ScriptSettings::for_frame(true, None), [200, 120], (None, None), &fetch, &|_| None, Some(&mut engine),
            ).unwrap();
            let sender = displayed.document.get_element_by_id("sender").unwrap();
            let source = ParentPostSource {
                node: sender, owner: embedded::LiveSource::of(&displayed.document, sender).unwrap(),
                token: displayed.nested[&sender].document_token.clone(), security_url: origin.to_owned(),
            };
            assert!(children.parent_post_source_is_current(ancestor, &displayed.document_token, &source, &mut engine));
            children.slots.get_mut(&ancestor).unwrap().document.with_engine(Some(&mut engine), |engine| {
                engine.host.doc.borrow_mut().set_attribute(sender, "src", "/replacement");
            }).unwrap();
            assert_eq!(displayed.document.content_attribute(sender, "src"), Some("/sender"));
            assert!(!children.parent_post_source_is_current(ancestor, &displayed.document_token, &source, &mut engine));
        }
    }

    #[test]
    fn nested_named_parent_precedes_its_other_children_and_keeps_its_history() {
        let outer = "https://example.test/outer";
        let initial = "https://example.test/initial";
        let result = "https://example.test/result?entry=sent";
        let cases = [
            ("receiver", "", "link", None, true, false),
            ("receiver", "", "form", None, true, false),
            ("receiver", "receiver", "link", None, false, true),
            ("Receiver", "", "form", None, false, false),
            ("receiver", "", "link", Some("allow-scripts allow-same-origin allow-forms"), false, false),
        ];
        for (name, sender_name, trigger, sandbox, replace_parent, replace_sender) in cases {
            let calls = Cell::new(0);
            let fetch = |url: &str| {
                let markup = match url.strip_prefix("https://example.test/").unwrap() {
                    "outer" => "<!doctype html><object id=ancestor name=receiver data=/initial width=240 height=140></object>".into(),
                    "initial" => format!(r#"
                        <!doctype html><embed id=sender name="{sender_name}" src=/sender width=80 height=65>
                        <object id=other name=receiver data=/other width=80 height=65></object>"#),
                    "sender" => format!(r#"
                        <!doctype html><a id=link href="/result?entry=sent" target="{name}">Link</a>
                        <form id=form action="/result" target="{name}"><input name=entry value=sent></form>
                        <script>onload = () => {{
                            if (parent.history.length === 1) setTimeout(() => {{
                                const element = document.getElementById("{trigger}");
                                if (element.localName === "form") element.requestSubmit();
                                else element.click();
                            }}, 0);
                        }};</script>"#),
                    "other" => "<p>Sibling receiver</p>".into(),
                    "result?entry=sent" => {
                        assert!(replace_parent || replace_sender);
                        calls.set(calls.get() + 1);
                        "<p>Named response</p>".into()
                    }
                    _ => panic!("unexpected request {url}"),
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(), content_type: "text/html".into(), body: markup.into_bytes(),
                    refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let render = |children: &mut ChildDocuments| {
                children.render(1, 0, Source::Url(outer), outer, None, ScriptSettings::for_frame(true, sandbox),
                    [300, 160], (None, None), &fetch, &|_| None,
                ).unwrap()
            };
            let mut children = ChildDocuments::default();
            let snapshot = render(&mut children);
            let ancestor = snapshot.document.get_element_by_id("ancestor").unwrap();
            let parent = &snapshot.nested[&ancestor];
            assert_eq!(parent.url, if replace_parent { result } else { initial });
            if replace_parent {
                let traverse = |children: &mut ChildDocuments, method: &str| {
                    children.slots.get_mut(&1).unwrap().document.with_engine(None, |engine| {
                        engine.eval(&format!("document.getElementById('ancestor').contentWindow.history.{method}()")).unwrap();
                    });
                };
                traverse(&mut children, "back");
                assert_eq!(render(&mut children).nested[&ancestor].url, initial);
                traverse(&mut children, "forward");
                assert_eq!(render(&mut children).nested[&ancestor].url, result);
            } else {
                let sender = parent.document.get_element_by_id("sender").unwrap();
                let other = parent.document.get_element_by_id("other").unwrap();
                assert_eq!(parent.nested[&sender].url, if replace_sender { result } else { "https://example.test/sender" });
                assert_eq!(parent.nested[&other].url, "https://example.test/other");
            }
            assert_eq!(calls.get(), usize::from(replace_parent || replace_sender));
        }
    }

    #[test]
    fn nested_named_sibling_navigation_keeps_source_and_destination_histories_separate() {
        let parent = "https://example.test/parent";
        let cases = [
            ("receiver", "form", None, Some("https://example.test/next?entry=send")),
            ("receiver", "link", None, Some("https://example.test/next?kind=link")),
            ("Receiver", "link", None, None),
            ("receiver", "form", Some("allow-scripts allow-same-origin allow-forms"), None),
        ];
        for (target, trigger, sandbox, expected) in cases {
            let fetches = Cell::new(0);
            let fetch = |url: &str| {
                let body = match url.strip_prefix("https://example.test/").unwrap() {
                    "parent" => r#"
                        <!doctype html><body>
                        <embed id=sender src=/sender width=90 height=70>
                        <object id=first name=receiver data=/receiver width=90 height=70></object>
                        <object id=second name=receiver data=/second width=90 height=70></object>
                    "#.to_owned(),
                    "sender" => format!(r#"
                        <form id=form action=/next target="{target}"><input name=entry value=send></form>
                        <a id=link href="/next?kind=link" target="{target}">Send</a>
                        <script>
                        onload = () => setTimeout(() => {{
                            const node = document.getElementById("{trigger}");
                            if (node.localName === "form") node.requestSubmit();
                            else node.click();
                        }}, 0);
                        </script>
                    "#),
                    "receiver" => "<p>Original receiver</p>".to_owned(),
                    "second" => "<p>Other receiver</p>".to_owned(),
                    _ => {
                        assert_eq!(Some(url), expected, "unexpected network navigation");
                        fetches.set(fetches.get() + 1);
                        "<p>Targeted receiver</p>".to_owned()
                    }
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(), content_type: "text/html".into(), body: body.into_bytes(),
                    refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut children = ChildDocuments::default();
            let render = |children: &mut ChildDocuments| {
                children.render(
                    1, 0, Source::Url(parent), parent, None,
                    ScriptSettings::for_frame(true, sandbox), [320, 130], (None, None), &fetch, &|_| None,
                ).unwrap()
            };
            let initial_receiver = "https://example.test/receiver";
            let displayed = render(&mut children);
            let sender = displayed.document.get_element_by_id("sender").unwrap();
            let first = displayed.document.get_element_by_id("first").unwrap();
            let second = displayed.document.get_element_by_id("second").unwrap();
            assert_eq!(displayed.nested[&sender].url, "https://example.test/sender");
            assert_eq!(displayed.nested[&first].url, expected.unwrap_or(initial_receiver));
            assert_eq!(displayed.nested[&second].url, "https://example.test/second");
            if let Some(expected) = expected {
                let navigate_history = |children: &mut ChildDocuments, operation: &str| {
                    children.slots.get_mut(&1).unwrap().document.with_engine(None, |engine| {
                        engine.eval(&format!("document.getElementById('first').contentWindow.history.{operation}()")).unwrap();
                    });
                };
                navigate_history(&mut children, "back");
                assert_eq!(render(&mut children).nested[&first].url, initial_receiver);
                navigate_history(&mut children, "forward");
                assert_eq!(render(&mut children).nested[&first].url, expected);
            }
            assert_eq!(fetches.get(), usize::from(expected.is_some()));
        }
    }

    #[test]
    fn lazy_nested_iframes_use_the_current_visibility_request_and_keep_the_window() {
        let base = "https://example.test/outer";
        let markup = r#"<body><div style="height:950px"></div>
            <iframe id=frame loading=lazy src=/old width=120 height=60
                onload="loaded++"></iframe>
            <script>
                let loaded = 0;
                let parentLoaded = false;
                const frame = document.getElementById('frame');
                const windowBefore = frame.contentWindow;
                window.onload = () => { parentLoaded = loaded === 0; };
            </script>"#;
        let fetches = RefCell::new(Vec::new());
        let fetch = |url: &str| {
            let source = if url == base {
                markup
            } else {
                fetches.borrow_mut().push(url.to_owned());
                "<script>window.leafRan = true;</script><p>Loaded</p>"
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(), content_type: "text/html".into(),
                body: source.as_bytes().to_vec(),
                refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let render = |children: &mut ChildDocuments| children.render(
            1, 0, Source::Url(base), base, None,
            ScriptSettings::for_frame(true, None), [200, 120], (None, None), &fetch, &|_| None,
        ).unwrap();
        let mut children = ChildDocuments::default();
        let first = render(&mut children);
        let frame = first.document.get_element_by_id("frame").unwrap();
        assert_eq!(first.nested[&frame].url, "about:blank");
        assert!(fetches.borrow().is_empty());
        assert!(!first.load_pending);
        let visibility = |snapshot: EmbeddedDocument| {
            let slot = crate::frames::FrameSlot { node: 1, name: None, src: None, bounds: [0., 0., 200., 120.] };
            let mut state = crate::frames::FrameState::default();
            state.content.push(snapshot.into_frame(slot));
            let view = (0., 0., 200., 120.);
            assert!(!crate::lazy_images::resume_child_loads(&mut state, view));
            state.content[0].offset = [0., 750.];
            assert!(crate::lazy_images::resume_child_loads(&mut state, view));
            crate::lazy_images::child_visibility(&state)
        };
        let old = visibility(first);
        let engine = children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap();
        assert!(engine.eval("parentLoaded && loaded === 0").unwrap().to_boolean());
        engine.host.doc.borrow_mut().set_attribute(frame, "src", "/fresh");

        children.set_visible_images(1.0, old);
        let second = render(&mut children);
        assert_eq!(second.nested[&frame].url, "about:blank");
        assert!(fetches.borrow().is_empty());
        children.set_visible_images(1.0, visibility(second));
        let third = render(&mut children);
        assert_eq!(third.nested[&frame].url, "https://example.test/fresh");
        assert_eq!(*fetches.borrow(), ["https://example.test/fresh"]);
        render(&mut children);
        assert_eq!(fetches.borrow().len(), 1);
        assert!(children.slots.get_mut(&1).unwrap().document.engine_mut().unwrap().eval(
            "parentLoaded && loaded === 1 && frame.contentWindow === windowBefore && \
             windowBefore.leafRan && windowBefore.history.length === 1",
        ).unwrap().to_boolean());
    }

    #[test]
    fn lazy_visibility_belongs_to_the_child_document_that_was_painted() {
        let mut children = ChildDocuments::with_image_client(donnatella_net::Client::default());
        let parent = "https://example.test/";
        let image = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        let markup = format!(
            "<img id=target loading=lazy src='{image}' width=24 height=24>
             <script>
             const img = document.getElementById('target');
             img.onload = () => img.setAttribute('loaded', String(img.naturalWidth));
             </script>"
        );
        let render = |children: &mut ChildDocuments, epoch| {
            children.render(1, epoch, Source::Inline { markup: &markup, inherited_base: parent },
                parent, None, ScriptSettings {
                    enabled: true, opaque_origin: false, forms_allowed: true, meta_refresh_allowed: true, link_policy: crate::page_runtime::LinkPolicy::Unrestricted,
                }, [200, 100], (None, None), &|_| None, &|_| None).unwrap()
        };
        let first = render(&mut children, 0);
        let id = first.document.get_element_by_id("target").unwrap();
        assert_eq!(first.document.get_attribute(id, "loaded"), None);
        let visible = |token| HashMap::from([(1, crate::lazy_images::ChildRequests {
            token, images: HashMap::from([(id, image.into())]), iframes: Default::default(), live_iframes: Default::default(), nested: Arc::default(),
        })]);
        let old_visibility = visible(first.document_token);
        children.set_visible_images(1.0, old_visibility);
        let second = render(&mut children, 1);
        assert_eq!(second.document.get_attribute(id, "loaded"), None);

        children.set_visible_images(1.0, visible(second.document_token));
        let loaded = render(&mut children, 1);
        assert_eq!(loaded.document.get_attribute(id, "loaded"), Some("1"));
    }

    #[test]
    fn lazy_image_visibility_is_discarded_when_a_nested_object_replaces_its_document() {
        let image = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        let source = |version| {
            let markup = format!("<img id=target width=24 height=24 loading=lazy src='{image}'
                onload=\"this.setAttribute('data-loaded', String(this.naturalWidth))\"><!-- {version} -->");
            let encoded: String = markup.bytes().map(|byte| format!("%{byte:02X}")).collect();
            format!("data:text/html,{encoded}")
        };
        let markup = format!("<object id=inner width=120 height=66 data='{}'></object>", source(1));
        let base = "https://example.test/";
        let mut children = ChildDocuments::with_image_client(donnatella_net::Client::default());
        let render = |children: &mut ChildDocuments| children.render(
            1, 0, Source::Inline { markup: &markup, inherited_base: base },
            base, None, ScriptSettings::for_frame(true, None), [200, 100],
            (None, None), &|_| None, &|_| None,
        ).unwrap();
        let first = render(&mut children);
        let inner = first.document.get_element_by_id("inner").unwrap();
        let outer_token = first.document_token.clone();
        let verify_image = |snapshot: &EmbeddedDocument, loaded: Option<&str>| {
            let leaf = &snapshot.nested[&inner];
            let img = leaf.document.get_element_by_id("target").unwrap();
            assert_eq!(leaf.paint.lazy_images.deferred.is_empty(), loaded.is_some());
            assert_eq!(leaf.document.get_attribute(img, "data-loaded"), loaded);
        };
        let visible = |snapshot: EmbeddedDocument| {
            let slot = crate::frames::FrameSlot { node: 1, name: None, src: None, bounds: [0., 0., 200., 100.] };
            let mut frame_state = crate::frames::FrameState::default();
            frame_state.content.push(snapshot.into_frame(slot));
            assert!(crate::lazy_images::resume_child_loads(&mut frame_state, (0., 0., 200., 100.)));
            let visible = crate::lazy_images::child_visibility(&frame_state);
            assert_eq!(visible[&1].nested[&inner].images.len(), 1);
            visible
        };
        verify_image(&first, None);
        let first_token = first.nested[&inner].document_token.clone();
        let stale = visible(first);
        children.slots.get_mut(&1).unwrap().document.with_engine(None, |engine| {
            engine.host.doc.borrow_mut().set_attribute(inner, "data", &source(2));
        }).unwrap();
        children.set_visible_images(1.0, stale);
        let second = render(&mut children);
        assert!(Arc::ptr_eq(&second.document_token, &outer_token));
        assert!(!Arc::ptr_eq(&second.nested[&inner].document_token, &first_token));
        verify_image(&second, None);
        children.set_visible_images(1.0, visible(second));
        verify_image(&render(&mut children), Some("1"));
    }

    #[test]
    fn reloaded_child_scroll_regions_match_verified_locators_and_keep_startup_offsets() {
        let parent = donnatella_html::parse("<iframe id=child></iframe>");
        let node = parent.get_element_by_id("child").unwrap();
        let host = crate::frames::InlineTarget::from_document(&parent, node).unwrap();
        let url = "https://example.test/parent";
        let markup = "<style>.port { width: 70px; height: 50px; overflow:scroll } .content { width:300px;height:400px }</style>
            <div class=port id=restored><div class=content></div></div>
            <div class=port id=scripted><div class=content></div></div>
            <script>if (history.state) document.getElementById('scripted').scrollTop = 33;</script>";
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments, epoch| children.render(
            node, epoch, Source::Inline { markup, inherited_base: url }, url, None,
            ScriptSettings::for_frame(true, None), [180, 130], (None, None), &|_| None, &|_| None,
        ).unwrap();
        let initial = render(&mut children, 0);
        let token = initial.document_token.clone();
        let mut history = child_history::Histories::default();
        let mut entry = initial.history_entry.unwrap();
        let engine = children.slots.get_mut(&node).unwrap().document.engine_mut().unwrap();
        engine.eval("history.replaceState({ reload: true }, '');").unwrap();
        entry.state = Some(engine.take_history_edits().pop().unwrap().state);
        let restored = initial.document.get_element_by_id("restored").unwrap();
        let scripted = initial.document.get_element_by_id("scripted").unwrap();
        entry.element_scroll = Some(Arc::new(crate::history_regions::ScrollRegions::capture_child(
            &token, &initial.document, [(restored, [999., 999.]), (scripted, [0., 240.])],
        )));
        history.publish_entry(node, host, &entry);
        history.begin_document(node, child_history::Update::Reload, Some(entry), None);
        children.set_history(history.render_snapshot(), &parent);
        let child = render(&mut children, 1);
        assert!(!Arc::ptr_eq(&child.document_token, &token));
        assert_eq!(child.paint.scrollports[&restored].offset, [230., 350.]);
        assert_eq!(child.paint.scrollports[&scripted].offset, [0., 33.]);
        let engine = children.slots.get_mut(&node).unwrap().document.engine_mut().unwrap();
        assert!(engine.eval(
            "document.getElementById('restored').scrollTop === 350 && document.getElementById('scripted').scrollTop === 33",
        ).unwrap().to_boolean());
    }

    #[test]
    fn navigation_waits_for_its_child_and_fragment_commits_use_the_runtime_token() {
        let mut children = ChildDocuments::default();
        let scripting = ScriptSettings {
            enabled: true,
            opaque_origin: false,
            forms_allowed: true,
            meta_refresh_allowed: true, link_policy: crate::page_runtime::LinkPolicy::Unrestricted,
        };
        let fetch = |url: &str| {
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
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
                    None,
                    scripting,
                    [120, 80],
                    (None, None),
                    &fetch,
                    &|_| None,
                )
                .unwrap();
            assert!(snapshot.runtime.is_some());
            snapshot.document_token
        };
        let fragment_commit = || child_history::Commit {
            url: "https://example.test/child#next".into(),
            position: HistoryPosition {
                length: 2,
                index: 1,
                state: None,
                ..Default::default()
            },
            new_document: false,
            traversal: false,
            update_fragment_target: true,
            restored_regions: None,
        };
        let token = render(&mut children, 0);
        assert!(children.take_navigations(|_, _| false, None).is_empty());
        let pending =
            children.take_navigations(|node, current| node == 1 && Arc::ptr_eq(current, &token), None);
        assert_eq!(
            pending[0].output.request,
            Some(NavigationRequest::Load {
                url: "https://example.test/child#next".into(),
                replace: false,
                initiator: None,
            })
        );
        assert!(children.take_navigations(|_, _| true, None).is_empty());

        let engine = children
            .slots
            .get_mut(&1)
            .unwrap()
            .document
            .engine_mut()
            .unwrap();
        assert!(engine.eval("seen.length === 0").unwrap().to_boolean());
        children.commit_fragment(1, &token, fragment_commit(), None);
        children.commit_fragment(1, &token, fragment_commit(), None);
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
        children.commit_fragment(1, &token, fragment_commit(), None);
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
    fn targeted_get_checks_redirects_without_an_image_client() {
        let (start, finish, referrer, server) = super::form_redirect_server();
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments, url: &str| {
            children.render(
                1, 0, Source::Refresh(url, &referrer), &start, None,
                ScriptSettings::for_frame(false, None), [160, 100], (None, None),
                &|_| panic!("form bypassed policy-aware fetch"), &|_| None,
            )
        };
        assert!(render(&mut children, &start).is_none());
        assert_eq!(render(&mut children, &finish).unwrap().url, finish);
        server.join().unwrap();
    }

    #[test]
    fn runtime_and_fetched_document_survive_resize_but_restart_on_navigation() {
        let mut children = ChildDocuments::default();
        let fetches = Cell::new(0);
        let fetch = |url: &str| {
            fetches.set(fetches.get() + 1);
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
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
                    None,
                    ScriptSettings {
                        enabled: scripting,
                        opaque_origin: false,
                        forms_allowed: true,
                        meta_refresh_allowed: true, link_policy: crate::page_runtime::LinkPolicy::Unrestricted,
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

    #[test]
    fn srcdoc_refresh_reloads_retained_source_and_respects_sandbox() {
        let parent = "https://example.test/parent";
        for (content, sandbox, expected) in [
            ("0", None, true),
            ("0;url=about:srcdoc", None, true),
            ("0", Some("allow-same-origin"), false),
            ("0", Some("allow-scripts"), true),
        ] {
            let markup = format!("<meta http-equiv=refresh content='{content}'><p>original</p>");
            let mut children = ChildDocuments::default();
            let first = children.render(1, 0, Source::Inline { markup: &markup, inherited_base: parent },
                parent, None, ScriptSettings::for_frame(true, sandbox), [120, 80], (None, None),
                &|_| panic!("srcdoc refresh must not fetch"), &|_| None).unwrap();
            let token = first.document_token;
            assert!(children.take_navigations(|_, _| false, None).is_empty(), "stale target");
            let pending = children.take_navigations(|node, current| node == 1 && Arc::ptr_eq(current, &token), None);
            assert_eq!(pending.len(), usize::from(expected), "{content} {sandbox:?}");
            if expected { assert!(matches!(&pending[0].output.request, Some(NavigationRequest::Load { url, replace: true, .. }) if url == "about:srcdoc")); }
        }
    }

    #[test]
    fn srcdoc_refresh_and_scripted_reload_reuse_the_inline_history_response() {
        for scripted in [false, true] {
            check_srcdoc_reload(scripted);
        }
    }

    fn check_srcdoc_reload(scripted: bool) {
        let parent_url = "https://example.test/parent";
        let parent = donnatella_html::parse("<iframe id=frame srcdoc='original'></iframe>");
        let node = parent.get_element_by_id("frame").unwrap();
        let host = crate::frames::InlineTarget::from_document(&parent, node).unwrap();
        let markup = "<p id=value>original</p><script>document.getElementById('value').textContent='boot';</script>";
        let mut children = ChildDocuments::default();
        let render = |children: &mut ChildDocuments, epoch| children.render(node, epoch,
            Source::Inline { markup, inherited_base: parent_url }, parent_url, None,
            ScriptSettings::for_frame(true, None), [120, 80], (None, None),
            &|_| panic!("inline reload must not fetch"), &|_| None).unwrap();
        let mut state = crate::frames::FrameState::default();
        if scripted {
            let blank = children.render(node, 0, Source::InitialBlank { inherited_base: parent_url },
                parent_url, None, ScriptSettings::for_frame(true, None), [120, 80], (None, None),
                &|_| panic!("a deferred placeholder must not fetch"), &|_| None).unwrap();
            state.history.publish_entry(node, host.clone(), blank.history_entry.as_ref().unwrap());
        }
        let first = render(&mut children, 0);
        let token = first.document_token.clone();
        let entry = first.history_entry.clone().unwrap();
        state.history.publish_entry(node, host, &entry);
        let engine = children.slots.get_mut(&node).unwrap().document.engine_mut().unwrap();
        engine.eval(if scripted {
            "history.pushState({value: 1}, '', 'about:srcdoc#kept')"
        } else {
            "history.replaceState({value: 1}, '')"
        }).unwrap();
        for mut edit in engine.take_history_edits() {
            let regions = crate::history_regions::ScrollRegions::capture_child(
                &token, &engine.host.doc.borrow(), std::mem::take(&mut edit.element_scroll),
            );
            state.history.edit(node, (edit, Arc::new(regions)));
        }
        assert!(state.history.position(node).state.is_some());
        state.content.push(first.into_frame(crate::frames::FrameSlot {
            node, name: None, src: None, bounds: [0., 0., 120., 80.],
        }));
        let reload = |state: &mut crate::frames::FrameState, token: &Arc<()>| {
            if scripted {
                state.reload_srcdoc(node, token)
            } else {
                state.replace_srcdoc(node, token, "about:srcdoc")
            }
        };
        assert!(!reload(&mut state, &Arc::new(())), "stale token");
        assert!(reload(&mut state, &token));
        assert!(!reload(&mut state, &token), "old document invalidated");
        let history = state.history.render_snapshot();
        assert_eq!(history[&node].position.length, if scripted { 2 } else { 1 });
        assert_eq!(history[&node].position.state.is_some(), scripted);
        assert_eq!(history[&node].position.index, usize::from(scripted));
        let url = if scripted { "about:srcdoc#kept" } else { "about:srcdoc" };
        let retained = history[&node].restored.as_ref().unwrap();
        assert_eq!(retained.response.markup.as_ref(), markup);
        assert_eq!(retained.url, url);
        children.set_history(history, &parent);
        let second = render(&mut children, state.child_epochs[&node]);
        assert!(!Arc::ptr_eq(&token, &second.document_token));
        assert_eq!(second.document.text_content(second.document.get_element_by_id("value").unwrap()), "boot");
        assert_eq!(second.document.url.as_deref(), Some(url));
        let engine = children.slots.get_mut(&node).unwrap().document.engine_mut().unwrap();
        let expression = if scripted { "history.state.value === 1" } else { "history.state === null" };
        assert!(engine.eval(expression).unwrap().to_boolean());
    }

    #[test]
    fn child_reports_all_planned_forms_before_replacing_their_source() {
        let mut children = ChildDocuments::default();
        let snapshot = children.render(
            1,
            0,
            Source::Inline {
                markup: "<form id=f action=/inside></form><form id=g action=/outside target=_blank method=post></form>",
                inherited_base: "https://example.test/parent",
            },
            "https://example.test/parent",
            None,
            ScriptSettings::for_frame(true, None),
            [120, 80],
            (None, None),
            &|_| None,
            &|_| None,
        ).unwrap();
        let child = children.slots.get_mut(&1).unwrap();
        let engine = child.document.engine_mut().unwrap();
        engine.eval(r#"
            document.getElementById('f').submit();
            document.getElementById('g').submit();
        "#).unwrap();

        let token = &snapshot.document_token;
        assert!(children.take_navigations(|_, _| false, None).is_empty());
        let ready = children.take_navigations(|node, current| node == 1 && Arc::ptr_eq(current, token), None);
        assert_eq!(ready.len(), 2);
        assert!(ready.iter().all(|entry| Arc::ptr_eq(&entry.token, token)));
        assert!(matches!(ready[0].output.action.as_ref(),
            Some(crate::ControlAction::Navigate { request: crate::Submission::Get { url, .. }, target: None, .. })
                if url == "https://example.test/inside?"));
        assert!(matches!(ready[1].output.action.as_ref(),
            Some(crate::ControlAction::Navigate { request: crate::Submission::Post { url, .. }, target: Some(target), .. })
                if url == "https://example.test/outside" && target == "_blank"));
        assert!(children.take_navigations(|_, _| true, None).is_empty());
    }

    #[test]
    fn sandboxed_child_accepts_header_refresh_with_its_document_token() {
        let mut children = ChildDocuments::default();
        let snapshot = children.render(
            1,
            0,
            Source::Url("https://example.test/child"),
            "https://example.test/parent",
            None,
            ScriptSettings {
                enabled: false,
                opaque_origin: true,
                forms_allowed: false,
                meta_refresh_allowed: false, link_policy: crate::page_runtime::LinkPolicy::Unrestricted,
            },
            [120, 80],
            (None, None),
            &|url| Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.to_owned(),
                content_type: "text/html".into(),
                body: b"<meta http-equiv=refresh content='0; url=/blocked'>".to_vec(),
                refresh_header: Some("0; url=/redirect".into()),
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            }),
            &|_| None,
        ).unwrap();
        assert!(snapshot.runtime.is_none());
        let ready = children.take_navigations(|node, token| {
            node == 1 && Arc::ptr_eq(token, &snapshot.document_token)
        }, None);
        assert_eq!(ready.len(), 1);
        assert!(matches!(
            ready[0].output.request.as_ref(),
            Some(NavigationRequest::Load { url, replace: true, .. }) if url == "https://example.test/redirect"
        ));
        assert!(children.take_navigations(|_, _| true, None).is_empty());
    }

    #[test]
    fn nested_responses_are_cached_per_retained_child_source() {
        let mut children = ChildDocuments::default();
        let requests = std::cell::RefCell::new(HashMap::<String, usize>::new());
        let fetch = |url: &str| {
            *requests.borrow_mut().entry(url.to_owned()).or_default() += 1;
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
                url: url.to_owned(),
                content_type: "text/html".into(),
                body: b"<p>nested</p>".to_vec(),
            })
        };
        let load = |_: &str| None;
        let render = |children: &mut ChildDocuments, node, epoch, markup: &str| {
            children.render(
                node,
                epoch,
                Source::Inline { markup, inherited_base: "https://example.test/" },
                "https://example.test/parent",
                None,
                ScriptSettings { enabled: false, opaque_origin: false, forms_allowed: true, meta_refresh_allowed: true, link_policy: crate::page_runtime::LinkPolicy::Unrestricted },
                [120, 80],
                (None, None),
                &fetch,
                &load,
            ).unwrap();
        };

        let first = "<iframe src='one.html' width='40' height='30'></iframe>";
        render(&mut children, 1, 0, first);
        render(&mut children, 1, 0, first);
        assert_eq!(requests.borrow().get("https://example.test/one.html"), Some(&1));

        render(&mut children, 1, 1, "<iframe src='two.html' width='40' height='30'></iframe>");
        assert_eq!(requests.borrow().get("https://example.test/two.html"), Some(&1));

        render(&mut children, 2, 0, first);
        assert_eq!(requests.borrow().get("https://example.test/one.html"), Some(&2));

        let stable_source = "<iframe src='two.html' width='40' height='30'></iframe>";
        for index in 0..140 {
            let child = children.slots.get_mut(&1).unwrap();
            let ChildDocument::Static(document) = &mut child.document else { panic!("test child is static") };
            let iframe = document.get_elements_by_tag_name("iframe")[0];
            document.set_attribute(iframe, "src", &format!("entry-{index}.html"));
            render(&mut children, 1, 1, stable_source);
        }
        let cache = &children.slots.get(&1).unwrap().nested_responses;
        assert_eq!(cache.len(), 128);
        assert!(cache.bytes() <= embedded::MAX_NESTED_RESPONSE_CACHE_BYTES);
    }
}

// The second request must be the allowed control, never the 302 target.
#[cfg(test)]
fn form_redirect_server() -> (String, String, RefreshReferrer, std::thread::JoinHandle<()>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let start = format!("{base}/start");
    let finish = format!("{base}/finish");
    let policy = donnatella_dom::Policy::response(&start, &[
        ("Content-Security-Policy".into(), format!("form-action {start} {finish}")),
    ]);
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        for path in ["/start", "/finish"] {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                        std::thread::sleep(Duration::from_millis(5)),
                    Err(error) => panic!("waiting for {path}: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut lines = BufReader::new(&stream).lines();
            let request = lines.next().unwrap().unwrap();
            assert_eq!(request.split_whitespace().nth(1), Some(path));
            for line in lines {
                if line.unwrap().is_empty() { break; }
            }
            let status = if path == "/start" { "302 Found\r\nLocation: /blocked" } else { "200 OK" };
            write!(stream, "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nContent-Type: text/html\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndone").unwrap();
        }
    });
    (start, finish, RefreshReferrer::for_form(Arc::new(policy)), server)
}
