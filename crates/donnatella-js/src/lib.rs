//! # donnatella-js (phase 5)
//!
//! ECMAScript support: the [Boa](https://boa.dev) engine (a pure-Rust JS
//! implementation — not a rendering engine, so it does not conflict with
//! the "no existing rendering engine" constraint) driving the donnatella DOM via
//! bindings in [`bindings`].
//!
//! - [`JsEngine`] owns a boa `Context` plus the shared [`DomHost`].
//! - `run_document_scripts` executes inline `<script>` bodies and external
//!   `src` scripts (fetched through an injectable loader, so the engine works
//!   offline with injected content).
//! - DOM mutations from JS set the host's dirty flag; the front end calls
//!   [`JsEngine::take_dirty`] and re-styles / re-lays-out / re-paints.
//! - Events: `addEventListener` / `dispatchEvent`; timers: `setTimeout` /
//!   `clearTimeout` pumped with [`JsEngine::pump_timers`].

mod array_buffer;
pub mod bindings;
mod blob;
mod blob_url;
pub use blob_url::BlobUrlLoader;
mod canvas;
mod declarative_refresh;
pub use declarative_refresh::DeclarativeRefresh;
mod dom_exception;
mod text_decoder;
mod url;
mod web;
mod gauge;
mod toggle_event;
pub use canvas::CanvasBitmap;
pub mod host;
mod style;
mod geometry;
pub use geometry::ObjectIntrinsicSize;
mod form_data;
pub mod form_entries;
mod scroll;
pub use scroll::ViewportScroll;
mod checkable_activation;
mod events;
mod focus;
mod access_keys;
mod select_picker;
mod image_loading;
mod hashchange;
mod history_state;
mod popstate;
mod import_map;
pub mod module_loader;
mod mutation;
mod matrix;
mod observers;
mod xhr;
mod trusted_types;
mod script;
pub use script::{document_module_urls, document_script_urls};
mod document_realm;
mod window_proxy;
pub use window_proxy::WindowProxy;
mod origin;
pub use document_realm::{DocumentRealm, InitialFrame};
pub use origin::{Origin, OriginSource};

#[cfg(test)]
mod browsing_realm_tests;

use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Instant;

use boa_engine::object::builtins::JsArray;
use boa_engine::object::JsObject;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::{js_string, Context, JsData, JsError, JsResult, JsValue, Source};
use donnatella_dom::{Document, NodeId, DOCUMENT_NODE};

pub use events::UiEvent;
pub use bindings::{MousePosition, PointerClick};
pub use bindings::media_playback::{MediaCommand, MediaPosition, MediaSeek};
pub use host::{DomHost, FocusStamp, ImageRequest, Loader, ModulePrefetch, NativeFocus, ScriptResource, ScriptResourceLoader, PolicyScriptLoader, ValidationStamp};
pub use history_state::{HistoryEdit, HistoryPosition, HistoryScrollRestoration, HistoryState};
pub use xhr::{network_requester, Credentials, Requester, ScriptRequest, ScriptResponse};

/// Include a stack trace when Boa's exception supplies one.
fn console_error(ctx: &mut Context, error: &JsError) -> String {
    let mut message = format!("Uncaught {error}");
    if let Ok(value) = error.clone().into_opaque(ctx) {
        if let Some(obj) = value.as_object() {
            if let Ok(stack) = obj.get(js_string!("stack"), ctx) {
                if let Some(s) = stack.as_string() {
                    let s = s.to_std_string_escaped();
                    if !s.is_empty() && !message.contains(&s) {
                        message.push('\n');
                        message.push_str(&s);
                    }
                }
            }
        }
    }
    message
}

pub(crate) fn report_error(host: &Rc<DomHost>, ctx: &mut Context, error: &JsError) {
    host.push_console("error", console_error(ctx, error));
    call_onerror(host, ctx, &format!("Uncaught {error}"), error);
}

/// Report a window timer exception through a trusted ErrorEvent. The caller
/// selects the callback's own realm for function timers.
fn report_timer_error(host: &Rc<DomHost>, ctx: &mut Context, error: &JsError, unknown_realm: bool) {
    if host.reporting_error.replace(true) {
        host.push_console("error", console_error(ctx, error));
        return;
    }
    let opaque = unknown_realm || host.realm_agent.borrow().as_ref()
        .and_then(|(agent, _)| agent.upgrade()).is_none_or(|agent| agent.loaded_opaque_classic.get());
    let unhandled = bindings::in_document_realm(host, ctx, |ctx| {
        let (message, filename, value) = if opaque {
            ("Script error.".into(), boa_engine::JsString::default(), JsValue::null())
        } else {
            let url = host.doc.borrow().url.clone().unwrap_or_default();
            (format!("Uncaught {error}"), boa_engine::JsString::from(url.as_str()),
                error.clone().into_opaque(ctx).unwrap_or_default())
        };
        let detail = bindings::error_event::ErrorFields {
            message: boa_engine::JsString::from(message.as_str()),
            filename,
            line: 0,
            column: 0,
            value,
        };
        let event = bindings::error_event::trusted(host, detail, ctx)?;
        events::dispatch_object(ctx, host, hashchange::WINDOW_TARGET, &event)
    });
    host.reporting_error.set(false);
    if unhandled.unwrap_or(true) {
        host.push_console("error", console_error(ctx, error));
    }
}

/// Tell `window.onerror`, if a script set one, about an uncaught error.
fn call_onerror(host: &Rc<DomHost>, ctx: &mut Context, message: &str, error: &JsError) {
    if host.reporting_error.get() {
        return;
    }
    let Some(global) = bindings::document_global(host) else { return };
    let Ok(handler) = global.get(js_string!("onerror"), ctx) else { return };
    let Some(handler) = handler.as_callable() else { return };
    // a handler that itself throws is not told about that
    if host.reporting_error.replace(true) {
        return;
    }
    let (message, url, value) = if host.mute_errors.get() {
        ("Script error.", String::new(), JsValue::null())
    } else {
        let value = error.clone().into_opaque(ctx).unwrap_or_default();
        (message, host.doc.borrow().url.clone().unwrap_or_default(), value)
    };
    let arguments = [
        boa_engine::JsString::from(message).into(), boa_engine::JsString::from(url.as_str()).into(), 0.into(), 0.into(), value,
    ];
    if let Err(failure) = handler.call(&global.clone().into(), &arguments, ctx) {
        host.push_console("error", format!("Uncaught {failure}"));
    }
    host.reporting_error.set(false);
}

/// Keep a page that did not come from disk from loading local files through
/// its scripts and stylesheets.
/// How often to look for the responses to scripts' requests.
const REQUEST_POLL: std::time::Duration = std::time::Duration::from_millis(15);

/// Nested calls before a script gets an error.
const MAX_CALL_DEPTH: usize = 5000;

fn confine_to_origin_kind(allow_local_files: bool, loader: host::Loader) -> host::Loader {
    if allow_local_files {
        return loader;
    }
    Rc::new(move |url: &str| if is_file_url(url) { None } else { loader(url) })
}

fn is_file_url(url: &str) -> bool {
    donnatella_net::Url::parse(url).is_ok_and(|url| url.scheme() == "file")
}

fn set_script_resource_loader(host: &DomHost, loader: PolicyScriptLoader) {
    let allow_local_files = host.allow_local_files.get();
    host.script_loader.replace(Some(Rc::new(move |url, policy| {
        if !allow_local_files && is_file_url(url) {
            return None;
        }
        loader(url, policy)
    })));
}

/// Navigation requested by a document's location or history interface.
#[derive(Debug, PartialEq, Eq)]
pub enum NavigationRequest {
    Load { url: String, replace: bool, initiator: Option<NavigationInitiator> },
    Traverse(i32),
    Reload,
}

/// Document provenance inherited by a navigation to about:blank.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationInitiator {
    pub origin: Origin,
    pub base_url: String,
    pub allow_local_files: bool,
}

#[derive(Trace, Finalize, JsData)]
struct NavigationHost(#[unsafe_ignore_trace] Weak<DomHost>);

fn caller_navigation_host(ctx: &Context) -> Option<Rc<DomHost>> {
    origin::caller_realm(ctx).host_defined().get::<NavigationHost>()?.0.upgrade()
}

impl NavigationInitiator {
    fn capture(ctx: &Context) -> Option<Self> {
        let realm = origin::caller_realm(ctx);
        let data = realm.host_defined();
        let host = data.get::<NavigationHost>()?.0.upgrade()?;
        let origin = data.get::<Origin>()?.clone();
        Some(Self::from_host(&host, origin))
    }

    fn from_host(host: &DomHost, origin: Origin) -> Self {
        let doc = host.doc.borrow();
        let fallback = doc.inherited_base_url.as_deref().or(doc.url.as_deref()).unwrap_or("about:blank");
        let parsed = donnatella_net::Url::parse(fallback).ok();
        let base_url = donnatella_render::resolve_document_base(&doc, parsed.as_ref())
            .map_or_else(|| fallback.to_owned(), |url| url.to_string());
        Self { origin, base_url, allow_local_files: host.allow_local_files.get() }
    }
}

fn is_about_blank(url: &donnatella_net::Url) -> bool {
    url.scheme() == "about" && url.path == "blank"
}

/// The result of processing a trusted click before front-end default actions.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeClick {
    pub allowed: bool,
    /// The control that received a forwarded label click.
    pub label_control: Option<NodeId>,
    /// The checkbox or radio whose activation already ran.
    pub checkable_default: Option<NodeId>,
}

/// A JS engine bound to one DOM document.
pub struct JsEngine {
    pub ctx: Context,
    pub host: Rc<DomHost>,
    agent: Rc<document_realm::RealmAgent>,
    origin: Origin,
    lazy_images: Option<image_loading::LazyImages>,
    auto_image_sizes: std::collections::HashMap<NodeId, donnatella_render::ImageSourceSize>,
    task_slice: Option<std::time::Duration>,
}

impl Drop for JsEngine {
    fn drop(&mut self) {
        if let Some(window) = WindowProxy::in_realm(self.ctx.realm()) {
            window.detach(&self.ctx.global_object());
        }
        self.host.retire();
    }
}

impl JsEngine {
    /// Engine for `doc` with no external-resource loader.
    pub fn new(doc: Document) -> JsResult<JsEngine> {
        Self::with_loader(doc, None)
    }

    /// Engine for `doc` with a loader used for `<script src=...>`.
    pub fn with_loader(doc: Document, loader: Option<Loader>) -> JsResult<JsEngine> {
        Self::with_storage(doc, loader, None)
    }

    /// Use a script loader that preserves the response Content-Type.
    pub fn set_script_resource_loader(&self, loader: ScriptResourceLoader) {
        self.set_policy_script_loader(Rc::new(move |url, _| loader(url)));
    }

    /// Network loaders must enforce the supplied policy on every redirect.
    pub fn set_policy_script_loader(&self, loader: PolicyScriptLoader) {
        set_script_resource_loader(&self.host, loader);
    }

    /// Use the HTTP CORS transport for script elements with crossorigin and
    /// for module requests, keeping the resource loader for other schemes.
    pub fn set_script_cors_client(&self, client: donnatella_net::Client) {
        self.host.script_cors_client.replace(Some(client));
    }

    /// Consume this document's speculative module responses. Every response
    /// must be fetched with the same origin and anonymous CORS policy as a
    /// normal module request.
    pub fn set_module_prefetch(&self, prefetch: ModulePrefetch) {
        self.host.module_prefetch.replace(Some(prefetch));
    }

    /// Engine for `doc` with a loader and a cookie/storage store backing
    /// `document.cookie`, `localStorage` and `sessionStorage`.
    pub fn with_storage(
        doc: Document,
        loader: Option<Loader>,
        store: Option<std::sync::Arc<donnatella_storage::Store>>,
    ) -> JsResult<JsEngine> {
        Self::with_environment(doc, loader, store, false)
    }

    /// A document with an independent global and no backing web storage.
    pub fn for_embedded_document(
        doc: Document,
        loader: Option<Loader>,
        opaque_origin: bool,
    ) -> JsResult<JsEngine> {
        Self::with_environment(doc, loader, None, opaque_origin)
    }

    fn with_environment(
        doc: Document,
        loader: Option<Loader>,
        store: Option<std::sync::Arc<donnatella_storage::Store>>,
        opaque_origin: bool,
    ) -> JsResult<JsEngine> {
        let window_hooks = Rc::new(window_proxy::WindowHooks::default());
        let mut ctx = Context::builder()
            .host_hooks(window_hooks.clone())
            .module_loader(Rc::new(module_loader::NetModuleLoader))
            .build()?;
        // The defaults stop scripts at a depth that frameworks reach when they
        // walk a deeply nested page. Every nested call through native code
        // also uses the thread's stack, which has to be large enough.
        ctx.runtime_limits_mut().set_recursion_limit(MAX_CALL_DEPTH);
        ctx.runtime_limits_mut().set_stack_size_limit(MAX_CALL_DEPTH * 100);
        let agent = Rc::new(document_realm::RealmAgent {
            window_hooks,
            blob_urls: Default::default(),
            loaded_opaque_classic: Default::default(),
            reflection: window_proxy::Reflection::new(&mut ctx)?,
        });
        // A response sandbox also applies to the top-level browsing context.
        // Keep network credentials separate from script-visible storage.
        let opaque_origin = opaque_origin || doc.policy.sandboxed_origin();
        let store = store.filter(|_| !opaque_origin);
        let origin = Origin::for_url(doc.url.as_deref(), opaque_origin);
        let window = WindowProxy::new_root(agent.reflection.clone(), &mut ctx)?;
        agent.enter_window_realm(&window, &origin, &mut ctx)?;
        let host = Self::install_document(doc, loader, store, opaque_origin, None, &origin, &agent, &mut ctx)?;
        window.install_location(&host, &mut ctx)?;
        Ok(JsEngine {
            ctx,
            host,
            agent,
            origin,
            lazy_images: None,
            auto_image_sizes: Default::default(),
            task_slice: None,
        })
    }

    fn install_document(
        mut doc: Document,
        loader: Option<Loader>,
        store: Option<std::sync::Arc<donnatella_storage::Store>>,
        opaque_origin: bool,
        local_file_policy: Option<bool>,
        origin: &Origin,
        agent: &Rc<document_realm::RealmAgent>,
        ctx: &mut Context,
    ) -> JsResult<Rc<DomHost>> {
        doc.refresh_fragment_target();
        doc.bootstrap_frame_initializations();
        let allow_local_files = !opaque_origin
            && local_file_policy.unwrap_or_else(|| doc.url.as_deref().is_none_or(is_file_url));
        let loader = loader.map(|loader| confine_to_origin_kind(allow_local_files, loader));
        let sandbox = doc.policy.sandbox();
        let host = DomHost::with_storage(doc, loader, store);
        if let Some(sandbox) = sandbox {
            host.navigation_sandbox.set(host.navigation_sandbox.get().restrict(sandbox.top, sandbox.top_with_activation));
            host.forms_allowed.set(sandbox.forms);
        }
        host.ready_state.set(script::ReadyState::Loading);
        {
            let mut doc = host.doc.borrow_mut();
            let scripts: Vec<_> = doc.get_elements_by_tag_name("script").into_iter()
                .filter(|&node| script::is_script(&doc, node)).collect();
            for &node in &scripts {
                doc.clear_script_force_async(node);
            }
            host.parser_scripts.borrow_mut().extend(scripts);
        }
        host.opaque_origin.set(opaque_origin);
        host.opaque_child_history.set(opaque_origin);
        host.allow_local_files.set(allow_local_files);
        host.realm_agent.replace(Some((Rc::downgrade(agent), origin.clone())));
        ctx.realm().host_defined_mut().insert(origin.clone());
        ctx.realm().host_defined_mut().insert(NavigationHost(Rc::downgrade(&host)));
        bindings::install(&host, opaque_origin, ctx)?;
        blob_url::install(ctx)?;
        xhr::install(&host, ctx)?;
        observers::install(&host, ctx)?;
        matrix::install(ctx)?;
        web::install(&host, ctx)?;
        bindings::window_named::install(&host, origin, ctx)?;
        bindings::schedule_dom_updates(&host, ctx);
        Ok(host)
    }

    /// Return the cursor style for a displayed image-map region.
    pub fn image_map_cursor(&self, image: NodeId, region: NodeId) -> Option<String> {
        self.host.image_map_cursor(image, region)
    }

    /// Update the primary pointer's pressed element, returning whether it changed.
    pub fn set_pointer_active(&self, node: Option<NodeId>) -> bool {
        let changed = self.host.doc.borrow_mut().set_pointer_active(node);
        if changed {
            self.host.invalidate_layout();
        }
        changed
    }

    /// Update CSS hover state without changing DOM mutation or validation state.
    pub fn set_pointer_hover(&self, position: Option<[i32; 2]>, hit: Option<NodeId>, area: Option<NodeId>) {
        if self.host.doc.borrow_mut().set_pointer_hover(hit, area) {
            self.host.invalidate_layout();
            self.host.dirty.set(true);
        }
        self.host.pointer_position.set(position.map(|point| (point, self.host.layout_changes.get())));
    }

    fn refresh_pointer_hover(&self) {
        let Some((point, generation)) = self.host.pointer_position.get() else {
            return;
        };
        if generation == self.host.layout_changes.get() {
            return;
        }
        let [x, y] = point.map(f64::from);
        let hit = self.host.element_at(x, y, false)
            .filter(|&node| self.host.doc.borrow().dialog_allows_interaction(node));
        let area = hit.and_then(|image| self.host.element_at(x, y, true).filter(|&node| node != image));
        self.set_pointer_hover(Some(point), hit, area);
    }

    /// Set the viewport that scripts measure the page against (800x600 by default).
    pub fn set_viewport(&self, width: f64, height: Option<f64>) {
        self.host.set_viewport(width, height);
    }

    /// Update the real browsing-context scale independently of its replaceable JS property.
    pub fn set_device_pixel_ratio(&self, ratio: f64) {
        if ratio.is_finite() && ratio > 0.0 {
            self.host.device_pixel_ratio.set(ratio);
        }
    }

    /// Evaluate ECMAScript source in the global scope. Uncaught exceptions
    /// are also recorded in the host console sink (devtools console panel).
    pub fn eval(&mut self, src: &str) -> JsResult<JsValue> {
        self.eval_named(src, None)
    }

    /// Evaluate classic script source, optionally naming the source (usually
    /// the script's URL). The name rides along in boa's source map, so errors
    /// — including ones thrown later from this script's timer/event
    /// callbacks — report the file they came from instead of "unknown".
    pub fn eval_named(&mut self, src: &str, name: Option<&str>) -> JsResult<JsValue> {
        self.host.associate_preferred_stylesheets(true);
        let source = match name {
            Some(name) => Source::from_bytes(src).with_path(Path::new(name)),
            None => Source::from_bytes(src),
        };
        let r = self.ctx.eval(source);
        if let Err(e) = &r {
            self.report_error(e);
        }
        r
    }

    /// Report an uncaught error to the console (see [`report_error`]).
    fn report_error(&mut self, error: &JsError) {
        report_error(&self.host, &mut self.ctx, error);
    }

    /// Evaluate an ES module (`<script type="module">`). `url` is the
    /// module's absolute URL: relative imports resolve against it and it
    /// becomes `import.meta.url`. Load/link/evaluate errors reject the
    /// returned promise and are reported to the console like script errors.
    pub fn eval_module(&mut self, src: &str, url: &str) -> JsResult<()> {
        self.host.associate_preferred_stylesheets(true);
        script::eval_module(&self.host, src, url, &mut self.ctx)
    }

    /// Prepare and run parser-inserted scripts for the document.
    pub fn run_document_scripts(&mut self) -> JsResult<()> {
        script::run_document_scripts(&self.host, &mut self.ctx)
    }

    /// Parse an HTML source alongside its scripts. The engine's document
    /// must be the initially empty document returned with this parser.
    pub fn run_html_parser(&mut self, parser: donnatella_html::ScriptedParser) -> JsResult<()> {
        script::run_html_parser(&self.host, parser, &mut self.ctx)
    }

    /// Run queued toggle and canvas export tasks and due timers.
    /// Repeating timers (setInterval) are rescheduled.
    /// Update the cue timeline from the native media player. Returns whether
    /// a cue requested pausing playback. A missing position clears the timeline.
    pub fn update_media_cues(
        &mut self, node: NodeId, position: Option<f64>, playing: bool, ended: bool,
    ) -> JsResult<bool> {
        let sample = position.map(|seconds| bindings::text_tracks::playback::Sample { node, seconds, playing, ended, discontinuity: false });
        bindings::text_tracks::playback::update(&self.host, sample, &mut self.ctx)
    }

    /// Connect HTMLMediaElement controls to the embedding browser.
    pub fn enable_native_media(&self) {
        self.host.playback.enabled.set(true);
    }

    pub fn take_media_commands(&self) -> Vec<MediaCommand> {
        std::mem::take(&mut *self.host.playback.commands.borrow_mut())
    }

    pub fn finish_media_play(
        &mut self, node: NodeId, id: u64, result: Result<(), (&str, &str)>,
    ) -> JsResult<()> {
        bindings::media_playback::finish(&self.host, node, id, result, &mut self.ctx)
    }

    pub fn update_media_position(&mut self, node: NodeId, position: Option<MediaPosition>) -> JsResult<()> {
        bindings::media_playback::update(&self.host, node, position, &mut self.ctx)
    }

    /// Register a seek requested by the embedder's native media controls.
    pub fn begin_native_media_seek(&self, node: NodeId, seconds: f64) -> MediaSeek {
        bindings::media_playback::begin_seek(&self.host, node, seconds)
    }

    pub fn fail_media_seek(&self, node: NodeId, id: u64) {
        bindings::media_playback::fail_seek(&self.host, node, id);
    }

    pub fn seek_media_cues(&mut self, node: NodeId, seconds: f64, playing: bool, ended: bool) -> JsResult<bool> {
        let sample = bindings::text_tracks::playback::Sample {
            node, seconds, playing, ended, discontinuity: true,
        };
        bindings::text_tracks::playback::update(&self.host, Some(sample), &mut self.ctx)
    }

    /// Clear the cue timeline for a removed or replaced native player.
    pub fn clear_media_cues(&mut self, node: NodeId) {
        bindings::text_tracks::playback::clear(&self.ctx, node);
    }

    /// Snapshot the currently visible WebVTT cues for a native video overlay.
    pub fn media_caption_frame(&mut self, video: NodeId) -> JsResult<donnatella_render::webvtt::CaptionFrame> {
        bindings::text_tracks::playback::caption_frame(&self.host, video, &mut self.ctx)
    }

    pub fn pump_timers(&mut self) -> JsResult<usize> {
        let violations = self.host.doc.borrow().policy.take_violations();
        for violation in violations {
            let event = bindings::simple_event(&mut self.ctx, &self.host, "securitypolicyviolation", true, true)?;
            for (name, value) in [
                ("documentURI", violation.document.as_str()),
                ("blockedURI", violation.blocked.as_str()),
                ("effectiveDirective", violation.directive.as_str()),
                ("violatedDirective", violation.directive.as_str()),
                ("originalPolicy", violation.original.as_str()),
                ("disposition", violation.disposition),
            ] {
                event.create_data_property_or_throw(boa_engine::JsString::from(name), boa_engine::JsString::from(value), &mut self.ctx)?;
            }
            events::dispatch_object(&mut self.ctx, &self.host, DOCUMENT_NODE, &event)?;
        }
        mutation::schedule(&self.host, &mut self.ctx);
        self.ctx.run_jobs()?;
        let (started, slice) = (Instant::now(), self.task_slice);
        let scripts = script::pump_dynamic_scripts(&self.host, &mut self.ctx, || {
            slice.is_some_and(|slice| started.elapsed() >= slice)
        })?;
        self.pump_scroll_events()?;
        bindings::media_playback::announce_seeks(&self.host, &mut self.ctx)?;
        self.pump_media_queries()?;
        if self.host.observation_delay().is_none() {
            self.pump_intersection_observers()?;
            self.pump_resize_observers()?;
        }
        let documents = self.host.task_documents();
        let bitmap_tasks: Vec<_> = documents.iter()
            .flat_map(|host| std::mem::take(&mut *host.image_bitmap_tasks.borrow_mut()))
            .collect();
        let blobs: Vec<_> = documents.iter()
            .flat_map(|host| std::mem::take(&mut *host.canvas_blob_tasks.borrow_mut()))
            .collect();
        let pending: Vec<_> = documents.iter().map(|host| host.doc.borrow().pending_toggle_count()).collect();
        let mut toggle_count = 0;
        for (host, count) in documents.into_iter().zip(pending) {
            bindings::text_tracks::list_events::collect(&host, None, &mut self.ctx);
            for _ in 0..count {
                let task = host.doc.borrow_mut().pop_toggle_task();
                let Some((node, old, new)) = task else { break };
                if !host.doc.borrow().is_live_node(node) {
                    continue;
                }
                let identity = host.node_identity(node);
                let source = identity.toggle_source.borrow_mut().take().map(|source| source.resolved());
                toggle_event::fire(&host, node, "toggle", (old, new, false), source.as_ref(), &mut self.ctx)?;
                toggle_count += 1;
                self.ctx.run_jobs()?;
            }
        }
        let track_events = bindings::text_tracks::list_events::pump(&self.host, &mut self.ctx)?;
        let selection_events = bindings::text_selection::pump(&mut self.ctx)?;
        let track_count = bindings::text_tracks::loading::pump(&self.host, &mut self.ctx)?;
        bindings::text_tracks::playback::refresh(&self.host, &mut self.ctx)?;
        let responses = xhr::pump(&self.host, &mut self.ctx)?;
        let now = Instant::now();
        let mut due: Vec<_> = self.host.timers.borrow().iter()
            .filter(|timer| timer.1 <= now)
            .map(|timer| (timer.1, timer.0))
            .collect();
        due.sort_by_key(|&(deadline, _)| deadline);
        let mut n = blobs.len() + bitmap_tasks.len();
        for (deadline, id) in due {
            // an earlier callback may have cleared this timer
            let callback = {
                let mut timers = self.host.timers.borrow_mut();
                let Some(index) = timers.iter().position(|timer| timer.0 == id && timer.1 == deadline) else {
                    continue;
                };
                if let Some(ms) = timers[index].3 {
                    timers[index].1 = Instant::now() + std::time::Duration::from_millis(ms);
                    timers[index].2.clone()
                } else {
                    timers.remove(index).2
                }
            };
            n += 1;
            if let Some(c) = callback.as_callable() {
                // one failing timer callback must not stop the others
                if let Err(e) = c.call(&JsValue::undefined(), &[], &mut self.ctx) {
                    self.report_error(&e);
                }
                self.ctx.run_jobs()?;
            }
            if self.slice_is_over(started) {
                break;
            }
        }
        for mut task in blobs {
            if let Err(error) = task.run(&mut self.ctx) {
                self.report_error(&error);
            }
            self.ctx.run_jobs()?;
        }
        for task in bitmap_tasks {
            if let Err(error) = task.run(&mut self.ctx) {
                self.report_error(&error);
            }
            self.ctx.run_jobs()?;
        }
        Ok(n + toggle_count + track_count + track_events + selection_events + scripts + responses)
    }

    /// Re-evaluate registered MediaQueryLists and fire `change` listeners
    /// whose result flipped since the last pump (e.g. after a viewport
    /// resize). Returns how many lists changed.
    pub fn pump_media_queries(&mut self) -> JsResult<usize> {
        let (w, h) = self.host.viewport();
        let mut due = Vec::new();
        {
            let mut lists = self.host.media_query_lists.borrow_mut();
            for entry in lists.iter_mut() {
                let m = observers::media_matches(&entry.query, w, h);
                if m != entry.last_matches {
                    entry.last_matches = m;
                    let onchange = entry
                        .list
                        .get(js_string!("onchange"), &mut self.ctx)
                        .unwrap_or(JsValue::null());
                    due.push((
                        entry.list.clone(),
                        entry.query.clone(),
                        m,
                        entry.listeners.clone(),
                        onchange,
                    ));
                }
            }
        }
        let mut fired = 0;
        for (list, query, m, listeners, onchange) in due {
            let event = JsObject::with_null_proto();
            event.create_data_property_or_throw(
                js_string!("type"),
                js_string!("change"),
                &mut self.ctx,
            )?;
            event.create_data_property_or_throw(js_string!("matches"), JsValue::from(m), &mut self.ctx)?;
            event.create_data_property_or_throw(
                js_string!("media"),
                js_string!(query.as_str()),
                &mut self.ctx,
            )?;
            let event = JsValue::from(event);
            let this = JsValue::from(list);
            for f in listeners.into_iter().chain(std::iter::once(onchange)) {
                if let Some(cb) = f.as_callable() {
                    if let Err(e) = cb.call(&this, std::slice::from_ref(&event), &mut self.ctx) {
                        self.report_error(&e);
                    }
                }
            }
            fired += 1;
        }
        if fired > 0 {
            self.ctx.run_jobs()?;
        }
        Ok(fired)
    }

    /// Measure observed targets with the on-demand layout and deliver
    /// IntersectionObserver notifications whose state changed since the last
    /// pump (first observation always delivers, per spec). Returns how many
    /// observers fired.
    pub fn pump_intersection_observers(&mut self) -> JsResult<usize> {
        let count = self.host.intersection_observers.borrow().len();
        if count == 0 {
            return Ok(0);
        }
        let boxes = self.host.element_boxes();
        let (vw, vh) = self.host.viewport();
        let [scroll_x, scroll_y] = self.host.scroll_position(DOCUMENT_NODE);
        let time_ms = self.host.time_origin.elapsed().as_secs_f64() * 1000.0;
        let mut fired = 0;
        for i in 0..count {
            // Compute notifications without holding the registry borrow
            // across JS calls (callbacks may observe/disconnect).
            let computed = {
                let observers = self.host.intersection_observers.borrow();
                let Some(entry) = observers.get(i) else {
                    continue;
                };
                let root_rect = match &entry.root {
                    Some(root) => {
                        let location = root.location();
                        if !Rc::ptr_eq(&self.host, &location.host) { continue; }
                        boxes.get(&location.node).map(|b| observers::Rect {
                            x: b.x - scroll_x, y: b.y - scroll_y, w: b.width, h: b.height,
                        })
                    }
                    None => Some(observers::Rect {
                        x: 0.0,
                        y: 0.0,
                        w: vw,
                        h: vh,
                    }),
                };
                let Some(root_rect) = root_rect else {
                    continue;
                };
                let root_rect = root_rect.expanded(entry.root_margin);
                let mut notifications = Vec::new();
                let mut new_last = entry.last.clone();
                for target in &entry.targets {
                    let Some(node) = observers::target_node(&self.host, target, &mut self.ctx) else {
                        continue;
                    };
                    let (bounding, intersection) = match boxes.get(&node) {
                        Some(b) => {
                            let bounding = observers::Rect {
                                x: b.x - scroll_x,
                                y: b.y - scroll_y,
                                w: b.width,
                                h: b.height,
                            };
                            let intersection = bounding.intersection(&root_rect);
                            (bounding, intersection)
                        }
                        None => (
                            observers::Rect {
                                x: 0.0,
                                y: 0.0,
                                w: 0.0,
                                h: 0.0,
                            },
                            None,
                        ),
                    };
                    let is_intersecting = intersection.is_some();
                    let area = bounding.w * bounding.h;
                    let ratio = match &intersection {
                        Some(ix) if area > 0.0 => ((ix.w * ix.h) / area).clamp(0.0, 1.0),
                        Some(_) => 1.0,
                        None => 0.0,
                    };
                    let bucket = entry.thresholds.iter().filter(|t| ratio >= **t).count();
                    let state = (is_intersecting, bucket);
                    if entry.last.get(&node) != Some(&state) {
                        new_last.insert(node, state);
                        notifications.push((
                            target.clone(),
                            is_intersecting,
                            ratio,
                            bounding,
                            intersection,
                        ));
                    }
                }
                (
                    entry.observer.clone(),
                    entry.callback.clone(),
                    root_rect,
                    notifications,
                    new_last,
                )
            };
            let (observer_obj, callback, root_rect, notifications, new_last) = computed;
            if notifications.is_empty() {
                continue;
            }
            let mut entries = Vec::new();
            for (target, is_intersecting, ratio, bounding, intersection) in &notifications {
                entries.push(observers::intersection_entry_object(
                    time_ms,
                    target,
                    *is_intersecting,
                    *ratio,
                    bounding,
                    intersection.as_ref(),
                    Some(&root_rect),
                    &mut self.ctx,
                )?);
            }
            let arr = JsArray::from_iter(entries.into_iter().map(JsValue::from), &mut self.ctx);
            if let Some(cb) = callback.as_callable() {
                let this = JsValue::from(observer_obj.clone());
                let args = [JsValue::from(arr), this.clone()];
                if let Err(e) = cb.call(&this, &args, &mut self.ctx) {
                    self.report_error(&e);
                }
            }
            // Write back state by identity: callbacks may have re-ordered
            // the registry (observe/disconnect).
            {
                let mut observers = self.host.intersection_observers.borrow_mut();
                if let Some(entry) = observers
                    .iter_mut()
                    .find(|e| JsObject::equals(&e.observer, &observer_obj))
                {
                    entry.last = new_last;
                }
            }
            fired += 1;
        }
        if fired > 0 {
            self.ctx.run_jobs()?;
        }
        Ok(fired)
    }

    /// Deliver `ResizeObserver` notifications: the initial observation plus
    /// any target whose layout box size changed since the last delivery.
    pub fn pump_resize_observers(&mut self) -> JsResult<usize> {
        let count = self.host.resize_observers.borrow().len();
        if count == 0 {
            return Ok(0);
        }
        let boxes = self.host.element_boxes();
        let mut fired = 0;
        for i in 0..count {
            // Compute notifications without holding the registry borrow
            // across JS calls (callbacks may observe/disconnect).
            let computed = {
                let observers = self.host.resize_observers.borrow();
                let Some(entry) = observers.get(i) else {
                    continue;
                };
                let mut notifications = Vec::new();
                let mut new_last = entry.last.clone();
                for target in &entry.targets {
                    let Some(node) = observers::target_node(&self.host, target, &mut self.ctx) else {
                        continue;
                    };
                    let (w, h) = boxes
                        .get(&node)
                        .map(|b| (b.width, b.height))
                        .unwrap_or((0.0, 0.0));
                    if entry.last.get(&node) != Some(&(w, h)) {
                        new_last.insert(node, (w, h));
                        notifications.push((target.clone(), w, h));
                    }
                }
                (
                    entry.observer.clone(),
                    entry.callback.clone(),
                    notifications,
                    new_last,
                )
            };
            let (observer_obj, callback, notifications, new_last) = computed;
            if notifications.is_empty() {
                continue;
            }
            let mut entries = Vec::new();
            for (target, w, h) in &notifications {
                entries.push(observers::resize_entry_object(
                    target,
                    *w,
                    *h,
                    &mut self.ctx,
                )?);
            }
            let arr = JsArray::from_iter(entries.into_iter().map(JsValue::from), &mut self.ctx);
            if let Some(cb) = callback.as_callable() {
                let this = JsValue::from(observer_obj.clone());
                let args = [JsValue::from(arr), this.clone()];
                if let Err(e) = cb.call(&this, &args, &mut self.ctx) {
                    self.report_error(&e);
                }
            }
            // Write back state by identity: callbacks may have re-ordered
            // the registry (observe/disconnect).
            {
                let mut observers = self.host.resize_observers.borrow_mut();
                if let Some(entry) = observers
                    .iter_mut()
                    .find(|e| JsObject::equals(&e.observer, &observer_obj))
                {
                    entry.last = new_last;
                }
            }
            fired += 1;
        }
        if fired > 0 {
            self.ctx.run_jobs()?;
        }
        Ok(fired)
    }

    /// Run one snapshot's animation callbacks. Calls registered by these
    /// callbacks stay queued for the next frame.
    pub fn pump_animation_frame(&mut self) -> JsResult<()> {
        self.refresh_pointer_hover();
        focus::fixup_focus(&self.host, &mut self.ctx)?;
        self.pump_media_queries()?;
        self.pump_intersection_observers()?;
        self.pump_resize_observers()?;
        let timestamp = JsValue::from(self.host.time_origin.elapsed().as_secs_f64() * 1000.0);
        let ids: Vec<_> = self.host.animation_frames.borrow().iter().map(|(id, _)| *id).collect();
        for id in ids {
            let callback = {
                let mut frames = self.host.animation_frames.borrow_mut();
                frames.iter().position(|(key, _)| *key == id)
                    .map(|index| frames.remove(index).1)
            };
            if let Some(callback) = callback.and_then(|value| value.as_callable())
            {
                if let Err(error) = callback.call(&JsValue::undefined(), std::slice::from_ref(&timestamp), &mut self.ctx) {
                    self.report_error(&error);
                }
                self.ctx.run_jobs()?;
            }
        }
        for host in self.host.task_documents() {
            canvas::offscreen::publish_pending(&host);
        }
        Ok(())
    }

    /// Pump timers until no timer is due anymore (or `max_rounds` is hit).
    /// Returns the number of callbacks executed. Lets chained `setTimeout(0)`
    /// callbacks (e.g. jQuery's ready promise) all run before rendering.
    pub fn pump_timers_until_quiet(&mut self, max_rounds: usize) -> JsResult<usize> {
        let mut ran = 0;
        for _ in 0..max_rounds {
            let n = self.pump_timers()?;
            ran += n;
            if n == 0 {
                break;
            }
        }
        Ok(ran)
    }

    /// Run timers until scripts' requests are answered, for at most `limit`.
    pub fn pump_requests(&mut self, limit: std::time::Duration) -> JsResult<()> {
        let end = Instant::now() + limit;
        while !self.host.requests.borrow().is_empty() && Instant::now() < end {
            std::thread::sleep(REQUEST_POLL);
            self.pump_timers()?;
        }
        Ok(())
    }

    /// Return from `pump_timers` and `pump_image_tasks` soon after `slice`,
    /// although more tasks are due, so the front end can paint and take input.
    pub fn set_task_slice(&mut self, slice: std::time::Duration) {
        self.task_slice = Some(slice);
    }

    fn slice_is_over(&self, started: Instant) -> bool {
        self.task_slice.is_some_and(|slice| started.elapsed() >= slice)
    }

    /// Run one of the async scripts that the window's `load` event waits for.
    /// False once none are left, so front ends can paint in between.
    pub fn run_async_script(&mut self) -> JsResult<bool> {
        script::run_async_script(&self.host, &mut self.ctx)
    }

    /// Dispatch a DOM event of type `ty` to listeners on `node` (and to
    /// document-level listeners).
    pub fn dispatch_event(&mut self, node: NodeId, ty: &str) -> JsResult<()> {
        if node == DOCUMENT_NODE && matches!(ty, "DOMContentLoaded" | "load")
            && self.host.opened_input_stream.get()
        {
            // The replaced parser owns its document's readiness and load events.
            return Ok(());
        }
        if node == DOCUMENT_NODE && ty == "load" {
            // Async scripts delay nothing but this event, so front ends can
            // show the page between DOMContentLoaded and load.
            script::run_async_scripts(&self.host, &mut self.ctx)?;
            script::pump_dynamic_scripts(&self.host, &mut self.ctx, || false)?;
            script::set_ready_state(&self.host, script::ReadyState::Complete, &mut self.ctx)?;
        }
        dispatch_event(&mut self.ctx, &self.host, node, ty)?;
        Ok(())
    }

    /// Dispatch a trusted traversal event to this realm's window.
    pub fn dispatch_popstate(&mut self) -> JsResult<()> {
        popstate::dispatch(&mut self.ctx, &self.host)
    }

    /// Dispatch a trusted fragment change to this realm's window.
    pub fn dispatch_hashchange(&mut self, old_url: &str, new_url: &str) -> JsResult<()> {
        hashchange::dispatch(&mut self.ctx, &self.host, old_url, new_url)
    }

    pub fn image_origin(&self) -> Option<donnatella_net::Url> {
        donnatella_net::Url::parse(&self.origin().serialize()).ok()
    }

    /// Complete selected image requests through the front end's paint loader.
    /// Callbacks and timers can enqueue further requests in subsequent rounds.
    pub fn pump_image_tasks(
        &mut self,
        viewport: donnatella_render::ImageViewport,
        load: &dyn Fn(&str) -> Option<donnatella_render::DecodedImageResource>,
    ) -> JsResult<()> {
        self.pump_selected_image_tasks(viewport, &|url, options| options.cors.is_none().then(|| load(url)).flatten())
    }

    pub fn pump_selected_image_tasks(
        &mut self,
        viewport: donnatella_render::ImageViewport,
        load: &dyn Fn(&str, donnatella_render::ImageRequestOptions) -> Option<donnatella_render::DecodedImageResource>,
    ) -> JsResult<()> {
        self.pump_image_tasks_with_timers(viewport, load, true)
    }

    /// Process image requests, their events, and promise reactions in a
    /// document that is about to be replaced by a pending navigation.
    pub fn pump_image_tasks_before_navigation(
        &mut self,
        viewport: donnatella_render::ImageViewport,
        load: &dyn Fn(&str, donnatella_render::ImageRequestOptions) -> Option<donnatella_render::DecodedImageResource>,
    ) -> JsResult<()> {
        self.pump_image_tasks_with_timers(viewport, load, false)
    }

    fn pump_image_tasks_with_timers(
        &mut self,
        viewport: donnatella_render::ImageViewport,
        load: &dyn Fn(&str, donnatella_render::ImageRequestOptions) -> Option<donnatella_render::DecodedImageResource>,
        pump_timers: bool,
    ) -> JsResult<()> {
        let mut metrics = None;
        let blob_loader = self.blob_url_loader();
        let started = Instant::now();
        for _ in 0..50 {
            self.ctx.run_jobs()?;
            let preloads = self.pump_image_preloads(viewport, load)?;
            let (selected, broken, document_url) = {
                let doc = self.host.doc.borrow();
                let nodes: Vec<_> = self.host.script_images.borrow().iter().copied().collect();
                let requests = self.host.image_requests.borrow();
                self.auto_image_sizes.retain(|&node, _| {
                    doc.is_connected(node)
                        && donnatella_css::allows_auto_sizes(&doc, node)
                });
                if donnatella_render::has_auto_sized_images(&doc) {
                    let css = self.author_stylesheets(&doc, viewport);
                    let sizes = requests.iter().filter_map(|(&id, request)| {
                        Some((id, request.natural_size?))
                    }).collect();
                    let metrics = metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
                    self.auto_image_sizes.extend(donnatella_render::auto_image_sizes(
                        &doc, &css, viewport, metrics, &sizes,
                    ));
                }
                let mut selected = donnatella_render::select_sized_image_requests(
                    &doc, viewport, &nodes, &self.auto_image_sizes,
                );
                if let Some(lazy) = &mut self.lazy_images {
                    lazy.preserve_auto_selections(&doc, viewport, &mut selected, &requests);
                }
                let broken = crate::image_loading::broken_image_requests(
                    &doc, viewport, &nodes, &self.auto_image_sizes, &selected,
                );
                crate::image_loading::prepare_decodes(&self.host, &selected);
                if let Some(lazy) = &mut self.lazy_images {
                    lazy.filter_requests(&doc, &mut selected, &requests);
                }
                let url = if self.host.opaque_origin.get() {
                    None
                } else {
                    self.image_origin()
                };
                (selected, broken, url)
            };
            let mut selected: Vec<_> = selected.into_iter().collect();
            selected.sort_unstable_by_key(|(node, _)| *node);
            let requests: Vec<_> = selected.into_iter().map(|(node, source)| {
                let (bitmap, origin_clean) = if source.url.starts_with("blob:") {
                    let bitmap = if self.host.doc.borrow().is_html_element(node, "img")
                        && self.host.has_browsing_context.get() && !self.host.retired.get()
                    {
                        // Loaded images retain their decoded pixels after revocation.
                        // Mutating src/srcset/picture invalidates the stored request.
                        let current = self.host.image_requests.borrow().get(&node)
                            .filter(|request| request.url == source.url)
                            .and_then(|request| request.bitmap.clone());
                        current.or_else(|| blob_loader.fetch(&source.url)
                            .and_then(|resource| donnatella_render::decode_image(&resource.body)))
                    } else {
                        None
                    };
                    // The registry only returns resources from this document's
                    // effective origin, including an exact opaque-origin match.
                    let clean = bitmap.is_some();
                    (bitmap, clean)
                } else {
                    let resource = load(&source.url, source.options);
                    let clean = resource.as_ref().is_some_and(|image| image.origin_clean(document_url.as_ref()));
                    (resource.map(|resource| resource.image), clean)
                };
                let natural_size = bitmap.as_ref().map(|image| source.intrinsic_size(image.width, image.height));
                (node, ImageRequest { url: source.url, options: source.options, natural_size, bitmap, origin_clean })
            }).chain(broken).collect();
            let count = self.update_image_requests(requests)?;
            let decoded = crate::image_loading::settle_decodes(&self.host, &mut self.ctx)?;
            // Run image selection again after load handlers and their promise
            // jobs, before a timer can resume the newly selected lazy request.
            if (preloads == 0 && count == 0 && decoded == 0
                && (!pump_timers || self.pump_timers()? == 0)) || self.slice_is_over(started)
            {
                break;
            }
        }
        Ok(())
    }

    /// Match paint selection to the same source sizes used by image tasks.
    pub fn selected_images(
        &self,
        doc: &Document,
        viewport: donnatella_render::ImageViewport,
    ) -> std::collections::HashMap<NodeId, donnatella_render::SelectedImage> {
        let mut sources = donnatella_render::select_sized_image_requests(doc, viewport, &[], &self.auto_image_sizes);
        if let Some(lazy) = &self.lazy_images {
            lazy.apply_held_selections(doc, &mut sources);
        }
        sources
    }

    /// Pixels of currently selected Blob URL images for frontend painting.
    pub fn blob_images(
        &self,
        sources: &std::collections::HashMap<NodeId, donnatella_render::SelectedImage>,
    ) -> Vec<(NodeId, donnatella_render::Image)> {
        if !self.host.has_browsing_context.get() || self.host.retired.get() {
            return Vec::new();
        }
        self.host.image_requests.borrow().iter().filter_map(|(&node, request)| {
            if !request.url.starts_with("blob:") || sources.get(&node)?.url != request.url {
                return None;
            }
            Some((node, request.bitmap.clone()?))
        }).collect()
    }

    /// Install the current image requests and deliver newly completed image events.
    pub fn update_image_requests(
        &mut self,
        requests: impl IntoIterator<Item = (NodeId, ImageRequest)>,
    ) -> JsResult<usize> {
        let requests: std::collections::HashMap<_, _> = requests.into_iter().collect();
        let previous = self.host.image_requests.replace(requests);
        let dimensions_changed = {
            let current = self.host.image_requests.borrow();
            current.len() != previous.len() || current.iter().any(|(node, request)| {
                previous.get(node).is_none_or(|old| old.natural_size != request.natural_size)
            })
        };
        if dimensions_changed {
            self.host.invalidate_layout();
        }
        let mut events: Vec<_> = self.host.image_requests.borrow().iter()
            .filter(|(node, request)| previous.get(node).is_none_or(|old| {
                old.url != request.url || old.options != request.options || old.natural_size.is_some() != request.natural_size.is_some()
            }))
            .map(|(&node, request)| (node, if request.natural_size.is_some() { "load" } else { "error" }))
            .collect();
        events.sort_unstable_by_key(|&(node, _)| node);
        let mut count = 0;
        for (node, event) in events {
            // Earlier callbacks may have changed this element's source.
            if self.host.image_requests.borrow().contains_key(&node) {
                self.dispatch_image_event(node, event)?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Load and error signals on images do not bubble to document listeners.
    fn dispatch_image_event(&mut self, node: NodeId, kind: &'static str) -> JsResult<()> {
        let _ = self.dispatch_ui_event(node, UiEvent { kind, bubbles: false, cancelable: false })?;
        Ok(())
    }

    /// Rasterized HTML canvas bitmaps for page painting.
    pub fn canvas_bitmaps(&self) -> Vec<(NodeId, CanvasBitmap)> {
        canvas::bitmaps(&self.host)
    }

    /// Whether any DOM mutation happened since the last `take_dirty`.
    pub fn take_dirty(&self) -> bool {
        self.host.dirty.replace(false)
    }

    /// Let scripts' `XMLHttpRequest`s reach the network. The requester is
    /// called on worker threads.
    pub fn set_requester(&self, requester: Requester) {
        *self.host.requester.borrow_mut() = Some(requester);
    }

    pub fn set_form_submitter(&self, allowed: bool, submit: host::FormSubmitHandler) {
        self.host.forms_allowed.set(allowed && self.host.doc.borrow().policy.forms_allowed());
        *self.host.form_submitter.borrow_mut() = Some(submit);
    }

    pub fn set_link_activation_handler(&self, activate: host::LinkActivationHandler) {
        *self.host.link_activation.borrow_mut() = Some(activate);
    }

    /// Run a button's command behavior after a native click is accepted.
    pub fn activate_button_command(&mut self, node: NodeId) -> JsResult<()> {
        let cap = bindings::ElCap::new(self.host.clone(), node);
        bindings::command::activate(&cap, &mut self.ctx)
    }

    /// Record activation from a native input event.
    pub fn notify_user_activation(&self, input_time: Instant) {
        self.host.activation_time.set(Some(input_time));
        self.host.sticky_activation.set(true);
    }

    pub fn allows_local_files(&self) -> bool {
        self.host.allow_local_files.get()
    }

    /// Apply the iframe's sandbox policy before executing its scripts.
    pub fn set_navigation_sandbox(&self, top: bool, top_with_activation: bool) {
        let inherited = WindowProxy::in_realm(self.ctx.realm())
            .and_then(|window| window.owner_host())
            .map_or_else(Default::default, |host| host.navigation_sandbox.get());
        self.host.navigation_sandbox.set(inherited.intersect(self.host.navigation_sandbox.get()).restrict(top, top_with_activation));
    }

    pub fn set_picker_same_origin(&self, same_origin: bool) {
        self.host.picker_same_origin.set(same_origin);
    }

    /// Consume interactive constraint-validation feedback for the front end.
    pub fn take_validation_feedback(&self) -> Option<NodeId> {
        self.host.validation_feedback.take().filter(|&node| {
            let doc = self.host.doc.borrow();
            doc.is_connected(node) && doc.control_validation_fails(node)
        })
    }

    pub fn take_picker_request(&self) -> Option<NodeId> {
        self.host.picker_request.take()
    }

    pub fn enable_declarative_refresh(&self, header: Option<&str>) {
        self.enable_declarative_refresh_with_meta(header, true);
    }

    pub fn enable_declarative_refresh_with_meta(&self, header: Option<&str>, allow_meta: bool) {
        let doc = self.host.doc.borrow();
        let mut refresh = DeclarativeRefresh::with_meta(allow_meta);
        if let Some(header) = header {
            refresh.observe_header(&doc, header);
        }
        refresh.observe_document(&doc);
        self.host.declarative_refresh.replace(Some(refresh));
    }

    pub fn refresh_document_loaded(&self) {
        if let Some(refresh) = self.host.declarative_refresh.borrow_mut().as_mut() {
            refresh.document_loaded();
        }
    }

    pub fn take_due_refresh(&self) -> Option<String> {
        self.host.declarative_refresh.borrow_mut().as_mut()?.take_due()
    }

    /// How long until the next timer is due, if any is pending.
    pub fn next_timer_delay(&self) -> Option<std::time::Duration> {
        if !self.host.geometry.borrow().scroll_events.is_empty()
            || bindings::text_tracks::list_events::pending(&self.ctx)
            || bindings::text_selection::pending(&self.ctx)
            || !self.host.dynamic_script_tasks.borrow().is_empty()
            || self.host.task_documents().iter().any(|host| {
                host.doc.borrow().pending_toggle_count() > 0
                    || !host.image_bitmap_tasks.borrow().is_empty()
                    || !host.canvas_blob_tasks.borrow().is_empty()
            })
        {
            return Some(std::time::Duration::ZERO);
        }
        let now = Instant::now();
        self.host.timers.borrow().iter()
            .map(|timer| timer.1.saturating_duration_since(now))
            .chain(bindings::text_tracks::loading::next_delay(&self.host))
            .chain((!self.host.requests.borrow().is_empty()).then_some(REQUEST_POLL))
            .chain(self.host.observation_delay())
            .chain(self.host.declarative_refresh.borrow().as_ref().and_then(DeclarativeRefresh::next_delay))
            .min()
    }

    /// Whether a script has requested an animation callback for the next paint.
    pub fn has_animation_frames(&self) -> bool {
        !self.host.animation_frames.borrow().is_empty()
            || self.host.task_documents().iter().any(|host| canvas::offscreen::has_pending(host))
    }

    /// Run queued promise reactions, even if no timer is due.
    pub fn pump_jobs(&mut self) -> JsResult<()> {
        self.ctx.run_jobs()
    }

    /// Publish subsequent changes to the top-level DOM focus for native input routing.
    pub fn publish_focus_to(&self, focus: NativeFocus) {
        self.host.publish_focus_to(focus);
    }

    /// Update the DOM focus after an explicit focus change in the front end.
    pub fn set_native_focus(&mut self, node: Option<NodeId>) -> JsResult<()> {
        let open = self.host.doc.borrow().open_select_picker();
        if open.is_some() && open != node {
            select_picker::hide(&self.host, false, &mut self.ctx)?;
        }
        let target = node.map(|node| focus::native_focus_target(&self.host, node));
        if let Some(option) = target.filter(|_| target != node) {
            return self.focus_listbox_option(option);
        }
        focus::change_focus(&self.host, target, &mut self.ctx)?;
        self.ctx.run_jobs()
    }

    /// Visible, enabled options in an in-page customizable select.
    pub fn listbox_options(&self, select: NodeId) -> Option<Vec<NodeId>> {
        focus::listbox_options(&self.host, select)
    }

    /// Move the active element and reveal an option in its scrollport.
    /// Callers first resolve the option in the current listbox options.
    pub fn focus_listbox_option(&mut self, option: NodeId) -> JsResult<()> {
        focus::focus_listbox_option(&self.host, option, &mut self.ctx)?;
        self.ctx.run_jobs()
    }

    pub fn focused_node(&self) -> Option<NodeId> {
        self.host.focused.get()
    }

    /// Deliver a user's action to the page's handlers. Returns whether one of
    /// them canceled the default action.
    pub fn dispatch_ui_event(&mut self, node: NodeId, event: UiEvent) -> JsResult<bool> {
        let canceled = events::dispatch(&mut self.ctx, &self.host, node, event, events::EventDetail::None)?;
        self.ctx.run_jobs()?;
        Ok(canceled)
    }

    /// Notify the Window after the browser accepts a viewport size change.
    pub fn dispatch_viewport_resize(&mut self) -> JsResult<()> {
        let event = bindings::simple_event(&mut self.ctx, &self.host, "resize", false, true)?;
        events::dispatch_object(&mut self.ctx, &self.host, hashchange::WINDOW_TARGET, &event)?;
        self.ctx.run_jobs()
    }

    /// Dispatch a native reset event before the front end restores controls.
    /// Returns whether the reset was canceled.
    pub fn dispatch_reset_event(&mut self, form: NodeId) -> JsResult<bool> {
        let allowed = bindings::dispatch_reset_event(&self.host, form, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(!allowed)
    }

    /// Notify a document whose embedded representation is about to be discarded.
    pub fn dispatch_pagehide(&mut self) -> JsResult<()> {
        events::dispatch_pagehide(&mut self.ctx, &self.host)
    }

    /// Dispatch trusted mouse boundary events and motion for a native hit.
    pub fn dispatch_native_mouse_motion(
        &mut self, previous: Option<NodeId>, target: Option<NodeId>, input: MousePosition,
    ) -> JsResult<()> {
        let host = &self.host;
        if previous != target {
            let (departed, entered) = {
                let doc = host.doc.borrow();
                let ancestors = |node| {
                    std::iter::successors(node, |&node| doc.flat_parent(node))
                        .filter(|&node| doc.is_element(node)).collect::<Vec<_>>()
                };
                let mut departed = ancestors(previous);
                let mut entered = ancestors(target);
                while departed.last().is_some() && departed.last() == entered.last() {
                    departed.pop();
                    entered.pop();
                }
                (departed, entered)
            };
            if let Some(node) = previous.filter(|&node| host.doc.borrow().is_connected(node)) {
                bindings::fire_mouse_event(host, node, target, "mouseout", input, 0, &mut self.ctx)?;
            }
            for node in departed {
                if host.doc.borrow().is_connected(node) {
                    bindings::fire_mouse_event(host, node, target, "mouseleave", input, 0, &mut self.ctx)?;
                }
            }
            if let Some(node) = target.filter(|&node| host.doc.borrow().is_connected(node)) {
                bindings::fire_mouse_event(host, node, previous, "mouseover", input, 0, &mut self.ctx)?;
            }
            for node in entered.into_iter().rev() {
                if host.doc.borrow().is_connected(node) {
                    bindings::fire_mouse_event(host, node, previous, "mouseenter", input, 0, &mut self.ctx)?;
                }
            }
        }
        if let Some(node) = target.filter(|&node| host.doc.borrow().is_connected(node)) {
            bindings::fire_mouse_event(host, node, None, "mousemove", input, 0, &mut self.ctx)?;
        }
        self.ctx.run_jobs()
    }

    /// Hit-test the active document when a retained native target has detached.
    pub fn native_mouse_hit(&self, [x, y]: [i32; 2]) -> Option<NodeId> {
        self.host.element_at(f64::from(x), f64::from(y), false)
    }

    /// Dispatch a native primary mouse button edge and report whether it was allowed.
    pub fn dispatch_native_mouse_button(&mut self, node: NodeId, input: PointerClick, pressed: bool) -> JsResult<bool> {
        let element = {
            let doc = self.host.doc.borrow();
            if !doc.is_connected(node) { return Ok(false); }
            std::iter::successors(Some(node), |&node| doc.parent(node))
                .find(|&node| doc.is_element(node))
        };
        let Some(element) = element else { return Ok(false) };
        let position = MousePosition {
            client: input.client, buttons: u16::from(pressed), shift: input.shift,
            control: input.control, alt: input.alt, meta: input.meta,
        };
        let kind = if pressed { "mousedown" } else { "mouseup" };
        let allowed = bindings::fire_mouse_event(&self.host, element, None, kind, position, input.detail, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(allowed)
    }

    /// Dispatch a trusted click and forward it through an associated label.
    pub fn dispatch_native_click(&mut self, node: NodeId, input: PointerClick) -> JsResult<NativeClick> {
        let host = self.host.clone();
        let (node, label) = {
            let doc = host.doc.borrow();
            if !doc.is_live_node(node) {
                return Ok(NativeClick::default());
            }
            let node = std::iter::successors(Some(node), |&node| doc.parent(node))
                .find(|&node| doc.is_element(node)).unwrap_or(node);
            (node, doc.label_click_target(node))
        };
        let target = bindings::ElCap::new(host.clone(), node);
        let label = label.map(|label| bindings::ElCap::new(host.clone(), label));
        let point = if label.is_none() && !input.pointer_type.is_empty() {
            host.image_submit_point_from_client(node, input.client)
        } else {
            None
        };
        let mut result = Self::dispatch_trusted_click(&target, input, &mut self.ctx)?;
        if let Some(point) = point.filter(|_| result.allowed) {
            let current = target.current();
            current.host.doc.borrow_mut().set_image_submit_point(current.node, point);
        }
        if let Some(label) = label.filter(|_| result.allowed) {
            result = NativeClick::default();
            let label = label.current();
            let control = {
                let doc = label.host.doc.borrow();
                (Rc::ptr_eq(&host, &label.host) && doc.is_connected(label.node))
                    .then(|| doc.labeled_control(label.node)).flatten()
                    .filter(|&node| doc.is_connected(node) && doc.dialog_allows_interaction(node)
                        && !doc.form_control_disabled(node))
            };
            if let Some(control) = control {
                let control = bindings::ElCap::new(label.host.clone(), control);
                if input.pointer_type == "mouse" {
                    // Focus the control chosen after the label click. A focus
                    // listener can change the association for later activations.
                    focus::focus_element(&control.host, control.node, &mut self.ctx)?;
                }
                let control = control.current();
                let eligible = {
                    let doc = control.host.doc.borrow();
                    Rc::ptr_eq(&host, &control.host) && !doc.form_control_disabled(control.node)
                        && (!doc.is_connected(control.node) || doc.dialog_allows_interaction(control.node))
                };
                if eligible {
                    result = Self::dispatch_trusted_click(&control, input, &mut self.ctx)?;
                }
                let current = control.current();
                if !eligible || !Rc::ptr_eq(&host, &current.host) || !host.doc.borrow().is_connected(current.node) {
                    result = NativeClick::default();
                } else {
                    result.label_control = Some(current.node);
                }
            }
        }
        self.ctx.run_jobs()?;
        Ok(result)
    }

    fn dispatch_trusted_click(cap: &bindings::ElCap, input: PointerClick, ctx: &mut Context) -> JsResult<NativeClick> {
        let checkable = {
            let doc = cap.host.doc.borrow();
            doc.is_input_type(cap.node, "checkbox") || doc.is_input_type(cap.node, "radio")
        };
        let allowed = checkable_activation::dispatch(cap, ctx, |ctx| {
            bindings::fire_click(ctx, &cap.host, cap.node, input, true)
        })?;
        Ok(NativeClick {
            allowed,
            checkable_default: (allowed && checkable).then_some(cap.node),
            label_control: None,
        })
    }

    /// Process a close request for a dialog after the UI checks its close policy.
    pub fn request_dialog_close(&mut self, node: NodeId) -> JsResult<bool> {
        let closed = bindings::request_dialog_close(&self.host, node, None, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(closed)
    }

    /// Light-dismiss popovers above the popup or invoker the pointer reached.
    pub fn dismiss_popovers_at(&mut self, hit: Option<NodeId>) -> JsResult<()> {
        if self.host.doc.borrow().top_dismissible_popover().is_none() {
            return Ok(());
        }
        let boundary = hit.and_then(|node| {
            let doc = self.host.doc.borrow();
            doc.is_live_node(node).then(|| doc.popover_ancestor_for_target(node)).flatten()
        });
        bindings::popover::dismiss(&self.host, boundary, &mut self.ctx)?;
        self.ctx.run_jobs()
    }

    /// Handle an Escape close request on the live document.
    pub fn request_popover_close(&mut self) -> JsResult<bool> {
        let closed = bindings::popover::escape(&self.host, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(closed)
    }

    /// Close a dialog through the form's default action and queue its close event.
    pub fn close_submitted_dialog(&mut self, node: NodeId, result: Option<String>) -> bool {
        match bindings::close_dialog(&bindings::ElCap::new(self.host.clone(), node), result, &mut self.ctx) {
            Ok(closed) => closed,
            Err(error) => {
                self.report_error(&error);
                false
            }
        }
    }

    /// Construct and dispatch the mutable entry list for an accepted native submission.
    pub fn collect_submission_entries(
        &mut self,
        form: NodeId,
        submitter: Option<form_entries::Submitter>,
    ) -> JsResult<Option<form_entries::SubmissionData>> {
        let cap = bindings::ElCap::new(self.host.clone(), form);
        form_data::submission_entries(&cap, submitter, &mut self.ctx)
    }

    /// Validate a native submission and report whether its default is prevented.
    pub fn dispatch_submit_event(&mut self, form: NodeId, submitter: Option<NodeId>) -> JsResult<bool> {
        let cap = bindings::ElCap::new(self.host.clone(), form);
        let canceled = bindings::submission_canceled(&cap, submitter, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(canceled)
    }

    /// Deliver a native keyboard event with the DOM key value.
    pub fn dispatch_keyboard_event(&mut self, node: NodeId, event: UiEvent, key: &str) -> JsResult<bool> {
        self.dispatch_shifted_keyboard_event(node, event, key, false)
    }

    /// As [`Self::dispatch_keyboard_event`], saying whether Shift is held.
    pub fn dispatch_shifted_keyboard_event(
        &mut self,
        node: NodeId,
        event: UiEvent,
        key: &str,
        shift: bool,
    ) -> JsResult<bool> {
        self.dispatch_modified_keyboard_event(node, event, key, shift, false)
    }

    pub fn dispatch_modified_keyboard_event(
        &mut self, node: NodeId, event: UiEvent, key: &str, shift: bool, control: bool,
    ) -> JsResult<bool> {
        let detail = events::EventDetail::Keyboard { key, shift, control };
        let canceled = events::dispatch(&mut self.ctx, &self.host, node, event, detail)?;
        self.ctx.run_jobs()?;
        Ok(canceled)
    }

    pub fn dispatch_text_input_event(
        &mut self, node: NodeId, event: UiEvent, input_type: &'static str, data: Option<&str>,
    ) -> JsResult<bool> {
        let detail = events::EventDetail::TextInput { input_type, data };
        let canceled = events::dispatch(&mut self.ctx, &self.host, node, event, detail)?;
        self.ctx.run_jobs()?;
        Ok(canceled)
    }

    /// Dispatch a trusted system clipboard event. A canceled copy or cut can
    /// supply a plain-text replacement for the default clipboard contents.
    pub fn dispatch_clipboard_event(
        &mut self, node: NodeId, kind: &'static str, text: Option<&str>,
    ) -> JsResult<(bool, Option<String>)> {
        let host = self.host.clone();
        let result = bindings::in_document_realm(&host, &mut self.ctx, |ctx| -> JsResult<_> {
            let data = bindings::data_transfer::clipboard_data(text, ctx)?;
            let canceled = events::dispatch(ctx, &host, node, UiEvent::cancelable(kind),
                events::EventDetail::Clipboard(data.clone()));
            let written = bindings::data_transfer::finish_clipboard_data(data, ctx);
            Ok((canceled?, written?))
        })?;
        self.ctx.run_jobs()?;
        Ok(result)
    }

    /// Notify the page after the browser updates a control's native selection.
    pub fn native_text_selection_changed(&mut self, node: NodeId, previous: donnatella_dom::TextSelection) {
        let cap = bindings::ElCap::new(self.host.clone(), node);
        bindings::text_selection::queue_if_changed(&cap, Some(previous), true, &mut self.ctx);
        self.host.mark_dirty();
    }

    /// Bind this runtime to the active entry of its browsing context.
    pub fn set_child_history_position(&mut self, position: &HistoryPosition, opaque_origin: bool) -> JsResult<()> {
        self.host.child_history_length.set(Some(position.length));
        self.host.child_history_index.set(position.index);
        self.host.opaque_child_history.set(opaque_origin || self.host.opaque_origin.get());
        self.host.history_scroll_restoration.set(Some(position.scroll_restoration));
        *self.host.child_history_state.borrow_mut() = match &position.state {
            Some(state) => state.deserialize(&mut self.ctx)?,
            None => JsValue::null(),
        };
        Ok(())
    }

    /// Enable child-local traversal and set the committed history length.
    pub fn set_child_history_length(&self, length: usize) {
        self.host.child_history_length.set(Some(length));
    }

    /// A child can request navigation without changing its DOM or layout.
    pub fn has_pending_child_navigation(&self) -> bool {
        self.host.navigated_to.borrow().is_some() || !self.host.history_edits.borrow().is_empty()
            || !self.host.history_scroll_updates.borrow().is_empty()
    }

    pub fn take_history_edits(&self) -> Vec<HistoryEdit> {
        std::mem::take(&mut *self.host.history_edits.borrow_mut())
    }

    pub fn set_tab_history_scroll_restoration(&self, mode: HistoryScrollRestoration) {
        self.host.history_scroll_restoration.set(Some(mode));
    }

    pub fn history_scroll_restoration(&self) -> Option<HistoryScrollRestoration> {
        self.host.history_scroll_restoration.get()
    }

    pub fn take_history_scroll_updates(&self) -> Vec<(usize, HistoryScrollRestoration)> {
        std::mem::take(&mut *self.host.history_scroll_updates.borrow_mut())
    }


    /// A location navigation for callers that do not expose child history.
    pub fn take_navigation(&self) -> Option<String> {
        match self.take_navigation_request()? {
            NavigationRequest::Load { url, .. } => Some(url),
            NavigationRequest::Traverse(_) | NavigationRequest::Reload => None,
        }
    }

    /// Capture this document's navigation provenance before leaving its realm.
    pub fn navigation_initiator(&self) -> NavigationInitiator {
        NavigationInitiator::from_host(&self.host, self.origin.clone())
    }

    pub fn take_navigation_request(&self) -> Option<NavigationRequest> {
        let request = self.host.navigated_to.borrow_mut().take()?;
        let NavigationRequest::Load { url, replace, initiator } = request else { return Some(request) };
        let initiator = initiator.unwrap_or_else(|| self.navigation_initiator());
        let base = donnatella_net::Url::parse(&initiator.base_url).ok();
        let parsed = donnatella_net::Url::parse_with_base(&url, base.as_ref());
        let inherits = parsed.as_ref().is_ok_and(is_about_blank);
        let url = parsed.map_or(url, |url| url.to_string());
        ((self.host.allow_local_files.get() && initiator.allow_local_files) || !is_file_url(&url))
            .then_some(NavigationRequest::Load { url, replace, initiator: inherits.then_some(initiator) })
    }

}

/// Dispatch an event: build `{type, target}` and call listeners.
pub fn dispatch_event(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    node: NodeId,
    ty: &str,
) -> JsResult<()> {
    let parser_epoch = host.parser_epoch.get();
    let mut listeners = host.listeners_for(node, ty);
    if node != DOCUMENT_NODE {
        listeners.extend(host.listeners_for(DOCUMENT_NODE, ty));
    }
    listeners.extend(host.listeners_for(hashchange::WINDOW_TARGET, ty));
    call_event_listeners(ctx, host, node, ty, listeners)?;
    if node == DOCUMENT_NODE && ty == "load" && host.parser_epoch.get() == parser_epoch {
        call_window_onload(ctx, host)?;
    }
    Ok(())
}

/// Run `window.onload`, or `<body onload>` when no script has assigned it.
fn call_window_onload(ctx: &mut Context, host: &Rc<DomHost>) -> JsResult<()> {
    let Some(window) = bindings::document_window(host) else {
        return Ok(());
    };
    let Some(global) = bindings::document_global(host) else {
        return Ok(());
    };
    let mut handler = global.get(js_string!("onload"), ctx)?;
    if handler.is_undefined() {
        let body = host.doc.borrow().body();
        if let Some(body) = body {
            handler = events::attribute_handler(ctx, host, body, "load");
        }
    }
    let Some(callback) = handler.as_callable() else { return Ok(()) };
    let event = boa_engine::JsObject::with_null_proto();
    event.create_data_property_or_throw(js_string!("type"), js_string!("load"), ctx)?;
    let target = events::target_object(ctx, host, DOCUMENT_NODE)?;
    event.create_data_property_or_throw(js_string!("target"), target, ctx)?;
    if let Err(error) = callback.call(&window.into(), &[event.into()], ctx) {
        report_error(host, ctx, &error);
    }
    Ok(())
}

/// Dispatch a script-created event object (`dispatchEvent(event)`). Sets
/// its propagation path and returns whether its default action is allowed.
/// `window` starts dispatch at the realm's global object.
pub fn dispatch_event_object(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    node: NodeId,
    event: &JsObject,
    window: bool,
) -> JsResult<bool> {
    if events::is_dispatching(ctx, event) {
        return Err(dom_exception::new_error("InvalidStateError", "Event is already being dispatched", ctx));
    }
    if let Some(toggle) = event.downcast_ref::<toggle_event::ToggleEvent>() {
        toggle.mark_untrusted();
    }
    if let Some(formdata) = event.downcast_ref::<bindings::FormDataEventData>() {
        formdata.trusted.set(false);
    }
    if let Some(command) = event.downcast_ref::<bindings::command_event::CommandEventData>() {
        command.trusted.set(false);
    }
    if let Some(submit) = event.downcast_ref::<bindings::submit_event::SubmitEventData>() {
        submit.trusted.set(false);
    }
    let target = if window { hashchange::WINDOW_TARGET } else { node };
    let client = event.downcast_ref::<bindings::RelatedEvent>().and_then(|data| data.mouse_client);
    if !window && client.is_some() && event.get(js_string!("type"), ctx)?.as_string()
        .is_some_and(|kind| kind == js_string!("click"))
    {
        let cap = bindings::ElCap::new(host.clone(), target);
        let bubbles = event.get(js_string!("bubbles"), ctx)?.to_boolean();
        let targets = bindings::ActivationTargets::of(&cap, bubbles);
        let point = client.and_then(|client| host.image_submit_point_from_client(target, client));
        let allowed = checkable_activation::dispatch(&cap, ctx, |ctx| {
            events::dispatch_object(ctx, host, target, event)
        })?;
        if allowed {
            if let Some(point) = point {
                let current = cap.current();
                current.host.doc.borrow_mut().set_image_submit_point(current.node, point);
            }
            targets.activate(&cap, ctx)?;
        }
        Ok(allowed)
    } else {
        events::dispatch_object(ctx, host, target, event)
    }
}

/// Dispatch a cancelable click, returning whether its default was prevented.
pub(crate) fn dispatch_click(ctx: &mut Context, host: &Rc<DomHost>, node: NodeId) -> JsResult<bool> {
    let cap = bindings::ElCap::new(host.clone(), node);
    let allowed = checkable_activation::dispatch(&cap, ctx, |ctx| {
        bindings::fire_click(ctx, host, node, PointerClick::default(), false)
    })?;
    Ok(!allowed)
}

fn call_event_listeners(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    node: NodeId,
    ty: &str,
    listeners: Vec<JsValue>,
) -> JsResult<()> {
    if listeners.is_empty() {
        return Ok(());
    }
    let target = bindings::element_obj(host, node, ctx)?;
    let event = boa_engine::JsObject::with_null_proto();
    event.create_data_property_or_throw(
        js_string!("type"),
        JsValue::from(js_string!(ty)),
        ctx,
    )?;
    event.create_data_property_or_throw(js_string!("target"), JsValue::from(target.clone()), ctx)?;
    for f in listeners {
        if let Some(c) = f.as_callable() {
            // one failing listener must not stop the others (browser behavior)
            if let Err(e) = c.call(&JsValue::from(target.clone()), &[JsValue::from(event.clone())], ctx) {
                report_error(host, ctx, &e);
            }
        }
    }
    Ok(())
}

/// Crate phase marker.
pub fn phase() -> u8 {
    5
}
