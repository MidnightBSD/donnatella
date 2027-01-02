//! Shared host state between the JS engine and the DOM: the document, event
//! listeners, timers, the dirty flag, and the external-resource loader.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::{JsData, JsObject, JsValue};
use donnatella_dom::{Document, NodeId};

/// A freshness check for a queued validation snapshot.
#[derive(Clone)]
pub struct ValidationStamp(Arc<AtomicU64>, u64);

impl ValidationStamp {
    pub fn is_current(&self) -> bool { self.0.load(Ordering::Acquire) == self.1 }
}

/// Identity of a realm's focused element during an asynchronous native action.
pub struct FocusStamp(Arc<AtomicU64>, u64);

/// Live DOM focus readable by the native UI while the page thread owns the DOM.
#[derive(Clone, Default)]
pub struct NativeFocus(Arc<AtomicU64>);

impl NativeFocus {
    pub fn get(&self) -> Option<NodeId> {
        self.0.load(Ordering::Acquire).checked_sub(1).map(|node| node as NodeId)
    }

    fn set(&self, node: Option<NodeId>) {
        self.0.store(node.map_or(0, |node| u64::from(node) + 1), Ordering::Release);
    }
}

/// Fetches an external resource (script src, module imports, etc.) by URL.
/// Returns the raw bytes, or `None` if unavailable (offline mode). Shared
/// (`Rc`) so the classic-script path and the ES module loader use the same
/// fetch function.
pub type Loader = Rc<dyn Fn(&str) -> Option<Vec<u8>>>;

/// Response data needed to decode an external script.
#[derive(Clone)]
pub struct ScriptResource {
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    pub final_url: Option<String>,
    /// The response followed at least one redirect across HTTP origins.
    pub crossed_origin: bool,
    pub nosniff: bool,
}

impl From<donnatella_net::FetchResponse> for ScriptResource {
    fn from(response: donnatella_net::FetchResponse) -> Self {
        Self {
            content_type: response.header("content-type").map(str::to_owned),
            final_url: Some(response.final_url.to_string()),
            crossed_origin: response.crossed_origin,
            nosniff: response.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("x-content-type-options") && value.split(',').next().is_some_and(|v| v.trim().eq_ignore_ascii_case("nosniff"))),
            body: response.body,
        }
    }
}

pub type ScriptResourceLoader = Rc<dyn Fn(&str) -> Option<ScriptResource>>;
/// The policy includes the script element's nonce and insertion mode.
pub type PolicyScriptLoader = Rc<dyn Fn(&str, &donnatella_dom::Policy) -> Option<ScriptResource>>;
/// A separate, one-use result from the same CORS fetch as an HTTP module load.
pub type ModulePrefetch = Rc<dyn Fn(&str) -> Option<Option<ScriptResource>>>;

/// The front end captures a form's destination from the DOM and serializes
/// the entry-list snapshot produced by the JS submission algorithm.
pub type FormSubmitHandler = Rc<dyn Fn(
    &Document,
    NodeId,
    Option<crate::form_entries::Submitter>,
    crate::form_entries::SubmissionData,
)>;

/// Capture hyperlink activation from the live document and its browsing context.
pub type LinkActivationHandler = Rc<dyn Fn(&Document, NodeId, bool, bool)>;

#[derive(Trace, Finalize)]
struct EventListener {
    #[unsafe_ignore_trace]
    id: u64,
    #[unsafe_ignore_trace]
    node: NodeId,
    #[unsafe_ignore_trace]
    kind: String,
    callback: JsValue,
    capture: bool,
    once: bool,
    passive: bool,
    /// An `AbortSignal` that removes the listener once it has aborted.
    signal: Option<JsValue>,
}

/// One registered `MediaQueryList` (see `observers.rs`). Listeners are
/// traced so the GC keeps them alive.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct MediaQueryListEntry {
    pub list: JsObject,
    #[unsafe_ignore_trace]
    pub query: String,
    #[unsafe_ignore_trace]
    pub last_matches: bool,
    pub listeners: Vec<JsValue>,
}

/// One registered `IntersectionObserver`.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct IntersectionObserverEntry {
    pub observer: JsObject,
    pub callback: JsValue,
    #[unsafe_ignore_trace]
    pub root: Option<Rc<crate::bindings::NodeIdentity>>,
    #[unsafe_ignore_trace]
    pub root_margin: [f64; 4],
    #[unsafe_ignore_trace]
    pub thresholds: Vec<f64>,
    /// Observed element wrappers (traced); mapped back to NodeIds at pump.
    pub targets: Vec<JsObject>,
    /// Last delivered (isIntersecting, threshold-bucket) per target.
    #[unsafe_ignore_trace]
    pub last: HashMap<NodeId, (bool, usize)>,
}

/// One registered `ResizeObserver`.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct ResizeObserverEntry {
    pub observer: JsObject,
    pub callback: JsValue,
    /// Observed element wrappers (traced); mapped back to NodeIds at pump.
    pub targets: Vec<JsObject>,
    /// Last delivered (width, height) per target; absent = initial notification
    /// still pending (spec fires once right after `observe`).
    #[unsafe_ignore_trace]
    pub last: HashMap<NodeId, (f64, f64)>,
}

/// The current image request reported by the front end.
pub struct ImageRequest {
    pub options: donnatella_render::ImageRequestOptions,
    pub url: String,
    pub natural_size: Option<(u32, u32)>,
    pub bitmap: Option<donnatella_render::Image>,
    pub origin_clean: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) enum NavigationSandbox {
    #[default]
    Unrestricted,
    Restricted { top: bool, top_with_activation: bool },
}

impl NavigationSandbox {
    pub(crate) fn restrict(self, top: bool, top_with_activation: bool) -> Self {
        let (parent_top, parent_with_activation) = match self {
            Self::Unrestricted => (true, true),
            Self::Restricted { top, top_with_activation } => (top, top || top_with_activation),
        };
        Self::Restricted {
            top: parent_top && top,
            top_with_activation: parent_with_activation && (top || top_with_activation),
        }
    }

    pub(crate) fn intersect(self, policy: Self) -> Self {
        match policy {
            Self::Unrestricted => self,
            Self::Restricted { top, top_with_activation } => self.restrict(top, top_with_activation),
        }
    }

    pub(crate) fn permits(self, source: &DomHost, destination: &DomHost) -> bool {
        let Self::Restricted { top, top_with_activation } = self else { return true };
        if std::ptr::eq(source, destination) {
            return true;
        }
        let Some(proxy) = crate::bindings::document_realm(destination)
            .and_then(|realm| crate::WindowProxy::in_realm(&realm)) else { return false };
        if proxy.is_top_level() {
            return top || top_with_activation && source.has_transient_activation();
        }
        proxy.has_ancestor(source)
    }
}

/// State shared between the JS context and the Rust DOM. Stored in an `Rc`
/// and also reachable from the GC heap as `JsData`, so GC-traced fields
/// (listeners) are traced normally.
#[derive(Trace, Finalize, JsData)]
pub struct DomHost {
    #[unsafe_ignore_trace]
    validation_epoch: Arc<AtomicU64>,
    #[unsafe_ignore_trace]
    pub doc: Rc<RefCell<Document>>,
    /// Weak canonical identities for node wrappers and their captured operations.
    #[unsafe_ignore_trace]
    node_identities: RefCell<HashMap<NodeId, Weak<crate::bindings::NodeIdentity>>>,
    /// Nonzero owner-document depth for nodes created by a template owner
    /// document while they are disconnected from any tree.
    #[unsafe_ignore_trace]
    pub(crate) template_node_owner_depths: RefCell<HashMap<NodeId, u32>>,
    #[unsafe_ignore_trace]
    pub(crate) child_documents: RefCell<HashMap<NodeId, crate::bindings::child_document::ChildDocument>>,
    #[unsafe_ignore_trace]
    pub(crate) initial_frames: RefCell<HashMap<NodeId, crate::document_realm::InitialFrame>>,
    #[unsafe_ignore_trace]
    pub(crate) completed_stylesheets: RefCell<HashMap<NodeId, donnatella_render::AuthorSheet>>,
    #[unsafe_ignore_trace]
    pub(crate) completed_preloads: RefCell<HashMap<NodeId, (String, bool, Option<donnatella_net::CorsMode>, String)>>,
    #[unsafe_ignore_trace]
    pub(crate) realm_agent: RefCell<Option<(Weak<crate::document_realm::RealmAgent>, crate::Origin)>>,
    /// Detached documents can queue element tasks in this realm.
    #[unsafe_ignore_trace]
    detached_documents: RefCell<Vec<Weak<DomHost>>>,
    /// (node, event type, listener) triples — a Vec in a GcRefCell so the GC can
    /// trace the listener `JsValue`s.
    listeners: GcRefCell<Vec<EventListener>>,
    /// (id, deadline, callback, repeat_ms) — `repeat_ms` Some = setInterval.
    #[unsafe_ignore_trace]
    pub timers: RefCell<Vec<(u64, Instant, JsValue, Option<u64>)>>,
    pub next_timer: Cell<u64>,
    /// The focused element, if any (`element.focus()` / `document.activeElement`).
    #[unsafe_ignore_trace]
    pub(crate) focused: Cell<Option<NodeId>>,
    #[unsafe_ignore_trace]
    native_focus: RefCell<Option<NativeFocus>>,
    pub(crate) focus_sequence: Cell<u64>,
    #[unsafe_ignore_trace]
    pub(crate) focus_before_dialog: RefCell<HashMap<NodeId, Option<NodeId>>>,
    #[unsafe_ignore_trace]
    pub(crate) focus_before_popover: RefCell<HashMap<NodeId, NodeId>>,
    pub(crate) changing_popover: Cell<bool>,
    pub(crate) animation_frames: GcRefCell<Vec<(u64, JsValue)>>,
    #[unsafe_ignore_trace]
    pub(crate) time_origin: Instant,
    /// Set by any DOM-mutating binding; the front end clears it after
    /// re-style/re-layout/re-paint.
    pub dirty: Cell<bool>,
    pub(crate) selectedcontent_job_pending: Cell<bool>,
    pub(crate) slot_change_job_pending: Cell<bool>,
    /// Set with `dirty`, but cleared only when scripts' measurements are redone.
    #[unsafe_ignore_trace]
    pub(crate) layout_stale: Cell<bool>,
    pub(crate) device_pixel_ratio: Cell<f64>,
    /// Counts the changes that made the layout stale.
    pub(crate) layout_changes: Cell<u64>,
    pub(crate) pointer_position: Cell<Option<([i32; 2], u64)>>,
    #[unsafe_ignore_trace]
    pub(crate) geometry: RefCell<crate::geometry::Geometry>,
    #[unsafe_ignore_trace]
    pub loader: Option<Loader>,
    #[unsafe_ignore_trace]
    pub(crate) script_loader: Rc<RefCell<Option<PolicyScriptLoader>>>,
    #[unsafe_ignore_trace]
    pub(crate) script_cors_client: RefCell<Option<donnatella_net::Client>>,
    #[unsafe_ignore_trace]
    pub(crate) module_prefetch: RefCell<Option<ModulePrefetch>>,
    #[unsafe_ignore_trace]
    pub(crate) ready_state: Cell<crate::script::ReadyState>,
    #[unsafe_ignore_trace]
    pub(crate) parser_scripts: RefCell<std::collections::VecDeque<NodeId>>,
    #[unsafe_ignore_trace]
    pub(crate) script_parser: RefCell<Option<crate::script::LiveParser>>,
    pub(crate) parser_epoch: Cell<u64>,
    pub(crate) opened_input_stream: Cell<bool>,
    pub(crate) legacy_parser_script: Cell<bool>,
    pub(crate) ignore_destructive_writes: Cell<u32>,
    #[unsafe_ignore_trace]
    pub(crate) async_parser_scripts: RefCell<Vec<crate::script::PreparedScript>>,
    #[unsafe_ignore_trace]
    pub(crate) dynamic_script_tasks: RefCell<Vec<crate::script::PreparedScript>>,
    #[unsafe_ignore_trace]
    pub image_requests: RefCell<HashMap<NodeId, ImageRequest>>,
    #[unsafe_ignore_trace]
    pub(crate) completed_image_preloads: RefCell<HashMap<NodeId, (String, donnatella_render::ImageRequestOptions)>>,
    #[unsafe_ignore_trace]
    pub(crate) script_images: RefCell<BTreeSet<NodeId>>,
    #[unsafe_ignore_trace]
    pub(crate) trusted_script_text: RefCell<HashMap<NodeId, String>>,
    pub(crate) image_decodes: GcRefCell<Vec<crate::image_loading::DecodeTask>>,
    #[unsafe_ignore_trace]
    pub(crate) canvas_budget: crate::canvas::BackingBudget,
    pub(crate) canvas_placeholders: GcRefCell<HashMap<NodeId, crate::canvas::offscreen::Placeholder>>,
    pub(crate) canvases: GcRefCell<HashMap<NodeId, crate::canvas::Canvas>>,
    pub(crate) image_bitmap_tasks: GcRefCell<Vec<crate::canvas::bitmap::BitmapTask>>,
    pub(crate) canvas_blob_tasks: GcRefCell<Vec<crate::canvas::export::BlobTask>>,
    pub(crate) canvas_contexts: GcRefCell<Vec<(NodeId, JsObject)>>,
    #[unsafe_ignore_trace]
    pub(crate) resetting_forms: RefCell<HashSet<NodeId>>,
    #[unsafe_ignore_trace]
    pub(crate) requesting_dialog_close: RefCell<HashSet<NodeId>>,
    #[unsafe_ignore_trace]
    pub(crate) has_browsing_context: Cell<bool>,
    pub(crate) has_embedding_element: Cell<bool>,
    pub(crate) retired: Cell<bool>,
    pub(crate) opaque_origin: Cell<bool>,
    #[unsafe_ignore_trace]
    pub(crate) allow_local_files: Cell<bool>,
    #[unsafe_ignore_trace]
    pub(crate) navigation_sandbox: Cell<NavigationSandbox>,
    #[unsafe_ignore_trace]
    pub(crate) track_loads: crate::bindings::text_tracks::loading::TrackLoads,
    pub(crate) playback: crate::bindings::media_playback::Playback,
    #[unsafe_ignore_trace]
    pub(crate) forms_allowed: Cell<bool>,
    #[unsafe_ignore_trace]
    pub(crate) form_submitter: RefCell<Option<FormSubmitHandler>>,
    #[unsafe_ignore_trace]
    pub(crate) link_activation: RefCell<Option<LinkActivationHandler>>,
    #[unsafe_ignore_trace]
    pub(crate) activation_time: Cell<Option<Instant>>,
    #[unsafe_ignore_trace]
    pub(crate) sticky_activation: Cell<bool>,
    #[unsafe_ignore_trace]
    pub(crate) picker_same_origin: Cell<bool>,
    #[unsafe_ignore_trace]
    pub(crate) picker_request: Cell<Option<NodeId>>,
    pub(crate) validation_feedback: Cell<Option<NodeId>>,
    #[unsafe_ignore_trace]
    pub(crate) reporting_error: std::cell::Cell<bool>,
    /// Set once a script has been fetched over the network. The loader does
    /// not say which origin answered (a redirect may have left the page's),
    /// so from then on `window.onerror` is told no details.
    #[unsafe_ignore_trace]
    pub(crate) mute_errors: Rc<std::cell::Cell<bool>>,
    #[unsafe_ignore_trace]
    pub(crate) firing_submission_events: RefCell<HashSet<NodeId>>,
    pub(crate) element_handlers: GcRefCell<Vec<(NodeId, String, JsValue)>>,
    #[unsafe_ignore_trace]
    pub(crate) declarative_refresh: RefCell<Option<crate::DeclarativeRefresh>>,
    /// Set by `location.href = ...` / `location.assign(...)`.
    #[unsafe_ignore_trace]
    pub(crate) navigated_to: RefCell<Option<crate::NavigationRequest>>,
    #[unsafe_ignore_trace]
    pub(crate) scripted_fragment_reveal: Cell<Option<String>>,
    #[unsafe_ignore_trace]
    pub(crate) child_history_length: Cell<Option<usize>>,
    #[unsafe_ignore_trace]
    pub(crate) child_history_index: Cell<usize>,
    #[unsafe_ignore_trace]
    pub(crate) opaque_child_history: Cell<bool>,
    pub(crate) child_history_state: GcRefCell<JsValue>,
    #[unsafe_ignore_trace]
    pub(crate) history_edits: RefCell<Vec<crate::HistoryEdit>>,
    #[unsafe_ignore_trace]
    pub(crate) history_scroll_restoration: Cell<Option<crate::HistoryScrollRestoration>>,
    #[unsafe_ignore_trace]
    pub(crate) history_scroll_updates: RefCell<Vec<(usize, crate::HistoryScrollRestoration)>>,
    /// The JS `document` object, stored during `bindings::install` so element
    /// `ownerDocument` and `defaultView` can reference it.
    pub document_obj: GcRefCell<Option<JsObject>>,
    /// One synthetic inert template-contents document shares this host's node
    /// arena. Templates inside it reuse the same document.
    pub(crate) template_document_objs: GcRefCell<Vec<(u32, JsObject)>>,
    #[unsafe_ignore_trace]
    pub(crate) template_document_node: Cell<Option<NodeId>>,
    /// The `<script>` element currently executing (for `document.currentScript`).
    #[unsafe_ignore_trace]
    #[unsafe_ignore_trace]
    pub(crate) current_script: RefCell<Option<Rc<crate::bindings::NodeIdentity>>>,
    /// Cookie jar + Web Storage backing `document.cookie`, `localStorage`
    /// and `sessionStorage`. `None` = storage disabled.
    #[unsafe_ignore_trace]
    pub store: Option<Arc<donnatella_storage::Store>>,
    /// Sends scripts' `XMLHttpRequest`s. `None` = offline.
    #[unsafe_ignore_trace]
    pub(crate) requester: RefCell<Option<crate::xhr::Requester>>,
    /// Requests in progress and their callbacks, emptied by `retire`.
    #[unsafe_ignore_trace]
    pub(crate) requests: RefCell<crate::xhr::Requests>,
    /// Console messages captured from `console.*` calls and uncaught
    /// exceptions: (level, text). Drained by the front end's devtools.
    #[unsafe_ignore_trace]
    pub console_log: std::sync::Mutex<Vec<(String, String)>>,
    /// Registered MediaQueryLists and IntersectionObservers (observers.rs).
    pub(crate) media_query_lists: GcRefCell<Vec<MediaQueryListEntry>>,
    pub(crate) intersection_observers: GcRefCell<Vec<IntersectionObserverEntry>>,
    pub(crate) resize_observers: GcRefCell<Vec<ResizeObserverEntry>>,
    /// Called about logged DOM changes while a MutationObserver is active.
    pub(crate) mutation_callback: GcRefCell<Option<JsValue>>,
    pub(crate) reaction_callback: GcRefCell<Option<JsValue>>,
    #[unsafe_ignore_trace]
    pub(crate) mutation_job_pending: Cell<bool>,
}

impl DomHost {
    pub(crate) fn node_identity(self: &Rc<Self>, node: NodeId) -> Rc<crate::bindings::NodeIdentity> {
        let mut identities = self.node_identities.borrow_mut();
        if let Some(identity) = identities.get(&node).and_then(Weak::upgrade) {
            return identity;
        }
        let identity = Rc::new(crate::bindings::NodeIdentity::new(self.clone(), node));
        identities.insert(node, Rc::downgrade(&identity));
        identity
    }

    /// Reindex the JS state after a checked arena transfer, before running JS again.
    pub(crate) fn receive_nodes(
        self: &Rc<Self>, source: &Self, nodes: &BTreeMap<NodeId, NodeId>,
    ) {
        let mut from = source.node_identities.borrow_mut();
        let mut to = self.node_identities.borrow_mut();
        for (&old, &new) in nodes {
            if let Some(identity) = from.remove(&old).and_then(|identity| identity.upgrade()) {
                identity.relocate(self.clone(), new);
                to.insert(new, Rc::downgrade(&identity));
            }
        }
        source.listeners.borrow_mut().retain_mut(|listener| {
            if let Some(&node) = nodes.get(&listener.node) {
                self.listeners.borrow_mut().push(EventListener {
                    id: listener.id,
                    node,
                    kind: std::mem::take(&mut listener.kind),
                    callback: listener.callback.clone(),
                    capture: listener.capture,
                    once: listener.once,
                    passive: listener.passive,
                    signal: listener.signal.clone(),
                });
                false
            } else {
                true
            }
        });
        source.element_handlers.borrow_mut().retain_mut(|(node, event, handler)| {
            if let Some(&new) = nodes.get(node) {
                self.element_handlers.borrow_mut().push((new, std::mem::take(event), handler.clone()));
                false
            } else {
                true
            }
        });
        source.canvas_contexts.borrow_mut().retain(|(node, context)| {
            if let Some(&new) = nodes.get(node) {
                self.canvas_contexts.borrow_mut().push((new, context.clone()));
                false
            } else {
                true
            }
        });
        for (&old, &new) in nodes {
            crate::canvas::offscreen::adopt_placeholder(self, source, old, new);
            if let Some(mut canvas) = source.canvases.borrow_mut().remove(&old) {
                if canvas.rehome(&self.canvas_budget) {
                    self.canvases.borrow_mut().insert(new, canvas);
                }
            }
            if source.script_images.borrow_mut().remove(&old) {
                self.script_images.borrow_mut().insert(new);
            }
            source.image_requests.borrow_mut().remove(&old);
        }
        for entry in source.intersection_observers.borrow_mut().iter_mut() {
            entry.last.retain(|node, _| !nodes.contains_key(node));
        }
        for entry in source.resize_observers.borrow_mut().iter_mut() {
            entry.last.retain(|node, _| !nodes.contains_key(node));
        }
        // Document-local focus and picker requests cannot follow a detached subtree.
        if source.focused.get().is_some_and(|node| nodes.contains_key(&node)) {
            source.set_focused_node(None);
            source.focus_sequence.set(source.focus_sequence.get() + 1);
        }
        source.focus_before_dialog.borrow_mut().retain(|dialog, previous| {
            if previous.is_some_and(|node| nodes.contains_key(&node)) { *previous = None; }
            !nodes.contains_key(dialog)
        });
        if source.picker_request.get().is_some_and(|node| nodes.contains_key(&node)) {
            source.picker_request.set(None);
        }
        if source.validation_feedback.get().is_some_and(|node| nodes.contains_key(&node)) {
            source.validation_feedback.set(None);
        }
    }

    pub(crate) fn register_detached_document(&self, document: &Rc<DomHost>) {
        let mut documents = self.detached_documents.borrow_mut();
        documents.retain(|document| document.strong_count() != 0);
        documents.push(Rc::downgrade(document));
    }

    pub(crate) fn task_documents(self: &Rc<Self>) -> Vec<Rc<DomHost>> {
        let mut documents = vec![self.clone()];
        let mut index = 0;
        while let Some(document) = documents.get(index).cloned() {
            documents.extend(document.detached_documents.borrow().iter().filter_map(Weak::upgrade));
            index += 1;
        }
        documents
    }

    pub fn new(doc: Document) -> Rc<DomHost> {
        Self::with_loader(doc, None)
    }

    pub(crate) fn set_focused_node(&self, node: Option<NodeId>) {
        self.focused.set(node);
        if let Some(focus) = self.native_focus.borrow().as_ref() {
            focus.set(node);
        }
    }

    pub(crate) fn publish_focus_to(&self, focus: NativeFocus) {
        focus.set(self.focused.get());
        self.native_focus.replace(Some(focus));
    }

    pub fn with_loader(doc: Document, loader: Option<Loader>) -> Rc<DomHost> {
        Self::with_storage(doc, loader, None)
    }

    pub fn with_storage(mut doc: Document, loader: Option<Loader>, store: Option<Arc<donnatella_storage::Store>>) -> Rc<DomHost> {
        doc.enable_text_track_events();
        let script_loader = loader.clone().map(|load| -> PolicyScriptLoader {
            Rc::new(move |url, _| {
                load(url).map(|body| ScriptResource {
                    body,
                    content_type: None,
                    final_url: None,
                    crossed_origin: false,
            nosniff: false,
                })
            })
        });
        Rc::new(DomHost {
            doc: Rc::new(RefCell::new(doc)),
            node_identities: RefCell::new(HashMap::new()),
            template_node_owner_depths: RefCell::new(HashMap::new()),
            child_documents: RefCell::new(HashMap::new()),
            initial_frames: RefCell::default(),
            completed_stylesheets: RefCell::default(),
            completed_preloads: RefCell::default(),
            realm_agent: RefCell::default(),
            detached_documents: RefCell::default(),
            listeners: GcRefCell::new(Vec::new()),
            timers: RefCell::new(Vec::new()),
            next_timer: Cell::new(1),
            focused: Cell::new(None),
            native_focus: RefCell::default(),
            focus_sequence: Cell::new(0),
            focus_before_dialog: RefCell::new(HashMap::new()),
            focus_before_popover: RefCell::new(HashMap::new()),
            changing_popover: Cell::new(false),
            animation_frames: GcRefCell::new(Vec::new()),
            time_origin: Instant::now(),
            validation_epoch: Arc::new(AtomicU64::new(0)),
            dirty: Cell::new(false),
            selectedcontent_job_pending: Cell::new(false),
            slot_change_job_pending: Cell::new(false),
            layout_stale: Cell::new(false),
            device_pixel_ratio: Cell::new(1.0),
            layout_changes: Cell::new(0),
            pointer_position: Cell::new(None),
            geometry: RefCell::default(),
            loader,
            script_loader: Rc::new(RefCell::new(script_loader)),
            script_cors_client: RefCell::default(),
            module_prefetch: RefCell::default(),
            ready_state: Cell::default(),
            parser_scripts: RefCell::default(),
            script_parser: RefCell::default(),
            parser_epoch: Cell::default(),
            opened_input_stream: Cell::default(),
            legacy_parser_script: Cell::default(),
            ignore_destructive_writes: Cell::default(),
            async_parser_scripts: RefCell::default(),
            dynamic_script_tasks: RefCell::default(),
            image_requests: RefCell::new(HashMap::new()),
            completed_image_preloads: RefCell::default(),
            script_images: RefCell::new(BTreeSet::new()),
            trusted_script_text: RefCell::default(),
            image_decodes: GcRefCell::new(Vec::new()),
            canvas_budget: Default::default(),
            canvas_placeholders: GcRefCell::new(HashMap::new()),
            canvases: GcRefCell::new(HashMap::new()),
            image_bitmap_tasks: GcRefCell::new(Vec::new()),
            canvas_blob_tasks: GcRefCell::new(Vec::new()),
            canvas_contexts: GcRefCell::new(Vec::new()),
            resetting_forms: RefCell::new(HashSet::new()),
            requesting_dialog_close: RefCell::new(HashSet::new()),
            has_browsing_context: Cell::new(false),
            has_embedding_element: Cell::new(false),
            retired: Cell::new(false),
            opaque_origin: Cell::new(false),
            allow_local_files: Cell::new(false),
            navigation_sandbox: Cell::default(),
            track_loads: Default::default(),
            playback: Default::default(),
            forms_allowed: Cell::new(true),
            form_submitter: RefCell::new(None),
            link_activation: RefCell::new(None),
            activation_time: Cell::new(None),
            sticky_activation: Cell::new(false),
            picker_same_origin: Cell::new(true),
            picker_request: Cell::new(None),
            reporting_error: Default::default(),
            mute_errors: Default::default(),
            validation_feedback: Cell::new(None),
            firing_submission_events: RefCell::new(HashSet::new()),
            element_handlers: GcRefCell::new(Vec::new()),
            declarative_refresh: RefCell::new(None),
            navigated_to: RefCell::new(None),
            scripted_fragment_reveal: Cell::new(None),
            child_history_length: Cell::new(None),
            child_history_index: Cell::new(0),
            opaque_child_history: Cell::new(false),
            child_history_state: GcRefCell::new(JsValue::null()),
            history_edits: RefCell::new(Vec::new()),
            history_scroll_restoration: Cell::new(None),
            history_scroll_updates: RefCell::new(Vec::new()),
            document_obj: GcRefCell::new(None),
            template_document_objs: GcRefCell::new(Vec::new()),
            template_document_node: Cell::new(None),
            current_script: RefCell::default(),
            requester: RefCell::new(None),
            requests: RefCell::default(),
            store,
            console_log: std::sync::Mutex::new(Vec::new()),
            media_query_lists: GcRefCell::new(Vec::new()),
            intersection_observers: GcRefCell::new(Vec::new()),
            resize_observers: GcRefCell::new(Vec::new()),
            mutation_callback: GcRefCell::new(None),
            reaction_callback: GcRefCell::new(None),
            mutation_job_pending: Cell::new(false),
        })
    }

    /// Whether a recent trusted input still grants transient activation.
    pub fn has_transient_activation(&self) -> bool {
        self.activation_time.get().is_some_and(|time| time.elapsed() < std::time::Duration::from_secs(5))
    }

    /// Record a console message (level like "log"/"warn"/"error").
    pub fn push_console(&self, level: &str, msg: String) {
        if std::env::var("DONNATELLA_DEBUG_SCRIPTS").is_ok() { eprintln!("[console.{}] {}", level, msg); }
        self.console_log.lock().unwrap().push((level.to_string(), msg));
    }

    /// Drain captured console messages (devtools console panel).
    pub fn take_console(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.console_log.lock().unwrap())
    }

    pub fn validation_stamp(&self) -> ValidationStamp {
        ValidationStamp(self.validation_epoch.clone(), self.validation_epoch.load(Ordering::Acquire))
    }

    pub fn focus_stamp(&self) -> FocusStamp {
        FocusStamp(self.validation_epoch.clone(), self.focus_sequence.get())
    }

    pub fn matches_focus_stamp(&self, stamp: &FocusStamp) -> bool {
        Arc::ptr_eq(&self.validation_epoch, &stamp.0) && self.focus_sequence.get() == stamp.1
    }

    pub fn mark_dirty(&self) {
        self.validation_epoch.fetch_add(1, Ordering::AcqRel);
        self.dirty.set(true);
        self.invalidate_layout();
    }

    pub(crate) fn invalidate_layout(&self) {
        self.layout_stale.set(true);
        self.layout_changes.set(self.layout_changes.get() + 1);
    }

    pub(crate) fn observe_refresh_meta(&self, node: NodeId, attribute: &str) {
        if matches!(attribute, "content" | "http-equiv") {
            if let Some(refresh) = self.declarative_refresh.borrow_mut().as_mut() {
                refresh.observe_meta(&self.doc.borrow(), node);
            }
        }
    }

    pub(crate) fn observe_refresh_subtrees(&self, doc: &Document, roots: &[NodeId]) {
        if let Some(refresh) = self.declarative_refresh.borrow_mut().as_mut() {
            for &root in roots {
                refresh.observe_subtree(doc, root);
            }
        }
    }

    pub(crate) fn add_listener(&self, node: NodeId, kind: &str, callback: JsValue, capture: bool, once: bool) {
        if !callback.is_object() {
            return;
        }
        let mut listeners = self.listeners.borrow_mut();
        if listeners.iter().any(|entry| {
            entry.node == node && entry.kind == kind && entry.capture == capture
                && same_value(&entry.callback, &callback)
        }) {
            return;
        }
        thread_local! {
            static NEXT_LISTENER: Cell<u64> = const { Cell::new(0) };
        }
        let id = NEXT_LISTENER.with(|next| next.replace(next.get() + 1));
        listeners.push(EventListener {
            id, node, kind: kind.into(), callback, capture, once, passive: false, signal: None,
        });
        self.mark_dirty();
    }

    pub(crate) fn remove_listener(&self, node: NodeId, kind: &str, callback: &JsValue, capture: bool) {
        self.listeners.borrow_mut().retain(|entry| {
            !(entry.node == node && entry.kind == kind && entry.capture == capture
                && same_value(&entry.callback, callback))
        });
    }

    /// Set what `addEventListener` options add to the listener just registered.
    pub(crate) fn has_listener(&self, node: NodeId, kind: &str, callback: &JsValue, capture: bool) -> bool {
        self.listeners.borrow().iter().any(|entry| {
            entry.node == node && entry.kind == kind && entry.capture == capture && same_value(&entry.callback, callback)
        })
    }

    pub(crate) fn set_listener_options(
        &self, node: NodeId, kind: &str, callback: &JsValue, capture: bool, passive: bool, signal: Option<JsValue>,
    ) {
        if let Some(entry) = self.listeners.borrow_mut().iter_mut().rev().find(|entry| {
            entry.node == node && entry.kind == kind && entry.capture == capture && same_value(&entry.callback, callback)
        }) {
            entry.passive = passive;
            entry.signal = signal;
        }
    }

    pub(crate) fn listener_options(&self, id: u64) -> (bool, Option<JsValue>) {
        self.listeners.borrow().iter().find(|entry| entry.id == id)
            .map_or((false, None), |entry| (entry.passive, entry.signal.clone()))
    }

    pub(crate) fn drop_listener(&self, id: u64) {
        self.listeners.borrow_mut().retain(|entry| entry.id != id);
    }

    pub(crate) fn listener_ids(&self, node: NodeId, kind: &str, capture: Option<bool>) -> Vec<u64> {
        self.listeners.borrow().iter().filter(|entry| {
            entry.node == node && entry.kind == kind && capture.is_none_or(|value| entry.capture == value)
        }).map(|entry| entry.id).collect()
    }

    pub(crate) fn take_listener(&self, id: u64) -> Option<JsValue> {
        let mut listeners = self.listeners.borrow_mut();
        let index = listeners.iter().position(|entry| entry.id == id)?;
        if listeners[index].once {
            Some(listeners.remove(index).callback.clone())
        } else {
            Some(listeners[index].callback.clone())
        }
    }

    pub fn listeners_for(&self, node: NodeId, kind: &str) -> Vec<JsValue> {
        self.listener_ids(node, kind, None).into_iter().filter_map(|id| self.take_listener(id)).collect()
    }

    pub(crate) fn element_handler(&self, node: NodeId, event: &str) -> JsValue {
        self.element_handler_override(node, event).unwrap_or_else(JsValue::null)
    }

    pub(crate) fn element_handler_override(&self, node: NodeId, event: &str) -> Option<JsValue> {
        self.element_handlers.borrow().iter()
            .find(|(target, kind, _)| *target == node && kind == event)
            .map(|(_, _, handler)| handler.clone())
    }

    pub(crate) fn clear_element_handler(&self, node: NodeId, event: &str) {
        self.element_handlers.borrow_mut().retain(|(target, kind, _)| *target != node || kind != event);
    }

    pub(crate) fn set_element_handler(&self, node: NodeId, event: &str, handler: JsValue) {
        self.clear_element_handler(node, event);
        let handler = if handler.as_callable().is_some() { handler } else { JsValue::null() };
        self.element_handlers.borrow_mut().push((node, event.to_owned(), handler));
    }

    pub(crate) fn erase_document_listeners(&self) {
        let doc = self.doc.borrow();
        let erase = |node| node == crate::hashchange::WINDOW_TARGET
            || doc.is_live_node(node) && doc.is_connected(node);
        self.listeners.borrow_mut().retain(|entry| !erase(entry.node));
        let mut handlers = self.element_handlers.borrow_mut();
        handlers.retain(|(node, _, _)| !erase(*node));
        for node in doc.shadow_including_elements() {
            if let Some(attributes) = doc.attributes(node) {
                for event in attributes.iter().filter_map(|attr| attr.name.strip_prefix("on")) {
                    handlers.push((node, event.to_owned(), JsValue::null()));
                }
            }
        }
    }

    /// Stop delivering browser work for a replaced embedded document.
    pub(crate) fn retire(&self) {
        self.retired.set(true);
        if let Some((agent, _)) = self.realm_agent.borrow().as_ref() {
            if let Some(agent) = agent.upgrade() {
                agent.blob_urls.remove_document(self);
            }
        }
        self.requests.take();
        self.has_browsing_context.set(false);
        self.timers.borrow_mut().clear();
        self.animation_frames.borrow_mut().clear();
        self.dynamic_script_tasks.borrow_mut().clear();
        self.completed_image_preloads.borrow_mut().clear();
        self.completed_stylesheets.borrow_mut().clear();
        self.completed_preloads.borrow_mut().clear();
        self.form_submitter.borrow_mut().take();
        self.link_activation.borrow_mut().take();
        self.declarative_refresh.borrow_mut().take();
        self.picker_request.set(None);
        self.validation_feedback.set(None);
        self.navigated_to.borrow_mut().take();
        self.scripted_fragment_reveal.take();
        self.history_edits.borrow_mut().clear();
        self.child_documents.borrow_mut().clear();
        let initial_frames = std::mem::take(&mut *self.initial_frames.borrow_mut());
        drop(initial_frames);
    }

    pub fn schedule_timer(&self, delay_ms: u64, f: JsValue) -> u64 {
        self.schedule_timer_repeat(delay_ms, f, None)
    }

    pub fn schedule_timer_repeat(&self, delay_ms: u64, f: JsValue, repeat_ms: Option<u64>) -> u64 {
        let id = self.next_timer.get();
        self.next_timer.set(id + 1);
        if !self.retired.get() {
            self.timers.borrow_mut().push((
                id,
                Instant::now() + std::time::Duration::from_millis(delay_ms),
                f,
                repeat_ms,
            ));
        }
        id
    }

    pub fn cancel_timer(&self, id: u64) {
        self.timers.borrow_mut().retain(|(tid, _, _, _)| *tid != id);
    }
}

fn same_value(a: &JsValue, b: &JsValue) -> bool {
    match (a.as_object(), b.as_object()) {
        (Some(x), Some(y)) => JsObject::equals(&x, &y),
        _ => a == b,
    }
}
