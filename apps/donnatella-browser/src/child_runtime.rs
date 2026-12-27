//! Live documents for the iframe and frame slots owned by one page worker.
//! Boa contexts stay on that worker alongside the parent context.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use donnatella_dom::{DOCUMENT_NODE, Document, NodeId};
use donnatella_js::{DeclarativeRefresh, HistoryEdit, HistoryPosition, JsEngine, NavigationRequest, UiEvent};
use donnatella_render::{DecodedImageResource, ImageViewport};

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
    pub(crate) forms_allowed: bool,
    pub(crate) meta_refresh_allowed: bool,
    pub(crate) link_policy: crate::page_runtime::LinkPolicy,
}

#[derive(PartialEq, Eq)]
struct ChildKey {
    epoch: u64,
    source: SourceKey,
    scripts: ScriptSettings,
    parent_url: String,
    parent_encoding: Option<&'static str>,
}

struct Child {
    key: ChildKey,
    source: Arc<str>,
    history_response: Arc<child_history::Response>,
    document: ChildDocument,
    static_refresh: DeclarativeRefresh,
    viewport: [u32; 2],
    /// Last URL accepted by the browser. The live DOM may already have a
    /// different hash when a script assigns Location.hash.
    committed_url: String,
    token: Arc<()>,
    events: child_events::State,
    nested_responses: embedded::NestedResponseCache,
    nested_iframes: crate::nested_iframes::NestedIframes,
    image_cache: HashMap<String, Option<DecodedImageResource>>,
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
    pub(crate) output: HistoryOutput,
}

pub(crate) struct HistoryOutput {
    pub(crate) edits: Vec<HistoryEdit>,
    pub(crate) request: Option<NavigationRequest>,
    pub(crate) action: Option<crate::ControlAction>,
}

impl Child {
    fn new(
        key: ChildKey,
        source: Source<'_>,
        margins: (Option<&str>, Option<&str>),
        viewport: [u32; 2],
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        history: HistoryPosition,
        images: Option<&donnatella_net::Client>,
        dpr: f64,
    ) -> Option<Self> {
        let inherited_origin = matches!(source, Source::Blank | Source::Inline { .. })
            || matches!(source, Source::Object(object) if object.document.url.as_deref() == Some("about:blank"));
        let (document, markup, refresh_header) = if let Source::History(entry) = source {
            if !embedded::allowed_from(&key.parent_url, &entry.url) {
                return None;
            }
            let mut document = entry.response.document.clone();
            document.set_url(Some(entry.url.clone()));
            (document, entry.response.markup.clone(), entry.response.refresh_header.clone())
        } else if let Source::Object(source) = source {
            (source.document.clone(), source.markup.clone(), source.refresh_header.clone())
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
            let (markup, url, base, content_type, encoding): (Arc<str>, _, _, _, _) =
                if let Some(response) = response {
                    if !embedded::allowed_from(parent, &response.url) {
                        return None;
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
                    (Arc::from(markup), parent, inherited_base, "text/html", "UTF-8")
                } else {
                    (
                        Arc::from("<!doctype html><html><body></body></html>"),
                        "about:blank",
                        "about:blank",
                        "text/html",
                        "UTF-8",
                    )
                };

            let mut document = embedded::parse_embedded_document(
                &markup,
                url,
                base,
                content_type,
                key.scripts.enabled,
                margins,
            );
            document.character_encoding = encoding;
            (document, markup, response.and_then(|response| response.refresh_header.clone()))
        };
        let history_response = match source {
            Source::History(entry) => entry.response.clone(),
            _ => Arc::new(child_history::Response {
                document: document.clone(),
                markup: markup.clone(),
                refresh_header: refresh_header.clone(),
            }),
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
                        ((200..300).contains(&response.status)
                            && embedded::allowed_from(&security_url, &response.final_url.to_string()))
                            .then_some(response.body)
                    })),
                    key.scripts.opaque_origin,
                )
                .ok()
            })
            .flatten();
        let events = child_events::State::default();
        let mut static_refresh = DeclarativeRefresh::default();
        let mut image_cache = HashMap::new();
        let document = if let Some(mut engine) = engine {
            events.script_actions.attach(&engine, key.scripts.forms_allowed, key.scripts.link_policy);
            let stylesheet_page = if key.scripts.opaque_origin { "about:blank".into() } else { committed_url.clone() };
            engine.set_stylesheet_loader(Rc::new(move |url| {
                crate::fetch_for_page(&stylesheet_page, url).and_then(donnatella_render::stylesheet_response_body)
            }));
            let same_origin = donnatella_net::Url::parse(&key.parent_url).ok()
                .zip(donnatella_net::Url::parse(&committed_url).ok())
                .is_some_and(|(parent, child)| parent.same_http_origin(&child));
            engine.set_picker_same_origin(!key.scripts.opaque_origin && (inherited_origin || same_origin));
            let _ = engine.set_child_history_position(&history, key.scripts.opaque_origin);
            engine.set_viewport(f64::from(viewport[0]), Some(f64::from(viewport[1])));
            engine.enable_declarative_refresh(refresh_header.as_deref());
            let image_viewport = image_viewport(viewport, dpr);
            if images.is_some() {
                engine.enable_lazy_image_loading(image_viewport);
            }
            let _ = engine.run_document_scripts();
            let _ = engine.pump_jobs();
            let _ = engine.dispatch_event(DOCUMENT_NODE, "DOMContentLoaded");
            let _ = engine.pump_jobs();
            let security_url = image_security_url(&committed_url, key.scripts);
            pump_images(&mut engine, image_viewport, images, security_url, &mut image_cache);
            let _ = engine.pump_stylesheet_tasks();
            let _ = engine.dispatch_event(DOCUMENT_NODE, "load");
            engine.finish_initial_image_loading();
            pump_images(&mut engine, image_viewport, images, security_url, &mut image_cache);
            let _ = engine.pump_jobs();
            engine.refresh_document_loaded();
            ChildDocument::Scripted(engine)
        } else {
            if let Some(header) = refresh_header.as_deref() {
                static_refresh.observe_header(&document, header);
            }
            if key.scripts.meta_refresh_allowed {
                static_refresh.observe_document(&document);
            }
            static_refresh.document_loaded();
            ChildDocument::Static(document)
        };
        Some(Self {
            key,
            source: markup,
            history_response,
            document,
            static_refresh,
            viewport,
            committed_url,
            token: Arc::default(),
            events,
            nested_responses: embedded::NestedResponseCache::default(),
            nested_iframes: crate::nested_iframes::NestedIframes::default(),
            image_cache,
        })
    }

    fn take_navigation(&mut self) -> Option<NavigationRequest> {
        let request = if let Some(engine) = self.document.engine() {
            engine.take_navigation_request().or_else(|| engine.take_due_refresh()
                .map(|url| NavigationRequest::Load { url, replace: true }))
        } else {
            self.static_refresh.take_due().map(|url| NavigationRequest::Load { url, replace: true })
        }?;
        let NavigationRequest::Load { url, .. } = &request else {
            return Some(request);
        };
        let security_url = if self.key.scripts.opaque_origin {
            "about:blank"
        } else {
            &self.committed_url
        };
        embedded::allowed_from(security_url, url).then_some(request)
    }

    fn take_history_output(&mut self) -> HistoryOutput {
        let edits = self
            .document
            .engine()
            .map_or_else(Vec::new, JsEngine::take_history_edits);
        if let Some(edit) = edits.last() {
            self.committed_url = edit.url.clone();
        }
        let picker = self.document.engine().and_then(|engine| {
            crate::script_picker_action(&engine.host.doc.borrow(), engine.take_picker_request()?)
        });
        HistoryOutput {
            edits,
            request: self.take_navigation(),
            action: self.events.script_actions.take().or(picker),
        }
    }

    fn snapshot(
        &mut self,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        images: Option<&donnatella_net::Client>,
        image_viewport: ImageViewport,
        visible: Option<&crate::lazy_images::ChildRequests>,
    ) -> Document {
        let mut document = match &mut self.document {
            ChildDocument::Scripted(engine) => {
                if self.viewport != viewport {
                    engine.set_viewport(f64::from(viewport[0]), Some(f64::from(viewport[1])));
                    let _ =
                        engine.dispatch_ui_event(DOCUMENT_NODE, UiEvent::notification("resize"));
                }
                engine.set_visible_lazy_images(visible.map_or_else(HashMap::new, |requests| requests.images.clone()));
                if images.is_none() {
                    let _ = engine.pump_timers_until_quiet(50);
                }
                let _ = engine.pump_animation_frame();
                let _ = engine.pump_stylesheet_tasks();
                pump_images(engine, image_viewport, images, image_security_url(&self.committed_url, self.key.scripts),
                    &mut self.image_cache);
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

fn image_viewport([width, height]: [u32; 2], dpr: f64) -> ImageViewport {
    ImageViewport {
        width: f64::from(width),
        height: Some(f64::from(height)),
        device_pixel_ratio: dpr,
    }
}

fn image_security_url(url: &str, settings: ScriptSettings) -> &str {
    if settings.opaque_origin { "about:blank" } else { url }
}

fn pump_images(
    engine: &mut JsEngine,
    viewport: ImageViewport,
    client: Option<&donnatella_net::Client>,
    security_url: &str,
    cache: &mut HashMap<String, Option<DecodedImageResource>>,
) {
    let Some(client) = client else { return };
    let cache = std::cell::RefCell::new(cache);
    let _ = engine.pump_image_tasks(viewport, &|url| {
        cached_image(&mut cache.borrow_mut(), client, security_url, url)
    });
}

fn cached_image(
    cache: &mut HashMap<String, Option<DecodedImageResource>>,
    client: &donnatella_net::Client,
    security_url: &str,
    url: &str,
) -> Option<DecodedImageResource> {
    if !embedded::allowed_from(security_url, url) {
        return None;
    }
    cache.entry(url.to_owned()).or_insert_with(|| {
        let allow_file = donnatella_net::Url::parse(security_url).is_ok_and(|url| url.scheme() == "file");
        donnatella_render::fetch_decoded_image(client, url, allow_file)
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

/// One slot keeps the same response and runtime until it navigates or its
/// owning element changes source. The page worker drops this set on unload.
#[derive(Default)]
pub(crate) struct ChildDocuments {
    slots: HashMap<NodeId, Child>,
    history: HashMap<NodeId, child_history::RenderHistory>,
    image_client: Option<donnatella_net::Client>,
    dpr: Option<f64>,
    visible_images: crate::lazy_images::ChildVisibility,
    viewport_offsets: crate::frame_scroll::Offsets,
}

impl ChildDocuments {
    pub(crate) fn with_image_client(image_client: donnatella_net::Client) -> Self {
        Self { image_client: Some(image_client), ..Self::default() }
    }

    pub(crate) fn set_visible_images(&mut self, dpr: f64, visible: crate::lazy_images::ChildVisibility) {
        self.dpr = Some(dpr);
        self.visible_images = visible;
    }

    pub(crate) fn set_viewport_offsets(&mut self, offsets: crate::frame_scroll::Offsets) {
        self.viewport_offsets = offsets;
    }

    pub(crate) fn sync_viewport_offsets(&self, offsets: crate::frame_scroll::Offsets) {
        for (node, (_, token, offset)) in offsets {
            if let Some(child) = self.slots.get(&node).filter(|child| Arc::ptr_eq(&child.token, &token)) {
                if let Some(engine) = child.document.engine() {
                    engine.sync_viewport_scroll(offset, None);
                }
            }
        }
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

    pub(crate) fn next_timer_delay(&self) -> Option<Duration> {
        self.slots
            .values()
            .filter_map(|child| {
                let Some(engine) = child.document.engine() else {
                    return child.static_refresh.next_delay();
                };
                if engine.host.dirty.get() {
                    return Some(Duration::ZERO);
                }
                let next_frame = engine.has_animation_frames().then_some(Duration::from_millis(16));
                engine.next_timer_delay().into_iter().chain(next_frame).min()
            })
            .min()
    }

    pub(crate) fn pump_timers(&mut self) -> bool {
        let mut dirty = false;
        let images = self.image_client.as_ref();
        for child in self.slots.values_mut() {
            let Some(engine) = child.document.engine_mut() else { continue };
            let _ = engine.pump_animation_frame();
            if images.is_none() {
                let _ = engine.pump_timers_until_quiet(50);
            } else if !engine.host.dirty.get() {
                let _ = engine.pump_timers();
            }
            if engine.host.dirty.get() {
                pump_images(engine, image_viewport(child.viewport, self.dpr.unwrap_or(1.0)), images,
                    image_security_url(&child.committed_url, child.key.scripts), &mut child.image_cache);
            }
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
        input_time: Instant,
    ) -> Option<(child_events::Result, HistoryOutput)> {
        let child = self.slots.get_mut(&source)?;
        if !Arc::ptr_eq(&child.token, token) {
            return None;
        }
        let engine = child.document.engine_mut()?;
        let result = child.events.interact_at(engine, action, input_time);
        Some((result, child.take_history_output()))
    }

    pub(crate) fn take_navigations(
        &mut self,
        mut accepted: impl FnMut(NodeId, &Arc<()>) -> bool,
    ) -> Vec<Navigation> {
        self.slots
            .iter_mut()
            .filter_map(|(&node, child)| {
                if !accepted(node, &child.token) {
                    return None;
                }
                let output = child.take_history_output();
                (output.request.is_some() || output.action.is_some() || !output.edits.is_empty()).then(|| Navigation {
                    node,
                    token: child.token.clone(),
                    output,
                })
            })
            .collect()
    }

    pub(crate) fn commit_fragment(
        &mut self,
        node: NodeId,
        token: &Arc<()>,
        change: child_history::Commit,
    ) -> bool {
        let Some(child) = self.slots.get_mut(&node) else {
            return false;
        };
        if !Arc::ptr_eq(&child.token, token)
            || !change.traversal && child.committed_url == change.url
        {
            return false;
        }
        let old_url = std::mem::replace(&mut child.committed_url, change.url);
        let new_url = &child.committed_url;
        let engine = match &mut child.document {
            ChildDocument::Scripted(engine) => engine,
            ChildDocument::Static(doc) => {
                if !change.new_document {
                    if change.update_fragment_target {
                        doc.set_url(Some(new_url.clone()));
                    } else {
                        doc.url = Some(new_url.clone());
                    }
                }
                return false;
            }
        };
        if !change.new_document {
            let mut doc = engine.host.doc.borrow_mut();
            if change.update_fragment_target {
                doc.set_url(Some(new_url.clone()));
            } else {
                doc.url = Some(new_url.clone());
            }
        }
        if !change.new_document {
            let _ = engine
                .set_child_history_position(&change.position, child.key.scripts.opaque_origin);
        }
        if change.traversal {
            let _ = engine.dispatch_popstate();
        }
        if !change.new_document && fragment(&old_url) != fragment(new_url) {
            let _ = engine.dispatch_hashchange(&old_url, new_url);
        }
        report(engine);
        engine.take_dirty()
    }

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
        let viewport = viewport.map(|dimension| dimension.clamp(1, 4096));
        let dpr = self.dpr.unwrap_or(1.0);
        let images = self.image_client.as_ref();
        let key = ChildKey {
            epoch,
            source: SourceKey::from(&source),
            scripts,
            parent_encoding,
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
                let Some(child) =
                    Child::new(key, source, margins, viewport, fetch, history_position, images, dpr)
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
                history_position,
                images,
                dpr,
            )?),
        };
        Self::paint_child(
            child, viewport, margins, fetch, load, images, dpr,
            self.viewport_offsets.get(&node), self.visible_images.get(&node),
        )
    }

    /// A deferred replacement leaves the current document alive and painted.
    pub(crate) fn paint_current(
        &mut self,
        node: NodeId,
        viewport: [u32; 2],
        margins: (Option<&str>, Option<&str>),
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Option<EmbeddedDocument> {
        Self::paint_child(
            self.slots.get_mut(&node)?, viewport.map(|dimension| dimension.clamp(1, 4096)), margins,
            fetch, load, self.image_client.as_ref(), self.dpr.unwrap_or(1.0),
            self.viewport_offsets.get(&node), self.visible_images.get(&node),
        )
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
    ) -> Option<EmbeddedDocument> {
        let image_viewport = image_viewport(viewport, dpr);
        if let Some((_, token, offset)) = viewport_offset {
            if Arc::ptr_eq(token, &child.token) {
                if let Some(engine) = child.document.engine() {
                    engine.sync_viewport_scroll(*offset, None);
                }
            }
        }
        let visible = visible.filter(|requests| Arc::ptr_eq(&requests.token, &child.token));
        let document = child.snapshot(viewport, margins, images, image_viewport, visible);
        let body = child.source.clone();
        let security_url = document.url.clone().unwrap_or_default();
        let engine = child.document.engine();
        let mut css = engine.map(|engine| engine.author_stylesheets(&document, image_viewport));
        let image_requests = if let Some(engine) = engine.filter(|_| images.is_some()) {
            let sources = engine.selected_images(&document, image_viewport);
            let deferred = engine.deferred_images(&document, &sources);
            let requests = engine.host.image_requests.borrow();
            let mut snapshot = embedded::EmbeddedImageRequests { deferred, ..Default::default() };
            for (node, source) in sources {
                let Some(request) = requests.get(&node).filter(|request| request.url == source.url) else { continue };
                if let (Some(bitmap), Some(size)) = (&request.bitmap, request.natural_size) {
                    snapshot.images.insert(node, bitmap.clone());
                    snapshot.natural.insert(node, size);
                }
            }
            Some(snapshot)
        } else if let Some(client) = images {
            let author_css = css.get_or_insert_with(|| {
                donnatella_render::collect_author_css(&document, image_viewport, &|url| {
                    embedded::allowed_from(&security_url, url).then(|| load(url)).flatten()
                        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                })
            });
            let sources = donnatella_render::select_images_for_layout(
                &document, author_css, image_viewport, &donnatella_render::PangoMetrics::new(),
            );
            let cache = std::cell::RefCell::new(&mut child.image_cache);
            let decoded = donnatella_render::load_selected_images(&sources, &|url| {
                cached_image(&mut cache.borrow_mut(), client, &security_url, url)
                    .map(|resource| resource.image)
            });
            let natural = donnatella_render::image_intrinsic_sizes(&decoded, &sources);
            Some(embedded::EmbeddedImageRequests { images: decoded, natural, ..Default::default() })
        } else {
            None
        };
        let viewport_scroll = engine.and_then(JsEngine::requested_viewport_scroll);
        let scroll = embedded::EmbeddedScroll {
            elements: engine.map_or_else(HashMap::new, JsEngine::element_scroll_offsets),
            viewport: viewport_scroll.map(|request| request.offset),
        };
        child.nested_iframes.begin_paint(visible.map_or_else(Default::default, |requests| requests.iframes.clone()));
        let mut snapshot = embedded::paint_embedded_document(
            document,
            body,
            viewport,
            &security_url,
            &child.committed_url,
            css,
            image_requests,
            scroll,
            fetch,
            load,
            &mut child.nested_responses,
            &mut child.nested_iframes,
            child.key.scripts.enabled && images.is_some(),
        )?;
        if let (Some(engine), Some(request)) = (engine, viewport_scroll) {
            engine.sync_viewport_scroll(snapshot.viewport_offset(), Some(request.revision));
        }
        let completions = child.nested_iframes.take_completed();
        if let Some(engine) = child.document.engine_mut() {
            for (node, id) in completions {
                let current = {
                    let doc = engine.host.doc.borrow();
                    doc.is_connected(node) && doc.is_html_element(node, "iframe")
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
        }
        snapshot.document_token = child.token.clone();
        if child.document.engine().is_some() {
            snapshot.runtime = Some(child_events::Snapshot {
                forms: child.events.forms.clone(),
                revision: child.events.revision,
            });
        }
        snapshot.history_entry = Some(child_history::Entry {
            response: child.history_response.clone(),
            url: child.committed_url.clone(),
            state: None,
        });
        Some(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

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
            token, images: HashMap::from([(id, image.into())]), iframes: Default::default(),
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
                refresh_header: None,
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
            },
            new_document: false,
            traversal: false,
            update_fragment_target: true,
        };
        let token = render(&mut children, 0);
        assert!(children.take_navigations(|_, _| false).is_empty());
        let pending =
            children.take_navigations(|node, current| node == 1 && Arc::ptr_eq(current, &token));
        assert_eq!(
            pending[0].output.request,
            Some(NavigationRequest::Load {
                url: "https://example.test/child#next".into(),
                replace: false
            })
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
        children.commit_fragment(1, &token, fragment_commit());
        children.commit_fragment(1, &token, fragment_commit());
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
        children.commit_fragment(1, &token, fragment_commit());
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
                refresh_header: None,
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
                url: url.to_owned(),
                content_type: "text/html".into(),
                body: b"<meta http-equiv=refresh content='0; url=/blocked'>".to_vec(),
                refresh_header: Some("0; url=/redirect".into()),
            }),
            &|_| None,
        ).unwrap();
        assert!(snapshot.runtime.is_none());
        let ready = children.take_navigations(|node, token| {
            node == 1 && Arc::ptr_eq(token, &snapshot.document_token)
        });
        assert_eq!(ready.len(), 1);
        assert!(matches!(
            ready[0].output.request.as_ref(),
            Some(NavigationRequest::Load { url, replace: true }) if url == "https://example.test/redirect"
        ));
        assert!(children.take_navigations(|_, _| true).is_empty());
    }

    #[test]
    fn nested_responses_are_cached_per_retained_child_source() {
        let mut children = ChildDocuments::default();
        let requests = std::cell::RefCell::new(HashMap::<String, usize>::new());
        let fetch = |url: &str| {
            *requests.borrow_mut().entry(url.to_owned()).or_default() += 1;
            Some(EmbeddedResponse {
                refresh_header: None,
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
