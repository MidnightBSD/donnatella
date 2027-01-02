//! donnatella-browser (phase 6): GTK4 front end for the donnatella engine.
//!
//! UI mirrors the raphael feature reference (see REQUIREMENTS.md §6.1):
//! tab bar with per-tab close, navigation bar (back/forward/reload/home),
//! URL entry, menu (new tab, private mode, about), status bar. Each tab is
//! a [`webview::WebView`] running the pipeline:
//! fetch (donnatella-net) -> parse (donnatella-html/donnatella-xml) -> CSS (donnatella-css) ->
//! ECMAScript (donnatella-js/boa) -> layout (donnatella-layout) -> cairo/pango paint
//! (donnatella-render).
//!
//! GTK widgets are not `Send`, so worker threads hand results back through
//! a global inbox (`Arc<Mutex<Vec<...>>>`); a 16 ms main-context timeout
//! drains it and updates widgets.

mod blink;
mod bookmarks;
mod datalist;
mod devtools;
mod download_filename;
mod downloads;
mod early_paint;
mod child_runtime;
mod cursor;
mod child_events;
mod clipboard;
mod child_history;
mod embedded;
mod favicon;
mod find;
mod form_state;
#[cfg(feature = "media")]
mod media;
mod form_widgets;
mod page_runtime;
mod refresh_referrer;
mod page_styles;
mod prefetch;
mod preferences;
mod private_cache;
mod print;
mod dialog_input;
mod forms;
mod fragment;
mod live_html;
mod xml_document;
mod frames;
mod frame_scroll;
mod frame_loading;
mod nested_iframes;
mod mouse_motion;
mod marquee_animation;
mod progress_animation;
mod image_map;
mod lazy_images;
mod link_focus;
mod listbox_input;
mod long_description;
mod accessibility;
mod gauge_accessibility;
mod embedded_gauge_accessibility;
mod table_accessibility;
mod tab_history;
mod history_regions;
mod title_tooltip;
mod text_edit;
mod visited_links;
mod webview;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use gtk4::prelude::*;
use gtk4::{glib, Application, ApplicationWindow, Button, Entry, Label, Notebook, ScrolledWindow};
use donnatella_css::logical::PhysicalSide;
use donnatella_dom::{Document, NodeId, TemporalInputKind};
use donnatella_layout::image_map::image_rect;
use form_state::{disclosure_visible, hit_control, hit_disclosure, input_type, labelable, node_path, path_to_node, text_like, FormState, NodePath};
use forms::{build_submission_with_files, dialog_submission, enter_submits, form_owner, is_disabled, is_submit_button, options, Submission, Submitter};
use webview::{PageState, WebView};
use donnatella_js::{JsEngine, MousePosition, NativeFocus, PointerClick, UiEvent};
use page_runtime::{Activation, LiveForms, ScriptActions};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::mpsc::{channel, RecvTimeoutError, SendError, Sender, TryRecvError};
use std::time::{Duration, Instant};

const HOME_HTML: &str = "<!DOCTYPE html><html><head><title>Donnatella home</title>\
<style>body{font-family:sans-serif;margin:2em}h1{color:#a33}a{color:#36c}</style></head>\
<body><h1>donnatella</h1><p>A from-scratch web rendering engine in Rust \
(HTML 4/5 + XHTML, CSS, ECMAScript via boa, cairo/pango painting, own HTTP stack).</p>\
<p>Type a URL above, e.g. <a href=\"https://example.com/\">https://example.com/</a> \
or a local <a href=\"file:///tmp/demo.html\">file</a>.</p></body></html>";

/// Messages from worker threads to the UI thread.
#[derive(Clone, Copy)]
enum HistoryAction {
    Push,
    Traverse(usize),
    Replace,
    Reload,
}

enum NavigationScrollTarget {
    Fragment { url: String, reset_if_missing: bool },
    Viewport([f64; 2]),
}

pub(crate) struct NavigationScroll {
    target: NavigationScrollTarget,
    revision: u64,
}

fn queue_navigation_scroll(page: &mut PageState, target: NavigationScrollTarget) {
    page.navigation_scroll_revision += 1;
    page.navigation_scroll_waiting = true;
    page.pending_navigation_scroll = Some(NavigationScroll { target, revision: page.navigation_scroll_revision });
}

fn queue_fragment_scroll(page: &mut PageState, url: &str, reset_if_missing: bool) {
    let reset_if_missing = reset_if_missing || page.pending_navigation_scroll.as_ref().is_some_and(|previous| {
        matches!(previous.target, NavigationScrollTarget::Fragment { reset_if_missing: true, .. })
    });
    queue_navigation_scroll(page, NavigationScrollTarget::Fragment { url: url.to_owned(), reset_if_missing });
}

fn cancel_navigation_scroll(page: &mut PageState) {
    page.navigation_scroll_revision += 1;
    page.navigation_scroll_waiting = false;
    page.pending_navigation_scroll = None;
}

enum InboxMsg {
    ImageMapCursor {
        tab_id: usize,
        navigation: u64,
        motion: u64,
        resolved: Option<cursor::ResolvedCursor>,
    },
    FrameNames {
        tab_id: usize,
        navigation: u64,
        names: BTreeMap<NodeId, (u64, Option<String>)>,
    },
    Loaded {
        tab_id: usize,
        seq: u64,
        requested_url: String,
        history: HistoryAction,
        network_get: bool,
        private: bool,
        visit: Option<visited_links::Visit>,
        url: String,
        html: String,
        character_encoding: &'static str,
        content_type: String,
        refresh_header: Option<String>,
        default_style: Option<String>,
        policy: donnatella_dom::Policy,
        referrer_policy: Option<String>,
        image_preloads: donnatella_render::ResponseImagePreloads,
    },
    LoadError {
        tab_id: usize,
        seq: u64,
        message: String,
    },
    DownloadReady { tab_id: usize, result: Result<downloads::Ready, &'static str> },
    FaviconLoaded {
        tab_id: usize,
        navigation: u64,
        icon: donnatella_render::Image,
    },
    Rendered {
        tab_id: usize,
        /// Render generation; stale results (superseded by a newer render) are dropped.
        seq: u64,
        /// Premultiplied BGRA pixels, row-major, `width*4` stride.
        pixels: Vec<u8>,
        blink_pixels: Option<Vec<u8>>,
        tables: Vec<table_accessibility::Table>,
        gauges: Vec<gauge_accessibility::Gauge>,
        width: i32,
        height: i32,
        title: String,
        deferred_images: Vec<lazy_images::DeferredImage>,
        deferred_iframes: Vec<lazy_images::DeferredLoad<u64>>,
        scrollports: HashMap<NodeId, donnatella_layout::Scrollport>,
        viewport_scroll: Option<donnatella_js::ViewportScroll>,
        disclosure_toggles: Vec<(NodePath, bool, bool, u64)>,
        disclosure_states: Vec<(NodePath, bool)>,
        /// Fields a script rewrote: (path, what was typed, what it is now).
        script_values: Vec<(NodePath, String, String)>,
        style_sets: page_styles::StyleSets,
    },
    #[cfg(feature = "media")]
    MediaLoaded {
        tab_id: usize,
        navigation: u64,
        request: Arc<media::Request>,
        bytes: Result<Vec<u8>, String>,
    },
    #[cfg(feature = "media")]
    ScriptMedia { tab_id: usize, navigation: u64, command: donnatella_js::MediaCommand },
    #[cfg(feature = "media")]
    NativeSeek { tab_id: usize, navigation: u64, request: Arc<media::Request>, seek: donnatella_js::MediaSeek },
    #[cfg(feature = "media")]
    AutoloadMedia { tab_id: usize, navigation: u64 },
    #[cfg(feature = "media")]
    PauseForCue { tab_id: usize, navigation: u64, request: Arc<media::Request> },
    #[cfg(feature = "media")]
    MediaCaptions {
        tab_id: usize, navigation: u64, request: Arc<media::Request>,
        frame: Arc<donnatella_render::webvtt::CaptionFrame>,
    },
    /// A script navigated via `location.href` / `location.assign`.
    Navigate { tab_id: usize, navigation: u64, url: String, replace: bool, regions: Arc<history_regions::ScrollRegions> },
    TabHistoryEdits {
        tab_id: usize,
        navigation: u64,
        edits: Vec<(donnatella_js::HistoryEdit, Arc<history_regions::ScrollRegions>)>,
        scroll_updates: Vec<(usize, donnatella_js::HistoryScrollRestoration)>,
    },
    TabHistoryNavigation { tab_id: usize, navigation: u64, delta: i32, regions: Arc<history_regions::ScrollRegions> },
    Refresh { tab_id: usize, navigation: u64, url: String, regions: Arc<history_regions::ScrollRegions> },
    FragmentNavigation { tab_id: usize, navigation: u64, url: String, history: HistoryAction },
    ChildFragments {
        tab_id: usize,
        navigation: u64,
    },
    InlinePostLoaded {
        scope: frames::Focus,
        tab_id: usize,
        navigation: u64,
        node: NodeId,
        ticket: u64,
        nested_source: Option<(Arc<()>, child_runtime::ParentPostSource)>,
        result: Result<Option<embedded::EmbeddedResponse>, &'static str>,
    },
    /// A picture of the page to look at while its scripts load and run.
    EarlyPaint { tab_id: usize, navigation: u64, paint: early_paint::EarlyPaint },
    AnimationPaint {
        tab_id: usize,
        seq: u64,
        tree: Option<Arc<donnatella_layout::BoxTree>>,
        pixels: Vec<u8>,
        blink_pixels: Option<Vec<u8>>,
        size: [i32; 2],
    },
    /// Timers or requests changed a page.
    Rerender { tab_id: usize, navigation: u64 },
    /// A page's handlers have run for the user's action.
    Activated {
        tab_id: usize,
        navigation: u64,
        activation: Activation,
        canceled: bool,
        label_control: Option<NodeId>,
        checkable_default: Option<NodeId>,
        base_listbox: Option<bool>,
        picker_focus: Option<NodeId>,
        text_key: Option<bool>,
        submission: Option<(Option<NodeId>, ControlAction)>,
    },
    FormFocus { tab_id: usize, navigation: u64, previous: Option<NodeId>, node: Option<NodeId> },
    ChildInteraction { tab_id: usize, navigation: u64, target: child_events::Target, result: child_events::Result, output: child_runtime::HistoryOutput },
    NestedFocus { tab_id: usize, navigation: u64, pointer: u64, target: child_events::NestedTarget, focus: Option<NodeId> },
    NestedWheel { tab_id: usize, navigation: u64, target: child_events::NestedTarget, remainder: frame_scroll::WheelInput },
    NestedPicker { tab_id: usize, navigation: u64, pointer: Option<u64>, target: child_events::NestedTarget, picker: child_events::NestedPicker },
    NestedExternalNavigations {
        tab_id: usize,
        navigation: u64,
        requests: Vec<(child_events::NestedTarget, child_events::ExternalNavigation)>,
    },
    ChildNavigate { tab_id: usize, navigation: u64, target: child_events::Target, output: child_runtime::HistoryOutput },
    ScriptActions { tab_id: usize, navigation: u64, actions: Vec<ControlAction> },
    OpenTarget { tab_id: usize, navigation: u64, request: Submission, name: Option<String>, policy: page_runtime::LinkPolicy },
}

fn inbox() -> &'static Mutex<Vec<InboxMsg>> {
    static INBOX: OnceLock<Mutex<Vec<InboxMsg>>> = OnceLock::new();
    INBOX.get_or_init(|| Mutex::new(Vec::new()))
}

// Browser settings and explicit bookmarks survive a private session. Page
// data always uses store(), including downloads, media and the inspector.
fn profile_store() -> Arc<donnatella_storage::Store> {
    static STORE: OnceLock<std::sync::Arc<donnatella_storage::Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            std::sync::Arc::new(donnatella_storage::Store::open_default())
        })
        .clone()
}

pub(crate) fn store() -> Arc<donnatella_storage::Store> {
    static PRIVATE: OnceLock<Arc<donnatella_storage::Store>> = OnceLock::new();
    if visited_links::is_private() {
        PRIVATE.get_or_init(|| Arc::new(donnatella_storage::Store::in_memory()
            .expect("private session requires in-memory storage"))).clone()
    } else {
        profile_store()
    }
}

/// Fetch something a page refers to. Only a page from disk may read files.
fn fetch_for_page(page_url: &str, url: &str) -> Option<donnatella_net::FetchResponse> {
    if !embedded::allowed_from(page_url, url) {
        return None;
    }
    let mut client = page_client();
    client.policy = client.policy.for_document(page_url).destination("style-src-elem");
    donnatella_net::fetch_with(&client, url).ok()
}

fn fetch_url(url: &str) -> Option<donnatella_net::FetchResponse> {
    fetch_kind(url, "frame-src")
}

fn fetch_kind(url: &str, kind: &'static str) -> Option<donnatella_net::FetchResponse> {
    let mut client = page_client();
    client.policy = client.policy.destination(kind);
    donnatella_net::fetch_with(&client, url).ok()
}

// Page workers own one document tree. Copy its security context into
// spawned workers independently of the optional HTTP Referer.
thread_local! {
    static PAGE_POLICY: RefCell<donnatella_net::ResourcePolicy> = RefCell::default();
}

/// Restrict synchronous child loaders for the duration of recursive layout.
/// Worker threads inherit a snapshot when spawned.
struct DocumentPolicy(donnatella_net::ResourcePolicy);

impl DocumentPolicy {
    fn with_csp(csp: &donnatella_dom::Policy) -> Self {
        let next = PAGE_POLICY.with_borrow(Clone::clone).with_csp(csp);
        Self(PAGE_POLICY.replace(next))
    }

    fn enter(url: &str) -> Self {
        let next = PAGE_POLICY.with_borrow(|policy| policy.for_document(url));
        Self(PAGE_POLICY.replace(next))
    }
}

impl Drop for DocumentPolicy {
    fn drop(&mut self) {
        PAGE_POLICY.set(std::mem::take(&mut self.0));
    }
}

/// Settings for requests on behalf of a page: shared cookies and HTTP cache.
fn page_client() -> donnatella_net::Client {
    donnatella_net::Client {
        policy: PAGE_POLICY.with_borrow(Clone::clone),
        cookies: Some(store()),
        cache: http_cache(),
        ..Default::default()
    }
}

/// Pages loaded while private mode is on are neither read from nor written to the
/// cache on disk.
static PRIVATE_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn http_cache() -> Option<Arc<donnatella_net::HttpCache>> {
    static CACHE: OnceLock<Option<Arc<donnatella_net::HttpCache>>> = OnceLock::new();
    if PRIVATE_MODE.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    CACHE.get_or_init(|| donnatella_net::HttpCache::for_user().map(Arc::new)).clone()
}

/// The document parsing and script setting for this browser process.
static SCRIPTING_ENABLED: AtomicBool = AtomicBool::new(true);

fn main() {
    let app = Application::new(
        Some("org.midnightbsd.donnatella"),
        gtk4::gio::ApplicationFlags::default(),
    );
    app.add_main_option(
        "private", glib::Char(0), glib::OptionFlags::NONE, glib::OptionArg::None,
        "Open a separate private browsing session", None,
    );
    app.add_main_option(
        "no-scripting",
        glib::Char(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Disable page scripting for this browser instance",
        None,
    );
    app.connect_handle_local_options(|app, options| {
        if options.contains("private") {
            PRIVATE_MODE.store(true, Ordering::Relaxed);
            app.set_flags(app.flags() | gtk4::gio::ApplicationFlags::NON_UNIQUE);
        }
        if options.contains("no-scripting") {
            SCRIPTING_ENABLED.store(false, Ordering::Relaxed);
            // Run locally even if the normal, script-enabled browser is open.
            app.set_flags(app.flags() | gtk4::gio::ApplicationFlags::NON_UNIQUE);
        }
        std::ops::ControlFlow::Continue(())
    });
    // before the first request
    preferences::apply_proxy();
    // Process lifetime bounds the cookie jar, connection pool, registered
    // fonts and workers. Never switch an existing document between profiles.
    let temp = Rc::new(RefCell::new(None));
    let font_cache = temp.clone();
    app.connect_startup(move |_| {
        donnatella_net::reporting::enable_reporting(store);
        let private = visited_links::is_private();
        let session = private_cache::startup(private).unwrap_or_else(|err| {
            if private { panic!("cannot isolate private fonts: {err}"); }
            eprintln!("Private cache cleanup failed: {err}");
            None
        });
        if let Some(dir) = session {
            donnatella_render::webfont::set_session_cache(dir.path().to_owned());
            font_cache.replace(Some(dir));
        }
    });
    app.connect_activate(build_ui);
    app.run();
    drop(temp.take());
}

#[derive(Clone)]
pub(crate) struct Tab {
    id: usize,
    target_name: Option<String>,
    context_group: usize,
    webview: WebView,
    tab_title: Label,
    tab_icon: gtk4::Image,
    page: Rc<RefCell<PageState>>,
}

fn build_ui(app: &Application) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title(if visited_links::is_private() { "Donnatella — Private" } else { "Donnatella" })
        .default_width(1024)
        .default_height(700)
        .build();

    // ---- header bar ----
    let header = gtk4::HeaderBar::new();
    if visited_links::is_private() {
        header.pack_start(&Label::new(Some("Private")));
    }
    let back = Button::with_label("←");
    let fwd = Button::with_label("→");
    let reload = Button::with_label("⟳");
    let home = Button::with_label("⌂");
    back.set_tooltip_text(Some("Back"));
    fwd.set_tooltip_text(Some("Forward"));
    reload.set_tooltip_text(Some("Reload"));
    home.set_tooltip_text(Some("Home"));
    header.pack_start(&back);
    header.pack_start(&fwd);
    header.pack_start(&reload);
    header.pack_start(&home);

    let url_entry = Entry::builder()
        .placeholder_text("Search or enter address")
        .hexpand(true)
        .build();
    // browser-style: focusing the URL bar selects all text
    {
        let ue = url_entry.clone();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_enter(move |_| {
            ue.select_region(0, -1);
        });
        url_entry.add_controller(focus);
    }
    // Ctrl+L focuses the URL bar with all text selected
    {
        let window = window.clone();
        let url_entry = url_entry.clone();
        let keys = gtk4::EventControllerKey::new();
        // capture phase: see the key before the focused widget (e.g. the
        // URL entry) can consume it
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, mods| {
            if key == gtk4::gdk::Key::l
                && mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK)
            {
                url_entry.grab_focus();
                url_entry.select_region(0, -1);
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }
    // the bookmark star is appended once the tabs exist
    let url_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    url_bar.add_css_class("linked");
    url_bar.set_hexpand(true);
    url_bar.append(&url_entry);
    header.set_title_widget(Some(&url_bar));

    let menu_btn = gtk4::MenuButton::new();
    menu_btn.set_label("☰");
    menu_btn.set_tooltip_text(Some("Menu"));
    header.pack_end(&menu_btn);

    // ---- notebook (tabs) + status bar ----
    let notebook = Notebook::new();
    notebook.set_vexpand(true);
    let status = Label::new(Some("ready"));
    status.set_xalign(0.0);
    status.set_margin_start(8);
    // a long link address must not widen the window
    status.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.append(&notebook);
    vbox.append(&status);
    window.set_child(Some(&vbox));
    window.set_titlebar(Some(&header));

    let tabs: Rc<RefCell<Vec<Tab>>> = Rc::new(RefCell::new(Vec::new()));
    let find_bar = find::FindBar::new(&tabs, &notebook);
    vbox.insert_child_after(find_bar.widget(), Some(&notebook));
    // The scrolled window handles wheel input in capture. Give the child
    // under the pointer the first chance from the enclosing notebook.
    let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    scroll.set_propagation_phase(gtk4::PropagationPhase::Capture);
    scroll.connect_scroll({
        let notebook = notebook.downgrade();
        let tabs = tabs.clone();
        move |controller, dx, dy| {
            let Some(tab) = notebook.upgrade().and_then(|notebook| current_tab(&tabs, &notebook)) else {
                return glib::Propagation::Proceed;
            };
            let Some((x, y)) = scroll_position(controller, &tab.webview) else {
                return glib::Propagation::Proceed;
            };
            let discrete = controller.unit() == gtk4::gdk::ScrollUnit::Wheel;
            let scale = if discrete { 48.0 } else { 1.0 };
            let wheel = frame_scroll::WheelInput { delta: [dx * scale, dy * scale], discrete };
            if offer_child_wheel(&tab.webview, x, y, wheel)
                || scroll_child(&tab.webview, x, y, wheel)
                || scroll_element(&tab.webview, x, y, wheel.delta)
            {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    });
    notebook.add_controller(scroll);

    let next_id = Rc::new(Cell::new(0usize));
    let bookmark_controls = bookmarks::controls(
        &window,
        &url_entry,
        {
            let tabs = tabs.clone();
            let notebook = notebook.clone();
            move || {
                let tab = current_tab(&tabs, &notebook)?;
                let page = tab.page.borrow();
                Some((page.url.clone(), page.title.clone()))
            }
        },
        {
            let tabs = tabs.clone();
            let notebook = notebook.clone();
            let url_entry = url_entry.clone();
            let status = status.clone();
            move |url| {
                if let Some(tab) = current_tab(&tabs, &notebook) {
                    load_request_with_visit(tab.id, &tab.page, Submission::Get { form_policy: None, url: url.to_owned() },
                        HistoryAction::Push, &url_entry, &status, None, None, None);
                }
            }
        },
    );
    url_bar.append(&bookmark_controls.star);
    header.pack_end(&bookmark_controls.menu);

    // focusing the URL bar blurs any focused page control
    {
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_enter(move |_| {
            if let Some(tab) = current_tab(&tabs, &notebook) {
                close_datalist(&tab.page);
                tab.page.borrow_mut().forms.focus = None;
                let focus = tab.page.borrow_mut().frame_focus.take();
                clear_frame_element_focus(&tab.page, focus);
                tab.webview.queue_draw();
            }
        });
        url_entry.add_controller(focus);
    }
    // capture-phase keys: route typing to the focused page control
    {
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |controller, key, _, mods| {
            let control = mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            if let Some(tab) = current_tab(&tabs, &notebook).filter(|tab| tab.webview.has_focus()) {
                if access_key_characters(controller, key, mods).into_iter().flatten()
                    .any(|key| offer_access_key(&tab.page, key))
                    || clipboard::shortcut(&tab.webview, key, mods)
                {
                    return glib::Propagation::Stop;
                }
            }
            if mods.intersects(
                gtk4::gdk::ModifierType::ALT_MASK
                    | gtk4::gdk::ModifierType::META_MASK,
            ) || control && (!matches!(key, gtk4::gdk::Key::a | gtk4::gdk::Key::A) || shift) {
                return gtk4::glib::Propagation::Proceed;
            }
            let Some(tab) = current_tab(&tabs, &notebook) else {
                return gtk4::glib::Propagation::Proceed;
            };
            if !tab.webview.has_focus() && tab.page.borrow().datalist.is_none() {
                return glib::Propagation::Proceed;
            }
            if (key == gtk4::gdk::Key::Menu || shift && key == gtk4::gdk::Key::F10)
                && long_description::show_page(&tab.webview, &tab.page)
            {
                return glib::Propagation::Stop;
            }
            if key == gtk4::gdk::Key::F1 && mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK)
                && tab.webview.has_focus()
            {
                title_tooltip::toggle_keyboard(&tab.webview, &tab.page);
                return glib::Propagation::Stop;
            }
            if !matches!(key, gtk4::gdk::Key::Shift_L | gtk4::gdk::Key::Shift_R)
                && title_tooltip::dismiss_keyboard(&tab.page) && key == gtk4::gdk::Key::Escape
            {
                return glib::Propagation::Stop;
            }
            if key == gtk4::gdk::Key::Escape && close_datalist(&tab.page) {
                tab.webview.grab_focus();
                return glib::Propagation::Stop;
            }
            if key == gtk4::gdk::Key::Escape {
                if offer_open_select_key(&tab.page, key, shift, control) {
                    return glib::Propagation::Stop;
                }
            }
            if key == gtk4::gdk::Key::Escape && dialog_input::escape(&tab.page) {
                return glib::Propagation::Stop;
            }
            if key == gtk4::gdk::Key::Tab || key == gtk4::gdk::Key::ISO_Left_Tab {
                offer_open_select_key(&tab.page, key, shift, control);
                #[cfg(feature = "media")]
                tab.webview.clear_media_control();
                close_datalist(&tab.page);
                let backward = mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK)
                    || key == gtk4::gdk::Key::ISO_Left_Tab;
                return if focus_next_control(&tab, backward) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                };
            }
            if tab.page.borrow().datalist.is_some() {
                return glib::Propagation::Proceed;
            }
            #[cfg(feature = "media")]
            if let Some(action) = tab.webview.media_control_key(key) {
                if seek_media_control(&tab.page, action) {
                    return glib::Propagation::Stop;
                }
                tab.webview.clear_media_control();
            }
            let (path, modal) = with_document(&tab.page, |doc| {
                let state = tab.page.borrow();
                let target = state.forms.focus_target(doc)
                    .or_else(|| active_listbox(doc));
                let path = target.map(|node| node_path(doc, node));
                (path, doc.active_modal_dialog().is_some())
            }).unwrap_or_default();
            if offer_nested_key(&tab.page, key, shift, control) {
                return glib::Propagation::Stop;
            }
            if let Some(focus) = focused_frame(&tab.page) {
                if control && !focused_child_text_control(&tab.page, focus) {
                    return glib::Propagation::Proceed;
                }
                let suggestions = focused_child_datalist(&tab.page, focus);
                if let Some(target) = suggestions.as_ref().filter(|_| matches!(key, gtk4::gdk::Key::Down | gtk4::gdk::Key::Up)) {
                    let initial = if key == gtk4::gdk::Key::Down { 0 } else { usize::MAX };
                    show_datalist_for_target(&tab.page, &tab.webview, target.clone(), Some(initial));
                    return glib::Propagation::Stop;
                }
                if offer_child_key(&tab.page, focus, key, shift, control) {
                    return glib::Propagation::Stop;
                }
                if control { return glib::Propagation::Proceed; }
                if let Some(action) = child_control_key(&tab.page, focus, key) {
                    let changed = matches!(action, ControlAction::Refresh);
                    perform_child_control_action(action, &tab.page, &tab.webview, focus, &url_entry, &status);
                    if let Some(target) = suggestions.filter(|_| changed) {
                        show_datalist_for_target(&tab.page, &tab.webview, target, None);
                    }
                    return glib::Propagation::Stop;
                }
                if matches!(key, gtk4::gdk::Key::Return | gtk4::gdk::Key::KP_Enter) {
                    let action = {
                        let page = tab.page.borrow();
                        let action = page.child_frames(focus).lock().unwrap().focused_link_action(focus.node());
                        action
                    };
                    if let Some(action) = action {
                        follow_child_link(&tab.page, focus, action, &url_entry, &status);
                    }
                    return glib::Propagation::Stop;
                }
                let Some(motion) = frame_scroll::Motion::from_key(key) else {
                    return glib::Propagation::Proceed;
                };
                if scroll_focused_frame(&tab, focus, motion) || modal {
                    return glib::Propagation::Stop;
                }
                return scroll_outer(&tab.webview, motion);
            }
            if listbox_input::takes_key(key, control)
                && offer_focused_select_key(&tab.page, key, shift, control)
            {
                return glib::Propagation::Stop;
            }
            let Some(path) = path else {
                if control { return glib::Propagation::Proceed; }
                if modal {
                    return glib::Propagation::Stop;
                }
                return frame_scroll::Motion::from_key(key).map_or(glib::Propagation::Proceed, |motion| {
                    scroll_outer(&tab.webview, motion)
                });
            };
            let text_key = with_document(&tab.page, |doc| {
                path_to_node(doc, &path).is_some_and(|node| page_runtime::text_key_action(doc, node, key, shift, control).is_some())
            }).unwrap_or(false);
            if control && !text_key { return glib::Propagation::Proceed; }
            let listbox_key = listbox_input::takes_key(key, control) && with_document(&tab.page, |doc| {
                path_to_node(doc, &path).filter(|&node| doc.is_html_element(node, "select"))
                    .and_then(|node| with_control_box(&tab.page, node, |b| b.is_base_select_listbox() || b.custom_select_picker))
                    .unwrap_or(false)
            }).unwrap_or(false);
            // the page sees the key first, and may cancel what it would do
            let delivered = (listbox_key || text_key || has_default(key) && listens_for_keys(&tab.page, &path))
                && offer_to_page(&tab.page, Activation::KeyDown { path: path.clone(), key, shift, control });
            if delivered || !control && apply_key(&tab, &path, key, shift, &url_entry, &status) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
    }

    // ---- developer tools panel (B1): console / DOM / storage ----
    let devtools = Rc::new(devtools::Devtools::build(&tabs, &notebook));
    vbox.insert_child_after(&devtools.root, Some(&notebook));
    // F12 toggles the developer tools panel
    {
        let devtools = devtools.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::F12 {
                let now = !devtools.is_visible();
                devtools.set_visible(now);
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }

    // ---- menu popover ----
    let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let mi_new_tab = Button::with_label("New tab");
    let mi_close_tab = Button::with_label("Close tab");
    let mi_find = Button::with_label("Find in page… (Ctrl+F)");
    let mi_print = Button::with_label("Print… (Ctrl+P)");
    let mi_source = Button::with_label("View source (Ctrl+U)");
    let mi_preferences = Button::with_label("Preferences");
    let mi_descriptions = Button::with_label("Page descriptions");
    let popover = gtk4::Popover::new();
    let mi_styles = page_styles::menu_item(&popover, {
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        move || current_tab(&tabs, &notebook).map(|tab| tab.page)
    });
    let mi_private = Button::with_label("New private window");
    let mi_devtools = gtk4::ToggleButton::with_label("Developer tools (F12)");
    let mi_about = Button::with_label("About");
    menu_box.append(&mi_new_tab);
    menu_box.append(&mi_close_tab);
    menu_box.append(&mi_find);
    menu_box.append(&mi_print);
    menu_box.append(&mi_source);
    menu_box.append(&mi_descriptions);
    menu_box.append(&mi_styles);
    menu_box.append(&mi_private);
    menu_box.append(&mi_devtools);
    menu_box.append(&mi_preferences);
    menu_box.append(&mi_about);
    popover.set_child(Some(&menu_box));
    menu_btn.set_popover(Some(&popover));

    let make_new_tab = {
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        let tabs = tabs.clone();
        let next_id = next_id.clone();
        move || {
            let id = next_id.get();
            next_id.set(id + 1);
            let request = Submission::Get { form_policy: None, url: preferences::home_url() };
            make_tab(&notebook, &url_entry, &status, &tabs, id, request, None, id, None, None);
        }
    };
    mi_new_tab.connect_clicked({
        let f = make_new_tab.clone();
        move |_| f()
    });
    mi_close_tab.connect_clicked({
        let notebook = notebook.clone();
        let tabs = tabs.clone();
        move |_| {
            if notebook.n_pages() > 1 {
                if let (Some(index), Some(tab)) = (notebook.current_page(), current_tab(&tabs, &notebook)) {
                    notebook.remove_page(Some(index));
                    close_page(&tab.page);
                    tabs.borrow_mut().retain(|candidate| candidate.id != tab.id);
                }
            }
        }
    });
    mi_private.connect_clicked({
        let status = status.clone();
        move |_| {
            let result = std::env::current_exe().and_then(|exe| {
                let mut command = std::process::Command::new(exe);
                command.arg("--private");
                if !SCRIPTING_ENABLED.load(Ordering::Relaxed) {
                    command.arg("--no-scripting");
                }
                command.spawn()
            });
            match result {
                Ok(mut child) => { std::thread::spawn(move || { let _ = child.wait(); }); }
                Err(error) => status.set_label(&format!("Cannot open private window: {error}")),
            }
        }
    });
    mi_devtools.connect_toggled({
        let devtools = devtools.clone();
        move |b| devtools.set_visible(b.is_active())
    });
    mi_descriptions.connect_clicked({
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let popover = popover.clone();
        let status = status.clone();
        move |_| {
            popover.popdown();
            let opened = current_tab(&tabs, &notebook)
                .is_some_and(|tab| long_description::show_page(&tab.webview, &tab.page));
            if !opened {
                status.set_label("No descriptions on this page.");
            }
        }
    });
    mi_source.connect_clicked({
        let window = window.clone();
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let popover = popover.clone();
        move |_| {
            popover.popdown();
            show_source(&window, &tabs, &notebook);
        }
    });
    let print_current = {
        let window = window.clone();
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let status = status.clone();
        move || {
            let printed = match current_tab(&tabs, &notebook) {
                Some(tab) => match tab.webview.texture() {
                    Some(texture) => {
                        let title = {
                            let page = tab.page.borrow();
                            if page.title.trim().is_empty() { page.url.clone() } else { page.title.clone() }
                        };
                        print::print_page(&window, &texture, &title)
                    }
                    None => Err("Nothing to print yet.".to_owned()),
                },
                None => Err("Nothing to print.".to_owned()),
            };
            if let Err(message) = printed {
                status.set_label(&message);
            }
        }
    };
    mi_find.connect_clicked({
        let popover = popover.clone();
        let find_bar = find_bar.clone();
        move |_| {
            popover.popdown();
            find_bar.open();
        }
    });
    mi_print.connect_clicked({
        let popover = popover.clone();
        let print_current = print_current.clone();
        move |_| {
            popover.popdown();
            print_current();
        }
    });
    mi_preferences.connect_clicked({
        let window = window.clone();
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let popover = popover.clone();
        move |_| {
            popover.popdown();
            let tabs = tabs.clone();
            let notebook = notebook.clone();
            preferences::show(&window, move || {
                current_tab(&tabs, &notebook).map(|tab| tab.page.borrow().url.clone())
            });
        }
    });
    // Ctrl+U opens the raw source view for the current tab; Ctrl+P prints it;
    // Ctrl+F finds text in it, and F3 or Ctrl+G goes to the next match
    {
        let win2 = window.clone();
        let find_bar = find_bar.clone();
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let keys = gtk4::EventControllerKey::new();
        // capture phase so the URL entry can't swallow Ctrl+U
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, mods| {
            if key == gtk4::gdk::Key::u
                && mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK)
            {
                show_source(&win2, &tabs, &notebook);
                return gtk4::glib::Propagation::Stop;
            }
            if key == gtk4::gdk::Key::p
                && mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK)
            {
                print_current();
                return gtk4::glib::Propagation::Stop;
            }
            let control = mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            if control && matches!(key, gtk4::gdk::Key::f | gtk4::gdk::Key::F) {
                find_bar.open();
                return gtk4::glib::Propagation::Stop;
            }
            if key == gtk4::gdk::Key::F3 || control && matches!(key, gtk4::gdk::Key::g | gtk4::gdk::Key::G) {
                find_bar.step(!shift);
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }
    mi_about.connect_clicked({
        let window = window.clone();
        move |_| {
            let dlg = gtk4::AlertDialog::builder()
                .modal(true)
                .message("Donnatella")
                .detail("A from-scratch web rendering engine in Rust.\nHTML4/5 + XHTML, CSS, ECMAScript (boa), cairo/pango, own HTTP/0.9-3 stack.")
                .build();
            dlg.show(Some(&window));
        }
    });

    // ---- navigation buttons ----
    url_entry.connect_activate({
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        move |entry| {
            // words go to the chosen search engine
            let url = preferences::address_for_input(&entry.text());
            eprintln!("[donnatella] url entry activated: {:?}", url);
            match current_tab(&tabs, &notebook) {
                Some(tab) => load_url(tab.id, &tab.page, url, &url_entry, &status),
                None => eprintln!("[donnatella] no current tab!"),
            }
        }
    });
    back.connect_clicked({
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        move |_| {
            if let Some(tab) = current_tab(&tabs, &notebook) {
                traverse_history(&tab, -1, &url_entry, &status, None);
            }
        }
    });
    fwd.connect_clicked({
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        move |_| {
            if let Some(tab) = current_tab(&tabs, &notebook) {
                traverse_history(&tab, 1, &url_entry, &status, None);
            }
        }
    });
    reload.connect_clicked({
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        move |_| {
            if let Some(tab) = current_tab(&tabs, &notebook) {
                let url = tab.page.borrow().url.clone();
                load_request_with_history(
                    tab.id, &tab.page, Submission::Get { url, form_policy: None }, HistoryAction::Reload, &url_entry, &status, None,
                );
            }
        }
    });
    home.connect_clicked({
        let f = make_new_tab.clone();
        move |_| f()
    });

    notebook.connect_switch_page({
        let tabs = tabs.clone();
        let find_bar = find_bar.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        move |_, _, _| {
            if let Some(tab) = current_tab(&tabs, &notebook) {
                url_entry.set_text(&tab.page.borrow().url);
            }
            // once the notebook shows the new tab
            let find_bar = find_bar.clone();
            glib::idle_add_local_once(move || find_bar.tab_switched());
        }
    });

    // drain worker results on the main context
    {
        let tabs = tabs.clone();
        let find_bar = find_bar.clone();
        let status = status.clone();
        let url_entry = url_entry.clone();
        let devtools = devtools.clone();
        let notebook = notebook.clone();
        let next_id = next_id.clone();
        // Every step of a page load passes through here, so a slow tick is
        // added latency. The developer tools need no more than 10 Hz.
        let mut devtools_due = Instant::now();
        let animation_start = Instant::now();
        let mut animation_due = animation_start;
        let settings = gtk4::Settings::default();
        glib::timeout_add_local(Duration::from_millis(16), move || {
            if Instant::now() >= devtools_due {
                devtools_due = Instant::now() + Duration::from_millis(100);
                devtools.tick();
            }
            let open_tab_target = |source: &Tab, request, name: Option<String>, policy: page_runtime::LinkPolicy| {
                if !policy.permits_top_level(&frames::Target::New(name.clone())) { return; }
                // A sandboxed source cannot retarget an existing unrelated tab.
                let name = name.filter(|_| policy == page_runtime::LinkPolicy::Unrestricted);
                let group = source.context_group;
                let initiator = Some(source.page.borrow().url.clone());
                let existing = name.as_ref().and_then(|name| {
                    tabs.borrow().iter().find(|tab| {
                        tab.context_group == group && tab.target_name.as_ref() == Some(name)
                    }).cloned()
                });
                if let Some(tab) = existing {
                    if let Some(panel) = tab.webview.ancestor(ScrolledWindow::static_type()) {
                        notebook.set_current_page(notebook.page_num(&panel));
                    }
                    load_request_with_visit(tab.id, &tab.page, request, HistoryAction::Push, &url_entry, &status, None, None, initiator);
                } else {
                    let id = next_id.get();
                    next_id.set(id + 1);
                    let group = if name.is_some() { group } else { id };
                    make_tab(&notebook, &url_entry, &status, &tabs, id, request, name, group, initiator, policy.popup_sandbox());
                }
            };
            let msgs: Vec<InboxMsg> = std::mem::take(&mut *inbox().lock().unwrap());
            for msg in msgs {
                match msg {
                    InboxMsg::Loaded {
                        tab_id,
                        seq,
                        requested_url,
                        history,
                        network_get,
                        private,
                        visit,
                        url,
                        html,
                        character_encoding,
                        content_type,
                        refresh_header,
                        default_style,
                        policy,
                        referrer_policy,
                        image_preloads,
                    } => {
                        eprintln!("[donnatella] inbox Loaded tab={} url={} bytes={} ctype={}", tab_id, url, html.len(), content_type);
                        if let Some(tab) = tabs.borrow().iter().find(|t| t.id == tab_id).cloned() {
                            if tab.page.borrow().navigation_seq != seq {
                                continue;
                            }
                            if let Some(visit) = visit {
                                visited_links::record(visit);
                            }
                            close_datalist(&tab.page);
                            let url = {
                                let mut p = tab.page.borrow_mut();
                                p.visited_partition = (!private && !visited_links::is_private())
                                    .then(|| visited_links::Partition::top_level(&url)).flatten();
                                let url = p.history.loaded(url, history, seq, network_get);
                                p.url = url.clone();
                                p.title.clear();
                                p.html = html;
                                p.character_encoding = character_encoding;
                                p.content_type = content_type;
                                p.refresh_header = refresh_header;
                                p.default_style = default_style;
                                p.policy = policy;
                                p.referrer_policy = referrer_policy;
                                p.image_preloads = image_preloads;
                                p.style_sets = Default::default();
                                p.loading_document = false;
                                if let Some(offset) = p.history.restored_viewport()
                                    .filter(|_| matches!(history, HistoryAction::Traverse(_) | HistoryAction::Reload))
                                {
                                    queue_navigation_scroll(&mut p, NavigationScrollTarget::Viewport(offset));
                                } else {
                                    queue_fragment_scroll(&mut p, &url, true);
                                }
                                // new page: nothing shared with the previous one, so its
                                // thread cannot write into this one's document or caches
                                p.css_cache = Default::default();
                                p.js_cache = Default::default();
                                p.img_cache = Default::default();
                                p.restore_element_scroll = matches!(history, HistoryAction::Traverse(_) | HistoryAction::Reload)
                                    .then(|| p.history.restored_element_scroll()).flatten();
                                p.element_scroll.clear();
                                p.element_scroll_updates.clear();
                                p.scrollports.clear();
                                p.lazy_images = Default::default();
                                p.lazy_iframes = Default::default();
                                p.dom = Default::default();
                                p.tree = Default::default();
                                p.frames = Default::default();
                                p.iframe_frames = Default::default();
                                p.frame_focus = None;
                                p.nested_focus = None;
                                // new page: no focused control / typed values
                                p.forms = FormState::default();
                                p.range_pointer = None;
                                p.link_press = None;
                                // the old page's scripts stop with its thread
                                p.live = None;
                                url
                            };
                            tab.tab_icon.clear();
                            tab.tab_icon.set_visible(false);
                            tab.webview.clear_blink();
                            #[cfg(feature = "media")]
                            tab.webview.clear_media();
                            tab.webview.set_accessible_tables(Vec::new());
                            tab.webview.set_accessible_gauges(Vec::new());
                            tab.webview.set_accessible_gauge_documents(Vec::new());
                            if current_tab(&tabs, &notebook).is_some_and(|current| current.id == tab_id) {
                                if url_entry.text() == requested_url {
                                    url_entry.set_text(&url);
                                }
                                status.set_label(&format!("loaded {}", url));
                            }
                            // render at the visible viewport width (the webview's
                            // parent is the GtkViewport inside the ScrolledWindow)
                            let vp = tab.webview.parent().unwrap_or_else(|| tab.webview.upcast());
                            let w = gtk4::prelude::WidgetExt::width(&vp) as f64;
                            let w = if w > 0.0 { w } else { 960.0 };
                            // remember the render width so the resize handler
                            // doesn't immediately re-render at the same width
                            tab.page.borrow().last_width.set(w);
                            render_page(tab.id, &tab.page, w, Some(seq));
                        }
                    }
                    InboxMsg::Navigate { tab_id, navigation, url, replace, regions } => {
                        eprintln!("[donnatella] inbox Navigate tab={}", tab_id);
                        let current = tabs.borrow().iter()
                            .find(|t| t.id == tab_id && t.page.borrow().navigation_seq == navigation)
                            .cloned();
                        if let Some(tab) = current {
                            let (url, action) = if replace { (url, HistoryAction::Replace) }
                                else { (url_with_default_scheme(url), HistoryAction::Push) };
                            load_request_with_history(tab.id, &tab.page, Submission::Get { url, form_policy: None },
                                action, &url_entry, &status, Some(regions));
                        }
                    }
                    InboxMsg::TabHistoryEdits { tab_id, navigation, edits, scroll_updates } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        let Some(tab) = tab else { continue };
                        let url = edits.last().map(|(edit, _)| edit.url.clone());
                        {
                            let mut page = tab.page.borrow_mut();
                            for (edit, regions) in edits {
                                page.history.save_element_scroll(regions);
                                page.history.edit(edit);
                            }
                            for (index, mode) in scroll_updates { page.history.update_scroll_restoration(index, mode); }
                            if let Some(url) = &url { page.url = url.clone(); }
                        }
                        if let Some(url) = url {
                            with_document(&tab.page, |doc| doc.set_url_without_fragment_target(Some(url.clone())));
                            if current_tab(&tabs, &notebook).is_some_and(|current| current.id == tab_id) {
                                url_entry.set_text(&url);
                            }
                        }
                    }
                    InboxMsg::TabHistoryNavigation { tab_id, navigation, delta, regions } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        let Some(tab) = tab else { continue };
                        if delta == 0 {
                            let url = {
                                let page = tab.page.borrow();
                                page.history.can_reload().then(|| page.url.clone())
                            };
                            if let Some(url) = url {
                                load_request_with_history(tab.id, &tab.page, Submission::Get { url, form_policy: None },
                                    HistoryAction::Reload, &url_entry, &status, Some(regions));
                            }
                        } else {
                            traverse_history(&tab, delta as isize, &url_entry, &status, Some(regions));
                        }
                    }
                    InboxMsg::Refresh { tab_id, navigation, url, regions } => {
                        let tab = tabs.borrow().iter()
                            .find(|tab| tab.id == tab_id && tab.page.borrow().navigation_seq == navigation)
                            .cloned();
                        if let Some(tab) = tab {
                            load_request_with_history(tab.id, &tab.page, Submission::Get { url, form_policy: None },
                                HistoryAction::Replace, &url_entry, &status, Some(regions));
                        }
                    }
                    InboxMsg::FragmentNavigation { tab_id, navigation, url, history } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        let Some(tab) = tab else { continue };
                        let traversal = matches!(history, HistoryAction::Traverse(_));
                        let (previous_url, position, restoration, offset, regions) = {
                            let mut page = tab.page.borrow_mut();
                            let previous_url = std::mem::replace(&mut page.url, url.clone());
                            let position = page.history.fragment(&url, history);
                            let restoration = page.history.scroll_restoration();
                            let offset = if traversal { page.history.restored_viewport() } else { None };
                            if let Some(offset) = offset {
                                queue_navigation_scroll(&mut page, NavigationScrollTarget::Viewport(offset));
                            } else if !traversal || (restoration == donnatella_js::HistoryScrollRestoration::Auto
                                && fragment::fragment_changed(&previous_url, &url))
                            {
                                queue_fragment_scroll(&mut page, &url, false);
                            } else if traversal {
                                cancel_navigation_scroll(&mut page);
                            }
                            let regions = traversal.then(|| page.history.restored_element_scroll()).flatten();
                            if regions.is_some() { page.element_scroll_updates.clear(); }
                            (previous_url, position, restoration, offset, regions)
                        };
                        with_document(&tab.page, |doc| doc.set_url(Some(url.clone())));
                        if let Some(live) = &tab.page.borrow().live {
                            let _ = live.sender.send(PageCmd::FragmentUrl {
                                previous_url, url: url.clone(), traversal, position, restoration, offset, regions,
                            });
                        }
                        if current_tab(&tabs, &notebook).is_some_and(|current| current.id == tab_id) {
                            url_entry.set_text(&url);
                        }
                        rerender_page(&tab.page);
                    }
                    InboxMsg::ChildFragments { tab_id, navigation } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        if let Some(tab) = tab {
                            present_child_fragments(&tab);
                        }
                    }
                    InboxMsg::InlinePostLoaded { scope, tab_id, navigation, node, ticket, nested_source, result } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        let Some(tab) = tab else { continue };
                        let (response, message) = match result {
                            Ok(response) => (response, "Form submitted to embedded frame"),
                            Err(error) => (None, error),
                        };
                        let repaint = response.is_some();
                        {
                            let page = tab.page.borrow();
                            let mut state = page.child_frames(scope).lock().unwrap();
                            if let Some((token, source)) = &nested_source {
                                if !state.child(node).is_some_and(|frame| Arc::ptr_eq(&frame.document_token, token)
                                    && nested_post_source_current(frame, source)) {
                                    state.inline_posts.finish(node, ticket, None);
                                    continue;
                                }
                            }
                            if !state.inline_posts.finish(node, ticket, response) { continue; }
                            if repaint {
                                state.history.begin_document(node, child_history::Update::Push, None, None);
                                state.reset_scroll(node);
                            }
                        }
                        if current_tab(&tabs, &notebook).is_some_and(|current| current.id == tab_id) {
                            status.set_label(message);
                        }
                        if repaint {
                            rerender_page(&tab.page);
                        }
                    }
                    InboxMsg::Rerender { tab_id, navigation } => {
                        let tab = tabs.borrow().iter()
                            .find(|t| t.id == tab_id && t.page.borrow().navigation_seq == navigation)
                            .cloned();
                        if let Some(tab) = tab {
                            repaint_page(&tab.page);
                        }
                    }
                    InboxMsg::ImageMapCursor { tab_id, navigation, motion, resolved } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            let page = tab.page.borrow();
                            tab.id == tab_id && page.navigation_seq == navigation && page.motion_sequence == motion
                        }).cloned();
                        if let Some(tab) = tab {
                            let cursor = resolved.and_then(cursor::ResolvedCursor::into_gdk);
                            tab.webview.set_cursor(cursor.as_ref());
                        }
                    }
                    InboxMsg::FormFocus { tab_id, navigation, previous, node } => {
                        let tab = tabs.borrow().iter()
                            .find(|t| t.id == tab_id && t.page.borrow().navigation_seq == navigation)
                            .cloned();
                        if let Some(tab) = tab {
                            with_document(&tab.page, |doc| {
                                let mut page = tab.page.borrow_mut();
                                // Rendering can invalidate DOM focus while the chrome still
                                // remembers the old control. Keep a newer native focus request.
                                if let Some(previous) = previous {
                                    let current = page.forms.focus.as_deref().and_then(|path| path_to_node(doc, path));
                                    let owner = doc.is_live_node(previous)
                                        .then(|| listbox_input::focus_owner(doc, previous)).flatten();
                                    if current != Some(previous) && (owner.is_none() || current != owner) {
                                        return;
                                    }
                                }
                                if let Some(node) = node.filter(|&node| doc.focus_allowed(node)) {
                                    page.forms.focus_control(doc, node);
                                } else {
                                    page.forms.focus = None;
                                    page.forms.map_image = None;
                                }
                            });
                        }
                    }
                    InboxMsg::Activated { tab_id, navigation, activation, canceled, label_control, checkable_default, base_listbox, picker_focus, text_key, submission } => {
                        let tab = tabs.borrow().iter()
                            .find(|t| t.id == tab_id && t.page.borrow().navigation_seq == navigation)
                            .cloned();
                        let Some(tab) = tab else { continue };
                        if let Some(node) = picker_focus {
                            let changed = with_document(&tab.page, |doc| {
                                let mut page = tab.page.borrow_mut();
                                if doc.is_connected(node) && !is_disabled(doc, node)
                                    && page.forms.focus_target(doc) != Some(node)
                                {
                                    page.forms.focus_control(doc, node);
                                    true
                                } else { false }
                            }).unwrap_or(false);
                            if changed { rerender_page(&tab.page); }
                        }
                        if canceled {
                            // a canceled keydown is still followed by keyup
                            if let Activation::KeyDown { path, key, shift, control } = activation {
                                offer_to_page(&tab.page, Activation::KeyUp { path, key, shift, control });
                            }
                            continue;
                        }
                        if let Some((focus, action)) = submission {
                            if let Some(node) = focus {
                                with_document(&tab.page, |doc| {
                                    if doc.focus_allowed(node) && is_submit_button(doc, node) {
                                        tab.page.borrow_mut().forms.focus_control(doc, node);
                                    }
                                });
                            }
                            let action = if focus.is_some() && matches!(action, ControlAction::None) {
                                ControlAction::Refresh
                            } else {
                                action
                            };
                            perform_control_action(action, &tab.page, &tab.webview, 0.0, 0.0, &url_entry, &status);
                            continue;
                        }
                        match activation {
                            Activation::Click { hit, x, y, pointer, form_mouse_release, .. } => {
                                click_default(&tab.page, &tab.webview, hit, (x, y), pointer, label_control, checkable_default, base_listbox, form_mouse_release.is_some(), &url_entry, &status);
                            }
                            Activation::MapClick(click) => {
                                click_map_default(&tab.page, &tab.webview, click, &url_entry, &status);
                            }
                            Activation::Keyboard { path } => {
                                activate_focused_default(&tab, &path, checkable_default, &url_entry, &status);
                            }
                            Activation::ImplicitSubmit { path } => {
                                submit_implicitly_default(&tab.page, &tab.webview, &path, &url_entry, &status);
                            }
                            Activation::KeyDown { path, key, shift, control } => {
                                if let Some(changed) = text_key {
                                    if changed {
                                        show_datalist_popup(&tab.page, &tab.webview, &path, None);
                                    }
                                } else {
                                    if !control { apply_key(&tab, &path, key, shift, &url_entry, &status); }
                                    offer_to_page(&tab.page, Activation::KeyUp { path, key, shift, control });
                                }
                            }
                            Activation::FormMouseButton { .. } | Activation::KeyUp { .. } => {}
                        }
                    }
                    InboxMsg::ChildNavigate { tab_id, navigation, target, output } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        if let Some(tab) = tab {
                            apply_scripted_child_history(&tab.page, &target, output.edits, output.scroll_updates);
                            let moved = output.request.is_some_and(|request| {
                                !matches!(navigate_scripted_child(&tab.page, &target, request, output.refresh_referrer), ChildGet::Rejected)
                            });
                            if let Some(post) = output.parent_post.filter(|_| !moved && scripted_child_is_current(&tab.page, &target)) {
                                navigate_child_request(&tab.page, target.source, post.request, &status, None, Some(post.source));
                            }
                            if let Some(action) = output.action.filter(|_| !moved && scripted_child_is_current(&tab.page, &target)) {
                                let action = match action {
                                    ControlAction::NestedValidation(validation) => {
                                        let outer_resource = with_document(&tab.page, |doc| {
                                            embedded::EmbeddedKind::of(doc, target.source.node()).map(|kind| kind.revision(doc, target.source.node()))
                                        }).flatten();
                                        let nested = child_events::NestedTarget { outer: target.clone(), outer_resource, path: validation.path };
                                        show_nested_picker(&tab, navigation, nested,
                                            child_events::NestedPicker::Validation { node: validation.node, revision: validation.revision, document: validation.document, stamp: validation.stamp }, &status);
                                        None
                                    }
                                    action => Some(action),
                                };
                                if let Some(action) = action {
                                let current = if matches!(&action, ControlAction::Validation { .. }) {
                                    output.validation_snapshot.is_some_and(|(revision, document, stamp)| {
                                        if !stamp.is_current() { return false; }
                                        let page = tab.page.borrow();
                                        let mut state = page.child_frames(target.source).lock().unwrap();
                                        let Some(frame) = state.child_mut(target.source.node()) else { return false };
                                        if !Arc::ptr_eq(&frame.document_token, &target.token) { return false; }
                                        frame.install_validation_snapshot(revision, document, &stamp)
                                    })
                                } else { true };
                                if current {
                                    perform_child_action_batch(action, output.additional_actions, &tab,
                                        target.source, &url_entry, &status,
                                        &|request, name, policy| open_tab_target(&tab, request, name, policy));
                                }
                                }
                            }
                        }
                    }
                    InboxMsg::DownloadReady { tab_id, result } => {
                        let tab = tabs.borrow().iter().find(|tab| tab.id == tab_id).cloned();
                        if let Some(tab) = tab {
                            match result {
                                Ok(download) => {
                                    let label = status.clone();
                                    let page = Rc::downgrade(&tab.page);
                                    download.prompt(&tab.webview, move |message| {
                                        if let Some(page) = page.upgrade() {
                                            page.borrow_mut().download_pending = false;
                                            label.set_label(message);
                                        }
                                    });
                                }
                                Err(message) => {
                                    tab.page.borrow_mut().download_pending = false;
                                    status.set_label(message);
                                }
                            }
                        }
                    }
                    InboxMsg::FrameNames { tab_id, navigation, names } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }) {
                            let page = tab.page.borrow();
                            for state in [&page.frames, &page.iframe_frames] {
                                state.lock().unwrap().update_frame_names(&names);
                            }
                        }
                    }
                    InboxMsg::ScriptActions { tab_id, navigation, actions } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        let Some(tab) = tab else { continue };
                        let policy = top_link_policy(&tab.page);
                        let mut requests = Vec::new();
                        for action in actions {
                            if tab.page.borrow().navigation_seq != navigation {
                                break;
                            }
                            if let ControlAction::Navigate { request, target, .. } = action {
                                let destination = form_destination(&tab.page, target.as_deref());
                                if policy.permits_top_level(&destination) {
                                    queue_form_request(&mut requests, destination, request);
                                }
                            } else {
                                perform_control_action(action, &tab.page, &tab.webview, 0.0, 0.0, &url_entry, &status);
                            }
                        }
                        if tab.page.borrow().navigation_seq != navigation {
                            continue;
                        }
                        let mut top_request = None;
                        let mut auxiliary_requests = Vec::new();
                        for (target, request) in requests {
                            match target {
                                frames::Target::Top => top_request = Some(request),
                                frames::Target::Frame(node) => navigate_child_request(&tab.page,
                                    frames::Focus::Inline(node), request, &status, None, None),
                                frames::Target::New(name) => auxiliary_requests.push((request, name)),
                            }
                        }
                        // Starting a top navigation advances the tab generation. The other
                        // targets in this batch have already been resolved for the source.
                        if let Some(request) = top_request {
                            load_request(tab_id, &tab.page, request, &url_entry, &status);
                        }
                        for (request, name) in auxiliary_requests {
                            open_tab_target(&tab, request, name, policy);
                        }
                    }
                    InboxMsg::ChildInteraction { tab_id, navigation, target, result, output } => {
                        let tab = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        if let Some(tab) = tab {
                            finish_child_interaction(&tab, target, result, output, &url_entry, &status,
                                &|request, name, policy| open_tab_target(&tab, request, name, policy));
                        }
                    }
                    InboxMsg::NestedWheel { tab_id, navigation, target, remainder } => {
                        let tab = current_tab(&tabs, &notebook).filter(|tab| tab.id == tab_id);
                        if let Some(tab) = tab.filter(|tab| with_nested_document(&tab.page, navigation, &target, |_, _| ()).is_some()) {
                            finish_css_wheel(&tab.webview, target.outer.source.node(), remainder.delta);
                        }
                    }
                    InboxMsg::NestedFocus { tab_id, navigation, pointer, target, focus } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| tab.id == tab_id && tab.page.borrow().navigation_seq == navigation) {
                            record_nested_focus(&tab.page, pointer, target, focus);
                        }
                    }
                    InboxMsg::NestedPicker { tab_id, navigation, pointer, target, picker } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| tab.id == tab_id && tab.page.borrow().navigation_seq == navigation) {
                            if pointer.is_none_or(|pointer| tab.page.borrow().pointer_sequence == pointer) {
                                show_nested_picker(tab, navigation, target, picker, &status);
                            }
                        }
                    }
                    InboxMsg::NestedExternalNavigations { tab_id, navigation, requests } => {
                        let tab = tabs.borrow().iter().find(|tab| tab.id == tab_id
                            && tab.page.borrow().navigation_seq == navigation).cloned();
                        let Some(tab) = tab else { continue };
                        let mut top_request = None;
                        let mut auxiliary_requests = Vec::new();
                        for (target, external) in requests {
                            if with_nested_document(&tab.page, navigation, &target, |_, _| ()).is_none() {
                                continue;
                            }
                            match external.destination {
                                frames::Target::Top => top_request = Some(external.request),
                                frames::Target::New(name) => auxiliary_requests.push((external.request, name, external.policy)),
                                frames::Target::Frame(_) => continue,
                            }
                        }
                        // Each source must be current before a top navigation
                        // advances the generation for its independently queued popups.
                        if let Some(request) = top_request {
                            load_request(tab_id, &tab.page, request, &url_entry, &status);
                        }
                        for (request, name, policy) in auxiliary_requests {
                            open_tab_target(&tab, request, name, policy);
                        }
                    }
                    InboxMsg::OpenTarget { tab_id, navigation, request, name, policy } => {
                        let source = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }).cloned();
                        if let Some(source) = source {
                            open_tab_target(&source, request, name, policy);
                        }
                    }
                    InboxMsg::LoadError { tab_id, seq, message } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| tab.id == tab_id) {
                            let mut page = tab.page.borrow_mut();
                            if page.navigation_seq == seq {
                                page.loading_document = false;
                            }
                        }
                        if current_tab(&tabs, &notebook).is_some_and(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == seq
                        }) {
                            status.set_label(&message);
                        }
                    }
                    #[cfg(feature = "media")]
                    InboxMsg::ScriptMedia { tab_id, navigation, command } => {
                        let tab = tabs.borrow().iter().find(|tab| tab.id == tab_id).cloned();
                        let Some(tab) = tab.filter(|tab| tab.page.borrow().navigation_seq == navigation) else {
                            continue;
                        };
                        match command {
                            donnatella_js::MediaCommand::Play { node, id } => {
                                let request = with_document(&tab.page, |doc| media::scripted_request(doc, node)).flatten();
                                if let Some(request) = request {
                                    let request = Arc::new(request);
                                    if tab.webview.begin_script_play(&request, id) {
                                        load_media(tab_id, navigation, request);
                                    }
                                } else if let Some(live) = tab.page.borrow().live.as_ref() {
                                    let _ = live.sender.send(PageCmd::MediaResult(media::MediaResult::Play(media::PlayResult {
                                        node, id, result: Err(("NotSupportedError", "No supported media source".into())),
                                    })));
                                }
                            }
                            donnatella_js::MediaCommand::Pause { node } => {
                                let request = with_document(&tab.page, |doc| media::scripted_request(doc, node))
                                    .flatten().map(Arc::new);
                                tab.webview.script_pause(request.as_ref(), node);
                            }
                            donnatella_js::MediaCommand::Seek { node, seek } => {
                                let request = with_document(&tab.page, |doc| media::scripted_request(doc, node)).flatten();
                                if let Some(request) = request {
                                    let request = Arc::new(request);
                                    if tab.webview.begin_script_seek(&request, seek) {
                                        load_media(tab_id, navigation, request);
                                    }
                                } else if let Some(live) = tab.page.borrow().live.as_ref() {
                                    let _ = live.sender.send(PageCmd::MediaResult(media::MediaResult::SeekFailed {
                                        node, id: seek.id,
                                    }));
                                }
                            }
                        }
                    }
                    #[cfg(feature = "media")]
                    InboxMsg::NativeSeek { tab_id, navigation, request, seek } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }) {
                            if !tab.webview.seek_from_control(&request, seek) {
                                if let Some(live) = tab.page.borrow().live.as_ref() {
                                    let _ = live.sender.send(PageCmd::MediaResult(media::MediaResult::SeekFailed {
                                        node: request.node, id: seek.id,
                                    }));
                                }
                            }
                        }
                    }
                    #[cfg(feature = "media")]
                    InboxMsg::AutoloadMedia { tab_id, navigation } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }) {
                            autoload_media(tab, navigation);
                        }
                    }
                    #[cfg(feature = "media")]
                    InboxMsg::MediaLoaded { tab_id, navigation, request, bytes } => {
                        let tab = tabs.borrow().iter().find(|t| t.id == tab_id).cloned();
                        let Some(tab) = tab else { continue };
                        if tab.page.borrow().navigation_seq != navigation {
                            continue;
                        }
                        let Some(load) = tab.webview.take_media_request(&request) else { continue };
                        let Some(current) = with_document(&tab.page, |doc| request.current(doc)).flatten() else {
                            tab.webview.fail_media(&request, "AbortError", "The media source changed".into());
                            autoload_media(&tab, navigation);
                            continue;
                        };
                        let result = bytes.and_then(|bytes| {
                            let bounds = media_bounds(&tab.page, current.node);
                            tab.webview.start_media(Arc::new(current), bytes, bounds, load.playing)
                        });
                        if let Err(error) = result {
                            tab.webview.fail_media(&request, "NotSupportedError", error.clone());
                            status.set_label(&error);
                        } else {
                            if load.playing {
                                status.set_label("Playing media");
                            }
                        }
                        autoload_media(&tab, navigation);
                    }
                    #[cfg(feature = "media")]
                    InboxMsg::PauseForCue { tab_id, navigation, request } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }) {
                            tab.webview.pause_for_cue(&request);
                        }
                    }
                    #[cfg(feature = "media")]
                    InboxMsg::MediaCaptions { tab_id, navigation, request, frame } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().navigation_seq == navigation
                        }) {
                            tab.webview.show_captions(&request, frame);
                        }
                    }
                    InboxMsg::FaviconLoaded { tab_id, navigation, icon } => {
                        let tab = tabs.borrow().iter().find(|tab| tab.id == tab_id).cloned();
                        if let Some(tab) = tab.filter(|tab| tab.page.borrow().navigation_seq == navigation) {
                            let width = icon.width as i32;
                            let height = icon.height as i32;
                            let bytes = glib::Bytes::from_owned(icon.rgba);
                            let texture = gtk4::gdk::MemoryTexture::new(
                                width, height, gtk4::gdk::MemoryFormat::R8g8b8a8, &bytes,
                                width as usize * 4,
                            );
                            tab.tab_icon.set_paintable(Some(&texture));
                            tab.tab_icon.set_visible(true);
                        }
                    }
                    InboxMsg::EarlyPaint { tab_id, navigation, paint } => {
                        let tab = tabs.borrow().iter()
                            .find(|tab| tab.id == tab_id && tab.page.borrow().navigation_seq == navigation)
                            .cloned();
                        let Some(tab) = tab else { continue };
                        eprintln!("[donnatella] inbox EarlyPaint tab={} {}x{}", tab_id, paint.width, paint.height);
                        tab.webview.show_pixels(paint.pixels, paint.width, paint.height, None);
                        let pending = if !paint.first { None } else {
                            let mut page = tab.page.borrow_mut();
                            // Start at the top now, so that the full render keeps
                            // the user's place. A fragment needs its final layout.
                            let starts_at_top = page.pending_navigation_scroll.as_ref().is_some_and(|scroll| {
                                matches!(&scroll.target, NavigationScrollTarget::Fragment { url, .. } if !url.contains('#'))
                            });
                            if starts_at_top { page.pending_navigation_scroll.take() } else { None }
                        };
                        if let Some(scroll) = pending {
                            present_navigation_scroll(&tab, [paint.width, paint.height], scroll);
                        }
                        if !paint.title.is_empty() {
                            tab.tab_title.set_text(&paint.title);
                        }
                    }
                    InboxMsg::AnimationPaint { tab_id, seq, tree, pixels, blink_pixels, size } => {
                        if let Some(tab) = tabs.borrow().iter().find(|tab| {
                            tab.id == tab_id && tab.page.borrow().render_seq.get() == seq
                        }) {
                            *tab.page.borrow().tree.lock().unwrap() = tree;
                            tab.webview.show_pixels(pixels, size[0], size[1], blink_pixels);
                            find_bar.repainted(tab_id);
                        }
                    }
                    InboxMsg::Rendered {
                        tab_id,
                        seq,
                        pixels,
                        blink_pixels,
                        tables,
                        gauges,
                        width,
                        height,
                        title,
                        deferred_images,
                        deferred_iframes,
                        scrollports,
                        viewport_scroll,
                        disclosure_toggles,
                        disclosure_states,
                        script_values,
                        style_sets,
                    } => {
                        eprintln!("[donnatella] inbox Rendered tab={} seq={} {}x{} title={:?}", tab_id, seq, width, height, title);
                        let tab = tabs.borrow().iter().find(|t| t.id == tab_id).cloned();
                        // drop stale renders superseded by a newer one
                        match &tab {
                            Some(t) if t.page.borrow().render_seq.get() == seq => {}
                            Some(_) => {
                                eprintln!("[donnatella] dropping stale render seq={}", seq);
                                continue;
                            }
                            None => continue,
                        }
                        if let Some(tab) = tab {
                            tab.page.borrow_mut().style_sets = style_sets;
                            tab.page.borrow_mut().forms.pending_disclosure_toggles.retain(|pending| {
                                !disclosure_toggles.iter().any(|sent| sent.0 == pending.0 && sent.3 == pending.3)
                            });
                            tab.page.borrow_mut().forms.update_disclosure_states(disclosure_states);
                            for (path, typed, now) in script_values {
                                let mut page = tab.page.borrow_mut();
                                // unless the user has typed since
                                if page.forms.values.get(&path) == Some(&typed) {
                                    page.forms.values.insert(path, now);
                                }
                            }
                            tab.webview.set_accessible_tables(tables);
                            tab.webview.set_accessible_gauges(gauges);
                            tab.webview.show_pixels(pixels, width, height, blink_pixels);
                            find_bar.repainted(tab_id);
                            {
                                let page = tab.page.borrow();
                                page.frames.lock().unwrap().present(seq);
                                page.iframe_frames.lock().unwrap().present(seq);
                            }
                            let nested_press = tab.page.borrow().range_pointer.as_ref()
                                .and_then(|pointer| match &pointer.active_child {
                                    Some(ActiveChildPointer::NestedStatic(press)) => Some(press.clone()),
                                    _ => None,
                                });
                            if let Some(press) = nested_press {
                                repaint_nested_static_link(&tab.page, &tab.webview, &press, true);
                            }
                            refresh_accessible_child_gauges(&tab.webview, &tab.page);
                            present_child_fragments(&tab);
                            let current_url = tab.page.borrow().url.clone();
                            with_document(&tab.page, |doc| {
                                if doc.url.as_deref() != Some(current_url.as_str()) {
                                    doc.set_url(Some(current_url));
                                }
                            });
                            let pending_scroll = {
                                let mut page = tab.page.borrow_mut();
                                std::mem::take(&mut page.pending_navigation_scroll)
                            };
                            {
                                let mut page = tab.page.borrow_mut();
                                page.lazy_images.deferred = deferred_images;
                                page.lazy_iframes.deferred = deferred_iframes;
                                page.element_scroll = scrollports.iter().filter_map(|(&node, port)| {
                                    (port.offset != [0.0; 2]).then_some((node, port.offset))
                                }).collect();
                                page.scrollports = scrollports;
                            }
                            if let Some(scroll) = viewport_scroll {
                                cancel_navigation_scroll(&mut tab.page.borrow_mut());
                                present_viewport_scroll(&tab, seq, [width, height], scroll);
                            } else if let Some(scroll) = pending_scroll {
                                present_navigation_scroll(&tab, [width, height], scroll);
                            } else if let Some(scrolled) = tab.webview.ancestor(ScrolledWindow::static_type())
                                .and_then(|ancestor| ancestor.downcast::<ScrolledWindow>().ok())
                            {
                                resume_lazy_images(&tab.page, &scrolled);
                            }
                            // A scroll by a script first has to be applied: a new
                            // render would postpone it past the user's own scrolling.
                            if viewport_scroll.is_none() {
                                start_waiting_repaint(&tab.page);
                            }
                            #[cfg(feature = "media")]
                            tab.webview.sync_media_element(|request| {
                                let current = with_document(&tab.page, |doc| request.current(doc)).flatten()?;
                                Some((media_bounds(&tab.page, current.node), current.controls))
                            });
                            let label = if title.is_empty() {
                                tab.page.borrow().url.clone()
                            } else {
                                title.clone()
                            };
                            tab.page.borrow_mut().title = title;
                            tab.tab_title.set_text(&label);
                        }
                    }
                }
            }
            let now = std::time::Instant::now();
            for tab in tabs.borrow().iter() {
                tab.webview.update_blink(now);
                if tab.webview.is_mapped() {
                    tick_text_autoscroll(&tab.page, &tab.webview, now);
                }
            }
            if now >= animation_due {
                animation_due = now + progress_animation::INTERVAL;
                let enabled = settings.as_ref().is_none_or(|settings| {
                    settings.is_gtk_enable_animations()
                        && settings.gtk_interface_reduced_motion() != gtk4::ReducedMotion::Reduce
                });
                if enabled {
                    if let Some(tab) = current_tab(&tabs, &notebook).filter(|tab| tab.webview.is_mapped()) {
                        progress_animation::request(&tab.page.borrow(), animation_start, now);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    #[cfg(feature = "media")]
    {
        let tabs = tabs.clone();
        let status = status.clone();
        let mut previous = HashMap::<usize, (u64, BTreeMap<NodeId, media::ClockSample>)>::new();
        glib::timeout_add_local(std::time::Duration::from_millis(24), move || {
            let tabs = tabs.borrow();
            previous.retain(|id, _| tabs.iter().any(|tab| tab.id == *id));
            for tab in tabs.iter() {
                let (samples, errors) = tab.webview.update_media();
                if let Some(error) = errors.last() {
                    status.set_label(error);
                }
                let page = tab.page.borrow();
                let prior = previous.remove(&tab.id)
                    .filter(|(navigation, _)| *navigation == page.navigation_seq)
                    .map(|(_, samples)| samples).unwrap_or_default();
                let mut changes: Vec<_> = prior.keys().filter(|node| !samples.contains_key(node))
                    .map(|&node| (node, None)).collect();
                changes.extend(samples.iter().filter(|(node, sample)| {
                    prior.get(node).is_none_or(|prior| !prior.same_state(sample))
                }).map(|(&node, sample)| (node, Some(sample.clone()))));
                let results = tab.webview.take_media_results();
                if !changes.is_empty() || !results.is_empty() {
                    if let Some(live) = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq) {
                        let _ = live.sender.send(PageCmd::MediaClock(changes, results));
                    }
                }
                if !samples.is_empty() {
                    previous.insert(tab.id, (page.navigation_seq, samples));
                }
            }
            glib::ControlFlow::Continue
        });
    }

    // first tab
    make_new_tab();

    window.present();
}

pub(crate) fn current_tab(tabs: &Rc<RefCell<Vec<Tab>>>, notebook: &Notebook) -> Option<Tab> {
    let n = notebook.current_page()?;
    let page_widget = notebook.nth_page(Some(n))?;
    let scrolled = page_widget.downcast::<ScrolledWindow>().ok()?;
    let mut child = scrolled.child()?;
    // GTK4 ScrolledWindow wraps its child in a GtkViewport
    if let Some(vp) = child.downcast_ref::<gtk4::Viewport>() {
        if let Some(inner) = vp.child() {
            child = inner;
        }
    }
    let tabs = tabs.borrow();
    let found = tabs
        .iter()
        .find(|t| t.webview.upcast_ref::<gtk4::Widget>() == &child);
    if found.is_none() {
        eprintln!(
            "[donnatella] current_tab: page={} child={:?} n_tabs={} match={}",
            n,
            child.widget_name(),
            tabs.len(),
            tabs.iter().any(|t| t.webview.upcast_ref::<gtk4::Widget>() == &child)
        );
    }
    found.cloned()
}

#[allow(clippy::too_many_arguments)]
fn make_tab(
    notebook: &Notebook,
    url_entry: &Entry,
    status: &Label,
    tabs: &Rc<RefCell<Vec<Tab>>>,
    id: usize,
    request: Submission,
    target_name: Option<String>,
    context_group: usize,
    initiator: Option<String>,
    auxiliary_sandbox: Option<donnatella_dom::Sandbox>,
) {
    let url = request.url();
    let webview = WebView::new();
    let scrolled = ScrolledWindow::new();
    scrolled.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
    scrolled.set_child(Some(&webview));
    scrolled.set_vexpand(true);

    let page = Rc::new(RefCell::new(PageState {
        auxiliary_sandbox,
        url: url.to_string(),
        title: String::new(),
        history: Default::default(),
        visited_partition: None,
        loading_document: false,
        download_pending: false,
        pending_navigation_scroll: None,
        navigation_scroll_revision: 0,
        navigation_scroll_waiting: false,
        viewport: scrolled.downgrade(),
        html: String::new(),
        character_encoding: "UTF-8",
        content_type: String::new(),
        refresh_header: None,
        default_style: None,
        policy: Default::default(),
        referrer_policy: None,
        image_preloads: Default::default(),
        style_sets: Default::default(),
        last_width: Cell::new(0.0),
        viewport_height: Cell::new(0.0),
        device_pixel_ratio: Cell::new(f64::from(scrolled.scale_factor())),
        tab_id: id,
        live: None,
        css_cache: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
        js_cache: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        img_cache: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        resize_scheduled: Cell::new(false),
        lazy_images: Default::default(),
        lazy_iframes: Default::default(),
        element_scroll: Default::default(),
        restore_element_scroll: None,
        element_scroll_updates: Default::default(),
        scrollports: Default::default(),
        render_seq: Cell::new(0),
        render_asked: Cell::new(Instant::now()),
        repaint_waiting: Cell::new(false),
        dom: std::sync::Arc::new(std::sync::Mutex::new((0, None))),
        tree: std::sync::Arc::new(std::sync::Mutex::new(None)),
        frames: std::sync::Arc::new(std::sync::Mutex::new(frames::FrameState::default())),
        frame_focus: None,
        nested_focus: None,
        iframe_frames: std::sync::Arc::new(std::sync::Mutex::new(frames::FrameState::default())),
        scrollbar_drag: None,
        divider_drag: None,
        range_pointer: None,
        link_press: None,
        pointer_sequence: 0,
        motion_sequence: 0,
        mouse_child: None,
        dialog_pointer_down: None,
        popover_pointer_down: None,
        forms: FormState::default(),
        keyboard_tip: None,
        datalist: None,
        navigation_seq: 0,
    }));
    webview.set_page(page.clone());
    title_tooltip::connect(&webview, &page);
    scrolled.connect_scale_factor_notify({
        let page = Rc::downgrade(&page);
        move |scrolled| {
            if let Some(page) = page.upgrade() {
                page.borrow().device_pixel_ratio.set(f64::from(scrolled.scale_factor()));
                rerender_page(&page);
            }
        }
    });

    long_description::connect(&webview, &page);

    // phase 7 interaction: click = link/form navigation, hover = link preview
    webview.set_click_handler(Box::new({
        let page = page.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        let widget = webview.downgrade();
        move |x, y, input| {
            if let Some(widget) = widget.upgrade() {
                handle_click(&page, &widget, x, y, input, &url_entry, &status);
            }
        }
    }));
    webview.set_motion_handler(Box::new({
        let page = page.clone();
        let status = status.clone();
        let widget = webview.downgrade();
        move |point, input| {
            if let Some(widget) = widget.upgrade() {
                if let Some([x, y]) = point {
                    handle_motion(&page, &widget, x, y, input, &status);
                } else {
                    offer_mouse_motion(&page, None);
                    if page.borrow().divider_drag.is_none() {
                        widget.set_cursor_from_name(None);
                    }
                }
            }
        }
    }));
    webview.set_release_handler(Box::new({
        let page = page.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        let widget = webview.downgrade();
        move |x, y| {
            page.borrow_mut().scrollbar_drag = None;
            if let Some(widget) = widget.upgrade() {
                if drag_frame_divider(&page, &widget, [x, y]) {
                    page.borrow_mut().divider_drag = None;
                    widget.set_cursor_from_name(None);
                    return;
                }
            }
            page.borrow_mut().divider_drag = None;
            dialog_input::release(&page, x, y);
            if let Some(widget) = widget.upgrade() {
                move_range_pointer(&page, &widget, [x, y], true);
                release_link(&page, &widget, x, y, &url_entry, &status);
                #[cfg(feature = "media")]
                if let Some(media::Scrub::Commit(action)) = widget.move_scrub(x, true) {
                    if !seek_media_control(&page, action) {
                        widget.clear_media_control();
                    }
                }
                widget.set_cursor_from_name(None);
            }
        }
    }));

    // The scroll adjustments report the visible viewport even when overflow
    // keeps the WebView's own allocation larger than it.
    let viewport_changed = {
        let page = page.clone();
        let scrolled = scrolled.downgrade();
        move |_: &gtk4::Adjustment| {
            let Some(viewport) = scrolled.upgrade() else { return };
            let width = viewport.hadjustment().page_size();
            let height = viewport.vadjustment().page_size();
            let p = page.borrow();
            let height_changed = height > 0.0 && (p.viewport_height.replace(height) - height).abs() > 2.0;
            if width <= 0.0 || (p.html.is_empty() && p.refresh_header.is_none())
                || (!height_changed && (width - p.last_width.get()).abs() <= 2.0)
                || p.resize_scheduled.replace(true)
            {
                return;
            }
            let page = page.clone();
            let scrolled = scrolled.clone();
            glib::timeout_add_local_once(Duration::from_millis(300), move || {
                let tab_id = {
                    let p = page.borrow();
                    p.resize_scheduled.set(false);
                    p.tab_id
                };
                let Some(viewport) = scrolled.upgrade() else { return };
                let width = viewport.hadjustment().page_size();
                if width > 0.0 {
                    page.borrow().last_width.set(width);
                    render_page(tab_id, &page, width, None);
                }
            });
        }
    };
    scrolled.hadjustment().connect_page_size_notify(viewport_changed.clone());
    scrolled.vadjustment().connect_page_size_notify(viewport_changed);

    let scroll_changed = {
        let page = Rc::downgrade(&page);
        let scrolled = scrolled.downgrade();
        let scheduled = Rc::new(Cell::new(false));
        move |_: &gtk4::Adjustment| {
            if scheduled.replace(true) {
                return;
            }
            let (page, scrolled, scheduled) = (page.clone(), scrolled.clone(), scheduled.clone());
            // Adjustment signals can fire while the caller still holds a page
            // borrow. Process both axes after GTK finishes the scroll update.
            glib::idle_add_local_once(move || {
                scheduled.set(false);
                if let (Some(page), Some(scrolled)) = (page.upgrade(), scrolled.upgrade()) {
                    resume_lazy_images(&page, &scrolled);
                }
            });
        }
    };
    scrolled.hadjustment().connect_value_changed(scroll_changed.clone());
    scrolled.vadjustment().connect_value_changed(scroll_changed);

    let tab_label = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let icon = gtk4::Image::new();
    icon.set_visible(false);
    let lbl = Label::new(Some("new tab"));
    let close = Button::with_label("×");
    close.set_has_frame(false);
    tab_label.append(&icon);
    tab_label.append(&lbl);
    tab_label.append(&close);
    let page_num = notebook.append_page(&scrolled, Some(&tab_label));
    notebook.set_current_page(Some(page_num));
    close.connect_clicked({
        let notebook = notebook.clone();
        let tabs = tabs.clone();
        let scrolled = scrolled.downgrade();
        move |_| {
            if notebook.n_pages() > 1 {
                if let Some(index) = scrolled.upgrade().and_then(|panel| notebook.page_num(&panel)) {
                    notebook.remove_page(Some(index));
                    for tab in tabs.borrow().iter().filter(|tab| tab.id == id) {
                        close_page(&tab.page);
                    }
                    tabs.borrow_mut().retain(|tab| tab.id != id);
                }
            }
        }
    });

    tabs.borrow_mut().push(Tab {
        id,
        target_name,
        context_group,
        webview: webview.clone(),
        tab_title: lbl.clone(),
        tab_icon: icon,
        page: page.clone(),
    });
    load_request_with_visit(id, &page, request, HistoryAction::Push, url_entry, status, None, None, initiator);
}

/// Spawn a worker thread with a large stack: parsing, CSS cascade and layout
/// recurse over the DOM, and real-world pages can nest deeply enough to
/// overflow the default 2 MiB thread stack (SIGBUS on BSD).
fn spawn_worker<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let policy = PAGE_POLICY.with_borrow(Clone::clone);
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            PAGE_POLICY.set(policy);
            f();
        })
        .expect("spawn worker thread");
}

/// Fetch `url` in a worker thread; the result lands in the inbox.
fn load_url(
    tab_id: usize,
    page: &Rc<RefCell<PageState>>,
    url: String,
    url_entry: &Entry,
    status: &Label,
) {
    load_request_with_visit(tab_id, page, Submission::Get { form_policy: None, url: url_with_default_scheme(url) }, HistoryAction::Push, url_entry, status, None, None, None);
}

fn url_with_default_scheme(url: String) -> String {
    if !url.contains("://") && !url.starts_with("about:") && !url.starts_with("file:") {
        format!("https://{url}")
    } else {
        url
    }
}

fn load_request(
    tab_id: usize,
    page: &Rc<RefCell<PageState>>,
    request: Submission,
    url_entry: &Entry,
    status: &Label,
) {
    load_request_with_history(tab_id, page, request, HistoryAction::Push, url_entry, status, None);
}

fn load_request_with_history(
    tab_id: usize,
    page: &Rc<RefCell<PageState>>,
    request: Submission,
    history: HistoryAction,
    url_entry: &Entry,
    status: &Label,
    regions: Option<Arc<history_regions::ScrollRegions>>,
) {
    let initiator = Some(page.borrow().url.clone());
    load_request_with_visit(tab_id, page, request, history, url_entry, status, regions, None, initiator);
}

fn load_request_with_visit(
    tab_id: usize,
    page: &Rc<RefCell<PageState>>,
    request: Submission,
    history: HistoryAction,
    url_entry: &Entry,
    status: &Label,
    regions: Option<Arc<history_regions::ScrollRegions>>,
    visit: Option<visited_links::Visit>,
    initiator: Option<String>,
) {
    let private = visited_links::is_private();
    let url = request.url();
    let regions = regions.or_else(|| {
        let (navigation, offsets) = {
            let state = page.borrow();
            if state.loading_document || state.navigation_scroll_waiting { return None; }
            let offsets: Vec<_> = state.scrollports.iter().map(|(&node, port)| {
                (node, state.element_scroll.get(&node).copied().unwrap_or(port.offset))
            }).collect();
            (state.navigation_seq, offsets)
        };
        with_document(page, |doc| Arc::new(history_regions::ScrollRegions::capture(navigation, doc, offsets)))
    });
    {
        let mut page = page.borrow_mut();
        if let Some(regions) = regions { page.history.save_element_scroll(regions); }
        if !page.loading_document && !page.navigation_scroll_waiting {
            if let Some(viewport) = page.viewport.upgrade() {
                page.history.save_viewport([viewport.hadjustment().value(), viewport.vadjustment().value()]);
            }
        }
    }
    let same_document = {
        let p = page.borrow();
        !p.loading_document && p.live.is_some() && matches!(request, Submission::Get { .. })
            && match history {
                HistoryAction::Traverse(index) => p.history.same_document(index),
                HistoryAction::Reload => false,
                HistoryAction::Replace if p.url == url => false,
                HistoryAction::Push | HistoryAction::Replace => url.contains('#') && fragment::same_document(&p.url, url),
            }
    };
    if same_document {
        let navigation = page.borrow().navigation_seq;
        inbox().lock().unwrap().push(InboxMsg::FragmentNavigation {
            tab_id, navigation, url: url.to_owned(), history,
        });
        return;
    }
    url_entry.set_text(url);
    status.set_label(&format!("loading {url}…"));
    let requested_url = url.to_owned();
    let request = match history {
        HistoryAction::Traverse(index) => page.borrow().history.resource_url(index)
            .map(|url| Submission::Get { form_policy: None, url: url.to_owned() }).unwrap_or(request),
        _ => request,
    };
    let network_get = matches!(&request, Submission::Get { url, .. } if embedded::is_http_url(url));
    // Browsers send the previous page's URL as Referer on navigation.
    let navigation_referer = page.borrow().url.clone();
    let sandbox = page.borrow().auxiliary_sandbox;
    let seq = {
        let mut page = page.borrow_mut();
        page.navigation_seq += 1;
        page.range_pointer = None;
        page.link_press = None;
        page.divider_drag = None;
        page.loading_document = true;
        page.navigation_seq
    };
    let mut policy = donnatella_net::ResourcePolicy::navigation(initiator.as_deref());
    if let Some(form_policy) = request.form_policy() {
        policy = policy.with_form_action(form_policy);
    }
    let client = donnatella_net::Client {
        policy,
        revalidate: matches!(history, HistoryAction::Reload),
        ..page_client()
    };
    spawn_worker(move || {
        donnatella_net::set_thread_referer(Some(navigation_referer).filter(|u| {
            donnatella_net::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https"))
        }));
        let failed = |url: &str, error: &dyn std::fmt::Display| {
            inbox().lock().unwrap().push(InboxMsg::LoadError {
                tab_id,
                seq,
                message: format!("error loading {url}: {error}"),
            });
        };
        let response = match request {
            Submission::Get { url, .. } if url == "about:home" || url == "about:blank" => {
                let html = if url == "about:home" { HOME_HTML } else { "<html><body></body></html>" };
                let mut policy = donnatella_dom::Policy::default();
                if let Some(sandbox) = sandbox { policy.restrict_sandbox(sandbox); }
                inbox().lock().unwrap().push(InboxMsg::Loaded {
                    tab_id, seq, requested_url, history, network_get, private, visit: None, url,
                    html: html.into(), content_type: "text/html".into(),
                    character_encoding: "UTF-8",
                    refresh_header: None,
                    default_style: None,
                    policy,
                    referrer_policy: None,
                    image_preloads: Default::default(),
                });
                return;
            }
            Submission::Get { url, .. } => match donnatella_net::fetch_with(&client, &url) {
                Ok(response) => response,
                Err(error) => { failed(&url, &error); return; }
            },
            Submission::Post { url, content_type, body, .. } => {
                match donnatella_net::post_with(&client, &url, &content_type, &body) {
                    Ok(response) => response,
                    Err(error) => { failed(&url, &error); return; }
                }
            }
        };
        let url = response.final_url.to_string();
        let content_type = response.header("content-type").unwrap_or("text/html");
        let mut policy = response.document_policy();
        if let Some(sandbox) = sandbox { policy.restrict_sandbox(sandbox); }
        let decoded = donnatella_html::decode_markup_with_scripting(
            &response.body, content_type, content_type.to_ascii_lowercase().contains("xml") || url.ends_with(".xhtml"),
            None, SCRIPTING_ENABLED.load(Ordering::Relaxed) && policy.scripts_allowed(),
        );
        inbox().lock().unwrap().push(InboxMsg::Loaded {
            tab_id,
            seq,
            requested_url,
            history,
            network_get,
            private,
            visit: (!private && network_get && (200..300).contains(&response.status)
                && embedded::is_http_url(&url)).then_some(visit).flatten(),
            url,
            html: decoded.text,
            character_encoding: decoded.encoding,
            content_type: content_type.into(),
            refresh_header: response.header("refresh").map(str::to_owned),
            default_style: donnatella_render::default_stylesheet_set(&response).map(str::to_owned),
            policy,
            referrer_policy: response.referrer_policy().map(|policy| policy.as_str().to_owned()),
            image_preloads: donnatella_render::ResponseImagePreloads::from_response(&response),
        });
    });
}

fn traverse_history(tab: &Tab, delta: isize, entry: &Entry, status: &Label,
    regions: Option<Arc<history_regions::ScrollRegions>>) {
    let destination = tab.page.borrow().history.destination(delta);
    if let Some((position, url)) = destination {
        load_request_with_history(
            tab.id, &tab.page, Submission::Get { url, form_policy: None }, HistoryAction::Traverse(position), entry, status, regions,
        );
    }
}

fn present_navigation_scroll(tab: &Tab, size: [i32; 2], scroll: NavigationScroll) {
    let Some(viewport) = tab.page.borrow().viewport.upgrade() else { return };
    let seq = tab.page.borrow().navigation_seq;
    let NavigationScroll { target, revision } = scroll;
    let offset = match target {
        NavigationScrollTarget::Viewport(offset) => offset.map(Some),
        NavigationScrollTarget::Fragment { url, reset_if_missing } => {
            let y = if let Some((_, fragment)) = url.split_once('#') {
                with_document(&tab.page, |doc| {
                    let page = tab.page.borrow();
                    let tree = page.tree.lock().unwrap();
                    fragment::scroll_y(doc, &tree.as_ref()?.root, fragment)
                }).flatten()
            } else {
                Some(0.0)
            };
            let Some(y) = y.or_else(|| reset_if_missing.then_some(0.0)) else {
                tab.page.borrow_mut().navigation_scroll_waiting = false;
                return;
            };
            [reset_if_missing.then_some(0.0), Some(y)]
        }
    };
    let page = Rc::downgrade(&tab.page);
    let viewport = viewport.downgrade();
    let mut remaining = 8;
    // GtkViewport updates its adjustment after the new texture is laid out.
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let (Some(page), Some(viewport)) = (page.upgrade(), viewport.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        {
            let state = page.borrow();
            if state.navigation_seq != seq || state.navigation_scroll_revision != revision {
                return glib::ControlFlow::Break;
            }
        }
        let adjustments = [viewport.hadjustment(), viewport.vadjustment()];
        remaining -= 1;
        if remaining > 0 && (0..2).any(|axis| offset[axis].is_some()
            && adjustments[axis].upper() < f64::from(size[axis]))
        {
            return glib::ControlFlow::Continue;
        }
        for (adjustment, offset) in adjustments.iter().zip(offset) {
            if let Some(offset) = offset {
                adjustment.set_value(offset.clamp(adjustment.lower(),
                    (adjustment.upper() - adjustment.page_size()).max(adjustment.lower())));
            }
        }
        page.borrow_mut().navigation_scroll_waiting = false;
        resume_lazy_images(&page, &viewport);
        glib::ControlFlow::Break
    });
}

fn present_viewport_scroll(tab: &Tab, seq: u64, size: [i32; 2], request: donnatella_js::ViewportScroll) {
    let Some(scrolled) = tab.webview.ancestor(ScrolledWindow::static_type())
        .and_then(|ancestor| ancestor.downcast::<ScrolledWindow>().ok()) else { return };
    let page = Rc::downgrade(&tab.page);
    let viewport = scrolled.downgrade();
    let mut remaining = 8;
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let (Some(page), Some(viewport)) = (page.upgrade(), viewport.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        if page.borrow().render_seq.get() != seq || page.borrow().loading_document {
            return glib::ControlFlow::Break;
        }
        let adjustments = [viewport.hadjustment(), viewport.vadjustment()];
        remaining -= 1;
        if remaining > 0 && (0..2).any(|axis| adjustments[axis].upper() < f64::from(size[axis])) {
            return glib::ControlFlow::Continue;
        }
        for (adjustment, offset) in adjustments.iter().zip(request.offset) {
            adjustment.set_value(offset.clamp(adjustment.lower(),
                (adjustment.upper() - adjustment.page_size()).max(adjustment.lower())));
        }
        let rendered = adjustments.map(|adjustment| adjustment.value());
        if let Some(live) = &page.borrow().live {
            let _ = live.sender.send(PageCmd::ViewportScroll(rendered, Some(request.revision)));
        }
        resume_lazy_images(&page, &viewport);
        start_waiting_repaint(&page);
        glib::ControlFlow::Break
    });
}

/// Keep the native keyboard target in sync when rendering repairs DOM focus.
fn pump_page_frame(
    engine: &mut JsEngine, tab_id: usize, navigation: u64, dom_slot: &Mutex<(u64, Option<Document>)>,
) {
    let invalidated = engine.focused_node().filter(|&node| !engine.host.doc.borrow().focus_allowed(node));
    let _ = engine.pump_animation_frame();
    let node = engine.focused_node();
    if invalidated.is_some() && invalidated != node {
        // A blur listener can move focus to a newly inserted control. Publish
        // the resulting live DOM before updating the front-end focus paths.
        dom_slot.lock().unwrap().1 = Some(engine.host.doc.borrow().clone());
        inbox().lock().unwrap().push(InboxMsg::FormFocus {
            tab_id, navigation, previous: invalidated, node,
        });
    }
}

/// Forward what a round of script execution produced.
fn report(engine: &mut donnatella_js::JsEngine, tab_id: usize, navigation: u64) {
    report_frame_names(engine, tab_id, navigation);
    for m in engine.host.take_console() {
        devtools::console_inbox().lock().unwrap().push(m);
    }
    let edits: Vec<_> = engine.take_history_edits().into_iter().map(|mut edit| {
        let offsets = std::mem::take(&mut edit.element_scroll);
        let regions = Arc::new(history_regions::ScrollRegions::capture(navigation, &engine.host.doc.borrow(), offsets));
        (edit, regions)
    }).collect();
    let scroll_updates = engine.take_history_scroll_updates();
    if !edits.is_empty() || !scroll_updates.is_empty() {
        inbox().lock().unwrap().push(InboxMsg::TabHistoryEdits { tab_id, navigation, edits, scroll_updates });
    }
    use donnatella_js::NavigationRequest;
    let regions = || {
        let offsets = engine.history_element_scroll();
        Arc::new(history_regions::ScrollRegions::capture(navigation, &engine.host.doc.borrow(), offsets))
    };
    let message = match engine.take_navigation_request() {
        Some(NavigationRequest::Load { url, replace, .. }) => Some(InboxMsg::Navigate { tab_id, navigation, url, replace, regions: regions() }),
        Some(NavigationRequest::Traverse(delta)) => Some(InboxMsg::TabHistoryNavigation { tab_id, navigation, delta, regions: regions() }),
        Some(NavigationRequest::Reload) => Some(InboxMsg::TabHistoryNavigation { tab_id, navigation, delta: 0, regions: regions() }),
        None => engine.take_due_refresh().map(|url| InboxMsg::Refresh { tab_id, navigation, url, regions: regions() }),
    };
    if let Some(message) = message {
        inbox().lock().unwrap().push(message);
    }
}

fn report_frame_names(engine: &JsEngine, tab_id: usize, navigation: u64) {
    let names = engine.host.doc.borrow_mut().take_frame_name_changes();
    if !names.is_empty() {
        inbox().lock().unwrap().push(InboxMsg::FrameNames { tab_id, navigation, names });
    }
}

fn finish_page_load(
    engine: &mut JsEngine,
    viewport: donnatella_render::ImageViewport,
    load_image: &dyn Fn(&str, donnatella_render::ImageRequestOptions) -> Option<donnatella_render::DecodedImageResource>,
) {
    let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "load");
    engine.finish_initial_image_loading();
    let _ = engine.pump_selected_image_tasks(viewport, load_image);
    engine.refresh_document_loaded();
}

#[cfg(feature = "media")]
fn finish_media_command(engine: &mut JsEngine, result: media::MediaResult) {
    let result = match result {
        media::MediaResult::Play(result) => result,
        media::MediaResult::SeekFailed { node, id } => {
            engine.fail_media_seek(node, id);
            return;
        }
        media::MediaResult::LoadFailed(node) => {
            let _ = engine.dispatch_ui_event(node, UiEvent { kind: "error", bubbles: false, cancelable: false });
            return;
        }
    };
    let outcome = match &result.result {
        Ok(()) => Ok(()),
        Err((name, message)) => Err((*name, message.as_str())),
    };
    let _ = engine.finish_media_play(result.node, result.id, outcome);
}

/// Publish caption changes on the page worker, including edits while the
/// video clock is paused. Each frame belongs to one native player request.
#[cfg(feature = "media")]
#[derive(Default)]
struct LiveCaptions {
    players: BTreeMap<NodeId, LiveVideo>,
    document_styles: donnatella_render::webvtt::CueStyleSheet,
    style_viewport: Option<(f64, Option<f64>)>,
}

#[cfg(feature = "media")]
struct LiveVideo {
    request: Arc<media::Request>,
    last_frame: Option<Arc<donnatella_render::webvtt::CaptionFrame>>,
    video_styles: Option<Arc<donnatella_render::webvtt::CueStyleSheet>>,
    completed_seek: Option<u64>,
    seconds: Option<f64>,
    scroll_epoch: u64,
}

#[cfg(feature = "media")]
impl LiveCaptions {
    fn update_styles(&mut self, css: &str, changed: bool, viewport: donnatella_render::ImageViewport) {
        let size = (viewport.width, viewport.height);
        if changed || self.style_viewport != Some(size) {
            self.document_styles =
                donnatella_render::webvtt::CueStyleSheet::from_document_css(css, viewport);
            self.style_viewport = Some(size);
        }
        // Recheck the originating selector after DOM edits, even when the CSS is unchanged.
        for player in self.players.values_mut() {
            player.video_styles = None;
        }
    }

    fn update_clock(&mut self, engine: &mut JsEngine, node: NodeId, sample: Option<media::ClockSample>,
        tab_id: usize, navigation: u64)
    {
        let sample = sample.filter(|sample| sample.request.current(&engine.host.doc.borrow()).is_some());
        if self.players.get(&node).is_some_and(|player| {
            sample.as_ref().is_none_or(|sample| !Arc::ptr_eq(&player.request, &sample.request))
        }) {
            self.players.remove(&node);
            engine.clear_media_cues(node);
            let _ = engine.update_media_position(node, None);
        }
        let Some(sample) = sample else { return };
        let player = self.players.entry(node).or_insert_with(|| LiveVideo {
            request: sample.request.clone(), last_frame: None, video_styles: None, completed_seek: None,
            seconds: None, scroll_epoch: 0,
        });
        let jumped = sample.completed_seek.is_some() && sample.completed_seek != player.completed_seek;
        player.completed_seek = sample.completed_seek;
        if jumped || player.seconds.is_some_and(|seconds| sample.seconds < seconds) {
            player.scroll_epoch = player.scroll_epoch.wrapping_add(1);
        }
        player.seconds = Some(sample.seconds);
        let pause = if jumped {
            engine.seek_media_cues(node, sample.seconds, sample.playing, sample.ended)
        } else {
            engine.update_media_cues(node, Some(sample.seconds), sample.playing, sample.ended)
        };
        let _ = engine.update_media_position(node, Some(donnatella_js::MediaPosition {
            seconds: sample.seconds, duration: sample.duration, seekable: sample.seekable,
            ready_state: sample.ready_state, playing: sample.playing, ended: sample.ended,
            completed_seek: sample.completed_seek,
        }));
        if pause.unwrap_or(false) {
            inbox().lock().unwrap().push(InboxMsg::PauseForCue { tab_id, navigation, request: sample.request });
        }
    }

    fn publish(&mut self, engine: &mut JsEngine, tab_id: usize, navigation: u64) {
        for (&node, player) in &mut self.players {
            if player.request.current(&engine.host.doc.borrow()).is_none() {
                continue;
            }
            let Ok(mut frame) = engine.media_caption_frame(node) else { continue };
            frame.scroll_epoch = player.scroll_epoch;
            if !frame.cues.is_empty() {
                let styles = player.video_styles.get_or_insert_with(|| Arc::new(
                    self.document_styles.for_video(&engine.host.doc.borrow(), node)
                ));
                frame.document_styles = styles.clone();
            }
            if player.last_frame.as_deref() != Some(&frame) {
                let frame = Arc::new(frame);
                player.last_frame = Some(frame.clone());
                inbox().lock().unwrap().push(InboxMsg::MediaCaptions {
                    tab_id, navigation, request: player.request.clone(), frame,
                });
            }
        }
    }
}

fn report_scripted_action(engine: &JsEngine, script_actions: &ScriptActions, tab_id: usize, navigation: u64,
    dom_slot: &std::sync::Arc<std::sync::Mutex<(u64, Option<Document>)>>,
) -> Option<NodeId> {
    let picker = engine.take_picker_request();
    if let Some(node) = engine.take_validation_feedback() {
        dom_slot.lock().unwrap().1 = Some(engine.host.doc.borrow().clone());
        inbox().lock().unwrap().push(InboxMsg::ScriptActions {
            tab_id, navigation, actions: vec![ControlAction::Validation { node }],
        });
    }
    let actions = script_actions.take_all();
    let picker_action = if actions.len() == 0 {
        picker.and_then(|node| script_picker_action(&engine.host.doc.borrow(), node))
    } else {
        None
    };
    let actions: Vec<_> = actions.chain(picker_action).collect();
    if actions.iter().any(|action| matches!(action, ControlAction::Navigate { target: Some(_), .. })) {
        // A form may have just created its named destination in script.
        dom_slot.lock().unwrap().1 = Some(engine.host.doc.borrow().clone());
    }
    if !actions.is_empty() {
        inbox().lock().unwrap().push(InboxMsg::ScriptActions { tab_id, navigation, actions });
    }
    picker
}

/// One paint of a page at the size and form state the UI has now.
#[derive(Clone)]
struct RenderRequest {
    seq: u64,
    width: f64,
    vh: f64,
    dpr: f64,
    icon_navigation: Option<u64>,
    visible_lazy_images: HashMap<NodeId, String>,
    visible_lazy_iframes: HashMap<NodeId, u64>,
    visible_child_lazy_images: lazy_images::ChildVisibility,
    element_scroll: HashMap<NodeId, [f64; 2]>,
    iframe_urls: HashMap<NodeId, String>,
    inline_sources: HashMap<NodeId, frames::InlineSource>,
    child_epochs: HashMap<NodeId, u64>,
    child_history: HashMap<NodeId, child_history::RenderHistory>,
    child_offsets: frame_scroll::Offsets,
    child_snapshots: frames::ChildSnapshots,
    inline_posts: HashMap<frames::InlineTarget, std::sync::Arc<embedded::EmbeddedResponse>>,
    forms: FormState,
    pointer_active: Option<NodeId>,
}

impl RenderRequest {
    /// Replace this request before it was painted, keeping what only it has.
    fn supersede_with(&mut self, next: RenderRequest) {
        let previous = std::mem::replace(self, next);
        self.icon_navigation = self.icon_navigation.or(previous.icon_navigation);
        for (node, offset) in previous.element_scroll {
            self.element_scroll.entry(node).or_insert(offset);
        }
    }
}

enum PageCmd {
    ProgressFrame { seq: u64, position: f64 },
    Render(RenderRequest),
    SelectStylesheetSet(Option<String>),
    #[cfg(feature = "media")]
    MediaClock(Vec<(NodeId, Option<media::ClockSample>)>, Vec<media::MediaResult>),
    #[cfg(feature = "media")]
    MediaResult(media::MediaResult),
    #[cfg(feature = "media")]
    SeekMediaControl(media::ControlSeek),
    FragmentUrl {
        previous_url: String,
        url: String,
        traversal: bool,
        position: Option<donnatella_js::HistoryPosition>,
        restoration: donnatella_js::HistoryScrollRestoration,
        offset: Option<[f64; 2]>,
        regions: Option<Arc<history_regions::ScrollRegions>>,
    },
    ChildFragmentUrl(NodeId, Arc<()>, child_history::Commit),
    ChildReloaded(Box<ChildReload>),
    NestedPostLoaded {
        node: NodeId,
        ticket: u64,
        token: Arc<()>,
        source: child_runtime::ParentPostSource,
        result: Result<Option<embedded::EmbeddedResponse>, &'static str>,
    },
    StaticDeclaration(NodeId, Arc<()>, frames::NestedFragment),
    ViewportScroll([f64; 2], Option<u64>),
    ChildViewportScroll(frame_scroll::Offsets),
    /// Run the page's handlers, then let the UI do what was not canceled.
    Activate(FormState, Activation, Instant),
    MouseMotion(u64, Option<mouse_motion::Motion>),
    AccessKey(FormState, char, Instant),
    SelectKey(NodeId, gtk4::gdk::Key, bool, bool, Instant),
    SelectText(Option<Box<FormState>>, NodeId, text_edit::Action, Option<Arc<AtomicBool>>),
    Clipboard(clipboard::Request, Instant),
    RequestDialogClose(NodeId, dialog_input::CloseRequest),
    DismissPopovers { hit: Option<NodeId>, top: NodeId },
    ClosePopover(NodeId),
    ChildInteraction(child_events::Target, child_events::Action, Instant),
    NestedInteraction(child_events::NestedTarget, child_events::Action, Instant, Option<u64>),
}

/// Handle to the thread that owns a page's scripts and live document.
struct LivePage {
    navigation: u64,
    sender: Sender<PageCmd>,
    focus: NativeFocus,
}

/// Stop a closed tab's page. Its widgets may keep `PageState` alive, so
/// dropping the tab alone would leave scripts running.
fn close_page(page: &Rc<RefCell<PageState>>) {
    let mut p = page.borrow_mut();
    p.live = None;
    p.navigation_seq += 1;
    p.html.clear();
    p.refresh_header = None;
    p.default_style = None;
    p.policy = Default::default();
    p.referrer_policy = None;
    p.image_preloads = Default::default();
}

fn render_request(page: &Rc<RefCell<PageState>>, width: f64, icon_navigation: Option<u64>) -> RenderRequest {
    let mut p = page.borrow_mut();
    let seq = p.render_seq.get() + 1;
    p.render_seq.set(seq);
    p.render_asked.set(Instant::now());
    p.repaint_waiting.set(false);
    if let Some(FrameDividerCapture::Top(drag)) = p.divider_drag.as_mut() { drag.generation = seq; }
    let mut visible_child_lazy_images = {
        let mut state = p.frames.lock().unwrap();
        state.generation = seq;
        lazy_images::child_visibility(&state)
    };
    let (iframe_urls, inline_sources, inline_posts, child_epochs, child_history, child_offsets, child_snapshots) = {
        let mut state = p.iframe_frames.lock().unwrap();
        state.generation = seq;
        visible_child_lazy_images.extend(lazy_images::child_visibility(&state));
        (state.urls.clone(), state.inline_sources.clone(), state.inline_posts.snapshot(), state.child_epochs.clone(), state.history.render_snapshot(), state.scroll_offsets(), state.child_snapshots())
    };
    RenderRequest {
        seq,
        width,
        vh: p.viewport_height.get(),
        dpr: p.device_pixel_ratio.get(),
        icon_navigation,
        visible_lazy_images: p.lazy_images.visible_requests.clone(),
        visible_lazy_iframes: p.lazy_iframes.visible_requests.clone(),
        visible_child_lazy_images,
        element_scroll: std::mem::take(&mut p.element_scroll_updates),
        iframe_urls,
        inline_sources,
        inline_posts,
        child_epochs,
        child_history,
        child_offsets,
        child_snapshots,
        forms: p.forms.clone(),
        pointer_active: p.range_pointer.as_ref().and_then(|pointer| pointer.active_element),
    }
}

/// Paint a page, starting its thread (parse, scripts, load events) if needed.
fn render_page(tab_id: usize, page: &Rc<RefCell<PageState>>, width: f64, icon_navigation: Option<u64>) {
    if {
        let page = page.borrow();
        page.html.is_empty() && page.refresh_header.is_none() && page.image_preloads.is_empty()
    } {
        return;
    }
    let mut request = render_request(page, width, icon_navigation);
    if let Some(live) = &page.borrow().live {
        match live.sender.send(PageCmd::Render(request)) {
            Ok(()) => return,
            // Restart if the previous worker is no longer available.
            Err(SendError(PageCmd::Render(returned))) => request = returned,
            Err(_) => return,
        }
    }
    let (sender, receiver) = channel();
    let focus = NativeFocus::default();
    let (url, html, ctype, resource_is_xhtml, character_encoding, refresh_header, default_style,
        referrer_policy, image_preloads, navigation, history_position, restoration, mut restore_element_scroll) = {
        let mut p = page.borrow_mut();
        let navigation = p.navigation_seq;
        p.live = Some(LivePage { navigation, sender, focus: focus.clone() });
        let resource_is_xhtml = p.history.current_resource_url().unwrap_or(&p.url).ends_with(".xhtml");
        (p.url.clone(), p.html.clone(), p.content_type.clone(), resource_is_xhtml, p.character_encoding,
            p.refresh_header.clone(), p.default_style.clone(), p.referrer_policy.clone(), p.image_preloads.clone(), navigation, p.history.position(), p.history.scroll_restoration(),
            p.restore_element_scroll.take())
    };
    // clone the shared caches out so the worker only moves Send types (Arc)
    let policy = page.borrow().policy.clone();
    let css_cache = page.borrow().css_cache.clone();
    let js_cache = page.borrow().js_cache.clone();
    let img_cache = page.borrow().img_cache.clone();
    let dom_slot = page.borrow().dom.clone();
    let tree_slot = page.borrow().tree.clone();
    let frame_state = page.borrow().frames.clone();
    let iframe_state = page.borrow().iframe_frames.clone();
    let visited_partition = page.borrow().visited_partition.clone();

    spawn_worker(move || {
        PAGE_POLICY.set(donnatella_net::ResourcePolicy::default().for_document(&url));
        // Subresource fetches in this render (CSS, fonts, images, scripts)
        // carry the page URL as Referer.
        donnatella_net::set_thread_referer(Some(url.clone()).filter(|u| {
            donnatella_net::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https"))
        }));
        eprintln!("[donnatella] render tab={} phase=parse bytes={}", tab_id, html.len());
        let try_xml = ctype.to_ascii_lowercase().contains("xml")
            || resource_is_xhtml
            || html.trim_start().starts_with("<?xml");
        let scripting = SCRIPTING_ENABLED.load(Ordering::Relaxed) && policy.scripts_allowed();
        let mut doc = xml_document::parse(&html, &url, &ctype, try_xml)
            .unwrap_or_else(|| donnatella_html::parse_document_with_scripting(&html, scripting));
        doc.scripting_enabled &= scripting;
        let RenderRequest { seq, width, vh, dpr, icon_navigation, forms, .. } = &request;
        let (seq, width, vh, dpr, icon_navigation) = (*seq, *width, *vh, *dpr, *icon_navigation);
        let frameset = frames::frameset(&doc);
        let fallback = frameset.and_then(|container| frames::noframes(&doc, container));
        let use_frameset = vh > 0.0 && frameset.is_some()
            && (fallback.is_none()
                || frames::frame_slots(&doc, width, vh).is_some_and(|slots| !slots.is_empty()));
        let fallback_html = frameset.zip(fallback).filter(|_| !use_frameset)
            .and_then(|(container, fallback)| frames::activate_noframes(&mut doc, container, fallback));
        doc.character_encoding = character_encoding;
        doc.initialize_preferred_stylesheet_set(default_style);
        doc.set_referrer_metadata(referrer_policy, None);
        doc.set_policy(policy);
        doc.apply_meta_policy();
        let _document_policy = DocumentPolicy::with_csp(&doc.policy);
        // The speculative response cache is keyed only by URL. A script,
        // font and stylesheet at the same URL need independent CSP checks.
        let speculative = !doc.policy.active();
        let image_client = donnatella_net::Client {
            policy: PAGE_POLICY.with_borrow(Clone::clone).destination("img-src"),
            // Browsers send an image-specific Accept; some CDNs negotiate on it.
            accept: Some("image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8".to_string()),
            ..page_client()
        };
        let object_wake: embedded::ObjectWake = Arc::new(move || {
            inbox().lock().unwrap().push(InboxMsg::Rerender { tab_id, navigation });
        });
        let mut children = child_runtime::ChildDocuments::with_image_client(image_client.clone());
        let image_client = donnatella_net::Client {
            referrer_policy: doc.referrer_policy().and_then(donnatella_net::ReferrerPolicy::parse).unwrap_or_default(),
            ..image_client
        };
        children.set_object_wake(object_wake.clone());
        let mut object_cache = embedded::ObjectResourceCache::default();
        let mut restored_object_loads = HashMap::<NodeId, Arc<()>>::new();
        doc.set_url(Some(url.clone()));
        fragment::activate_declared_object(&mut doc, &url);
        if icon_navigation.is_none() {
            doc.take_details_toggles();
            forms.apply_disclosures(&mut doc);
            doc.take_details_toggles();
        } else {
            forms.apply_disclosures(&mut doc);
        }
        eprintln!("[donnatella] render tab={} phase=parsed", tab_id);

        // Load what the document refers to in parallel while scripts run.
        let page_referer = Some(url.clone()).filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        let show_early = move |paint: early_paint::EarlyPaint| {
            eprintln!("[donnatella] render tab={} phase=early {}x{}", tab_id, paint.width, paint.height);
            inbox().lock().unwrap().push(InboxMsg::EarlyPaint { tab_id, navigation, paint });
        };
        let (early_painter, image_reports) = early_paint::Painter::new(show_early);
        let module_origin = page_referer.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
        let image_origin = module_origin.clone();
        let image_opaque = doc.policy.sandboxed_origin();
        let prefetch = Rc::new(prefetch::Prefetch::new(page_referer, {
            let image_reports = image_reports.clone();
            move |url| {
                let response = fetch_url(url);
                if let Some(response) = &response {
                    image_reports.report_response(url, response);
                }
                response
            }
        }, {
            let origin = module_origin.clone();
            move |url| {
                let url = donnatella_net::Url::parse(url).ok()?;
                donnatella_net::fetch_cors_with(
                    &page_client(), &url, origin.as_ref(), donnatella_net::CorsMode::Anonymous, false,
                ).ok()
            }
        }, {
            let client = image_client.clone();
            let origin = image_origin.clone();
            let image_reports = image_reports.clone();
            move |url, options| {
                let resource = donnatella_render::fetch_image_request(&client, url, false, origin.as_ref(), image_opaque, options);
                image_reports.report(url, options, resource.as_ref().map(|resource| resource.image.clone()));
                resource
            }
        }));
        let initial_viewport = donnatella_render::ImageViewport {
            width, height: (vh > 0.0).then_some(vh), device_pixel_ratio: dpr,
        };
        let header_images = image_preloads.requests(&doc, initial_viewport);
        prefetch.request_image_sources(header_images.iter().cloned());
        if !use_frameset {
            let sheets = donnatella_render::author_sheets(&doc).into_iter().filter_map(|(_, sheet)| match sheet {
                donnatella_render::AuthorSheet::Linked { url, cors: None, .. } => Some(url),
                _ => None,
            });
            if speculative {
                prefetch.request_responses(sheets.chain(donnatella_js::document_script_urls(&doc)));
            }
            if let Some(origin) = module_origin.as_ref().filter(|_| speculative) {
                prefetch.request_modules(donnatella_js::document_module_urls(&doc).into_iter().filter(|url| {
                    donnatella_net::Url::parse(url).is_ok_and(|url| origin.same_http_origin(&url))
                }));
            }
            let mut images: Vec<_> = donnatella_render::select_image_sources(&doc, initial_viewport).into_iter()
                .filter(|&(node, _)| !doc.get_attribute(node, "loading").is_some_and(|v| v.eq_ignore_ascii_case("lazy")))
                .collect();
            images.sort_unstable_by_key(|&(node, _)| node);
            let preloads = donnatella_render::image_preloads(&doc, initial_viewport).into_iter().map(|(_, url)| url);
            prefetch.request_image_sources(preloads);
            prefetch.request_image_sources(images.into_iter().map(|(_, image)| (image.url, image.options)));
        }

        // Stylesheets the early paint has loaded, for the script engine to take.
        let early_sheets = Rc::new(RefCell::new(HashMap::new()));
        let load_stylesheet = {
            let (page_url, prefetch) = (url.clone(), prefetch.clone());
            move |url: &str, cors: Option<donnatella_net::CorsMode>, opaque: bool| {
                let resource = if cors.is_none() && !opaque {
                    prefetch.response(url).map(|response| {
                        response.and_then(|response| donnatella_render::stylesheet_resource(&page_url, response))
                    })
                } else { None }.unwrap_or_else(|| embedded::fetch_stylesheet(&page_url, url, cors, opaque));
                if resource.is_none() {
                    eprintln!("[donnatella] css fetch {url} failed");
                }
                resource
            }
        };
        // Rebuilt only when the page's fonts change: it caches measurements.
        let mut page_metrics = None;
        let mut page_styler = donnatella_layout::PageStyler::default();
        let mut visible_lazy_images = HashMap::new();
        if !use_frameset && icon_navigation.is_some() && early_paint::is_useful(&doc) {
            let viewport = donnatella_render::ImageViewport {
                width, height: (vh > 0.0).then_some(vh), device_pixel_ratio: dpr,
            };
            let metrics = &*page_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
            let opaque = doc.policy.sandboxed_origin();
            let snapshot = early_paint::Snapshot::new(&doc, viewport, metrics, &|url, cors| {
                early_sheets.borrow_mut().entry((url.to_owned(), cors, opaque)).or_insert_with(|| load_stylesheet(url, cors, opaque))
                    .clone()
            });
            if let Some(mut paint) = snapshot.paint(metrics, &Default::default()) {
                visible_lazy_images = std::mem::take(&mut paint.visible_lazy_images);
                prefetch.request_image_sources(visible_lazy_images.iter().map(|(&node, url)| (url.clone(), snapshot.image_options(node))));
                show_early(paint);
            }
            if speculative { prefetch.request_responses(snapshot.background_urls()); }
            early_painter.start(snapshot);
        }

        // Keep the speculative tree for early paint and build the live tree
        // with a parser that can pause at scripts and accept document.write.
        let restored_disclosures = forms.disclosure_open.clone();
        let reconstructed = icon_navigation.is_none();
        let parser = live_html::start(fallback_html.as_deref().unwrap_or(&html), &mut doc, move |doc, first_node| {
            form_state::apply_disclosures_from(doc, &restored_disclosures, first_node);
            if reconstructed {
                doc.discard_details_toggles_from(first_node);
            }
        });

        // ECMAScript; external scripts are cached per page as well
        let script_prefetch = prefetch.clone();
        let script_wait = Rc::new(Cell::new(Duration::ZERO));
        let script_waited = script_wait.clone();
        let mut engine = match donnatella_js::JsEngine::with_storage(doc, None, Some(store())) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("[donnatella] js init error: {}", e);
                return;
            }
        };
        engine.set_policy_script_loader(Rc::new(move |u: &str, policy| {
            if let Some((_, resource)) = js_cache
                .lock()
                .unwrap()
                .iter()
                .find(|(k, _)| !policy.active() && k == u)
            {
                return Some(resource.clone());
            }
            let asked = Instant::now();
            let response = if policy.active() {
                let mut client = page_client();
                client.policy = client.policy.with_csp(policy).destination("script-src-elem");
                donnatella_net::fetch_with(&client, u).ok()
            } else {
                script_prefetch.response(u).unwrap_or_else(|| fetch_kind(u, "script-src-elem"))
            };
            script_waited.set(script_waited.get() + asked.elapsed());
            let response = response.filter(|response| (200..300).contains(&response.status))?;
            let reusable = !policy.active() && !response.disallows_unvalidated_reuse();
            let resource = donnatella_js::ScriptResource::from(response);
            if reusable {
                js_cache.lock().unwrap().push((u.to_string(), resource.clone()));
            }
            Some(resource)
        }));
        let mut script_client = page_client();
        script_client.policy = script_client.policy.destination("script-src-elem");
        engine.set_script_cors_client(script_client);
        let module_prefetch = prefetch.clone();
        engine.set_module_prefetch(Rc::new(move |url| {
            module_prefetch.module(url).map(|response| {
                response.filter(|response| (200..300).contains(&response.status)).map(Into::into)
            })
        }));
        engine.publish_focus_to(focus);
        let _ = engine.set_child_history_position(&history_position, false);
        engine.set_tab_history_scroll_restoration(restoration);
        eprintln!("[donnatella] render tab={} phase=js", tab_id);
        engine.set_stylesheet_request_loader(Rc::new(move |url, cors, opaque| {
            let early = early_sheets.borrow_mut().remove(&(url.to_owned(), cors, opaque));
            early.unwrap_or_else(|| load_stylesheet(url, cors, opaque))
        }));
        let script_actions = Rc::new(ScriptActions::default());
        let link_policy = page_runtime::LinkPolicy::from_document(&engine.host.doc.borrow());
        script_actions.attach(&engine, true, link_policy);
        engine.set_viewport(width, (vh > 0.0).then_some(vh));
        engine.set_device_pixel_ratio(dpr);
        engine.set_requester(donnatella_js::network_requester(page_client()));
        #[cfg(feature = "media")]
        engine.enable_native_media();
        engine.enable_declarative_refresh(refresh_header.as_deref());
        let viewport = donnatella_render::ImageViewport {
            width,
            height: (vh > 0.0).then_some(vh),
            device_pixel_ratio: dpr,
        };
        engine.enable_lazy_image_loading(viewport);
        engine.set_visible_lazy_images(visible_lazy_images);
        let streamed_html = parser.is_some();
        let script_result = match parser {
            Some(parser) => engine.run_html_parser(parser),
            None => engine.run_document_scripts(),
        };
        if let Err(e) = script_result {
            eprintln!("[donnatella] script error: {}", e);
        }
        let use_frameset = if streamed_html && fallback_html.is_none() {
            vh > 0.0 && frames::frameset(&engine.host.doc.borrow()).is_some()
        } else {
            use_frameset
        };
        if icon_navigation.is_some() {
            let _ = engine.reveal_fragment_ancestors(&url);
        }
        // forward console output / uncaught exceptions to the devtools panel
        for m in engine.host.take_console() {
            devtools::console_inbox().lock().unwrap().push(m);
        }
        // Give initial iframe timers a turn before draining chained root timers.
        engine.for_each_initial_frame(|frame| { let _ = frame.pump_timers(); });
        // run chained zero-delay timers too (e.g. jQuery's ready callback)
        let _ = engine.pump_timers_until_quiet(50);
        eprintln!("[donnatella] render tab={} phase=scripts done waited={:.2?}", tab_id, script_wait.get());
        let allow_file_images = donnatella_net::Url::parse(&url).is_ok_and(|url| url.scheme() == "file");
        let load_image = |url: &str, options| {
            if !allow_file_images && donnatella_net::Url::parse(url).ok()?.scheme() == "file" {
                return None;
            }
            let mut cache = img_cache.lock().unwrap();
            cache.entry((url.to_owned(), options)).or_insert_with(|| {
                prefetch.image(url, options).unwrap_or_else(|| {
                    let resource = donnatella_render::fetch_image_request(&image_client, url, allow_file_images, image_origin.as_ref(), image_opaque, options);
                    image_reports.report(url, options, resource.as_ref().map(|resource| resource.image.clone()));
                    resource
                })
            }).clone()
        };
        let image_loader = |url: &str| load_image(url, Default::default()).map(|resource| resource.image);
        // From here on, paint and answer the user while scripts are busy.
        engine.set_task_slice(Duration::from_millis(100));
        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "DOMContentLoaded");
        for (url, options) in header_images {
            let _ = load_image(&url, options);
        }
        let _ = engine.pump_selected_image_tasks(viewport, &load_image);
        let _ = engine.pump_stylesheet_tasks();
        let mut window_loaded = false;
        if use_frameset {
            let mut frame_loads = frame_loading::FrameLoads::default();
            let mut previous_size = (viewport.width, viewport.height);
            'frameset: loop {
                let viewport = donnatella_render::ImageViewport {
                    width: request.width,
                    height: (request.vh > 0.0).then_some(request.vh),
                    device_pixel_ratio: request.dpr,
                };
                engine.set_viewport(viewport.width, viewport.height);
                engine.set_frameset_track_overrides(&frame_state.lock().unwrap().track_overrides);
                engine.set_device_pixel_ratio(viewport.device_pixel_ratio);
                let size = (viewport.width, viewport.height);
                if previous_size != size {
                    previous_size = size;
                    let _ = engine.dispatch_viewport_resize();
                }
                pump_page_frame(&mut engine, tab_id, navigation, &dom_slot);
                let _ = engine.pump_selected_image_tasks(viewport, &load_image);
                children.set_visible_images(request.dpr, request.visible_child_lazy_images.clone());
                let mut load_repaints = 0;
                loop {
                    engine.take_dirty();
                    let doc = engine.host.doc.borrow().clone();
                    if frames::frameset(&doc).is_none() {
                        break 'frameset;
                    }
                    frame_loads.begin_pass(&doc, HashMap::new());
                    if !render_frameset(tab_id, request.seq, &doc, request.width, request.vh,
                        &frame_state, &dom_slot, &tree_slot, &mut children, &mut engine, &mut frame_loads)
                    {
                        break;
                    }
                    dispatch_frame_loads(&mut engine, &mut frame_loads);
                    if !frame_loads.window_loaded && !frame_loads.child_load_pending {
                        if engine.host.dirty.get() && load_repaints < 16 {
                            load_repaints += 1;
                            continue;
                        }
                        finish_page_load(&mut engine, viewport, &load_image);
                        frame_loads.window_loaded = true;
                    }
                    break;
                }
                let focus = frames::Focus::Frameset;
                report_child_navigations(tab_id, navigation, &mut engine, &frame_state, &mut children, focus);
                report(&mut engine, tab_id, navigation);
                report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                let mut repaint_requested = engine.take_dirty();
                if repaint_requested {
                    inbox().lock().unwrap().push(InboxMsg::Rerender { tab_id, navigation });
                }
                let mut marquee_metrics = None;
                loop {
                    let child_frame = children.next_marquee_frame()
                        .map(|next| next.saturating_duration_since(Instant::now()));
                    let wait = engine.next_timer_delay().into_iter()
                        .chain(children.next_timer_delay(Some(&mut engine)))
                        .chain(child_frame)
                        .chain(engine.has_animation_frames().then_some(Duration::from_millis(16)))
                        .min().map(|delay| delay.max(Duration::from_millis(10)));
                    let command = match wait {
                        Some(wait) => receiver.recv_timeout(wait),
                        None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    let mut dirty = false;
                    match command {
                        Ok(PageCmd::Render(next)) => { request = next; break; }
                        Ok(PageCmd::ProgressFrame { seq, position }) => {
                            progress_animation::paint(tab_id, seq, &frame_state, position,
                                marquee_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new));
                            continue;
                        }
                        Ok(PageCmd::SelectStylesheetSet(title)) => {
                            dirty = engine.select_stylesheet_set(title);
                        }
                        Ok(PageCmd::FragmentUrl { previous_url, url, traversal, position, restoration, offset, regions }) => {
                            if let Some(position) = position {
                                let _ = engine.set_child_history_position(&position, false);
                                engine.set_tab_history_scroll_restoration(restoration);
                            }
                            fragment::commit_tab_fragment(&mut engine, &previous_url, &url, traversal, offset,
                            regions.as_deref().map(|regions| (regions, navigation)));
                        }
                        Ok(PageCmd::ChildFragmentUrl(node, token, change)) => {
                            dirty = commit_child_fragment(tab_id, navigation, &mut engine, &frame_state, &mut children,
                                focus(node), token, change);
                        }
                        Ok(PageCmd::ChildReloaded(reload)) => {
                            dirty = finish_child_reload(&engine.host.doc.borrow(), &frame_state, *reload);
                        }
                        Ok(PageCmd::NestedPostLoaded { node, ticket, token, source, result }) => {
                            report_nested_post(tab_id, navigation, focus(node), ticket, token, source, result,
                                &mut engine, &frame_state, &mut children);
                        }
                        Ok(PageCmd::StaticDeclaration(node, token, fragment)) => {
                            dirty = activate_static_declaration(&mut engine, &frame_state, &mut children, node, &token, &fragment);
                        }
                        Ok(PageCmd::Activate(..) | PageCmd::MouseMotion(..) | PageCmd::AccessKey(..) | PageCmd::SelectKey(..) | PageCmd::SelectText(..) | PageCmd::Clipboard(..) | PageCmd::RequestDialogClose(..) | PageCmd::DismissPopovers { .. } | PageCmd::ClosePopover(..)) => {}
                        Ok(PageCmd::ViewportScroll(..)) => {}
                        Ok(PageCmd::ChildViewportScroll(offsets)) => children.sync_viewport_offsets(offsets, Some(&mut engine)),
                        #[cfg(feature = "media")]
                        Ok(PageCmd::MediaClock(..) | PageCmd::MediaResult(..) | PageCmd::SeekMediaControl(..)) => {}
                        Ok(PageCmd::ChildInteraction(target, action, input_time)) => {
                            dispatch_child_interaction(tab_id, navigation, &mut engine, &frame_state, &mut children, target, action, input_time);
                        }
                        Ok(PageCmd::NestedInteraction(target, action, time, pointer)) => {
                            dirty = dispatch_nested_interaction(tab_id, navigation, &mut engine, &frame_state,
                                &mut children, target, action, time, pointer);
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            let now = Instant::now();
                            if children.next_marquee_frame().is_some_and(|due| now >= due) {
                                let updates = children.sample_marquees(now, Some(&mut engine));
                                if !updates.is_empty() {
                                    repaint_marquees(tab_id, request.seq, &frame_state, None, &updates,
                                        marquee_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new));
                                    let painted = Instant::now();
                                    children.delay_marquee_frames(painted + painted.duration_since(now));
                                }
                            }
                            pump_page_frame(&mut engine, tab_id, navigation, &dom_slot);
                            let _ = engine.pump_timers();
                            let _ = engine.pump_selected_image_tasks(viewport, &load_image);
                            dirty = children.pump_timers(Some(&mut engine));
                            report_child_navigations(tab_id, navigation, &mut engine, &frame_state, &mut children, focus);
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    report(&mut engine, tab_id, navigation);
                    report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                    if (engine.take_dirty() || dirty) && !repaint_requested {
                        repaint_requested = true;
                        inbox().lock().unwrap().push(InboxMsg::Rerender { tab_id, navigation });
                    }
                }
            }
            window_loaded = frame_loads.window_loaded;
            children.retain(|_| false);
            let mut state = frame_state.lock().unwrap();
            let generation = state.generation;
            *state = frames::FrameState::default();
            state.generation = generation;
        }
        let mut iframe_loads = frame_loading::FrameLoads::default();
        iframe_loads.window_loaded = window_loaded;
        for m in engine.host.take_console() {
            devtools::console_inbox().lock().unwrap().push(m);
        }
        let mut live = LiveForms::default();
        let mut listbox_keys = listbox_input::Keys::default();
        // fetched once per page, not on every keystroke
        let resources = RefCell::new(HashMap::<String, Option<Vec<u8>>>::new());
        let resource = |u: &str| {
            resources.borrow_mut().entry(u.to_owned())
                .or_insert_with(|| prefetch.response(u).unwrap_or_else(|| {
                    embedded::allowed_from(&url, u).then(|| fetch_kind(u, "img-src")).flatten()
                }).map(|r| r.body))
                .clone()
        };
        let mut installed_fonts = Vec::new();
        // Showing the early paint can resize the viewport. Render once, for
        // the newest size, and handle everything else in order after that.
        let mut backlog = VecDeque::new();
        while let Ok(command) = receiver.try_recv() {
            match command {
                PageCmd::Render(next) => request.supersede_with(next),
                other => backlog.push_back(other),
            }
        }
        let mut pending = Some(request);
        // A render request can be queued before the worker clears the old instance.
        let mut restarted_objects = HashMap::new();
        let mut size = (width, vh);
        let mut viewport = viewport;
        const FRAME_INTERVAL: Duration = Duration::from_millis(16);
        let mut frame_due = Instant::now() + FRAME_INTERVAL;
        let mut marquees = marquee_animation::Animations::default();
        let mut shown = seq;
        let mut load_repaints = 0;
        let mut mouse = mouse_motion::State::default();
        let mut passes_began = Instant::now();
        // a script changed the page and a repaint has not been asked for yet
        let mut repaint = false;
        #[cfg(feature = "media")]
        let mut captions = LiveCaptions::default();
        let mut asked = Instant::now();
        // The least time between two such repaints. Large pages get fewer, so
        // that painting does not hold up the scripts that are still loading.
        const REPAINT_INTERVAL: Duration = Duration::from_millis(250);
        let mut repaint_interval = REPAINT_INTERVAL;
        let repaint_delay = |engine: &JsEngine, loads: &frame_loading::FrameLoads, interval| {
            // Starting a frame's navigation can let scripts make progress.
            // A slow earlier pass should not hold it behind expensive painting.
            if interval > REPAINT_INTERVAL && loads.has_unstarted_eager_iframe(&engine.host.doc.borrow()) {
                REPAINT_INTERVAL
            } else {
                interval
            }
        };
        // Async scripts, often large ones for analytics, and load handlers run
        // once the page can be seen, between the user's actions.
        let mut finishing = false;
        engine.take_dirty();
        'page: loop {
        let request = match pending.take() {
            Some(request) => request,
            None => {
                if finishing && backlog.is_empty() {
                    match receiver.try_recv() {
                        Ok(command) => backlog.push_back(command),
                        Err(TryRecvError::Disconnected) => return,
                        Err(TryRecvError::Empty) => {
                            if !engine.run_async_script().unwrap_or(true) {
                                finish_page_load(&mut engine, viewport, &load_image);
                                iframe_loads.window_loaded = true;
                                finishing = false;
                                repaint = true;
                                eprintln!("[donnatella] render tab={} phase=loaded", tab_id);
                            }
                            report(&mut engine, tab_id, navigation);
                            report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                            repaint |= engine.take_dirty();
                            if repaint && asked.elapsed() >= repaint_interval {
                                repaint = false;
                                asked = Instant::now();
                                inbox().lock().unwrap().push(InboxMsg::Rerender { tab_id, navigation });
                            }
                            continue;
                        }
                    }
                }
                let mut wait = engine.next_timer_delay().into_iter().chain(children.next_timer_delay(Some(&mut engine)))
                    .min().map(|d| d.max(Duration::from_millis(10)));
                if engine.has_animation_frames() {
                    let due = frame_due.saturating_duration_since(Instant::now());
                    wait = Some(wait.map_or(due, |wait| wait.min(due)));
                }
                if let Some(next) = marquees.next_frame().into_iter().chain(children.next_marquee_frame()).min() {
                    let due = next.saturating_duration_since(Instant::now());
                    wait = Some(wait.map_or(due, |wait| wait.min(due)));
                }
                if repaint {
                    let interval = repaint_delay(&engine, &iframe_loads, repaint_interval);
                    let due = interval.saturating_sub(asked.elapsed());
                    wait = Some(wait.map_or(due, |wait| wait.min(due)));
                }
                let command = match (backlog.pop_front(), wait) {
                    (Some(command), _) => Ok(command),
                    (None, Some(wait)) => receiver.recv_timeout(wait),
                    (None, None) => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match command {
                    Ok(PageCmd::Render(request)) => request,
                    Ok(PageCmd::ProgressFrame { seq, position }) => {
                        progress_animation::paint(tab_id, seq, &iframe_state, position,
                            page_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new));
                        continue;
                    }
                    Ok(PageCmd::SelectStylesheetSet(title)) => {
                        repaint |= engine.select_stylesheet_set(title);
                        continue;
                    }
                    #[cfg(feature = "media")]
                    Ok(PageCmd::SeekMediaControl(action)) => {
                        let request = action.request;
                        let valid = {
                            let doc = engine.host.doc.borrow();
                            doc.dialog_allows_interaction(request.node)
                                && form_state::disclosure_visible(&doc, request.node)
                                && request.current(&doc).is_some_and(|request| request.controls)
                        };
                        if valid {
                            let seek = engine.begin_native_media_seek(request.node, action.seconds);
                            inbox().lock().unwrap().push(InboxMsg::NativeSeek { tab_id, navigation, request, seek });
                            let _ = engine.pump_timers();
                            report(&mut engine, tab_id, navigation);
                            report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                            repaint |= engine.take_dirty();
                        }
                        continue;
                    }
                    #[cfg(feature = "media")]
                    Ok(PageCmd::MediaResult(result)) => {
                        finish_media_command(&mut engine, result);
                        let _ = engine.pump_timers();
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    #[cfg(feature = "media")]
                    Ok(PageCmd::MediaClock(changes, results)) => {
                        // Settle promises before dispatching playing listeners.
                        for result in results {
                            finish_media_command(&mut engine, result);
                        }
                        for (node, sample) in changes {
                            captions.update_clock(&mut engine, node, sample, tab_id, navigation);
                        }
                        let _ = engine.pump_timers();
                        captions.publish(&mut engine, tab_id, navigation);
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    Ok(PageCmd::FragmentUrl { previous_url, url, traversal, position, restoration, offset, regions }) => {
                        if let Some(position) = position {
                            let _ = engine.set_child_history_position(&position, false);
                            engine.set_tab_history_scroll_restoration(restoration);
                        }
                        if let Some(node) = fragment::commit_tab_fragment(&mut engine, &previous_url, &url, traversal, offset,
                            regions.as_deref().map(|regions| (regions, navigation))) {
                            let doc = engine.host.doc.borrow();
                            let epoch = iframe_state.lock().unwrap().restart_inline_object(&doc, node);
                            object_cache.restart(node, epoch);
                            restarted_objects.insert(node, epoch);
                        }
                        *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        continue;
                    }
                    Ok(PageCmd::ViewportScroll(offset, revision)) => {
                        engine.sync_viewport_scroll(offset, revision);
                        continue;
                    }
                    Ok(PageCmd::ChildViewportScroll(offsets)) => {
                        children.sync_viewport_offsets(offsets, Some(&mut engine));
                        continue;
                    }
                    Ok(PageCmd::ChildFragmentUrl(node, token, change)) => {
                        repaint |= commit_child_fragment(tab_id, navigation, &mut engine, &iframe_state,
                            &mut children, frames::Focus::Inline(node), token, change);
                        repaint |= engine.host.dirty.get();
                        continue;
                    }
                    Ok(PageCmd::ChildReloaded(reload)) => {
                        repaint |= finish_child_reload(&engine.host.doc.borrow(), &iframe_state, *reload);
                        continue;
                    }
                    Ok(PageCmd::NestedPostLoaded { node, ticket, token, source, result }) => {
                        report_nested_post(tab_id, navigation, frames::Focus::Inline(node), ticket, token, source, result,
                            &mut engine, &iframe_state, &mut children);
                        continue;
                    }
                    Ok(PageCmd::StaticDeclaration(node, token, fragment)) => {
                        repaint |= activate_static_declaration(&mut engine, &iframe_state, &mut children, node, &token, &fragment);
                        continue;
                    }
                    Ok(PageCmd::AccessKey(forms, key, time)) => {
                        live.apply(&mut engine, &forms);
                        let previous_focus = engine.focused_node();
                        engine.activate_access_key(key, time);
                        let _ = engine.pump_timers();
                        *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                        let node = engine.focused_node();
                        if node != previous_focus {
                            inbox().lock().unwrap().push(InboxMsg::FormFocus { tab_id, navigation, previous: None, node });
                        }
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint_interval = REPAINT_INTERVAL;
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    Ok(PageCmd::SelectKey(select, key, shift, control, time)) => {
                        let focused_select = {
                            let doc = engine.host.doc.borrow();
                            doc.open_select_picker().or_else(|| {
                                engine.focused_node().and_then(|node| listbox_input::focus_owner(&doc, node))
                            })
                        };
                        if focused_select == Some(select) && listbox_keys.interact(
                            &mut engine, select, key, shift, control, time,
                        ) {
                            repaint_interval = REPAINT_INTERVAL;
                            let _ = engine.pump_timers();
                            *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                            report(&mut engine, tab_id, navigation);
                            report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                            repaint |= engine.take_dirty();
                        }
                        continue;
                    }
                    Ok(PageCmd::MouseMotion(sequence, motion)) => {
                        if mouse.dispatch(&mut engine, motion.as_ref()) {
                            if engine.take_dirty() {
                                *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                                repaint = true;
                            }
                            report(&mut engine, tab_id, navigation);
                            report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        }
                        let resolved = mouse.cursor(&engine, motion.as_ref(), &resource);
                        if motion.is_some_and(|motion| motion.map.is_some()) {
                            inbox().lock().unwrap().push(InboxMsg::ImageMapCursor {
                                tab_id, navigation, motion: sequence, resolved,
                            });
                        }
                        continue;
                    }
                    Ok(PageCmd::Activate(forms, activation, input_time)) => {
                        // show what the user's action did without delay
                        repaint_interval = REPAINT_INTERVAL;
                        live.apply(&mut engine, &forms);
                        let text_target = match &activation {
                            Activation::KeyDown { path, key, shift, control } => {
                                let doc = engine.host.doc.borrow();
                                path_to_node(&doc, path).and_then(|node| {
                                    page_runtime::text_key_action(&doc, node, *key, *shift, *control).map(|action| (node, action))
                                })
                            }
                            _ => None,
                        };
                        let listbox_handled = if let Activation::KeyDown { path, key, shift, control } = &activation {
                            let select = {
                                let doc = engine.host.doc.borrow();
                                path_to_node(&doc, path).filter(|&node| doc.is_html_element(node, "select"))
                            };
                            select.is_some_and(|select| listbox_keys.interact(
                                &mut engine, select, *key, *shift, *control, input_time,
                            ))
                        } else {
                            false
                        };
                        let previous_focus = engine.focused_node();
                        let activated = if listbox_handled {
                            page_runtime::ActivationOutcome::default()
                        } else {
                            page_runtime::activate_at_with_outcome(&mut engine, &activation, input_time)
                        };
                        if let Activation::FormMouseButton { text: Some(text), .. } = &activation {
                            if !activated.canceled && engine.focused_node() == Some(text.control)
                                && live.edit_text(&mut engine, text.control, text_edit::Action::Place(text.offset)).is_some()
                            {
                                text.accepted.store(true, Ordering::Release);
                            }
                        }
                        let canceled = activated.canceled;
                        let text_key = match &activation {
                            _ if listbox_handled => Some(false),
                            Activation::KeyDown { path, key, shift, control } if !canceled => {
                                text_target.map(|(node, action)| {
                                    let geometry = if matches!(action, text_edit::Action::Vertical { .. }
                                        | text_edit::Action::Home { .. } | text_edit::Action::End { .. })
                                    {
                                        tree_slot.lock().unwrap().as_ref()
                                            .and_then(|tree| control_box(&tree.root, node))
                                            .and_then(donnatella_render::TextareaGeometry::from_box)
                                    } else { None };
                                    let changed = live.edit_text_key(&mut engine, node, action, geometry).unwrap_or(false);
                                    if path_to_node(&engine.host.doc.borrow(), path) == Some(node) {
                                        let release = Activation::KeyUp { path: path.clone(), key: *key, shift: *shift, control: *control };
                                        page_runtime::activate_at(&mut engine, &release, input_time);
                                    }
                                    changed
                                })
                            }
                            _ => None,
                        };
                        let base_listbox = match activation {
                            Activation::Click { hit, .. } if !canceled => {
                                let select = {
                                    let doc = engine.host.doc.borrow();
                                    page_runtime::click_control(&doc, hit, activated.label_control)
                                        .filter(|&node| doc.is_html_element(node, "select"))
                                };
                                select.map(|node| {
                                    let base = engine.is_base_select_listbox(node);
                                    if base && activated.label_control.is_none() {
                                        listbox_input::focus_hit(&mut engine, node, hit);
                                    }
                                    base
                                })
                            }
                            _ => None,
                        };
                        let submission = if canceled {
                            None
                        } else {
                            activated.submission.and_then(|(form, button)| {
                                let submitter = button.map(|node| Submitter::from_document(&engine.host.doc.borrow(), node));
                                let focus = if matches!(activation, Activation::ImplicitSubmit { .. } | Activation::Click { form_mouse_release: Some(_), .. }) {
                                    None
                                } else {
                                    button
                                };
                                native_submission_action(&mut engine, form, submitter).map(|action| (focus, action))
                            })
                        };
                        let _ = engine.pump_timers();
                        #[cfg(feature = "media")]
                        captions.publish(&mut engine, tab_id, navigation);
                        // the default action reads the document the handlers left
                        *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                        if matches!(activation, Activation::FormMouseButton { .. } | Activation::Click { form_mouse_release: Some(_), .. }) {
                            let node = engine.focused_node();
                            if previous_focus != node {
                                inbox().lock().unwrap().push(InboxMsg::FormFocus {
                                    tab_id, navigation, previous: previous_focus, node,
                                });
                            }
                        }
                        report(&mut engine, tab_id, navigation);
                        let picker = report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        let canceled = canceled || picker.is_some_and(|node| {
                            page_runtime::picker_is_default_target(&engine.host.doc.borrow(), &activation, activated.label_control, node)
                        });
                        inbox().lock().unwrap().push(InboxMsg::Activated {
                            tab_id, navigation, activation, canceled, base_listbox,
                            label_control: activated.label_control,
                            checkable_default: activated.checkable_default, picker_focus: activated.picker_focus,
                            text_key, submission,
                        });
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    Ok(PageCmd::Clipboard(request, input_time)) => {
                        clipboard::run(&mut engine, &mut live, request, input_time);
                        let _ = engine.pump_timers();
                        *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    Ok(PageCmd::SelectText(forms, node, action, accepted)) => {
                        if accepted.is_some_and(|accepted| !accepted.load(Ordering::Acquire)) { continue; }
                        if let Some(forms) = forms { live.apply(&mut engine, &forms); }
                        if engine.focused_node() != Some(node) { continue; }
                        live.edit_text(&mut engine, node, action);
                        let _ = engine.pump_timers();
                        *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    Ok(PageCmd::RequestDialogClose(dialog, reason)) => {
                        if reason.allowed(&engine.host.doc.borrow(), dialog) {
                            let _ = engine.request_dialog_close(dialog);
                            let _ = engine.pump_timers();
                            #[cfg(feature = "media")]
                            captions.publish(&mut engine, tab_id, navigation);
                            *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                            report(&mut engine, tab_id, navigation);
                            report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                            repaint |= engine.take_dirty();
                        }
                        continue;
                    }
                    Ok(command @ (PageCmd::DismissPopovers { .. } | PageCmd::ClosePopover(_))) => {
                        let top = engine.host.doc.borrow().top_dismissible_popover();
                        match command {
                            PageCmd::DismissPopovers { hit, top: expected } if top == Some(expected) => {
                                let _ = engine.dismiss_popovers_at(hit);
                            }
                            PageCmd::ClosePopover(expected) if top == Some(expected) => {
                                let _ = engine.request_popover_close();
                            }
                            _ => continue,
                        }
                        let _ = engine.pump_timers();
                        *dom_slot.lock().unwrap() = (shown, Some(engine.host.doc.borrow().clone()));
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= engine.take_dirty();
                        continue;
                    }
                    Ok(PageCmd::ChildInteraction(target, action, input_time)) => {
                        dispatch_child_interaction(tab_id, navigation, &mut engine,
                            &iframe_state, &mut children, target, action, input_time);
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= engine.host.dirty.get();
                        continue;
                    }
                    Ok(PageCmd::NestedInteraction(target, action, time, pointer)) => {
                        repaint |= dispatch_nested_interaction(tab_id, navigation, &mut engine, &iframe_state,
                            &mut children, target, action, time, pointer);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let now = Instant::now();
                        let page_changed = marquees.next_frame().is_some_and(|due| now >= due)
                            && marquees.sample(&engine.host.doc.borrow(), now);
                        if page_changed {
                            engine.set_marquee_offsets(marquees.offsets());
                        }
                        let updates = if children.next_marquee_frame().is_some_and(|due| now >= due) {
                            children.sample_marquees(now, Some(&mut engine))
                        } else {
                            Vec::new()
                        };
                        if page_changed || !updates.is_empty() {
                            repaint_marquees(tab_id, shown, &iframe_state, page_changed.then(|| marquees.offsets()), &updates,
                                page_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new));
                            // Avoid saturating the worker if the retained page
                            // takes longer than a frame to paint.
                            let painted = Instant::now();
                            let next = painted + painted.duration_since(now);
                            marquees.delay_next_frame(next);
                            children.delay_marquee_frames(next);
                        }
                        if engine.has_animation_frames() && Instant::now() >= frame_due {
                            pump_page_frame(&mut engine, tab_id, navigation, &dom_slot);
                            frame_due = Instant::now() + FRAME_INTERVAL;
                        }
                        if !engine.host.dirty.get() {
                            let _ = engine.pump_timers();
                        }
                        if engine.host.dirty.get() {
                            let _ = engine.pump_selected_image_tasks(viewport, &load_image);
                        }
                        #[cfg(feature = "media")]
                        captions.publish(&mut engine, tab_id, navigation);
                        report(&mut engine, tab_id, navigation);
                        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
                        repaint |= children.pump_timers(Some(&mut engine)) | engine.take_dirty();
                        report_child_navigations(tab_id, navigation, &mut engine,
                            &iframe_state, &mut children, frames::Focus::Inline);
                        if repaint && asked.elapsed() >= repaint_delay(&engine, &iframe_loads, repaint_interval) {
                            repaint = false;
                            asked = Instant::now();
                            inbox().lock().unwrap().push(InboxMsg::Rerender { tab_id, navigation });
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        };
        let started = Instant::now();
        if shown != request.seq {
            load_repaints = 0;
            passes_began = started;
        }
        // Start over when a frame's or an object's handlers changed the page.
        // Once it has loaded, do not keep the user waiting for that: paint, and
        // show the change in the next repaint.
        let may_retry = |passes: usize, loaded: bool| {
            passes < 50 && (!loaded || passes_began.elapsed() < Duration::from_millis(500))
        };
        let retry = (!iframe_loads.window_loaded || ["iframe", "object", "embed"].iter().any(|tag| {
            !engine.host.doc.borrow().get_elements_by_tag_name(tag).is_empty()
        })).then(|| {
            let mut retry = request.clone();
            retry.element_scroll.clear();
            retry
        });
        let RenderRequest {
            seq, width, vh, dpr, icon_navigation, visible_lazy_images, visible_lazy_iframes, visible_child_lazy_images, element_scroll, mut iframe_urls, inline_sources, inline_posts,
            mut child_epochs, mut child_history, mut child_offsets, mut child_snapshots, forms, pointer_active,
        } = request;
        for (&node, &epoch) in &restarted_objects {
            iframe_urls.remove(&node);
            child_epochs.insert(node, epoch);
            child_history.remove(&node);
            child_offsets.remove(&node);
            child_snapshots.remove(&node);
        }
        shown = seq;
        repaint = false;
        engine.set_visible_lazy_images(visible_lazy_images);
        engine.sync_element_scroll(element_scroll);
        children.set_visible_images(dpr, visible_child_lazy_images);
        engine.set_viewport(width, (vh > 0.0).then_some(vh));
        engine.set_device_pixel_ratio(dpr);
        live.apply(&mut engine, &forms);
        engine.set_pointer_active(pointer_active);
        if size != (width, vh) {
            size = (width, vh);
            let _ = engine.dispatch_viewport_resize();
        }
        viewport = donnatella_render::ImageViewport {
            width,
            height: (vh > 0.0).then_some(vh),
            device_pixel_ratio: dpr,
        };
        pump_page_frame(&mut engine, tab_id, navigation, &dom_slot);
        frame_due = Instant::now() + FRAME_INTERVAL;
        let _ = engine.pump_stylesheet_tasks();
        let _ = engine.pump_selected_image_tasks(viewport, &load_image);
        report(&mut engine, tab_id, navigation);
        engine.take_dirty();
        // paint a copy; the live document stays with the scripts
        let script_values = live.script_values(&engine.host.doc.borrow());
        let mut doc = engine.host.doc.borrow().clone();
        forms.apply_output_resets(&mut doc);
        // Hydrate lazy images (data-src, picture placeholder+noscript) on the
        // paint copy, mirroring what page scripts do on scroll-enter.
        donnatella_render::hydrate_lazy_pictures(&mut doc);
        let css = engine.author_stylesheets(&doc, viewport);
        let page_styles = Arc::new(page_styler.style(
            &doc, &css, width, viewport.height,
            page_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new),
        ));
        #[cfg(feature = "media")]
        {
            let changed = *css_cache.lock().unwrap() != css;
            captions.update_styles(&css, changed, viewport);
        }
        css_cache.lock().unwrap().clone_from(&css);
        let same_inline_source = |node| inline_sources.get(&node).is_some_and(|source| source.matches(&doc, node));
        iframe_urls.retain(|&node, _| same_inline_source(node));
        let mut sources = engine.selected_images(&doc, viewport);
        let mut deferred = engine.deferred_images(&doc, &sources);
        sources.retain(|node, _| !deferred.contains_key(node));
        let mut images = donnatella_render::load_selected_image_requests(&sources, &|source| load_image(&source.url, source.options).map(|resource| resource.image));
        images.extend(engine.blob_images(&sources));
        let mut unavailable = donnatella_render::image::unavailable_images(&doc, &images);
        unavailable.retain(|node| !deferred.contains_key(node));
        let posted_responses = inline_posts.iter().filter_map(|(target, response)| {
            let node = target.resolve(&doc)?;
            (!restarted_objects.contains_key(&node)).then_some((node, response.as_ref()))
        }).collect();
        let blob_urls = engine.blob_url_loader();
        let embedded::ObjectResources {
            images: object_images,
            documents: mut object_documents,
            completions: object_completions,
            standby,
            fetch_pending: _,
        } = embedded::load_object_resources_with_fetch(
            &doc,
            Some(&page_styles),
            &|node, kind, url| {
                if embedded::is_blob_url(url) {
                    return embedded::ObjectFetch::Complete(embedded::EmbeddedResponse::from_blob_url(&blob_urls, url));
                }
                // Keep the normal worker responsive to DOM changes and input while a
                // live object's replacement resource is in flight.
                if iframe_loads.window_loaded && !iframe_urls.contains_key(&node)
                    && embedded::is_http_url(url) && doc.legacy_object_standby(node).is_some()
                {
                    return embedded::ObjectFetch::Pending(embedded::fetch_object_in_background(
                        &image_client, kind, url, doc.url.as_deref(),
                        doc.url.as_deref().unwrap_or("about:blank"), object_wake.clone(),
                    ));
                }
                let standby = icon_navigation.and_then(|_| {
                    early_paint::Snapshot::object_standby(&doc, &page_styles, viewport, node)
                });
                let showing_standby = standby.is_some();
                if let Some(snapshot) = standby {
                    early_painter.show_object_standby(snapshot);
                }
                let referrer = child_history.get(&node).filter(|entry| entry.host.resolve(&doc) == Some(node))
                    .and_then(|entry| entry.refresh_referrer.as_ref());
                let client = referrer.map(|referrer| referrer.client(&image_client));
                let response = embedded::fetch_object_response(client.as_ref().unwrap_or(&image_client), kind, url);
                if showing_standby {
                    early_painter.finish_object_standby();
                }
                embedded::ObjectFetch::Complete(response)
            },
            &iframe_urls,
            &posted_responses,
            &child_epochs,
            &child_history,
            &mut object_cache,
        );
        engine.set_object_intrinsic_sizes(
            &doc, embedded::object_intrinsic_sizes(&object_images, &object_documents),
        );
        let object_image_nodes = object_images.keys().copied().collect();
        let loaded_objects: HashSet<_> = object_images.keys().chain(object_documents.keys()).copied().collect();
        images.extend(object_images);
        images.extend(engine.canvas_bitmaps().into_iter().map(|(node, bitmap)| {
            (node, donnatella_render::Image::from_rgba(bitmap.width, bitmap.height, bitmap.rgba))
        }));
        eprintln!("[donnatella] render tab={} phase=laid_out_pre", tab_id);
        // CSS background-image: url(...) per element
        let backgrounds = RefCell::new(Vec::new());
        donnatella_render::collect_styled_background_images(&doc, &page_styles.elements, &|u| {
            if !resources.borrow().contains_key(u) {
                backgrounds.borrow_mut().push(u.to_owned());
            }
            None
        });
        if speculative { prefetch.request_responses(backgrounds.into_inner()); }
        for (el, img) in donnatella_render::collect_styled_background_images(&doc, &page_styles.elements, &resource) {
            images.entry(el).or_insert(img);
        }
        eprintln!("[donnatella] render tab={} images={}", tab_id, images.len());
        // @font-face webfonts: download + register with fontconfig *before*
        // creating the pango metrics so the fresh fontmap sees them
        let fonts = donnatella_css::collect_font_faces(&css);
        early_painter.stop();
        if fonts != installed_fonts {
            // A URL-only speculative response cannot demonstrate CORS approval.
            let mut font_client = page_client();
            font_client.policy = font_client.policy.with_csp(&doc.policy).destination("font-src");
            let nfonts = donnatella_render::webfont::install_webfonts_with_policy(&css, doc.url.as_deref(), &doc.policy, &|u| {
                if !embedded::allowed_from(&url, u) { return None; }
                donnatella_render::webfont::fetch_font(&font_client, &url, u)
            });
            eprintln!("[donnatella] render tab={} webfonts={}", tab_id, nfonts);
            installed_fonts = fonts;
            page_metrics = None;
        }
        let metrics = &*page_metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let posters = donnatella_render::load_selected_images(
            &donnatella_render::select_video_posters(&doc), &image_loader,
        );
        let mut element_sizes = donnatella_render::image_intrinsic_sizes(&images, &sources);
        element_sizes.retain(|&node, _| !doc.is_html_element(node, "video"));
        element_sizes.extend(deferred.keys().map(|&node| (node, (0, 0))));
        element_sizes.extend(object_documents.iter().map(|(&node, child)| (node, child.natural_size)));
        element_sizes.extend(posters.iter().map(|(&node, poster)| (node, poster.natural_size())));
        engine.set_embed_intrinsic_sizes(element_sizes.iter().filter_map(|(&node, &size)| {
            (loaded_objects.contains(&node) && doc.is_html_element(node, "embed"))
                .then(|| (node, (doc.embed_resource_revision(node), size)))
        }).collect());
        let standby_document = embedded::ObjectStandbyPaint::new(&doc, &standby);
        let layout_document = standby_document.as_ref().map_or(&doc, |standby| &standby.document);
        let (mut tree, markers) = donnatella_render::layout_styled_page(
            layout_document,
            &page_styles,
            width,
            viewport.height,
            metrics,
            &element_sizes,
            &unavailable,
            &loaded_objects,
            &object_image_nodes,
            &|u| resource(u),
        );
        if let Some(standby) = &standby_document {
            standby.retarget_boxes(&mut tree);
        }
        let mut offsets = engine.element_scroll_offsets();
        let restored = restore_element_scroll.take().map(|regions| regions.resolve(navigation, &doc));
        if let Some(restored) = &restored {
            // A script on the newly loaded page can supply its own offset.
            for (&node, &offset) in restored { offsets.entry(node).or_insert(offset); }
        }
        let scrollports = donnatella_layout::apply_scroll_offsets(&mut tree, &offsets);
        if let Some(restored) = restored {
            engine.sync_element_scroll(restored.keys().filter_map(|&node| {
                scrollports.get(&node).map(|port| (node, port.offset))
            }).collect());
        }
        children.set_history(child_history, &doc);
        children.set_viewport_offsets(child_offsets.clone());
        iframe_loads.begin_pass(layout_document, visible_lazy_iframes);
        let mut child_documents = embedded::load_iframe_documents(
            layout_document,
            &loaded_objects,
            &|node| embedded_box(&tree.root, node).map(child_runtime::ChildViewport::from_box),
            &|u| {
                fetch_url(u).map(|response| embedded::EmbeddedResponse::from_fetch(response, "text/html"))
            },
            &|u| donnatella_render::fetch_paint_resource(&image_client, u),
            &iframe_urls,
            &posted_responses,
            &child_epochs,
            &mut children,
            &mut iframe_loads,
            Some(&mut engine),
        );
        child_offsets.retain(|&node, _| same_inline_source(node) || iframe_loads.is_deferred(node));
        child_snapshots.retain(|&node, _| same_inline_source(node) || iframe_loads.is_deferred(node));
        if iframe_state.lock().unwrap().generation != seq {
            continue 'page;
        }
        for &node in child_documents.keys() {
            if engine.host.doc.borrow().iframe_connection_epoch(node) == doc.iframe_connection_epoch(node) {
                engine.set_iframe_document(node, children.document_realm(node));
            }
        }
        dispatch_frame_loads(&mut engine, &mut iframe_loads);
        if may_retry(load_repaints, iframe_loads.window_loaded) && engine.host.dirty.get() {
            if let Some(retry) = retry.as_ref() {
                load_repaints += 1;
                pending = Some(retry.clone());
                continue 'page;
            }
        }
        let object_unloaded = children.retain_represented(
            |node| child_documents.contains_key(&node) || object_documents.contains_key(&node), &mut engine,
        );
        if object_unloaded && engine.host.dirty.get() && may_retry(load_repaints, iframe_loads.window_loaded) {
            if let Some(retry) = retry.as_ref() {
                load_repaints += 1;
                pending = Some(retry.clone());
                continue 'page;
            }
        }
        for node in doc.get_elements_by_tag_name("embed") {
            if doc.is_html_element(node, "embed") && !object_documents.contains_key(&node) {
                engine.set_embed_document(node, doc.embed_resource_revision(node), None);
            }
        }
        let mut child_slots = Vec::new();
        let mut child_content = Vec::new();
        let mut loading_objects = HashSet::new();
        if !child_documents.is_empty() || !object_documents.is_empty() || !iframe_loads.deferred().is_empty() {
            for node in doc.get_elements_by_tag_name("*") {
                let iframe = child_documents.remove(&node);
                let object = object_documents.remove(&node);
                if iframe.is_none() && object.is_none() && !iframe_loads.is_deferred(node) { continue; }
                let Some(bounds) = embedded_box_bounds(&tree.root, node) else { continue };
                let slot = frames::FrameSlot {
                    node,
                    name: frames::slot_name(&engine.host.doc.borrow(), node),
                    src: None,
                    bounds,
                };
                let Some(child) = iframe.or_else(|| object?.render_with_fetch(
                    node, doc.url.as_deref().unwrap_or("about:blank"),
                    [bounds[2].ceil() as u32, bounds[3].ceil() as u32],
                    &|u| fetch_url(u).map(|response| embedded::EmbeddedResponse::from_fetch(response, "text/html")),
                    &|u| donnatella_render::fetch_paint_resource(&image_client, u),
                    &mut children, Some(&mut engine),
                )) else {
                    if iframe_loads.is_deferred(node) {
                        child_slots.push(slot);
                    }
                    continue;
                };
                if child.load_pending && embedded::EmbeddedKind::of(&doc, node).is_some() {
                    loading_objects.insert(node);
                }
                if doc.is_html_element(node, "object") {
                    engine.set_object_document(node, doc.object_resource_revision(node), children.document_realm(node));
                } else if doc.is_html_element(node, "embed") {
                    engine.set_embed_document(node, doc.embed_resource_revision(node), children.document_realm(node));
                }
                child_slots.push(slot.clone());
                let mut frame = child.into_frame(slot);
                frame.scrolling = scrolling_enabled(&doc, node);
                frame.scrollbars_always = scrolling_always(&doc, node);
                frame.restore_child_state(&child_snapshots, metrics);
                frame_scroll::restore(&mut frame, &child_offsets, metrics);
                child_content.push(frame);
            }
        }
        frames::refresh_frame_slot_names(&engine.host.doc.borrow(), &mut child_slots, &mut child_content);
        if iframe_state.lock().unwrap().generation != seq {
            continue 'page;
        }
        for completion in object_completions {
            if completion.needs_child && (loading_objects.contains(&completion.node)
                || !child_content.iter().any(|frame| frame.slot.node == completion.node))
            {
                continue;
            }
            let current = object_cache.claim_completion(&completion, &engine.host.doc.borrow());
            if current {
                let _ = engine.dispatch_ui_event(completion.node, UiEvent {
                    kind: completion.kind, bubbles: false, cancelable: false,
                });
                // A handler can replace sources or change rendering eligibility.
                if engine.host.dirty.get() && may_retry(load_repaints, iframe_loads.window_loaded) {
                    if let Some(retry) = retry.as_ref() {
                        load_repaints += 1;
                        pending = Some(retry.clone());
                        continue 'page;
                    }
                }
            }
        }
        restored_object_loads.retain(|&node, _| children.restored_document_matches(node, &doc));
        for frame in &child_content {
            let node = frame.slot.node;
            if loading_objects.contains(&node)
                || restored_object_loads.get(&node).is_some_and(|token| Arc::ptr_eq(token, &frame.document_token))
            {
                continue;
            }
            let Some(kind) = embedded::EmbeddedKind::of(&doc, node) else { continue };
            let current = {
                let live = engine.host.doc.borrow();
                children.restored_document_matches(node, &live)
                    && kind.revision(&live, node) == kind.revision(&doc, node)
            };
            if current {
                restored_object_loads.insert(node, frame.document_token.clone());
                let _ = engine.dispatch_ui_event(node, UiEvent::notification("load"));
                let _ = engine.pump_jobs();
                if engine.host.dirty.get() && load_repaints < 50 {
                    if let Some(retry) = retry.as_ref() {
                        load_repaints += 1;
                        pending = Some(retry.clone());
                        continue 'page;
                    }
                }
            }
        }
        repaint |= engine.host.dirty.get();
        let window_can_load = !iframe_loads.window_loaded && !iframe_loads.child_load_pending && loading_objects.is_empty();
        eprintln!("[donnatella] render tab={} phase=layout done height={}", tab_id, tree.root.height);
        // content may overflow a height:100% root box; size the surface to fit.
        // Horizontal overflow: paint at the full content width so the
        // ScrolledWindow's horizontal scrollbar can reveal it (layout itself
        // is done at the viewport width).
        // cairo image surfaces and gdk textures are limited (cairo 32767,
        // gdk 16384) — clamp so huge pages still paint (bottom is clipped,
        // the scrolled window can still scroll within the painted area)
        let height = (donnatella_render::content_height(&tree).ceil() as i32)
            .max(8)
            .min(16384);
        let paint_width = (donnatella_render::content_width(&tree).ceil() as i32)
            .max(width as i32)
            .min(16384);
        let deferred_images = lazy_images::laid_out_loads(&tree.root, &mut deferred);
        let deferred_iframes = lazy_images::laid_out_loads(&tree.root, iframe_loads.deferred());
        let tree = Arc::new(tree);
        marquees.prepare(&doc, &tree, Instant::now());
        engine.set_marquee_offsets(marquees.offsets());
        let blink = blink::hidden_phase(&doc, &tree);
        let focus = focus_outlines(&forms, &doc, &tree);
        let blink_focus = blink.as_ref().map_or_else(Vec::new, |tree| focus_outlines(&forms, &doc, tree));
        let text_ink = visited_partition.as_ref().filter(|_| !visited_links::is_private())
            .map_or_else(HashMap::new, |partition| visited_links::text_ink(
                &doc, partition, page_styler.link_paint_colors(&doc, &page_styles),
            ));
        let scene = frame_scroll::Scene {
            width: paint_width,
            height,
            dividers: Vec::new(),
            page: Some(frame_scroll::PagePaint {
                tree: tree.clone(), blink, marquee_offsets: marquees.offsets().clone(),
                images, markers, posters, text_ink, focus, blink_focus,
            }),
        };
        let (surface, blink_surface) = match scene.render(&child_content, metrics) {
            Ok(surfaces) => surfaces,
            Err(error) => {
                eprintln!("[donnatella] render error: {error}");
                finishing = window_can_load;
                continue 'page;
            }
        };
        let w = surface.width();
        let pixels = packed_pixels(surface);
        let progress = progress_animation::Animation::for_scene(Some(&tree), &child_content, blink_surface.is_some());
        let blink_pixels = blink_surface.map(packed_pixels);
        let title = doc.document_title();
        let visual_tree = scene.page.as_ref().map_or_else(|| tree.clone(), |page| page.visual_tree());
        if !marquees.offsets().is_empty() {
            sync_marquee_slots(&mut child_slots, &mut child_content, &visual_tree);
        }
        eprintln!("[donnatella] render tab={} phase=painted {}x{}", tab_id, w, height);
        let tables = table_accessibility::tables(&doc, &tree);
        let gauges = gauge_accessibility::gauges(&doc, &tree);
        let disclosure_states = forms.disclosure_states(&doc);
        let candidates = icon_navigation.map(|navigation| {
            (navigation, favicon::candidates(&doc, width, viewport.height, dpr))
        });
        {
            // Publish the DOM, hit testing, and inline targets from the same
            // accepted render. An older worker must not retarget a submission.
            let mut state = iframe_state.lock().unwrap();
            if state.generation != seq {
                continue 'page;
            }
            state.inline_posts.update_targets(&doc, &child_slots);
            state.update_inline_sources(&doc, &child_slots);
            state.publish_history(&child_content);
            state.slots = child_slots;
            state.reset_on_render.clear();
            state.scene = (!child_content.is_empty() || marquees.next_frame().is_some() || progress.is_some()).then_some(scene);
            state.progress_animation = progress;
            state.content = child_content;
            restarted_objects.clear();
            *dom_slot.lock().unwrap() = (seq, Some(doc));
            *tree_slot.lock().unwrap() = Some(visual_tree);
        }
        if let Some((navigation, candidates)) = candidates {
            if !candidates.is_empty() {
                spawn_worker(move || {
                    if let Some(icon) = favicon::load(candidates, store()) {
                        inbox().lock().unwrap().push(InboxMsg::FaviconLoaded { tab_id, navigation, icon });
                    }
                });
            }
        }
        for m in engine.host.take_console() {
            devtools::console_inbox().lock().unwrap().push(m);
        }
        inbox().lock().unwrap().push(InboxMsg::Rendered {
            tab_id,
            seq,
            pixels,
            blink_pixels,
            tables,
            gauges,
            width: w,
            height,
            title,
            deferred_images,
            deferred_iframes,
            scrollports,
            viewport_scroll: engine.requested_viewport_scroll(),
            disclosure_toggles: forms.pending_disclosure_toggles.clone(),
            disclosure_states,
            script_values,
            style_sets: page_styles::StyleSets::current(&engine),
        });
        #[cfg(feature = "media")]
        {
            for command in engine.take_media_commands() {
                inbox().lock().unwrap().push(InboxMsg::ScriptMedia { tab_id, navigation, command });
            }
            inbox().lock().unwrap().push(InboxMsg::AutoloadMedia { tab_id, navigation });
            captions.publish(&mut engine, tab_id, navigation);
        }
        report_scripted_action(&engine, &script_actions, tab_id, navigation, &dom_slot);
        report_child_navigations(tab_id, navigation, &mut engine,
            &iframe_state, &mut children, frames::Focus::Inline);
        finishing = window_can_load;
        repaint_interval = REPAINT_INTERVAL.max(3 * started.elapsed());
        }
    });
}

fn repaint_marquees(
    tab_id: usize, seq: u64, iframe_state: &Mutex<frames::FrameState>,
    offsets: Option<&HashMap<NodeId, [f64; 2]>>,
    updates: &[child_runtime::MarqueeUpdate],
    metrics: &donnatella_render::PangoMetrics,
) {
    let mut state = iframe_state.lock().unwrap();
    if state.generation != seq {
        return;
    }
    let frames::FrameState { scene, slots, content, reset_on_render, .. } = &mut *state;
    let Some(scene) = scene else { return };
    let mut changed = false;
    for update in updates {
        if reset_on_render.contains(&update.node) { continue; }
        if let Some(frame) = content.iter_mut().find(|frame| frame.slot.node == update.node) {
            changed |= frame.update_marquees(update, metrics);
        }
    }
    if let Some((page, offsets)) = scene.page.as_mut().zip(offsets) {
        page.marquee_offsets.clone_from(offsets);
        changed = true;
    }
    if !changed { return; }
    let tree = scene.page.as_ref().map(frame_scroll::PagePaint::visual_tree);
    if offsets.is_some() {
        if let Some(tree) = &tree {
            sync_marquee_slots(slots, content, tree);
        }
    }
    if let Ok((surface, blink)) = scene.render(content, metrics) {
        let size = [surface.width(), surface.height()];
        let mut messages = inbox().lock().unwrap();
        messages.retain(|message| !matches!(message, InboxMsg::AnimationPaint { tab_id: id, .. } if *id == tab_id));
        messages.push(InboxMsg::AnimationPaint {
            tab_id, seq, tree, pixels: packed_pixels(surface), blink_pixels: blink.map(packed_pixels), size,
        });
    }
}

fn sync_marquee_slots(
    slots: &mut [frames::FrameSlot], content: &mut [frames::FrameContent],
    tree: &donnatella_layout::BoxTree,
) {
    let update = |slot: &mut frames::FrameSlot| {
        if let Some(bounds) = embedded_box_bounds(&tree.root, slot.node) {
            slot.bounds = bounds;
        }
    };
    slots.iter_mut().for_each(update);
    content.iter_mut().for_each(|frame| update(&mut frame.slot));
}

fn focus_outlines(forms: &FormState, doc: &Document, tree: &donnatella_layout::BoxTree) -> Vec<image_map::FocusOutline> {
    let Some(focused) = forms.focus_target(doc) else { return Vec::new() };
    if let Some(image) = forms.map_area_image(doc, focused) {
        return image_map::image_box(doc, &tree.root, image).and_then(|image_box| {
            image_map::focus_outline(doc, focused, image_rect(image_box))
        }).map(image_map::FocusOutline::Area).into_iter().collect();
    }
    if link_focus::is_link(doc, focused) {
        return link_focus::fragments(doc, &tree.root).remove(&focused).unwrap_or_default()
            .into_iter().map(image_map::FocusOutline::Rectangle).collect();
    }
    Vec::new()
}

fn scrolling_enabled(doc: &Document, node: NodeId) -> bool {
    !doc.get_attribute(node, "scrolling").is_some_and(|value| value.eq_ignore_ascii_case("no"))
}

fn dispatch_child_interaction(
    tab_id: usize,
    navigation: u64,
    engine: &mut donnatella_js::JsEngine,
    state: &Mutex<frames::FrameState>,
    children: &mut child_runtime::ChildDocuments,
    target: child_events::Target,
    action: child_events::Action,
    input_time: Instant,
) {
    let node = target.source.node();
    let accepts_interaction = {
        let document = engine.host.doc.borrow();
        target.host.resolve(&document) == Some(node) && document.dialog_allows_interaction(node)
            && disclosure_visible(&document, node)
    };
    if !accepts_interaction || !state.lock().unwrap().has_child_document(node, &target.token) {
        return;
    }
    if let Some((mut result, mut output)) = children.interact(node, &target.token, action, input_time, Some(engine)) {
        // A handler can replace or detach its own frame through the parent DOM.
        if target.host.resolve(&engine.host.doc.borrow()) != Some(node) {
            return;
        }
        let mut messages = inbox().lock().unwrap();
        if let Some((motion, resolved)) = result.cursor.take() {
            messages.push(InboxMsg::ImageMapCursor { tab_id, navigation, motion, resolved });
        }
        if output.request.is_none() {
            enqueue_nested_external(&mut messages, tab_id, navigation, &engine.host.doc.borrow(), &target,
                std::mem::take(&mut output.nested_external));
        }
        messages.push(InboxMsg::ChildInteraction { tab_id, navigation, target, result, output });
    }
}

fn dispatch_nested_interaction(
    tab_id: usize, navigation: u64, engine: &mut JsEngine, state: &Mutex<frames::FrameState>,
    children: &mut child_runtime::ChildDocuments, target: child_events::NestedTarget,
    action: child_events::Action, time: Instant, pointer: Option<u64>,
) -> bool {
    if !state.lock().unwrap().has_child_document(target.outer.source.node(), &target.outer.token) {
        return false;
    }
    let divider_resize = matches!(&action, child_events::Action::ResizeFrameset { .. });
    let Some(result) = children.interact_nested(&target, action, time, engine) else {
        return false;
    };
    if let Some((motion, resolved)) = result.cursor {
        inbox().lock().unwrap().push(InboxMsg::ImageMapCursor { tab_id, navigation, motion, resolved });
    }
    if let (Some(pointer), Some(focus)) = (pointer, result.focus) {
        inbox().lock().unwrap().push(InboxMsg::NestedFocus { tab_id, navigation, pointer, target: target.clone(), focus });
    }
    if let Some(external) = result.external {
        inbox().lock().unwrap().push(InboxMsg::NestedExternalNavigations {
            tab_id, navigation, requests: vec![(target.clone(), external)],
        });
    }
    if let Some(remainder) = result.wheel {
        inbox().lock().unwrap().push(InboxMsg::NestedWheel { tab_id, navigation, target: target.clone(), remainder });
    }
    if let Some(picker) = result.picker {
        inbox().lock().unwrap().push(InboxMsg::NestedPicker { tab_id, navigation, pointer, target, picker });
    }
    if divider_resize && result.dirty {
        // Use the coalesced native repaint path. The script timer throttle can
        // otherwise keep the old frame pixels visible throughout the gesture.
        let mut messages = inbox().lock().unwrap();
        if !messages.iter().any(|message| {
            matches!(message, InboxMsg::Rerender { tab_id: id, navigation: nav } if *id == tab_id && *nav == navigation)
        }) {
            messages.push(InboxMsg::Rerender { tab_id, navigation });
        }
        return false;
    }
    result.dirty
}

fn activate_static_declaration(
    engine: &mut donnatella_js::JsEngine,
    state: &Mutex<frames::FrameState>,
    children: &mut child_runtime::ChildDocuments,
    node: NodeId,
    token: &Arc<()>,
    fragment: &frames::NestedFragment,
) -> bool {
    {
        let state = state.lock().unwrap();
        let doc = engine.host.doc.borrow();
        if !state.has_child_document(node, token)
            || !state.inline_posts.target(node).is_some_and(|host| host.resolve(&doc) == Some(node))
            || !doc.dialog_allows_interaction(node) || !disclosure_visible(&doc, node)
        {
            return false;
        }
    }
    children.activate_static_declaration(node, token, fragment, Some(engine))
}

fn commit_child_fragment(
    tab_id: usize,
    navigation: u64,
    engine: &mut donnatella_js::JsEngine,
    state: &Mutex<frames::FrameState>,
    children: &mut child_runtime::ChildDocuments,
    source: frames::Focus,
    token: Arc<()>,
    change: child_history::Commit,
) -> bool {
    let node = source.node();
    let offset = {
        let state = state.lock().unwrap();
        let Some(frame) = state.child(node).filter(|frame| {
            Arc::ptr_eq(&frame.document_token, &token) && state.child_was_presented(frame)
        }) else { return false };
        if !state.inline_posts.target(node).is_some_and(|host| {
            host.resolve(&engine.host.doc.borrow()) == Some(node)
        }) {
            return false;
        }
        frame.offset
    };
    children.sync_viewport_offset(node, &token, offset, Some(engine));
    let dirty = children.commit_fragment(node, &token, change, Some(engine));
    let make_source = match source {
        frames::Focus::Frameset(_) => frames::Focus::Frameset as fn(NodeId) -> frames::Focus,
        frames::Focus::Inline(_) => frames::Focus::Inline,
    };
    report_child_navigations(tab_id, navigation, engine, state, children, make_source);
    dirty
}

fn report_nested_post(
    tab_id: usize,
    navigation: u64,
    scope: frames::Focus,
    ticket: u64,
    token: Arc<()>,
    source: child_runtime::ParentPostSource,
    result: Result<Option<embedded::EmbeddedResponse>, &'static str>,
    engine: &mut donnatella_js::JsEngine,
    state: &Mutex<frames::FrameState>,
    children: &mut child_runtime::ChildDocuments,
) {
    let node = scope.node();
    let current = {
        let state = state.lock().unwrap();
        state.has_child_document(node, &token) && state.inline_posts.target(node)
            .is_some_and(|host| host.resolve(&engine.host.doc.borrow()) == Some(node))
    };
    // The source can change before the next raster is published to GTK.
    if !current || !children.parent_post_source_is_current(node, &token, &source, engine) {
        state.lock().unwrap().inline_posts.finish(node, ticket, None);
        return;
    }
    inbox().lock().unwrap().push(InboxMsg::InlinePostLoaded {
        scope, tab_id, navigation, node, ticket, nested_source: Some((token, source)), result,
    });
}

fn report_child_navigations(
    tab_id: usize,
    navigation: u64,
    engine: &mut donnatella_js::JsEngine,
    state: &Mutex<frames::FrameState>,
    children: &mut child_runtime::ChildDocuments,
    source: fn(NodeId) -> frames::Focus,
) {
    report_frame_names(engine, tab_id, navigation);
    let state = state.lock().unwrap();
    // Collecting committed navigation requests inspects host state without executing scripts.
    let host = engine.host.clone();
    let parent = host.doc.borrow();
    let pending = children.take_navigations(|node, token| {
        let source = source(node);
        source.matches_document(&parent) && state.has_child_document(node, token)
            && state.inline_posts.target(node).is_some_and(|host| host.resolve(&parent) == Some(node))
    }, Some(engine));
    if pending.is_empty() {
        return;
    }
    let mut inbox = inbox().lock().unwrap();
    let mut pending = pending.into_iter().peekable();
    while let Some(mut child) = pending.next() {
        // Only the first output for a source contains history or a Location
        // request. Its remaining planned actions share the same source token.
        while pending.peek().is_some_and(|next| next.node == child.node && Arc::ptr_eq(&next.token, &child.token)) {
            if let Some(action) = pending.next().and_then(|next| next.output.action) {
                child.output.additional_actions.push(action);
            }
        }
        let Some(host) = state.inline_posts.target(child.node).cloned() else { continue };
        let target = child_events::Target { source: source(child.node), host, token: child.token };
        if child.output.request.is_none() {
            enqueue_nested_external(&mut inbox, tab_id, navigation, &parent, &target,
                std::mem::take(&mut child.output.nested_external));
        }
        inbox.push(InboxMsg::ChildNavigate { tab_id, navigation, target, output: child.output });
    }
}

fn enqueue_nested_external(
    messages: &mut Vec<InboxMsg>, tab_id: usize, navigation: u64, document: &Document,
    outer: &child_events::Target, pending: Vec<child_events::RoutedExternalNavigation>,
) {
    if pending.is_empty() {
        return;
    }
    let owner = outer.source.node();
    let outer_resource = embedded::EmbeddedKind::of(document, owner).map(|kind| kind.revision(document, owner));
    let requests = pending.into_iter().map(|pending| {
        let target = child_events::NestedTarget { outer: outer.clone(), outer_resource, path: pending.path };
        (target, pending.navigation)
    }).collect();
    messages.push(InboxMsg::NestedExternalNavigations { tab_id, navigation, requests });
}

fn scrolling_always(doc: &Document, node: NodeId) -> bool {
    doc.get_attribute(node, "scrolling").is_some_and(|value| value.eq_ignore_ascii_case("yes"))
}

fn dispatch_frame_loads(engine: &mut donnatella_js::JsEngine, loads: &mut frame_loading::FrameLoads) {
    for (node, navigation) in loads.take_completed() {
        if loads.is_current(&engine.host.doc.borrow(), node, navigation) {
            let _ = engine.dispatch_ui_event(node, UiEvent {
                kind: "load", bubbles: false, cancelable: false,
            });
            let _ = engine.pump_jobs();
        }
    }
}

/// Render each frame into its own viewport and composite the child bitmaps.
fn render_frameset(
    tab_id: usize, seq: u64, doc: &Document, width: f64, height: f64,
    state: &std::sync::Arc<std::sync::Mutex<frames::FrameState>>,
    dom_slot: &std::sync::Arc<std::sync::Mutex<(u64, Option<Document>)>>,
    tree_slot: &std::sync::Arc<std::sync::Mutex<Option<Arc<donnatella_layout::BoxTree>>>>,
    children: &mut child_runtime::ChildDocuments,
    engine: &mut donnatella_js::JsEngine,
    frame_loads: &mut frame_loading::FrameLoads,
) -> bool {
    use child_runtime::{ScriptSettings, Source};
    use frame_loading::Load;

    let w = (width.ceil() as i32).clamp(1, 4096);
    let h = (height.ceil() as i32).clamp(1, 4096);
    let overrides = state.lock().unwrap().track_overrides.clone();
    let (mut slots, dividers) = frames::frame_layout(doc, f64::from(w), f64::from(h), &overrides)
        .unwrap_or_default();
    children.retain(|node| slots.iter().any(|slot| slot.node == node));
    let (urls, offsets, posts, forms, epochs, history) = {
        let state = state.lock().unwrap();
        let urls: HashMap<_, _> = state.urls.iter()
            .filter(|&(&node, _)| state.inline_sources.get(&node).is_some_and(|source| source.matches(doc, node)))
            .map(|(&node, url)| (node, url.clone()))
            .collect();
        (urls, state.scroll_offsets(), state.inline_posts.snapshot(), state.child_snapshots(), state.child_epochs.clone(), state.history.render_snapshot())
    };
    children.set_history(history, doc);
    children.set_viewport_offsets(offsets.clone());
    let responses: HashMap<_, _> = posts.iter()
        .filter_map(|(target, response)| Some((target.resolve(doc)?, response)))
        .collect();
    let parent_url = doc.url.as_deref().unwrap_or("about:blank");
    let parent_base = embedded::document_base_url(doc);
    let fetch = |url: &str| {
        fetch_url(url).map(|response| embedded::EmbeddedResponse::from_fetch(response, "text/html"))
    };
    let load = |url: &str| {
        let response = fetch_kind(url, "img-src")?;
        (response.final_url.scheme() != "file" || donnatella_net::Url::parse(url).ok()?.scheme() == "file")
            .then_some(response.body)
    };
    let metrics = donnatella_render::PangoMetrics::new();
    let mut content = Vec::new();
    for slot in &slots {
        let node = slot.node;
        let [_, _, sw, sh] = slot.bounds;
        let viewport = [sw.ceil() as u32, sh.ceil() as u32].map(|dimension| dimension.clamp(1, 4096));
        let margins = (doc.get_attribute(node, "marginwidth"), doc.get_attribute(node, "marginheight"));
        let epoch = epochs.get(&node).copied().unwrap_or_default();
        let connection = doc.frame_connection_epoch(node);
        let scripts = ScriptSettings { enabled: doc.scripting_enabled, opaque_origin: false, forms_allowed: true, meta_refresh_allowed: true, link_policy: crate::page_runtime::LinkPolicy::Unrestricted };
        frame_loads.collect_initial_navigation(doc, node, Some(engine));
        let child = match frame_loads.select(doc, node, parent_url, &parent_base,
            urls.get(&node).map(String::as_str), responses.contains_key(&node), epoch, false)
        {
            Load::Start { navigation, parent_url, base, url, initiator, .. } => {
                let refresh_referrer = children.refresh_referrer(node);
                let source = if let Some(response) = responses.get(&node) {
                    Source::Posted(response)
                } else if let Some(url) = &url {
                    if embedded::is_about_blank(url) {
                        Source::Blank { url, inherited_base: &base, initiator: initiator.as_ref() }
                    } else if let Some(referrer) = refresh_referrer.as_ref() {
                        Source::Refresh(url, referrer)
                    } else {
                        Source::Url(url)
                    }
                } else {
                    Source::Blank { url: "about:blank", inherited_base: &base, initiator: None }
                };
                let child = children.render_with_budget(
                    node, epoch, Some(connection), source, &parent_url, Some(doc.character_encoding),
                    scripts, viewport.into(), margins, &fetch, &load, Some(engine),
                    &mut child_runtime::LiveEmbedBudget::default(),
                );
                frame_loads.observe_child(node, navigation, child.as_ref());
                child.ok()
            }
            Load::Failed | Load::Deferred => None,
        }.or_else(|| children.render_frame_fallback(
            node, epoch, connection, doc, &parent_base, viewport, margins, &fetch, &load, Some(engine),
        ));
        let child = if child.is_some() {
            if engine.host.doc.borrow().frame_connection_epoch(node) == connection {
                engine.set_frame_document(node, children.document_realm(node));
            }
            child
        } else {
            embedded::render_embedded_document_with_frame_margins(
                "<!doctype html><html><body></body></html>", &parent_base, "text/html",
                viewport[0], viewport[1], margins.0, margins.1, &load,
            )
        };
        if let Some(child) = child {
            let mut frame = child.into_frame(slot.clone());
            frame.scrolling = scrolling_enabled(doc, node);
            frame.scrollbars_always = scrolling_always(doc, node);
            frame.restore_child_state(&forms, &metrics);
            frame_scroll::restore(&mut frame, &offsets, &metrics);
            content.push(frame);
        }
    }
    frames::refresh_frame_slot_names(&engine.host.doc.borrow(), &mut slots, &mut content);
    let scene = frame_scroll::Scene { width: w, height: h, page: None, dividers: dividers.clone() };
    let Ok((surface, blink)) = scene.render(&content, &metrics) else { return false };
    let title = doc.document_title();
    {
        let mut state = state.lock().unwrap();
        if state.generation != seq { return false; }
        state.inline_posts.update_targets(doc, &slots);
        state.update_inline_sources(doc, &slots);
        state.publish_history(&content);
        state.slots = slots;
        state.dividers = dividers;
        state.reset_on_render.clear();
        state.progress_animation = progress_animation::Animation::for_scene(None, &content, blink.is_some());
        state.scene = Some(scene);
        state.content = content;
    }
    *dom_slot.lock().unwrap() = (seq, Some(doc.clone()));
    *tree_slot.lock().unwrap() = None;
    inbox().lock().unwrap().push(InboxMsg::Rendered {
        tab_id, seq, pixels: packed_pixels(surface), blink_pixels: blink.map(packed_pixels),
        tables: Vec::new(), gauges: Vec::new(), width: w, height: h, title, disclosure_toggles: Vec::new(), disclosure_states: Vec::new(),
        script_values: Vec::new(), deferred_images: Vec::new(), deferred_iframes: Vec::new(), scrollports: HashMap::new(), viewport_scroll: None,
        style_sets: page_styles::StyleSets::current(engine),
    });
    true
}

/// Copy Cairo's premultiplied BGRA rows without any surface stride padding.
fn packed_pixels(mut surface: gtk4::cairo::ImageSurface) -> Vec<u8> {
    let row_bytes = surface.width() as usize * 4;
    let height = surface.height() as usize;
    let stride = surface.stride() as usize;
    surface.flush();
    let data = surface.data().expect("surface data");
    let mut pixels = Vec::with_capacity(row_bytes * height);
    for row in data.chunks_exact(stride).take(height) {
        pixels.extend_from_slice(&row[..row_bytes]);
    }
    pixels
}

fn embedded_box_bounds(root: &donnatella_layout::BoxNode, node: NodeId) -> Option<[f64; 4]> {
    let embedded = embedded_box(root, node)?;
    Some([embedded.x, embedded.y, embedded.width, embedded.height])
}

fn embedded_box(root: &donnatella_layout::BoxNode, node: NodeId) -> Option<&donnatella_layout::BoxNode> {
    if root.element == Some(node) && root.kind == donnatella_layout::BoxKind::Replaced {
        return Some(root);
    }
    root.children.iter().find_map(|child| embedded_box(child, node))
}

fn focusable_frame(doc: &Document, tree: Option<&donnatella_layout::BoxTree>, focus: frames::Focus) -> bool {
    let node = focus.node();
    if !focus.matches_document(doc) || !disclosure_visible(doc, node) || !doc.dialog_allows_interaction(node) {
        return false;
    }
    match focus {
        frames::Focus::Frameset(_) => true,
        frames::Focus::Inline(_) => tree.and_then(|tree| embedded_box(&tree.root, node))
            .is_some_and(|embedded| embedded.props.visibility == donnatella_layout::Visibility::Visible),
    }
}

// ---------------------------------------------------------------- phase 7: interaction

fn ancestor_element(doc: &Document, mut node: NodeId, name: &str) -> Option<NodeId> {
    loop {
        if doc.element_name(node) == Some(name) {
            return Some(node);
        }
        node = doc.parent(node)?;
    }
}

fn resume_lazy_images(page: &Rc<RefCell<PageState>>, scrolled: &ScrolledWindow) {
    let horizontal = scrolled.hadjustment();
    let vertical = scrolled.vadjustment();
    let viewport = (horizontal.value(), vertical.value(), horizontal.page_size(), vertical.page_size());
    let changed = {
        let mut state = page.borrow_mut();
        if state.loading_document || !state.live.as_ref().is_some_and(|live| live.navigation == state.navigation_seq) {
            return;
        }
        if let Some(live) = &state.live {
            let _ = live.sender.send(PageCmd::ViewportScroll([viewport.0, viewport.1], None));
        }
        let mut changed = state.lazy_images.resume_near_viewport(viewport);
        changed |= state.lazy_iframes.resume_near_viewport(viewport);
        for frames in [&state.frames, &state.iframe_frames] {
            changed |= lazy_images::resume_child_loads(&mut frames.lock().unwrap(), viewport);
        }
        changed
    };
    if changed {
        repaint_page(page);
    }
}

/// Render again for something other than the user's input. A new request
/// cancels the render in progress, so scrolling through lazy images or a busy
/// script could keep a page from ever being painted: wait for that one first.
fn repaint_page(page: &Rc<RefCell<PageState>>) {
    let in_progress = {
        let p = page.borrow();
        let frames = p.iframe_frames.lock().unwrap();
        p.live.as_ref().is_some_and(|live| live.navigation == p.navigation_seq)
            && frames.presented != frames.generation
            // a render that failed is never shown
            && p.render_asked.get().elapsed() < Duration::from_secs(10)
    };
    if in_progress {
        page.borrow().repaint_waiting.set(true);
    } else {
        rerender_page(page);
    }
}

/// Ask for the repaint that [`repaint_page`] held back, unless a newer render
/// has covered it.
fn start_waiting_repaint(page: &Rc<RefCell<PageState>>) {
    let waiting = page.borrow().repaint_waiting.get();
    if waiting {
        repaint_page(page);
    }
}

fn rerender_page(page: &Rc<RefCell<PageState>>) {
    let (tab_id, width) = {
        let p = page.borrow();
        (p.tab_id, p.last_width.get())
    };
    render_page(tab_id, page, if width > 0.0 { width } else { 960.0 }, None);
}

fn with_document<T>(
    page: &Rc<RefCell<PageState>>,
    action: impl FnOnce(&mut Document) -> T,
) -> Option<T> {
    let slot = page.borrow().dom.clone();
    let mut guard = slot.lock().unwrap();
    guard.1.as_mut().map(action)
}

const PASSWORD_BLOCKED: &str =
    "Not sent: this form would put your password in the address.";

fn submit_form(
    doc: &mut Document,
    state: &mut FormState,
    form: NodeId,
    submitter: Option<Submitter>,
) -> ControlAction {
    state.apply_to_snapshot(doc, doc.scripting_enabled);
    // Scripted contexts already applied file selections and validated before
    // dispatching the submit event.
    if !doc.scripting_enabled {
        state.apply_selected_files(doc);
        if !doc.form_submission_skips_validation(form, submitter.map(|button| button.node)) {
            if let Some(node) = doc.form_controls(form).find(|&node| doc.control_validation_fails(node)) {
                return ControlAction::Validation { node };
            }
        }
    }
    if let Some((dialog, value)) = dialog_submission(doc, form, submitter) {
        return if state.close_dialog(doc, dialog, value) {
            ControlAction::Refresh
        } else {
            ControlAction::None
        };
    }
    submission_navigation(doc, form, submitter, false)
}

fn submission_navigation(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    allow_disabled_submitter: bool,
) -> ControlAction {
    if forms::exposes_password(doc, form, submitter) {
        return ControlAction::Blocked(PASSWORD_BLOCKED);
    }
    build_submission_with_files(doc, form, submitter, allow_disabled_submitter, |node| {
        Some(doc.selected_files(node))
    }).map_or(ControlAction::None, |request| {
        let target = forms::submission_target(doc, form, submitter);
        navigation_action(request, target, allows_local_navigation(doc), true)
    })
}

fn submission_navigation_from_entries(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    entries: donnatella_js::form_entries::SubmissionData,
    allow_local_files: bool,
    user_activation: bool,
) -> ControlAction {
    // The original button can still override attributes after it leaves this
    // form. Its entries are independently collected from the form's controls.
    let submitter = submitter.filter(|button| is_submit_button(doc, button.node));
    if forms::exposes_password(doc, form, submitter) {
        return ControlAction::Blocked(PASSWORD_BLOCKED);
    }
    forms::build_submission_from_entries(doc, form, submitter, || entries)
        .map_or(ControlAction::None, |request| {
            navigation_action(request, forms::submission_target(doc, form, submitter), allow_local_files, user_activation)
        })
}

/// Construct and dispatch the form data on the script-owning thread.
fn native_submission_action(
    engine: &mut JsEngine,
    form: NodeId,
    submitter: Option<Submitter>,
) -> Option<ControlAction> {
    {
        let doc = engine.host.doc.borrow();
        if !doc.scripting_enabled {
            return None;
        }
        if !doc.is_connected(form) {
            return Some(ControlAction::None);
        }
    }
    let Some(entries) = engine.collect_submission_entries(form, submitter).ok().flatten() else {
        return Some(ControlAction::None);
    };
    let dialog = {
        let doc = engine.host.doc.borrow();
        let button = submitter.filter(|button| is_submit_button(&doc, button.node));
        let method = button.and_then(|button| doc.get_attribute(button.node, "formmethod"))
            .or_else(|| doc.get_attribute(form, "method"));
        method.is_some_and(|method| method.eq_ignore_ascii_case("dialog")).then(|| {
            let button = button.map(|button| Submitter::from_document(&doc, button.node));
            dialog_submission(&doc, form, button)
        })
    };
    if let Some(dialog) = dialog {
        if let Some((node, value)) = dialog {
            engine.close_submitted_dialog(node, value);
        }
        return Some(ControlAction::Refresh);
    }
    Some(submission_navigation_from_entries(
        &engine.host.doc.borrow(), form, submitter, entries, engine.allows_local_files(),
        engine.host.has_transient_activation(),
    ))
}

/// Give the page's handlers the action first. False if the page has no thread,
/// in which case the caller performs the default itself.
fn offer_to_page(page: &Rc<RefCell<PageState>>, activation: Activation) -> bool {
    let p = page.borrow();
    p.live.as_ref().is_some_and(|live| {
        live.navigation == p.navigation_seq
            && live.sender.send(PageCmd::Activate(p.forms.clone(), activation, Instant::now())).is_ok()
    })
}

fn access_key_characters(controller: &gtk4::EventControllerKey, key: gtk4::gdk::Key,
    mods: gtk4::gdk::ModifierType) -> [Option<char>; 2]
{
    use gtk4::gdk::{KeyEvent, ModifierType, prelude::DisplayExtManual};
    let access = ModifierType::ALT_MASK | ModifierType::SHIFT_MASK;
    let other = ModifierType::CONTROL_MASK | ModifierType::META_MASK
        | ModifierType::SUPER_MASK | ModifierType::HYPER_MASK;
    if !mods.contains(access) || mods.intersects(other) {
        return [None, None];
    }
    // Shift is part of the shortcut. Also try the unshifted key so digits
    // can be used on keyboards where Shift turns them into punctuation.
    let unshifted = controller.current_event().and_then(|event| event.downcast::<KeyEvent>().ok())
        .and_then(|event| event.display()?.translate_key(event.keycode(), mods - access, event.layout() as i32))
        .and_then(|(key, _, _, _)| key.to_unicode());
    [unshifted, key.to_unicode().filter(|&key| Some(key) != unshifted)]
}

fn offer_access_key(page: &Rc<RefCell<PageState>>, key: char) -> bool {
    let nested = {
        let page = page.borrow();
        page.nested_focus.as_ref().map(|focus| (focus.target.clone(), page.pointer_sequence))
    };
    if let Some((target, pointer)) = nested {
        let matches = {
            let page = page.borrow();
            let state = page.child_frames(target.outer.source).lock().unwrap();
            state.child(target.outer.source.node()).filter(|frame| state.child_was_presented(frame)
                && Arc::ptr_eq(&frame.document_token, &target.outer.token))
                .and_then(|frame| frame.live_leaf_at(&target.path, None))
                .is_some_and(|(leaf, _)| leaf.document.access_key_target(key).is_some())
        };
        return matches && send_nested_input(page, target, child_events::Action::AccessKey(key), Some(pointer));
    }
    if let Some(source) = focused_frame(page) {
        return offer_child_interaction(page, source, |state, frame| {
            (state.child_was_presented(frame) && frame.document.access_key_target(key).is_some())
                .then_some(child_events::Action::AccessKey(key))
        });
    }
    if !with_document(page, |doc| doc.access_key_target(key).is_some()).unwrap_or(false) {
        return false;
    }
    let page = page.borrow();
    page.live.as_ref().is_some_and(|live| live.navigation == page.navigation_seq
        && live.sender.send(PageCmd::AccessKey(page.forms.clone(), key, Instant::now())).is_ok())
}

/// Whether [`apply_key`] may act on `key`.
fn has_default(key: gtk4::gdk::Key) -> bool {
    use gtk4::gdk::Key;
    matches!(key, Key::Return | Key::KP_Enter | Key::BackSpace | Key::Escape | Key::Up | Key::Down
        | Key::Left | Key::Right | Key::Page_Up | Key::Page_Down | Key::Home | Key::End)
        || key.to_unicode().is_some_and(|ch| !ch.is_control())
}

/// Whether a script could hear a key pressed in the control at `path`. Pages
/// without any skip the round trip through the page thread.
fn listens_for_keys(page: &Rc<RefCell<PageState>>, path: &[usize]) -> bool {
    with_document(page, |doc| {
        let mut node = path_to_node(doc, path);
        while let Some(current) = node {
            if ["onkeydown", "onkeyup"].iter().any(|name| doc.has_attribute(current, name)) {
                return true;
            }
            node = doc.parent(current);
        }
        !doc.get_elements_by_tag_name("script").is_empty()
    }).unwrap_or(false)
}

/// The default action of a key pressed in the focused control at `path`.
/// False if the key means nothing there.
fn apply_key(
    tab: &Tab,
    path: &[usize],
    key: gtk4::gdk::Key,
    shift: bool,
    url_entry: &Entry,
    status: &Label,
) -> bool {
    let control = with_document(&tab.page, |doc| {
        let node = path_to_node(doc, path)?;
        Some((doc.element_name(node).unwrap_or("").to_owned(), text_like(doc, node)))
    }).flatten();
    let Some((tag, is_text)) = control else {
        return false;
    };
    if adjust_focused_range(&tab.page, path, key) {
        return true;
    }
    let is_datalist_input = with_document(&tab.page, |doc| {
        path_to_node(doc, path).is_some_and(|node| datalist::is_suggestible_input(doc, node))
    }).unwrap_or(false);
    if is_datalist_input && matches!(key, gtk4::gdk::Key::Down | gtk4::gdk::Key::Up) {
        let forward = key == gtk4::gdk::Key::Down;
        show_datalist_popup(&tab.page, &tab.webview, path, Some(if forward { 0 } else { usize::MAX }));
        return true;
    }
    match key {
        gtk4::gdk::Key::BackSpace if is_text => {
            edit_focused_value(&tab.page, path, text_edit::remove_last_grapheme);
            if is_datalist_input { show_datalist_popup(&tab.page, &tab.webview, path, None); }
        }
        gtk4::gdk::Key::Return | gtk4::gdk::Key::KP_Enter => {
            let search = !shift
                && with_document(&tab.page, |doc| {
                    path_to_node(doc, path).is_some_and(|node| enter_submits(doc, node))
                }).unwrap_or(false);
            if search {
                submit_implicitly(&tab.page, &tab.webview, path, url_entry, status);
            } else if tag == "textarea" {
                edit_focused_value(&tab.page, path, |value| value.push('\n'));
            } else if is_text {
                submit_implicitly(&tab.page, &tab.webview, path, url_entry, status);
            } else {
                activate_focused_control(tab, path, url_entry, status);
            }
        }
        gtk4::gdk::Key::space if !is_text && !matches!(tag.as_str(), "a" | "area") => {
            activate_focused_control(tab, path, url_entry, status);
        }
        gtk4::gdk::Key::Down | gtk4::gdk::Key::Up if tag == "select" => {
            move_select(tab, path, key == gtk4::gdk::Key::Down);
        }
        gtk4::gdk::Key::Escape => {
            tab.page.borrow_mut().forms.focus = None;
            rerender_page(&tab.page);
        }
        _ => {
            if let Some(ch) = key.to_unicode().filter(|ch| is_text && !ch.is_control()) {
                edit_focused_value(&tab.page, path, |value| value.push(ch));
                if is_datalist_input { show_datalist_popup(&tab.page, &tab.webview, path, None); }
            } else {
                return false;
            }
        }
    }
    true
}

fn submit_implicitly(page: &Rc<RefCell<PageState>>, widget: &WebView, path: &[usize], entry: &Entry, status: &Label) {
    if !offer_to_page(page, Activation::ImplicitSubmit { path: path.to_vec() }) {
        submit_implicitly_default(page, widget, path, entry, status);
    }
}

fn submit_implicitly_default(page: &Rc<RefCell<PageState>>, widget: &WebView, path: &[usize], entry: &Entry, status: &Label) {
    let action = with_document(page, |doc| {
        let control = path_to_node(doc, path)?;
        Some(implicit_form_action(doc, &mut page.borrow_mut().forms, control))
    }).flatten();
    if let Some(action) = action {
        perform_control_action(action, page, widget, 0.0, 0.0, entry, status);
    }
}

fn implicit_form_action(doc: &mut Document, forms: &mut FormState, control: NodeId) -> ControlAction {
    let Some((form, submitter)) = implicit_submitter(doc, control) else { return ControlAction::None };
    submit_form(doc, forms, form, submitter)
}

fn implicit_submitter(doc: &Document, control: NodeId) -> Option<(NodeId, Option<Submitter>)> {
    if is_disabled(doc, control) {
        return None;
    }
    let form = form_owner(doc, control)?;
    let submitter = if let Some(node) = doc.default_form_submitter(form) {
        if is_disabled(doc, node) {
            return None;
        }
        Some(Submitter { node, image_coordinates: (0, 0) })
    } else if doc.is_legacy_xhtml_isindex(control) {
        None
    } else {
        let mut blocking_fields = doc.form_controls(form)
            .filter(|&node| doc.is_html_element(node, "input") && text_like(doc, node));
        if blocking_fields.next() != Some(control) || blocking_fields.next().is_some() {
            return None;
        }
        None
    };
    Some((form, submitter))
}

fn edit_focused_value(page: &Rc<RefCell<PageState>>, path: &[usize], edit: impl FnOnce(&mut String)) {
    if with_document(page, |doc| page.borrow_mut().forms.edit(doc, path, edit)) == Some(true) {
        rerender_page(page);
    }
}

fn close_datalist(page: &Rc<RefCell<PageState>>) -> bool {
    let active = page.borrow_mut().datalist.take();
    if let Some(active) = active {
        active.close();
        true
    } else {
        false
    }
}

#[derive(Clone)]
struct DatalistTarget {
    path: NodePath,
    child: Option<ChildDatalist>,
}

#[derive(Clone)]
struct ChildDatalist {
    focus: frames::Focus,
    host: frames::InlineTarget,
    token: Arc<()>,
    require_focus: bool,
}

impl DatalistTarget {
    fn with_control<T>(
        &self,
        page: &Rc<RefCell<PageState>>,
        action: impl FnOnce(&Document, &mut FormState, NodeId) -> T,
    ) -> Option<T> {
        let Some(child) = &self.child else {
            return with_document(page, |doc| {
                let node = path_to_node(doc, &self.path)?;
                datalist::is_suggestible_input(doc, node)
                    .then(|| action(doc, &mut page.borrow_mut().forms, node))
            }).flatten();
        };
        let host = child.focus.node();
        if !with_document(page, |doc| {
            child.host.resolve(doc) == Some(host) && disclosure_visible(doc, host)
        }).unwrap_or(false) {
            return None;
        }
        let page = page.borrow();
        if child.require_focus && page.frame_focus != Some(child.focus) {
            return None;
        }
        let mut state = page.child_frames(child.focus).lock().unwrap();
        if !state.child_document_is_current(host, &child.token) {
            return None;
        }
        let selected = state.focused_control(host);
        let frame = state.child_mut(host)?;
        let node = path_to_node(&frame.document, &self.path)?;
        ((!child.require_focus || selected == Some(node)) && datalist::is_suggestible_input(&frame.document, node))
            .then(|| action(&frame.document, &mut frame.forms, node))
    }

    fn repaint(&self, page: &Rc<RefCell<PageState>>, view: &WebView) {
        if let Some(child) = &self.child {
            repaint_child_controls(page, view, child.focus);
        } else {
            rerender_page(page);
        }
    }
}

fn focused_child_datalist(page: &Rc<RefCell<PageState>>, focus: frames::Focus) -> Option<DatalistTarget> {
    let host = with_document(page, |doc| frames::InlineTarget::from_document(doc, focus.node())).flatten()?;
    let page = page.borrow();
    let state = page.child_frames(focus).lock().unwrap();
    let node = state.focused_control(focus.node())?;
    let frame = state.child(focus.node())?;
    datalist::is_suggestible_input(&frame.document, node).then(|| DatalistTarget {
        path: node_path(&frame.document, node),
        child: Some(ChildDatalist { focus, host, token: frame.document_token.clone(), require_focus: true }),
    })
}

fn show_datalist_popup(page: &Rc<RefCell<PageState>>, view: &WebView, path: &[usize], initial: Option<usize>) {
    show_datalist_for_target(page, view, DatalistTarget { path: path.to_vec(), child: None }, initial);
}

fn show_datalist_for_target(
    page: &Rc<RefCell<PageState>>,
    view: &WebView,
    target: DatalistTarget,
    initial: Option<usize>,
) {
    if close_datalist(page) {
        view.grab_focus();
    }
    let Some((node, suggestions)) = target.with_control(page, |doc, forms, node| {
        let suggestions = datalist::suggestions(doc, node, &forms.current_value(doc, node));
        (node, suggestions)
    }) else { return };
    if suggestions.is_empty() {
        return;
    }
    let anchor = if let Some(child) = &target.child {
        let page = page.borrow();
        let state = page.child_frames(child.focus).lock().unwrap();
        if child.require_focus {
            state.focus_rects(child.focus.node()).and_then(|([left, top, width, height], rects)| {
                let [x, y, w, h] = *rects.first()?;
                (x < left + width && y < top + height && x + w > left && y + h > top)
                    .then_some((x.max(left), (y + h).min(top + height)))
            })
        } else {
            state.child(child.focus.node()).and_then(|frame| frame.control_anchor(node))
                .map(|[x, y, _, h]| (x, y + h))
        }
    } else {
        control_rect(page, node).map(|(x, y, _, height)| (x, y + height))
    };
    let Some((x, y)) = anchor else { return };
    let seq = page.borrow().navigation_seq;
    let page_for_click = Rc::downgrade(page);
    let page_for_close = Rc::downgrade(page);
    let page_for_key = Rc::downgrade(page);
    let view_for_key = view.downgrade();
    let click_target = target.clone();
    let view_for_click = view.downgrade();
    let values: Vec<_> = suggestions.iter().map(|suggestion| suggestion.value.clone()).collect();
    let Some(popup) = form_widgets::show_datalist(
        view,
        x,
        y,
        &suggestions,
        move |index| {
            let (Some(page), Some(view)) = (page_for_click.upgrade(), view_for_click.upgrade()) else { return };
            if page.borrow().navigation_seq != seq { return; }
            let Some(value) = values.get(index).cloned() else { return; };
            if let Some(child) = &click_target.child {
                let node = click_target.with_control(&page, |_, _, node| node);
                if let Some(node) = node {
                    if offer_child_interaction(&page, child.focus, |_, frame| Arc::ptr_eq(&child.token, &frame.document_token)
                        .then(|| child_events::Action::Value { node, value: value.clone() }))
                    {
                        close_datalist(&page);
                        view.grab_focus();
                        return;
                    }
                }
            }
            let changed = click_target.with_control(&page, |doc, forms, node| forms.set_value(doc, node, value));
            close_datalist(&page);
            view.grab_focus();
            if changed == Some(true) { click_target.repaint(&page, &view); }
        },
        move |key| {
            let (Some(page), Some(view)) = (page_for_key.upgrade(), view_for_key.upgrade()) else { return };
            if key == gtk4::gdk::Key::Escape || page.borrow().navigation_seq != seq {
                close_datalist(&page);
                if key == gtk4::gdk::Key::Escape {
                    view.grab_focus();
                }
                return;
            }
            if let Some(child) = &target.child {
                if !child.require_focus {
                    return;
                }
                if offer_child_key(&page, child.focus, key, false, false) {
                    return;
                }
            } else if with_document(&page, |doc| {
                path_to_node(doc, &target.path).is_some_and(|node| page_runtime::text_key_action(doc, node, key, false, false).is_some())
            }).unwrap_or(false) && offer_to_page(&page, Activation::KeyDown {
                path: target.path.clone(), key, shift: false, control: false,
            }) {
                return;
            }
            let changed = target.with_control(&page, |doc, forms, _| {
                forms.edit(doc, &target.path, |value| {
                    if key == gtk4::gdk::Key::BackSpace {
                        text_edit::remove_last_grapheme(value);
                    } else if let Some(ch) = key.to_unicode().filter(|ch| !ch.is_control()) {
                        value.push(ch);
                    }
                })
            });
            if changed == Some(true) { target.repaint(&page, &view); }
            show_datalist_for_target(&page, &view, target.clone(), None);
        },
        move |popover| {
            if let Some(page) = page_for_close.upgrade() {
                let mut state = page.borrow_mut();
                if state.datalist.as_ref().is_some_and(|active| active.is_popover(popover)) {
                    state.datalist = None;
                }
            }
        },
        || true,
    ) else { return };
    if let Some(index) = initial {
        let selected = if index == usize::MAX { suggestions.len().saturating_sub(1) } else { index };
        popup.select(Some(selected));
    }
    page.borrow_mut().datalist = Some(popup);
}

fn offer_open_select_key(
    page: &Rc<RefCell<PageState>>, key: gtk4::gdk::Key, shift: bool, control: bool,
) -> bool {
    with_document(page, |doc| doc.open_select_picker()).flatten()
        .is_some_and(|select| offer_select_key(page, select, key, shift, control))
}

fn offer_focused_select_key(
    page: &Rc<RefCell<PageState>>, key: gtk4::gdk::Key, shift: bool, control: bool,
) -> bool {
    let focused = page.borrow().live.as_ref().and_then(|live| live.focus.get());
    let select = with_document(page, |doc| {
        doc.open_select_picker().or_else(|| {
            let select = listbox_input::focus_owner(doc, focused?)?;
            with_control_box(page, select, |b| b.is_base_select_listbox() || b.custom_select_picker)
                .unwrap_or(false).then_some(select)
        })
    }).flatten();
    select.is_some_and(|select| offer_select_key(page, select, key, shift, control))
}

fn offer_select_key(
    page: &Rc<RefCell<PageState>>, select: NodeId, key: gtk4::gdk::Key, shift: bool, control: bool,
) -> bool {
    let state = page.borrow();
    state.live.as_ref().is_some_and(|live| {
        live.navigation == state.navigation_seq
            && live.sender.send(PageCmd::SelectKey(select, key, shift, control, Instant::now())).is_ok()
    })
}

fn active_listbox(doc: &Document) -> Option<NodeId> {
    doc.get_elements_by_tag_name("option").into_iter()
        .find(|&option| doc.has_attribute(option, "focused") && doc.focus_allowed(option))
        .and_then(|option| doc.option_select(option))
}

fn focus_next_control(tab: &Tab, backward: bool) -> bool {
    let page = &tab.page;
    if let Some(focus) = focused_frame(page) {
        if advance_frame_element_focus(tab, focus, backward) {
            return true;
        }
    }
    let previous_frame = page.borrow().frame_focus;
    // Do not hold the document lock while collecting frame bounds. The
    // render worker publishes frame state before taking the document lock.
    let frames: HashMap<_, _> = {
        let state = page.borrow();
        let mut targets = HashMap::new();
        for (child, make_focus) in [
            (&state.frames, frames::Focus::Frameset as fn(NodeId) -> frames::Focus),
            (&state.iframe_frames, frames::Focus::Inline),
        ] {
            for frame in &child.lock().unwrap().content {
                let [x, y, width, height] = frame.slot.bounds;
                if width > 0.0 && height > 0.0 {
                    targets.insert(frame.slot.node, (make_focus(frame.slot.node), (x, y, width, height)));
                }
            }
        }
        targets
    };
    #[cfg(feature = "media")]
    let seek_controls = tab.webview.seek_controls();
    #[cfg(not(feature = "media"))]
    let seek_controls: Vec<NodeId> = Vec::new();
    let (target, frame, modal, rect, repaint) = with_document(page, |doc| {
        let modal = doc.active_modal_dialog().is_some();
        let (target, frame, rect, previous_control) = {
            let state = page.borrow();
            let tree = state.tree.lock().unwrap();
            let links = tree.as_ref().map(|tree| link_focus::fragments(doc, &tree.root)).unwrap_or_default();
            let frame_at = |node| {
                let &(focus, rect) = frames.get(&node)?;
                focusable_frame(doc, tree.as_deref(), focus).then_some((focus, rect))
            };
            let mut controls = Vec::new();
            for node in doc.get_elements_by_tag_name("*") {
                if !disclosure_visible(doc, node) || !doc.dialog_allows_interaction(node) {
                    continue;
                }
                // The DOM retains an object's fallback even when its resource
                // replaced it. Only the active representation participates.
                if tree.as_ref().is_some_and(|tree| {
                    std::iter::successors(doc.parent(node), |&parent| doc.parent(parent))
                        .any(|parent| doc.is_html_element(parent, "object") && embedded_box(&tree.root, parent).is_some())
                }) {
                    continue;
                }
                if frame_at(node).is_some() || links.contains_key(&node) || seek_controls.contains(&node)
                    || labelable(doc, node) && !is_disabled(doc, node)
                    || doc.summary_details(node).is_some()
                    || doc.is_html_element(node, "details") && doc.details_summary(node).is_none()
                {
                    controls.push((node, None));
                }
                if image_map::has_map(doc, node) && image_map::allows_focus(doc, node) {
                    if let Some(image_box) = tree.as_ref().and_then(|tree| image_map::image_box(doc, &tree.root, node)) {
                        controls.extend(image_map::links(doc, node)
                            .filter(|&area| {
                                let text_link = links.contains_key(&area)
                                    && disclosure_visible(doc, area)
                                    && doc.dialog_allows_interaction(area);
                                !text_link && image_map::focus_bounds(doc, area, image_rect(image_box)).is_some()
                            })
                            .map(|area| (area, Some(node))));
                    }
                }
            }
            let mut controls: Vec<_> = controls.into_iter().filter_map(|(node, image)| {
                let index = doc.get_attribute(node, "tabindex")
                    .and_then(|value| value.trim().parse::<i32>().ok()).unwrap_or(0);
                (index >= 0).then_some((index == 0, index, (node, image)))
            }).collect();
            controls.sort_by_key(|&(ordinary, index, _)| (ordinary, index));
            if backward {
                controls.reverse();
            }
            let focused = state.live.as_ref().and_then(|live| live.focus.get());
            let previous_control = focused.filter(|&node| doc.focus_allowed(node))
                .map(|node| listbox_input::focus_owner(doc, node).unwrap_or(node))
                .or_else(|| active_listbox(doc)).or_else(|| state.forms.focus_target(doc))
                .map(|node| (node, state.forms.map_area_image(doc, node)))
                .or_else(|| controls.iter().map(|entry| entry.2)
                    .find(|&(node, _)| doc.has_attribute(node, "focused")));
            let current = state.frame_focus.and_then(|focus| frame_at(focus.node()).map(|_| (focus.node(), None)))
                .or(previous_control);
            let next = current.and_then(|target| controls.iter().position(|entry| entry.2 == target))
                .map_or(0, |index| index + 1);
            let next = if modal && next == controls.len() { 0 } else { next };
            let target = controls.get(next).map(|entry| entry.2);
            let frame = target.and_then(|(node, _)| frame_at(node));
            let rect = frame.map(|(_, rect)| rect)
                .or_else(|| {
                    let (area, image) = target?;
                    let image_box = image_map::image_box(doc, &tree.as_ref()?.root, image?)?;
                    image_map::focus_bounds(doc, area, image_rect(image_box))
                })
                .or_else(|| target.and_then(|(node, _)| links.get(&node)?.first().copied()));
            (target, frame.map(|(focus, _)| focus), rect, previous_control.is_some())
        };
        let mut state = page.borrow_mut();
        state.frame_focus = frame;
        match (frame, target) {
            (None, Some((area, Some(image)))) => state.forms.focus_map_area(doc, area, image),
            (None, Some((node, None))) => state.forms.focus_control(doc, node),
            _ => state.forms.focus = None,
        }
        let repaint = previous_control || frame.is_none() && target.is_some();
        let target = target.map(|(node, image)| image.unwrap_or(node));
        (target, frame, modal, rect, repaint)
    }).unwrap_or_default();

    clear_frame_element_focus(page, previous_frame);
    if let Some(focus) = frame {
        advance_frame_element_focus(tab, focus, backward);
    }
    if repaint {
        rerender_page(page);
    }
    tab.webview.queue_draw();
    if let Some(node) = target {
        #[cfg(feature = "media")]
        if seek_controls.contains(&node) {
            tab.webview.focus_seek_control(node);
        }
        if let (Some((_, y, _, height)), Some(scrolled)) = (
            rect.or_else(|| control_rect(page, node)),
            tab.webview.ancestor(ScrolledWindow::static_type()).and_then(|w| w.downcast::<ScrolledWindow>().ok()),
        ) {
            let adjustment = scrolled.vadjustment();
            if y < adjustment.value() {
                adjustment.set_value(y);
            } else if y + height > adjustment.value() + adjustment.page_size() {
                adjustment.set_value(y + height - adjustment.page_size());
            }
        }
        true
    } else {
        modal
    }
}

fn control_box(box_node: &donnatella_layout::BoxNode, id: NodeId) -> Option<&donnatella_layout::BoxNode> {
    if box_node.element == Some(id) && box_node.width > 0.0 && box_node.height > 0.0 {
        Some(box_node)
    } else {
        box_node.children.iter().find_map(|child| control_box(child, id))
    }
}

fn with_control_box<T>(
    page: &Rc<RefCell<PageState>>,
    node: NodeId,
    action: impl FnOnce(&donnatella_layout::BoxNode) -> T,
) -> Option<T> {
    let slot = page.borrow().tree.clone();
    with_control_box_tree(&slot, node, action)
}

fn with_control_box_tree<T>(
    slot: &Mutex<Option<Arc<donnatella_layout::BoxTree>>>,
    node: NodeId,
    action: impl FnOnce(&donnatella_layout::BoxNode) -> T,
) -> Option<T> {
    let guard = slot.lock().unwrap();
    control_box(&guard.as_ref()?.root, node).map(action)
}

fn text_caret_at(doc: &Document, node: NodeId, control: &donnatella_layout::BoxNode, point: [f64; 2]) -> Option<u32> {
    let metrics = donnatella_render::PangoMetrics::new();
    let offset = donnatella_render::control_text_offset_at(control, &metrics, point)?;
    text_control_utf16_offset(doc, node, control, offset)
}

fn text_drag_at(
    doc: &Document, node: NodeId, control: &donnatella_layout::BoxNode, point: [f64; 2], advance: bool,
) -> Option<(TextDragUpdate, bool)> {
    let metrics = donnatella_render::PangoMetrics::new();
    let hit = donnatella_render::control_text_drag_at(control, &metrics, point, advance)?;
    let offset = text_control_utf16_offset(doc, node, control, hit.offset)?;
    Some((TextDragUpdate { offset, scroll: hit.scroll }, hit.continues))
}

fn text_control_utf16_offset(
    doc: &Document, node: NodeId, control: &donnatella_layout::BoxNode, offset: usize,
) -> Option<u32> {
    let value = doc.text_control_edit_value(node)?;
    if offset == 0 { return Some(0); }
    if doc.is_input_type(node, "password") {
        let count = offset / '\u{2022}'.len_utf8();
        return Some(value.chars().take(count).map(|ch| ch.len_utf16() as u32).sum());
    }
    (control.control_label.as_deref() == Some(value.as_str()))
        .then(|| value[..value.floor_char_boundary(offset.min(value.len()))].encode_utf16().count() as u32)
}

#[cfg(feature = "media")]
fn seek_media_control(page: &Rc<RefCell<PageState>>, action: media::ControlSeek) -> bool {
    let valid = with_document(page, |doc| {
        doc.dialog_allows_interaction(action.request.node)
            && form_state::disclosure_visible(doc, action.request.node)
            && action.request.current(doc).is_some_and(|request| request.controls)
    }).unwrap_or(false);
    if !valid {
        return false;
    }
    let page = page.borrow();
    page.live.as_ref().filter(|live| live.navigation == page.navigation_seq)
        .is_some_and(|live| live.sender.send(PageCmd::SeekMediaControl(action)).is_ok())
}

#[cfg(feature = "media")]
fn media_bounds(page: &Rc<RefCell<PageState>>, node: NodeId) -> [f64; 4] {
    let visible = with_document(page, |doc| form_state::disclosure_visible(doc, node)).unwrap_or(false);
    if visible {
        if let Some((x, y, width, height)) = control_rect(page, node) {
            return [x, y, width, height];
        }
    }
    [0.0; 4]
}

#[cfg(feature = "media")]
fn autoload_media(tab: &Tab, navigation: u64) {
    for (request, policy) in with_document(&tab.page, |doc| media::autoload(doc)).unwrap_or_default() {
        let request = Arc::new(request);
        if tab.webview.begin_automatic_media(&request, policy) {
            load_media(tab.id, navigation, request);
        }
    }
}

#[cfg(feature = "media")]
fn load_media(tab_id: usize, navigation: u64, request: Arc<media::Request>) {
    spawn_worker(move || {
        let bytes = media::fetch(&request);
        inbox().lock().unwrap().push(InboxMsg::MediaLoaded { tab_id, navigation, request, bytes });
    });
}

fn control_rect(page: &Rc<RefCell<PageState>>, node: NodeId) -> Option<(f64, f64, f64, f64)> {
    with_control_box(page, node, box_rect)
}

fn image_submit_coordinates(control: &donnatella_layout::BoxNode, [x, y]: [f64; 2]) -> (i32, i32) {
    control.image_button_content_rect().map_or((0, 0), |[left, top, _, _]| {
        ((x - left).floor() as i32, (y - top).floor() as i32)
    })
}

fn box_rect(node: &donnatella_layout::BoxNode) -> (f64, f64, f64, f64) {
    (node.x, node.y, node.width, node.height)
}

fn with_image_box<T>(page: &Rc<RefCell<PageState>>, doc: &Document, node: NodeId, action: impl FnOnce(&donnatella_layout::BoxNode) -> T) -> Option<T> {
    let slot = page.borrow().tree.clone();
    let guard = slot.lock().unwrap();
    image_map::image_box(doc, &guard.as_ref()?.root, node).map(action)
}

fn image_map_hit<'a>(page: &Rc<RefCell<PageState>>, doc: &'a Document, node: NodeId, x: f64, y: f64) -> Option<image_map::MapHit<'a>> {
    if !image_map::has_map(doc, node) {
        return None;
    }
    with_image_box(page, doc, node, |b| image_map::hit(doc, node, (x, y), image_rect(b))).flatten()
}

enum ControlAction {
    None,
    Navigate { request: Submission, target: Option<String>, user_activation: bool },
    FollowLink(page_runtime::ScriptedLink),
    Download(downloads::Request),
    Refresh,
    Validation { node: NodeId },
    NestedValidation(child_events::NestedValidation),
    Select { node: NodeId, path: NodePath, choices: Vec<forms::SelectOption>, multiple: bool },
    Suggestions { node: NodeId },
    TemporalPicker { node: NodeId, kind: TemporalInputKind, value: String },
    ColorPicker { node: NodeId, color: donnatella_css::Color, alpha: bool },
    Upload { node: NodeId, multiple: bool, accept: Option<String> },
    /// The submission was refused; the text says why.
    Blocked(&'static str),
}

fn script_picker_action(doc: &Document, node: NodeId) -> Option<ControlAction> {
    if node as usize >= doc.node_count() || !doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
        || !disclosure_visible(doc, node) || is_disabled(doc, node)
    {
        return None;
    }
    let multiple = doc.has_attribute(node, "multiple");
    if doc.is_html_element(node, "select") {
        return Some(ControlAction::Select {
            node, path: node_path(doc, node), choices: options(doc, node), multiple,
        });
    }
    if doc.is_input_type(node, "file") {
        return Some(ControlAction::Upload {
            node, multiple, accept: doc.get_attribute(node, "accept").map(str::to_owned),
        });
    }
    if let Some(action) = color_picker_action(doc, node) {
        return Some(action);
    }
    if let Some(kind) = doc.temporal_input_kind(node).filter(|_| form_state::temporal_picker_allowed(doc, node)) {
        let value = doc.numeric_input_value(node)?.into_owned();
        return Some(ControlAction::TemporalPicker { node, kind, value });
    }
    datalist::is_suggestible_input(doc, node).then_some(ControlAction::Suggestions { node })
}

fn color_picker_action(doc: &Document, node: NodeId) -> Option<ControlAction> {
    let color = donnatella_css::color_input_color(doc, node)?;
    Some(ControlAction::ColorPicker { node, color, alpha: doc.has_attribute(node, "alpha") })
}

fn activate_base_listbox(doc: &mut Document, state: &mut FormState, select: NodeId, hit: NodeId) -> ControlAction {
    if is_disabled(doc, select) {
        return ControlAction::None;
    }
    state.focus_control(doc, select);
    if let Some(option) = ancestor_element(doc, hit, "option") {
        state.apply_to_snapshot(doc, doc.scripting_enabled);
        let active = !doc.has_attribute(select, "multiple") || !doc.option_selected(option);
        state.select(doc, select, option, active);
    }
    ControlAction::Refresh
}

fn activate_control(
    doc: &mut Document,
    state: &mut FormState,
    node: NodeId,
    image_coordinates: (i32, i32),
    checkable_default: Option<NodeId>,
) -> ControlAction {
    if is_disabled(doc, node) {
        return if state.focus.take().is_some() {
            ControlAction::Refresh
        } else {
            ControlAction::None
        };
    }
    state.focus_control(doc, node);
    let tag = doc.element_name(node).unwrap_or("");
    let ty = input_type(doc, node);
    if tag == "input" && matches!(ty.as_str(), "checkbox" | "radio") {
        if checkable_default == Some(node) {
            state.accept_native_checkable(doc, node);
        } else {
            state.toggle(doc, node);
        }
    } else if tag == "select" {
        state.apply_to_snapshot(doc, doc.scripting_enabled);
        return ControlAction::Select {
            node,
            path: node_path(doc, node),
            choices: options(doc, node),
            multiple: doc.has_attribute(node, "multiple"),
        };
    } else if tag == "input" && ty == "file" {
        return ControlAction::Upload {
            node,
            multiple: doc.has_attribute(node, "multiple"),
            accept: doc.get_attribute(node, "accept").map(str::to_owned),
        };
    } else if tag == "input" && ty == "color" {
        state.apply_to_snapshot(doc, doc.scripting_enabled);
        return color_picker_action(doc, node).unwrap_or(ControlAction::Refresh);
    } else if let Some(kind) = doc.temporal_input_kind(node).filter(|_| form_state::temporal_picker_allowed(doc, node)) {
        return ControlAction::TemporalPicker { node, kind, value: state.current_value(doc, node) };
    } else if matches!(tag, "input" | "button") && ty == "reset" {
        if let Some(form) = form_owner(doc, node) {
            state.reset(doc, form);
        }
    } else if is_submit_button(doc, node) {
        if let Some(form) = form_owner(doc, node) {
            let action = submit_form(doc, state, form, Some(Submitter { node, image_coordinates }));
            if !matches!(action, ControlAction::None) {
                return action;
            }
        }
    }
    ControlAction::Refresh
}

fn perform_control_action(
    action: ControlAction,
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    x: f64,
    y: f64,
    entry: &Entry,
    status: &Label,
) {
    match action {
        ControlAction::None | ControlAction::NestedValidation(_) => {}
        ControlAction::Blocked(reason) => status.set_label(reason),
        ControlAction::Validation { node } => {
            let message = with_document(page, |doc| {
                if !doc.is_connected(node) || !doc.control_validation_fails(node) { return None; }
                let message = doc.validation_message(node);
                page.borrow_mut().forms.focus_control(doc, node);
                Some(message)
            }).flatten();
            if let Some(message) = message {
                set_frame_focus(page, widget, None);
                status.set_label(&message);
                if let Some((left, top, width, height)) = control_rect(page, node) {
                    if let Some(scrolled) = widget.ancestor(ScrolledWindow::static_type()).and_then(|w| w.downcast::<ScrolledWindow>().ok()) {
                        let adjustment = scrolled.vadjustment();
                        if top < adjustment.value() { adjustment.set_value(top); }
                        else if top + height > adjustment.value() + adjustment.page_size() {
                            adjustment.set_value(top + height - adjustment.page_size());
                        }
                    }
                    form_widgets::show_validation(widget, left + width / 2.0, top + height, &message);
                }
                widget.queue_draw();
            }
        },
        ControlAction::Navigate { request, target, .. } => follow_target(page, request, target, entry, status, false, top_link_policy(page)),
        ControlAction::FollowLink(link) => {
            follow_target(page, Submission::Get { form_policy: None, url: link.url }, link.target, entry, status, link.user_activation, link.policy);
        }
        ControlAction::Download(download) => begin_download(page, download, status),
        ControlAction::Refresh => rerender_page(page),
        ControlAction::Select { node, path, choices, multiple } => {
            let (x, y) = control_rect(page, node)
                .map_or((x, y), |(left, top, width, height)| (left + width / 2.0, top + height));
            let seq = page.borrow().navigation_seq;
            let page = Rc::downgrade(page);
            form_widgets::show_select(widget, x, y, choices, multiple, move |option, active| {
                let Some(page) = page.upgrade() else { return };
                if page.borrow().navigation_seq != seq {
                    return;
                }
                with_document(&page, |doc| {
                    if let Some(node) = path_to_node(doc, &path) {
                        page.borrow_mut().forms.select(doc, node, option, active);
                    }
                });
                rerender_page(&page);
            });
        }
        ControlAction::Suggestions { node } => {
            if let Some(path) = with_document(page, |doc| node_path(doc, node)) {
                show_datalist_popup(page, widget, &path, None);
            }
        }
        ControlAction::TemporalPicker { node, kind, value } => {
            let Some((left, top, width, height)) = control_rect(page, node) else { return };
            let navigation = page.borrow().navigation_seq;
            let page = Rc::downgrade(page);
            form_widgets::show_temporal_picker(widget, left + width / 2.0, top + height, kind, &value, move |value| {
                let Some(page) = page.upgrade() else { return true };
                if page.borrow().navigation_seq != navigation {
                    return true;
                }
                let accepted = with_document(&page, |doc| {
                    if doc.temporal_input_kind(node) != Some(kind) || !form_state::temporal_picker_allowed(doc, node) {
                        return Some(false);
                    }
                    page.borrow_mut().forms.choose_temporal_value(doc, node, value)
                }).unwrap_or(Some(false));
                if accepted == Some(true) {
                    rerender_page(&page);
                }
                accepted.is_some()
            });
        }
        ControlAction::ColorPicker { node, color, alpha } => {
            let navigation = page.borrow().navigation_seq;
            let page = Rc::downgrade(page);
            form_widgets::choose_color(widget, color, alpha, move |color| {
                let Some(page) = page.upgrade() else { return };
                if page.borrow().navigation_seq == navigation
                    && with_document(&page, |doc| page.borrow_mut().forms.choose_color(doc, node, color)) == Some(true)
                {
                    rerender_page(&page);
                }
            });
        }
        ControlAction::Upload { node, multiple, accept } => {
            let seq = page.borrow().navigation_seq;
            let page = Rc::downgrade(page);
            let status = status.clone();
            form_widgets::choose_files(widget, multiple, accept.as_deref(), move |result| {
                let Some(page) = page.upgrade() else { return };
                if page.borrow().navigation_seq != seq {
                    return;
                }
                if !with_document(&page, |doc| {
                    (node as usize) < doc.node_count()
                        && doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
                        && doc.is_input_type(node, "file")
                        && !is_disabled(doc, node)
                }).unwrap_or(false) {
                    return;
                }
                match result {
                    Ok(files) => {
                        page.borrow_mut().forms.files.insert(node, files.into());
                        rerender_page(&page);
                    }
                    Err(message) => status.set_label(&message),
                }
            });
        }
    }
}

fn activate_focused_control(tab: &Tab, path: &[usize], entry: &Entry, status: &Label) {
    if !offer_to_page(&tab.page, Activation::Keyboard { path: path.to_vec() }) {
        activate_focused_default(tab, path, None, entry, status);
    }
}

fn activate_focused_default(tab: &Tab, path: &[usize], checkable_default: Option<NodeId>, entry: &Entry, status: &Label) {
    let action = with_document(&tab.page, |doc| {
        let node = path_to_node(doc, path)?;
        let image = tab.page.borrow().forms.map_area_image(doc, node);
        if let Some(image) = image {
            with_image_box(&tab.page, doc, image, |b| image_map::focus_bounds(doc, node, image_rect(b))).flatten()?;
            let href = image_map::area_href(doc, image, node)?;
            let url = image_map::link_url(doc, href);
            return Some((link_action(doc, node, url), None));
        }
        if link_focus::is_link(doc, node) {
            let href = doc.get_attribute(node, "href")?;
            return Some((link_action(doc, node, image_map::link_url(doc, href)), None));
        }
        let rect = control_rect(&tab.page, node);
        let base_listbox = doc.is_html_element(node, "select")
            && with_control_box(&tab.page, node, donnatella_layout::BoxNode::is_base_select_listbox).unwrap_or(false);
        let mut state = tab.page.borrow_mut();
        let details = doc.summary_details(node).or_else(|| {
            (doc.is_html_element(node, "details") && doc.details_summary(node).is_none()).then_some(node)
        });
        let action = if let Some(details) = details {
            state.forms.toggle_disclosure(doc, node, details);
            ControlAction::Refresh
        } else if base_listbox {
            activate_base_listbox(doc, &mut state.forms, node, node)
        } else {
            activate_control(doc, &mut state.forms, node, (0, 0), checkable_default)
        };
        Some((action, rect))
    }).flatten();
    if let Some((action, rect)) = action {
        let (x, y) = rect.map_or((0.0, 0.0), |(x, y, width, height)| (x + width / 2.0, y + height));
        perform_control_action(action, &tab.page, &tab.webview, x, y, entry, status);
    }
}

fn move_select(tab: &Tab, path: &[usize], forward: bool) {
    let page = &tab.page;
    with_document(page, |doc| {
        let Some(select) = path_to_node(doc, path) else { return };
        step_select(doc, &mut page.borrow_mut().forms, select, forward);
    });
    rerender_page(page);
}

enum RangeEdit {
    Fraction(f64),
    Step { down: bool, count: i32 },
}

pub(crate) struct RangePointer {
    active_element: Option<NodeId>,
    form_mouse: Option<page_runtime::FormMousePress>,
    active_child: Option<ActiveChildPointer>,
    input: PointerClick,
    id: u64,
    point: [f64; 2],
    viewport_point: [f64; 2],
    next_viewport_scroll: Option<Instant>,
    pressed: bool,
    drag: Option<RangeDrag>,
    child: Option<ChildRangeCapture>,
    text: Option<Box<TextPointer>>,
}

const TEXT_AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(48);

#[derive(Clone, Copy, PartialEq, Eq)]
struct TextDragUpdate {
    offset: u32,
    scroll: Option<[u32; 2]>,
}

#[derive(Clone)]
struct TextPointer {
    target: TextPointerTarget,
    focus: NativeFocus,
    last: Option<TextDragUpdate>,
    last_child_viewport: Option<(u64, [f64; 2])>,
    next_scroll: Option<Instant>,
}

impl TextPointer {
    fn new(target: TextPointerTarget, focus: NativeFocus) -> Box<Self> {
        Box::new(Self { target, focus, last: None, last_child_viewport: None, next_scroll: None })
    }

    fn is_current(&self, page: &Rc<RefCell<PageState>>) -> bool {
        let node = match &self.target {
            TextPointerTarget::Local { node, .. } | TextPointerTarget::Direct { node, .. }
                | TextPointerTarget::Nested { node, .. } => *node,
        };
        if self.focus.get() != Some(node) {
            return false;
        }
        let eligible = |doc: &Document| doc.is_connected(node) && doc.focus_allowed(node)
            && disclosure_visible(doc, node) && doc.text_selection_applies(node);
        match &self.target {
            TextPointerTarget::Local { accepted, .. } => {
                accepted.as_ref().is_none_or(|accepted| accepted.load(Ordering::Acquire))
                    && with_document(page, |doc| eligible(doc)).unwrap_or(false)
            }
            TextPointerTarget::Direct { target, .. } => {
                if !scripted_child_is_current(page, target) { return false; }
                let state = page.borrow();
                let frames = state.child_frames(target.source).lock().unwrap();
                frames.child(target.source.node()).is_some_and(|frame| eligible(&frame.document)
                    && control_box(&frame.tree.root, node).is_some())
            }
            TextPointerTarget::Nested { target, .. } => {
                let navigation = page.borrow().navigation_seq;
                with_nested_document(page, navigation, target, |_, doc| eligible(doc)).unwrap_or(false)
            }
        }
    }

    fn update(&mut self, sample: Option<(TextDragUpdate, bool)>, now: Instant) {
        if let Some((update, true)) = sample {
            self.last = Some(update);
            self.next_scroll.get_or_insert(now + TEXT_AUTOSCROLL_INTERVAL);
        } else {
            self.last = sample.map(|(update, _)| update);
            self.next_scroll = None;
        }
    }
}

#[derive(Clone)]
enum TextPointerTarget {
    Local { node: NodeId, anchor: u32, accepted: Option<Arc<AtomicBool>> },
    Direct { target: child_events::Target, node: NodeId },
    Nested { target: child_events::NestedTarget, node: NodeId },
}

enum ActiveChildPointer {
    Direct(child_events::Target),
    Nested(child_events::NestedTarget),
    Static { source: frames::Focus, token: Arc<()>, link: NodeId },
    NestedStatic(NestedStaticPress),
}

#[derive(Clone)]
struct NestedStaticPress {
    source: frames::Focus,
    token: Arc<()>,
    link: embedded::NestedStaticLink,
    host: Option<child_events::NestedTarget>,
}

#[derive(Clone, Copy)]
pub(crate) struct RangeDrag {
    node: NodeId,
    initial: f64,
    offset: f64,
    edited: bool,
}

#[derive(Clone)]
struct ChildRangePointer {
    source: frames::Focus,
    node: NodeId,
    token: Arc<()>,
    local: Option<RangeDrag>,
}

#[derive(Clone)]
enum ChildRangeCapture {
    Direct(ChildRangePointer),
    Nested { target: child_events::NestedTarget, node: NodeId },
}

fn start_range_drag(
    doc: &mut Document,
    forms: &mut FormState,
    node: NodeId,
    press: f64,
    current: f64,
    thumb_radius: f64,
) -> Option<RangeDrag> {
    if is_disabled(doc, node) {
        return None;
    }
    let initial = doc.numeric_input_as_number(node)?;
    let thumb = doc.input_range_fraction(node)?;
    let on_thumb = (press - thumb).abs() <= thumb_radius;
    let offset = if on_thumb { press - thumb } else { 0.0 };
    let edited = (!on_thumb || current != press)
        && adjust_range(doc, forms, node, RangeEdit::Fraction(current - offset));
    Some(RangeDrag { node, initial, offset, edited })
}

fn update_range_drag(
    doc: &mut Document,
    forms: &mut FormState,
    drag: &mut RangeDrag,
    position: Option<f64>,
    released: bool,
) -> bool {
    let node = drag.node;
    if !form_state::disclosure_visible(doc, node) || is_disabled(doc, node) {
        return false;
    }
    let edited = position.is_some_and(|position| {
        adjust_range(doc, forms, node, RangeEdit::Fraction(position - drag.offset))
    });
    drag.edited |= edited;
    let committed = released && drag.edited
        && doc.numeric_input_as_number(node).is_some_and(|value| value != drag.initial);
    if committed {
        forms.commit_value_edit(doc, node);
    }
    edited || committed
}

fn begin_range_pointer(
    page: &Rc<RefCell<PageState>>,
    doc: &mut Document,
    node: NodeId,
    press: [f64; 2],
    pointer: u64,
) {
    let Some(track) = with_control_box(page, node, |b| b.range_track()).flatten() else { return };
    let Some((position, radius)) = track.position(press) else { return };
    let mut state = page.borrow_mut();
    let current = state.range_pointer.as_ref().filter(|current| current.id == pointer);
    let point = current.map_or(press, |current| current.point);
    let Some((current_position, _)) = track.position(point) else { return };
    let Some(mut drag) = start_range_drag(doc, &mut state.forms, node, position, current_position,
        radius) else { return };
    if let Some(current) = state.range_pointer.as_mut().filter(|current| current.id == pointer && current.pressed) {
        current.drag = Some(drag);
    } else {
        update_range_drag(doc, &mut state.forms, &mut drag, None, true);
    }
}

fn move_range_pointer(page: &Rc<RefCell<PageState>>, widget: &WebView, point: [f64; 2], released: bool) -> bool {
    track_selection_viewport_point(page, point);
    let (drag, child, text, id, moved) = {
        let mut state = page.borrow_mut();
        let Some(pointer) = state.range_pointer.as_mut().filter(|pointer| pointer.pressed) else {
            return false;
        };
        let moved = pointer.point != point;
        pointer.point = point;
        pointer.pressed = !released;
        let drag = if released { pointer.drag.take() } else { pointer.drag };
        let child = if released { pointer.child.take() } else { pointer.child.clone() };
        let text = if released { pointer.text.take() } else { pointer.text.clone() };
        (drag, child, text, pointer.id, moved)
    };
    if let Some(text) = text.filter(|_| moved) {
        let point = clamp_selection_point(page, point);
        move_text_pointer(page, *text, id, point, Instant::now(), false, None);
    }
    if let Some(child) = child {
        let point = moved.then_some(point);
        match child {
            ChildRangeCapture::Direct(child) => move_child_range_pointer(page, widget, child, id, point, released),
            ChildRangeCapture::Nested { target, node } => move_nested_range_pointer(page, target, node, id, point, released),
        }
        return true;
    }
    let Some(mut drag) = drag else { return false };
    let track = with_control_box(page, drag.node, |b| b.range_track()).flatten();
    let changed = with_document(page, |doc| {
        let mut state = page.borrow_mut();
        let position = track.filter(|_| moved).and_then(|track| track.position(point))
            .map(|(position, _)| position);
        let changed = update_range_drag(doc, &mut state.forms, &mut drag, position, released);
        if !released {
            if let Some(pointer) = &mut state.range_pointer {
                pointer.drag = Some(drag);
            }
        }
        changed
    }).unwrap_or(false);
    if changed {
        rerender_page(page);
    }
    true
}

fn track_selection_viewport_point(page: &Rc<RefCell<PageState>>, point: [f64; 2]) {
    let viewport = viewport_point(page, point[0], point[1]);
    if let Some(pointer) = page.borrow_mut().range_pointer.as_mut().filter(|pointer| pointer.pressed) {
        pointer.viewport_point = viewport;
    }
}

fn viewport_edge_step(point: f64, size: f64) -> f64 {
    let distance = point - point.clamp(0.0, size.max(0.0));
    if distance == 0.0 { return 0.0; }
    distance.signum() * (distance.abs() / 2.0).clamp(6.0, 48.0)
}

fn clamp_selection_point(page: &Rc<RefCell<PageState>>, point: [f64; 2]) -> [f64; 2] {
    let Some(viewport) = page.borrow().viewport.upgrade() else { return point };
    let clamp = |value: f64, axis: gtk4::Adjustment| {
        let start = axis.value();
        value.clamp(start, start + (axis.page_size() - 0.25).max(0.0))
    };
    [clamp(point[0], viewport.hadjustment()), clamp(point[1], viewport.vadjustment())]
}

fn tick_text_autoscroll(page: &Rc<RefCell<PageState>>, widget: &WebView, now: Instant) {
    let (capture, id, point, viewport_due, viewport) = {
        let state = page.borrow();
        if state.loading_document || state.live.is_none() { return; }
        let Some(pointer) = state.range_pointer.as_ref().filter(|pointer| pointer.pressed) else { return };
        let Some(text) = pointer.text.as_deref() else { return };
        (text.clone(), pointer.id, pointer.viewport_point, pointer.next_viewport_scroll, state.viewport.upgrade())
    };
    // A timed hit must use the same frame generation the pointer can see.
    // Let the prior drag repaint finish before queuing another text edit.
    let source = match &capture.target {
        TextPointerTarget::Direct { target, .. } => Some(target.source),
        TextPointerTarget::Nested { target, .. } => Some(target.outer.source),
        TextPointerTarget::Local { .. } => None,
    };
    if source.is_some_and(|source| {
        let state = page.borrow();
        let frames = state.child_frames(source).lock().unwrap();
        frames.presented != frames.generation
    }) {
        return;
    }
    let Some(viewport) = viewport else { return };
    let axes = [viewport.hadjustment(), viewport.vadjustment()];
    let old = axes.each_ref().map(|axis| axis.value());
    let steps = std::array::from_fn::<_, 2, _>(|i| viewport_edge_step(point[i], axes[i].page_size()));
    let outside_page = steps != [0.0; 2];
    let document_point = std::array::from_fn(|i| old[i] + point[i]);
    let viewport_ready = viewport_due.is_none_or(|due| now >= due);
    let mut viewport_changed = false;
    let mut nested_scroll = None;
    if viewport_ready && outside_page {
        let next = std::array::from_fn::<_, 2, _>(|i| {
            let axis = &axes[i];
            (old[i] + steps[i]).clamp(axis.lower(), (axis.upper() - axis.page_size()).max(axis.lower()))
        });
        if next != old && capture.is_current(page) {
            for (axis, target) in axes.iter().zip(next) {
                axis.set_value(target);
            }
            viewport_changed = true;
        }
    } else if viewport_ready {
        match &capture.target {
            TextPointerTarget::Direct { target, .. } if capture.is_current(page) => {
                viewport_changed = scroll_direct_text_frame(page, widget, target, document_point);
            }
            TextPointerTarget::Nested { target, .. } if capture.is_current(page) => {
                nested_scroll = nested_text_frame_destination(page, target, document_point)
                    .filter(|offset| Some(*offset) != capture.last_child_viewport);
            }
            _ => {}
        }
    }
    let advance_text = capture.next_scroll.is_some_and(|due| now >= due);
    if !viewport_changed && !advance_text && nested_scroll.is_none() { return; }
    if viewport_changed || nested_scroll.is_some() {
        if let Some(pointer) = page.borrow_mut().range_pointer.as_mut().filter(|p| p.id == id && p.pressed) {
            pointer.next_viewport_scroll = Some(now + TEXT_AUTOSCROLL_INTERVAL);
        }
    }
    let point = std::array::from_fn(|i| axes[i].value() + point[i]);
    move_text_pointer(page, capture, id, clamp_selection_point(page, point), now, advance_text, nested_scroll);
}

/// The child point is expressed in its document coordinates, including the
/// presented viewport's scroll offset.
fn text_frame_scroll_step(raw: [f64; 2], origin: [f64; 2], size: [f64; 2]) -> [f64; 2] {
    std::array::from_fn(|axis| viewport_edge_step(raw[axis] - origin[axis], size[axis]))
}

fn text_frame_edge_point(raw: [f64; 2], origin: [f64; 2], size: [f64; 2]) -> [f64; 2] {
    std::array::from_fn(|axis| raw[axis].clamp(origin[axis], origin[axis] + (size[axis] - 0.25).max(0.0)))
}

fn scroll_direct_text_frame(
    page: &Rc<RefCell<PageState>>, widget: &WebView, target: &child_events::Target, point: [f64; 2],
) -> bool {
    let node = target.source.node();
    if !with_document(page, |doc| scrolling_enabled(doc, node)).unwrap_or(false) {
        return false;
    }
    let surfaces = (|| {
        let page = page.borrow();
        let mut frames = page.child_frames(target.source).lock().unwrap();
        let frame = frames.child(node).filter(|frame| frames.child_was_presented(frame)
            && Arc::ptr_eq(&frame.document_token, &target.token))?;
        let step = text_frame_scroll_step(
            frame.child_point(point)?, frame.offset, [frame.image.width, frame.image.height].map(f64::from),
        );
        let destination = std::array::from_fn(|axis| frame.offset[axis] + step[axis]);
        frame_scroll::repaint(&mut frames, node, frame_scroll::Motion::To(destination))
    })();
    show_frame_repaint(widget, surfaces)
}

fn nested_text_frame_destination(
    page: &Rc<RefCell<PageState>>, target: &child_events::NestedTarget, point: [f64; 2],
) -> Option<(u64, [f64; 2])> {
    let state = page.borrow();
    let source = target.outer.source;
    let frames = state.child_frames(source).lock().unwrap();
    if frames.presented != frames.generation { return None; }
    let frame = frames.child(source.node()).filter(|frame| frames.child_was_presented(frame)
        && Arc::ptr_eq(&frame.document_token, &target.outer.token))?;
    let (leaf, point) = frame.live_leaf_at(&target.path, Some(point))?;
    let (hop, ancestors) = target.path.split_last()?;
    let parent = if ancestors.is_empty() {
        &frame.document
    } else {
        &frame.live_leaf_at(ancestors, None)?.0.document
    };
    if !scrolling_enabled(parent, hop.node) { return None; }
    let origin = leaf.viewport_offset();
    let step = text_frame_scroll_step(point?, origin, [leaf.image.width, leaf.image.height].map(f64::from));
    let destination = leaf.paint.constrain(std::array::from_fn(|axis| origin[axis] + step[axis]));
    (destination != origin).then_some((frames.presented, destination))
}

fn move_text_pointer(
    page: &Rc<RefCell<PageState>>, capture: TextPointer, id: u64, point: [f64; 2],
    now: Instant, advance: bool, nested_scroll: Option<(u64, [f64; 2])>,
) {
    let mut sample = None;
    let mut sent_viewport = None;
    match capture.target {
        TextPointerTarget::Local { node, anchor, accepted } => {
            sample = with_document(page, |doc| {
                with_control_box(page, node, |control| text_drag_at(doc, node, control, point, advance)).flatten()
            }).flatten();
            if let Some((update, _)) = sample.filter(|(update, _)| Some(*update) != capture.last) {
                let state = page.borrow();
                if let Some(live) = state.live.as_ref().filter(|live| live.navigation == state.navigation_seq) {
                    let action = text_edit::Action::Drag { anchor, focus: update.offset, scroll: update.scroll };
                    let _ = live.sender.send(PageCmd::SelectText(None, node, action, accepted));
                }
            }
        }
        TextPointerTarget::Direct { target, node } => {
            offer_child_input(page, target.source, |state, frame| {
                if !state.has_child_document(target.source.node(), &target.token) {
                    return None;
                }
                let control = control_box(&frame.tree.root, node)?;
                let point = text_frame_edge_point(frame.child_point(point)?, frame.offset,
                    [frame.image.width, frame.image.height].map(f64::from));
                sample = text_drag_at(&frame.document, node, control, point, advance);
                let (update, _) = sample.filter(|(update, _)| Some(*update) != capture.last)?;
                Some(child_events::Action::TextDrag { id, offset: update.offset, scroll: update.scroll, viewport: None })
            });
        }
        TextPointerTarget::Nested { target, node } => {
            sample = (|| {
                let state = page.borrow();
                let source = target.outer.source;
                let frames = state.child_frames(source).lock().unwrap();
                if !frames.has_child_document(source.node(), &target.outer.token) { return None; }
                let frame = frames.child(source.node())?;
                let (leaf, point) = frame.live_leaf_at(&target.path, Some(point))?;
                let control = control_box(&leaf.tree.root, node)?;
                let old = leaf.viewport_offset();
                let viewport = nested_scroll.map_or(old, |(_, offset)| offset);
                let point = point?;
                let point = std::array::from_fn(|axis| point[axis] - old[axis] + viewport[axis]);
                let point = text_frame_edge_point(point, viewport, [leaf.image.width, leaf.image.height].map(f64::from));
                text_drag_at(&leaf.document, node, control, point, advance)
            })();
            if let Some((update, _)) = sample.filter(|(update, _)| Some(*update) != capture.last || nested_scroll.is_some()) {
                if send_nested_input(page, target, child_events::Action::TextDrag {
                    id, offset: update.offset, scroll: update.scroll, viewport: nested_scroll.map(|(_, offset)| offset),
                }, None) {
                    sent_viewport = nested_scroll;
                }
            }
        }
    }
    if let Some(text) = page.borrow_mut().range_pointer.as_mut()
        .filter(|pointer| pointer.id == id && pointer.pressed).and_then(|pointer| pointer.text.as_mut())
    {
        if advance {
            text.next_scroll = None;
        }
        if sent_viewport.is_some() {
            text.last_child_viewport = sent_viewport;
        }
        text.update(sample, now);
    }
}

fn adjust_range(doc: &mut Document, forms: &mut FormState, node: NodeId, edit: RangeEdit) -> bool {
    if !doc.is_input_type(node, "range") || is_disabled(doc, node) {
        return false;
    }
    let before = doc.numeric_input_value(node).map(|value| value.into_owned());
    match edit {
        RangeEdit::Fraction(fraction) => {
            doc.set_input_range_fraction(node, fraction);
        }
        RangeEdit::Step { down, count } => {
            if doc.step_numeric_input(node, down, count).is_none() {
                if let Some(fraction) = doc.input_range_fraction(node) {
                    let direction = if down { -0.01 } else { 0.01 };
                    doc.set_input_range_fraction(node, fraction + direction * f64::from(count));
                }
            }
        }
    }
    let Some(after) = doc.numeric_input_value(node).map(|value| value.into_owned()) else {
        return false;
    };
    if before.as_ref() == Some(&after) {
        return false;
    }
    forms.record_value_edit(doc, node, after);
    true
}

fn adjust_focused_range(page: &Rc<RefCell<PageState>>, path: &[usize], key: gtk4::gdk::Key) -> bool {
    if range_key_edit(key, PhysicalSide::Left).is_none() {
        return false;
    }
    let changed = with_document(page, |doc| {
        let node = path_to_node(doc, path)?;
        if !doc.is_input_type(node, "range") || is_disabled(doc, node) {
            return None;
        }
        let side = with_control_box(page, node, |b| b.control_appearance.range_start)
            .flatten().unwrap_or(PhysicalSide::Left);
        let edit = range_key_edit(key, side)?;
        let mut state = page.borrow_mut();
        let changed = adjust_range(doc, &mut state.forms, node, edit);
        if changed {
            state.forms.commit_value_edit(doc, node);
        }
        Some(changed)
    }).flatten();
    if changed == Some(true) {
        rerender_page(page);
    }
    changed.is_some()
}

fn range_key_edit(key: gtk4::gdk::Key, side: PhysicalSide) -> Option<RangeEdit> {
    use gtk4::gdk::Key;
    Some(match key {
        Key::Home => RangeEdit::Fraction(0.0),
        Key::End => RangeEdit::Fraction(1.0),
        Key::Page_Down => RangeEdit::Step { down: true, count: 10 },
        Key::Page_Up => RangeEdit::Step { down: false, count: 10 },
        Key::Up | Key::Down | Key::Left | Key::Right => RangeEdit::Step {
            down: match key {
                Key::Up => side == PhysicalSide::Top,
                Key::Down => side != PhysicalSide::Top,
                Key::Left => side != PhysicalSide::Right,
                _ => side == PhysicalSide::Right,
            },
            count: 1,
        },
        _ => return None,
    })
}

fn step_select(doc: &mut Document, forms: &mut FormState, select: NodeId, forward: bool) {
    if doc.has_attribute(select, "multiple") || is_disabled(doc, select) {
        return;
    }
    forms.apply_to_snapshot(doc, doc.scripting_enabled);
    let mut available: Vec<_> = options(doc, select).into_iter().filter(|option| !option.disabled).collect();
    if !forward {
        available.reverse();
    }
    let next = available.iter().position(|option| option.selected).map_or(0, |index| index + 1);
    if let Some(option) = available.get(next) {
        forms.select(doc, select, option.node, true);
    }
}

fn link_action(doc: &Document, node: NodeId, url: String) -> ControlAction {
    let policy = page_runtime::LinkPolicy::from_document(doc);
    if let Some(mut download) = downloads::Request::from_link(doc, node, &url) {
        if !policy.allows_downloads() { return ControlAction::None; }
        download.opaque_origin = doc.policy.sandboxed_origin();
        return ControlAction::Download(download);
    }
    if !allows_local_navigation(doc) && donnatella_net::Url::parse(&url).is_ok_and(|url| url.scheme() == "file") {
        return ControlAction::None;
    }
    ControlAction::FollowLink(page_runtime::ScriptedLink {
        url, target: frames::link_target(doc, node).map(str::to_owned),
        user_activation: true, policy,
    })
}

fn begin_download(page: &Rc<RefCell<PageState>>, download: downloads::Request, status: &Label) {
    let tab_id = {
        let mut page = page.borrow_mut();
        if page.download_pending {
            return;
        }
        page.download_pending = true;
        page.tab_id
    };
    status.set_label("Retrieving download…");
    spawn_worker(move || {
        let result = download.fetch();
        inbox().lock().unwrap().push(InboxMsg::DownloadReady { tab_id, result });
    });
}

fn allows_local_navigation(doc: &Document) -> bool {
    doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok())
        .is_some_and(|url| url.scheme() == "file")
}

fn navigation_action(request: Submission, target: Option<&str>, allow_local_files: bool, user_activation: bool) -> ControlAction {
    if !allow_local_files && donnatella_net::Url::parse(request.url()).is_ok_and(|url| url.scheme() == "file") {
        return ControlAction::None;
    }
    ControlAction::Navigate { request, target: target.map(str::to_owned), user_activation }
}

fn open_target(page: &Rc<RefCell<PageState>>, request: Submission, name: Option<String>, policy: page_runtime::LinkPolicy) {
    let page = page.borrow();
    inbox().lock().unwrap().push(InboxMsg::OpenTarget {
        tab_id: page.tab_id,
        navigation: page.navigation_seq,
        request,
        name,
        policy,
    });
}

fn open_link(page: &Rc<RefCell<PageState>>, url: String, name: Option<String>) {
    open_target(page, Submission::Get { url, form_policy: None }, name, top_link_policy(page));
}

fn form_destination(page: &Rc<RefCell<PageState>>, target: Option<&str>) -> frames::Target {
    let state = page.borrow().iframe_frames.clone();
    let mut state = state.lock().unwrap();
    with_document(page, |doc| state.form_target(doc, target))
        .unwrap_or_else(|| frames::top_level_target(&state.slots, target))
}

fn top_link_policy(page: &Rc<RefCell<PageState>>) -> page_runtime::LinkPolicy {
    page.borrow().policy.sandbox().map_or(page_runtime::LinkPolicy::Unrestricted, page_runtime::LinkPolicy::Sandboxed)
}

fn follow_target(
    page: &Rc<RefCell<PageState>>,
    request: Submission,
    target: Option<String>,
    entry: &Entry,
    status: &Label,
    from_link: bool,
    policy: page_runtime::LinkPolicy,
) {
    let destination = form_destination(page, target.as_deref());
    if !policy.permits_top_level(&destination) { return; }
    match destination {
        frames::Target::Top => {
            let (id, visit) = {
                let page = page.borrow();
                let visit = (from_link && !visited_links::is_private()).then(|| {
                    visited_links::Visit::new(page.visited_partition.clone()?, request.url())
                }).flatten();
                (page.tab_id, visit)
            };
            let initiator = Some(page.borrow().url.clone());
            load_request_with_visit(id, page, request, HistoryAction::Push, entry, status, None, visit, initiator);
        }
        frames::Target::Frame(node) => {
            navigate_child_request(page, frames::Focus::Inline(node), request, status, None, None);
        }
        frames::Target::New(name) => open_target(page, request, name, policy),
    }
}

enum ChildGet {
    Rejected,
    Fragment,
    Document,
}

/// All child GETs share the existing response and fragment routing. Scripted
/// requests must still refer to the document that issued the request.
fn navigate_child_get(
    page: &Rc<RefCell<PageState>>,
    target: frames::Focus,
    url: String,
    token: Option<&Arc<()>>,
    update: child_history::Update,
    initiator: Option<donnatella_js::NavigationInitiator>,
    referrer: Option<refresh_referrer::RefreshReferrer>,
) -> ChildGet {
    {
        let page = page.borrow();
        let node = target.node();
        let mut state = page.child_frames(target).lock().unwrap();
        if token.is_some_and(|token| !state.has_child_document(node, token)) {
            return ChildGet::Rejected;
        }
        if state.queue_fragment(node, &url, update) {
            inbox().lock().unwrap().push(InboxMsg::ChildFragments {
                tab_id: page.tab_id, navigation: page.navigation_seq,
            });
            return ChildGet::Fragment;
        }
        let initiator = embedded::is_about_blank(&url).then(|| initiator.unwrap_or_else(|| {
            donnatella_js::NavigationInitiator {
                origin: donnatella_js::Origin::opaque(),
                base_url: "about:blank".into(),
                allow_local_files: false,
            }
        }));
        state.navigate_get(node, url, update, initiator);
        state.history.set_refresh_referrer(node, referrer);
    }
    rerender_page(page);
    ChildGet::Document
}

fn apply_scripted_child_history(
    page: &Rc<RefCell<PageState>>,
    target: &child_events::Target,
    edits: Vec<child_history::ScriptEdit>,
    scroll_updates: Vec<(usize, donnatella_js::HistoryScrollRestoration)>,
) {
    let node = target.source.node();
    if (edits.is_empty() && scroll_updates.is_empty())
        || !with_document(page, |doc| target.host.resolve(doc) == Some(node)).unwrap_or(false)
    {
        return;
    }
    let page = page.borrow();
    let mut state = page.child_frames(target.source).lock().unwrap();
    if state.has_child_document(node, &target.token) {
        state.apply_history_edits(node, edits);
        for (index, mode) in scroll_updates {
            state.history.update_scroll_restoration(node, index, mode);
        }
    }
}

fn navigate_scripted_child(
    page: &Rc<RefCell<PageState>>,
    target: &child_events::Target,
    request: donnatella_js::NavigationRequest,
    referrer: Option<refresh_referrer::RefreshReferrer>,
) -> ChildGet {
    // Location belongs to the isolated child's own browsing context, even
    // when an authored link or form has a parent or sibling target.
    if !with_document(page, |doc| {
        target.host.resolve(doc) == Some(target.source.node())
    }).unwrap_or(false) {
        return ChildGet::Rejected;
    }
    match request {
        donnatella_js::NavigationRequest::Load { url, replace, initiator } => {
            if replace && page.borrow().child_frames(target.source).lock().unwrap()
                .replace_srcdoc(target.source.node(), &target.token, &url)
            {
                rerender_page(page);
                return ChildGet::Document;
            }
            let update = if replace { child_history::Update::Replace } else { child_history::Update::Push };
            navigate_child_get(page, target.source, url, Some(&target.token), update, initiator, referrer)
        }
        donnatella_js::NavigationRequest::Traverse(delta) => {
            traverse_child(page, target.source, &target.token, delta)
        }
        donnatella_js::NavigationRequest::Reload => reload_child(page, target, referrer),
    }
}

struct ChildReload {
    target: child_events::Target,
    resource_revision: Option<u64>,
    ticket: Arc<()>,
    position: usize,
    previous: child_history::Entry,
    response: Option<child_history::Entry>,
}

fn reload_child(
    page: &Rc<RefCell<PageState>>,
    target: &child_events::Target,
    referrer: Option<refresh_referrer::RefreshReferrer>,
) -> ChildGet {
    let node = target.source.node();
    if page.borrow().child_frames(target.source).lock().unwrap().reload_srcdoc(node, &target.token) {
        rerender_page(page);
        return ChildGet::Document;
    }
    let Some(parent) = with_document(page, |doc| doc.clone()) else { return ChildGet::Rejected };
    let parent_security = parent.url.clone().unwrap_or_default();
    let (worker, child_security, mut reload) = {
        let page = page.borrow();
        let Some(live) = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq) else {
            return ChildGet::Rejected;
        };
        let mut state = page.child_frames(target.source).lock().unwrap();
        if !state.has_child_document(node, &target.token) {
            return ChildGet::Rejected;
        }
        let Some((position, previous, _)) = state.history.traversal(node, 0) else {
            return ChildGet::Rejected;
        };
        if !previous.response.network_get || !embedded::is_http_url(&previous.url) {
            return ChildGet::Rejected;
        }
        let child_security = state.child(node).unwrap().security_url.clone();
        let reload = ChildReload {
            target: target.clone(),
            resource_revision: embedded::EmbeddedKind::of(&parent, node).map(|kind| kind.revision(&parent, node)),
            ticket: state.start_reload(node),
            position,
            previous,
            response: None,
        };
        (live.sender.clone(), child_security, reload)
    };
    spawn_worker(move || {
        let mut client = referrer.map_or_else(page_client, |referrer| referrer.client(&page_client()));
        client.policy = client.policy.for_document(&parent_security).for_document(&child_security)
            .with_csp(&parent.policy).destination(embedded::navigation_directive(&parent, node));
        reload.response = if reload.resource_revision.is_some() {
            child_runtime::reload_entry(
                &parent, &parent_security, &child_security, "object-src", reload.previous.clone(), Some(&client), &|_| None,
            )
        } else {
            child_runtime::reload_response(&parent_security, &child_security, &reload.previous, Some(&client), &|_| None)
                .and_then(|response| {
                    let scripts = child_runtime::ScriptSettings::for_frame(parent.scripting_enabled, parent.get_attribute(node, "sandbox"));
                    embedded::frame_history_response(&parent, node, response, scripts, true)
                })
        };
        let _ = worker.send(PageCmd::ChildReloaded(Box::new(reload)));
    });
    ChildGet::Document
}


fn finish_child_reload(
    parent: &Document,
    state: &Mutex<frames::FrameState>,
    reload: ChildReload,
) -> bool {
    let node = reload.target.source.node();
    let mut state = state.lock().unwrap();
    if !state.finish_reload(node, &reload.ticket)
        || reload.target.host.resolve(parent) != Some(node)
        || embedded::EmbeddedKind::of(parent, node).map(|kind| kind.revision(parent, node)) != reload.resource_revision
        || !state.has_child_document(node, &reload.target.token)
    {
        return false;
    }
    let Some(entry) = reload.response else { return false };
    let Some((position, current, _)) = state.history.traversal(node, 0) else { return false };
    if position != reload.position || current.url != reload.previous.url
        || !Arc::ptr_eq(&current.response, &reload.previous.response)
    {
        return false;
    }
    state.commit_reload(node, entry);
    true
}

fn scripted_child_is_current(page: &Rc<RefCell<PageState>>, target: &child_events::Target) -> bool {
    let node = target.source.node();
    with_document(page, |doc| target.host.resolve(doc) == Some(node)).unwrap_or(false)
        && page.borrow().child_frames(target.source).lock().unwrap().has_child_document(node, &target.token)
}

fn traverse_child(
    page: &Rc<RefCell<PageState>>,
    target: frames::Focus,
    token: &Arc<()>,
    delta: i32,
) -> ChildGet {
    {
        let page = page.borrow();
        let node = target.node();
        let mut state = page.child_frames(target).lock().unwrap();
        if !state.has_child_document(node, token) {
            return ChildGet::Rejected;
        }
        let Some((index, entry, same_response)) = state.history.traversal(node, delta) else {
            return ChildGet::Rejected;
        };
        if same_response && state.queue_fragment(node, &entry.url, child_history::Update::Traverse(index)) {
            inbox().lock().unwrap().push(InboxMsg::ChildFragments {
                tab_id: page.tab_id, navigation: page.navigation_seq,
            });
            return ChildGet::Fragment;
        }
        state.restore_history(node, entry, index);
    }
    rerender_page(page);
    ChildGet::Document
}

fn nested_post_source_current(frame: &frames::FrameContent, source: &child_runtime::ParentPostSource) -> bool {
    let doc = &frame.document;
    source.owner.matches(doc, source.node)
        && frame.nested.get(&source.node).is_some_and(|child| {
            embedded::LiveHop::from_presented(doc, source.node, child)
                .is_some_and(|hop| Arc::ptr_eq(&hop.token, &source.token))
        })
}

fn navigate_child_request(
    page: &Rc<RefCell<PageState>>, target: frames::Focus, request: Submission, status: &Label,
    initiator: Option<donnatella_js::NavigationInitiator>,
    source: Option<child_runtime::ParentPostSource>,
) {
    let node = target.node();
    match request {
        Submission::Get { url, form_policy } => {
            let referrer = form_policy.map(refresh_referrer::RefreshReferrer::for_form);
            navigate_child_get(page, target, url, None, child_history::Update::Push, initiator, referrer);
        }
        Submission::Post { url, content_type, body, form_policy } => {
            let (tab_id, navigation, ticket, is_object, nested_source) = {
                let page = page.borrow();
                let mut state = page.child_frames(target).lock().unwrap();
                let nested_source = if let Some(source) = source {
                    let Some(frame) = state.child(node).filter(|frame| state.child_was_presented(frame)
                        && nested_post_source_current(frame, &source)) else { return };
                    let Some(worker) = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq)
                        .map(|live| live.sender.clone()) else { return };
                    Some((frame.document_token.clone(), source, frame.security_url.clone(), worker))
                } else { None };
                let Some((ticket, is_object)) = state.start_post(node) else {
                    status.set_label("Embedded form target is no longer available");
                    return;
                };
                (page.tab_id, page.navigation_seq, ticket, is_object, nested_source)
            };
            let mut client = page_client();
            let policy = with_document(page, |doc| doc.policy.clone()).unwrap_or_default();
            client.policy = client.policy.for_document(&page.borrow().url).with_csp(&policy)
                .destination(if is_object { "object-src" } else { "frame-src" });
            if let Some((_, source, _, _)) = &nested_source {
                client.policy = client.policy.for_document(&source.security_url);
            }
            if let Some(form_policy) = &form_policy {
                client.policy = client.policy.with_form_action(form_policy);
            }
            status.set_label("Submitting form to embedded frame…");
            spawn_worker(move || {
                let result = donnatella_net::post_with(&client, &url, &content_type, &body)
                    .map_err(|_| "Error submitting form to embedded frame")
                    .and_then(|response| {
                        if matches!(response.status, 204 | 205) {
                            return Ok(None);
                        }
                        if nested_source.as_ref().is_some_and(|(_, source, destination, _)| {
                            let url = response.final_url.to_string();
                            !embedded::allowed_from(&source.security_url, &url) || !embedded::allowed_from(destination, &url)
                        }) {
                            return Err("Embedded form target rejected the response");
                        }
                        if is_object && !(200..300).contains(&response.status) {
                            return Err("Embedded form target rejected the response");
                        }
                        Ok(Some(embedded::EmbeddedResponse::from_fetch(response, "text/html")))
                    });
                if let Some((token, source, _, worker)) = nested_source {
                    let _ = worker.send(PageCmd::NestedPostLoaded { node, ticket, token, source, result });
                } else {
                    inbox().lock().unwrap().push(InboxMsg::InlinePostLoaded {
                        scope: target, tab_id, navigation, node, ticket, nested_source: None, result,
                    });
                }
            });
        }
    }
}

fn inline_child_link(
    page: &Rc<RefCell<PageState>>,
    hit: NodeId,
    x: f64,
    y: f64,
    click: bool,
) -> Option<Option<frames::FrameLink>> {
    let state = page.borrow().iframe_frames.clone();
    let state = state.lock().unwrap();
    let action = if click { state.inline_link_at_click(hit, x, y)? } else { state.inline_link_at(hit, x, y)? };
    drop(state);
    with_document(page, |doc| doc.dialog_allows_interaction(hit))
        .unwrap_or(false)
        .then_some(action)
}

fn activate_nested_fragment_target(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    source: frames::Focus,
    token: &Arc<()>,
    fragment: &frames::NestedFragment,
) -> bool {
    if fragment.activates_declaration {
        let page = page.borrow();
        let mut state = page.child_frames(source).lock().unwrap();
        let Some(live) = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq) else { return false };
        return state.prepare_static_declaration(source.node(), token, fragment)
            && live.sender.send(PageCmd::StaticDeclaration(source.node(), token.clone(), fragment.clone())).is_ok();
    }
    let surfaces = {
        let page = page.borrow();
        let mut state = page.child_frames(source).lock().unwrap();
        let metrics = donnatella_render::PangoMetrics::new();
        if !state.activate_nested_fragment(source.node(), token, fragment, &metrics) {
            return false;
        }
        let Some(scene) = state.scene.as_ref() else { return false };
        match scene.render(&state.content, &metrics) {
            Ok(surfaces) => surfaces,
            Err(error) => {
                eprintln!("[donnatella] nested fragment paint error: {error}");
                return false;
            }
        }
    };
    show_frame_repaint(widget, Some(surfaces))
}

fn scroll_position(controller: &gtk4::EventControllerScroll, widget: &WebView) -> Option<(f64, f64)> {
    let event = controller.current_event()?;
    let native = widget.native()?;
    let (x, y) = event.position().or_else(|| {
        // Discrete events from the X11 backend may omit the event position.
        let surface = native.surface()?;
        let pointer = surface.display().default_seat()?.pointer()?;
        let (x, y, _) = surface.device_position(&pointer)?;
        Some((x, y))
    })?;
    let (tx, ty) = native.surface_transform();
    let native = native.upcast::<gtk4::Widget>();
    let (x, y) = (x + tx, y + ty);
    let picked = native.pick(x, y, gtk4::PickFlags::DEFAULT)?;
    if &picked != widget.upcast_ref::<gtk4::Widget>() && !picked.is_ancestor(widget) {
        return None;
    }
    let position = native.compute_point(widget, &gtk4::graphene::Point::new(x as f32, y as f32))?;
    Some((f64::from(position.x()), f64::from(position.y())))
}

fn scroll_element(widget: &WebView, x: f64, y: f64, delta: [f64; 2]) -> bool {
    let Some(page) = widget.page() else { return false };
    let hit = {
        let state = page.borrow();
        if state.scrollports.is_empty() || state.loading_document {
            return false;
        }
        let tree = state.tree.lock().unwrap();
        tree.as_ref().and_then(|tree| donnatella_layout::hit_test_visible_overflow(&tree.root, x, y))
    };
    hit.is_some_and(|hit| scroll_element_from(widget, &page, hit, delta))
}

fn scroll_element_from(widget: &WebView, page: &Rc<RefCell<PageState>>, hit: NodeId, mut delta: [f64; 2]) -> bool {
    let initial_delta = delta;
    let changed = with_document(page, |doc| {
        if !doc.is_connected(hit) || !doc.dialog_allows_interaction(hit) {
            return false;
        }
        let mut state = page.borrow_mut();
        let mut node = Some(hit);
        let mut changed = false;
        while let Some(id) = node {
            if let Some(port) = state.scrollports.get(&id).copied() {
                let offset = state.element_scroll.get(&id).copied().unwrap_or(port.offset);
                let target = port.wheel_target(offset, &mut delta);
                if target != offset {
                    state.element_scroll.insert(id, target);
                    state.element_scroll_updates.insert(id, target);
                    changed = true;
                }
                if delta == [0.0; 2] {
                    break;
                }
            }
            node = doc.flat_parent(id);
        }
        changed
    }).unwrap_or(false);
    if changed {
        rerender_page(page);
    }
    let handled = changed || delta != initial_delta;
    if handled && delta != [0.0; 2] {
        scroll_outer(widget, frame_scroll::Motion::By(delta));
    }
    handled
}

fn offer_child_wheel(widget: &WebView, x: f64, y: f64, wheel: frame_scroll::WheelInput) -> bool {
    let Some(page) = widget.page() else { return false };
    let Some(node) = page_hit(&page, x, y) else { return false };
    let Some((host, outer_resource)) = with_document(&page, |doc| {
        if !doc.is_html_element(node, "iframe") || !doc.dialog_allows_interaction(node) {
            return None;
        }
        Some((frames::InlineTarget::from_document(doc, node)?,
            embedded::EmbeddedKind::of(doc, node).map(|kind| kind.revision(doc, node))))
    }).flatten() else { return false };
    let state = page.borrow();
    if state.loading_document { return false; }
    let Some(live) = state.live.as_ref().filter(|live| live.navigation == state.navigation_seq) else { return false };
    let frames = state.iframe_frames.lock().unwrap();
    let Some(frame) = frames.child(node).filter(|frame| frames.child_was_presented(frame)) else { return false };
    let target = child_events::Target {
        source: frames::Focus::Inline(node), token: frame.document_token.clone(), host,
    };
    let time = Instant::now();
    let command = if let Some(leaf) = frame.live_hit_at(x, y) {
        if !leaf.path.last().is_some_and(embedded::LiveHop::is_frame)
            && !leaf.document.paint.accepts_wheel(&leaf.document.document, leaf.node, wheel.delta)
        {
            return false;
        }
        let target = child_events::NestedTarget { outer: target, outer_resource, path: leaf.path };
        let action = child_events::Action::CssWheel { hit: leaf.node, wheel, viewport: Some(true) };
        PageCmd::NestedInteraction(target, action, time, None)
    } else if let Some(hit) = frame.hit_at(x, y).filter(|&hit| {
        frame.scripted && frame.paint.accepts_wheel(&frame.document, hit, wheel.delta)
    }) {
        // The direct viewport is owned by the GTK retained paint path.
        let action = child_events::Action::CssWheel { hit, wheel, viewport: None };
        PageCmd::ChildInteraction(target, action, time)
    } else {
        if !frame.contains(x, y) || !(0..2).any(|axis| {
            wheel.delta[axis] != 0.0 && frame.tree.root.props.stop_scroll_chain[axis]
        }) {
            return false;
        }
        // Even a tick that hits blank space must honor viewport containment.
        // Defer to the matching presented frame when a paint is in flight.
        drop(frames);
        drop(state);
        finish_direct_css_wheel(widget, target, wheel);
        return true;
    };
    live.sender.send(command).is_ok()
}

fn finish_css_wheel(widget: &WebView, iframe: NodeId, delta: [f64; 2]) {
    if delta == [0.0; 2] { return; }
    if let Some(page) = widget.page() {
        if !scroll_element_from(widget, &page, iframe, delta) {
            scroll_outer(widget, frame_scroll::Motion::By(delta));
        }
    }
}

fn finish_direct_css_wheel(
    widget: &WebView, target: child_events::Target, remainder: frame_scroll::WheelInput,
) {
    let weak = widget.downgrade();
    let Some(navigation) = widget.page().map(|page| page.borrow().navigation_seq) else { return };
    let attempt = move || {
        let Some(widget) = weak.upgrade() else { return glib::ControlFlow::Break };
        let Some(page) = widget.page() else { return glib::ControlFlow::Break };
        let node = target.source.node();
        if !with_document(&page, |doc| {
            target.host.resolve(doc) == Some(node) && doc.dialog_allows_interaction(node)
                && disclosure_visible(doc, node)
        }).unwrap_or(false) {
            return glib::ControlFlow::Break;
        }
        let mut wheel = remainder;
        let surfaces = {
            let state = page.borrow();
            if state.navigation_seq != navigation || state.loading_document || state.live.is_none() {
                return glib::ControlFlow::Break;
            }
            let mut frames = state.child_frames(target.source).lock().unwrap();
            if !frames.has_child_document(node, &target.token) {
                return glib::ControlFlow::Break;
            }
            if frames.presented != frames.generation {
                return glib::ControlFlow::Continue;
            }
            frame_scroll::repaint_wheel(&mut frames, node, &mut wheel)
        };
        show_frame_repaint(&widget, surfaces);
        finish_css_wheel(&widget, node, wheel.delta);
        glib::ControlFlow::Break
    };
    if attempt() == glib::ControlFlow::Continue {
        // The new scene and the displayed offsets must come from one paint.
        glib::timeout_add_local(Duration::from_millis(16), attempt);
    }
}

fn scroll_child(widget: &WebView, x: f64, y: f64, mut wheel: frame_scroll::WheelInput) -> bool {
    let Some(page) = widget.page() else { return false };
    let (frames, iframes, tree) = {
        let page = page.borrow();
        let tree = page.tree.lock().unwrap().clone();
        (page.frames.clone(), page.iframe_frames.clone(), tree)
    };
    let is_frameset = !frames.lock().unwrap().slots.is_empty();
    let hit = if is_frameset {
        None
    } else {
        let Some(hit) = tree.and_then(|tree| donnatella_layout::hit_test_visible_overflow(&tree.root, x, y)) else { return false };
        if !with_document(&page, |doc| doc.dialog_allows_interaction(hit)).unwrap_or(false) {
            return false;
        }
        Some(hit)
    };
    let chain = hit.is_some_and(|node| with_document(&page, |doc| doc.is_html_element(node, "iframe")).unwrap_or(false));
    let state = if is_frameset { frames } else { iframes };
    let mut state = state.lock().unwrap();
    let Some(frame) = state.content.iter().find(|frame| {
        hit.is_none_or(|node| frame.slot.node == node) && frame.contains(x, y)
    }) else { return false };
    let node = frame.slot.node;
    let initial_delta = wheel.delta;
    let surfaces = if chain {
        frame_scroll::repaint_wheel(&mut state, node, &mut wheel)
    } else {
        frame_scroll::repaint(&mut state, node, frame_scroll::Motion::By(wheel.delta))
    };
    drop(state);
    let handled = show_frame_repaint(widget, surfaces) || wheel.delta != initial_delta;
    if handled && chain {
        finish_css_wheel(widget, node, wheel.delta);
    }
    handled
}

fn child_scrollbar_at(
    page: &Rc<RefCell<PageState>>,
    x: f64,
    y: f64,
) -> Option<(frames::Focus, u64, frame_scroll::ScrollbarHit)> {
    let (frames, iframes) = {
        let page = page.borrow();
        (page.frames.clone(), page.iframe_frames.clone())
    };
    {
        let state = frames.lock().unwrap();
        if !state.slots.is_empty() {
            if let Some(hit) = frame_scroll::scrollbar_hit(&state, None, x, y) {
                return Some((frames::Focus::Frameset(hit.node), state.generation, hit));
            }
        }
    }
    let node = {
        let tree = page.borrow().tree.clone();
        let tree = tree.lock().unwrap();
        donnatella_layout::hit_test_visible_overflow(&tree.as_ref()?.root, x, y)?
    };
    if !with_document(page, |doc| doc.dialog_allows_interaction(node)).unwrap_or(false) {
        return None;
    }
    let state = iframes.lock().unwrap();
    let hit = frame_scroll::scrollbar_hit(&state, Some(node), x, y)?;
    Some((frames::Focus::Inline(hit.node), state.generation, hit))
}

#[derive(Clone)]
pub(crate) enum FrameDividerCapture {
    Top(frames::DividerDrag),
    Embedded { target: child_events::NestedTarget, divider: frames::DividerDrag },
}

impl FrameDividerCapture {
    fn cursor(&self) -> &'static str {
        let drag = match self {
            Self::Top(drag) | Self::Embedded { divider: drag, .. } => drag,
        };
        match drag.axis {
            frames::DividerAxis::Columns => "col-resize",
            frames::DividerAxis::Rows => "row-resize",
        }
    }
}

fn frame_divider_at(page: &Rc<RefCell<PageState>>, point: [f64; 2]) -> Option<FrameDividerCapture> {
    let [x, y] = point;
    let top_focus = {
        let page = page.borrow();
        let state = page.frames.lock().unwrap();
        if state.presented == state.generation {
            if let Some(divider) = state.dividers.iter().find(|divider| divider.resizable && divider.contains(point)) {
                return Some(FrameDividerCapture::Top(divider_drag(divider, point, state.generation)));
            }
        }
        state.content.iter().find(|frame| frame.contains(x, y))
            .map(|frame| frames::Focus::Frameset(frame.slot.node))
    };
    let source = if let Some(source) = top_focus {
        source
    } else {
        if page.borrow().iframe_frames.lock().unwrap().content.is_empty() {
            return None;
        }
        frames::Focus::Inline(page_hit(page, x, y)?)
    };
    let node = source.node();
    let (host, outer_resource) = with_document(page, |doc| {
        if !doc.dialog_allows_interaction(node) || !disclosure_visible(doc, node) {
            return None;
        }
        Some((frames::InlineTarget::from_document(doc, node)?,
            embedded::EmbeddedKind::of(doc, node).map(|kind| kind.revision(doc, node))))
    }).flatten()?;
    let page = page.borrow();
    let state = page.child_frames(source).lock().unwrap();
    if state.presented != state.generation { return None; }
    let frame = state.child(node).filter(|frame| frame.scripted && state.child_was_presented(frame))?;
    let point = frame.child_position(x, y)?;
    let (path, divider, point) = embedded::live_divider_at(&frame.document, &frame.tree, &frame.paint, &frame.nested, point)?;
    let outer = child_events::Target { source, host, token: frame.document_token.clone() };
    Some(FrameDividerCapture::Embedded {
        target: child_events::NestedTarget { outer, outer_resource, path },
        divider: divider_drag(&divider, point, state.generation),
    })
}

fn divider_drag(divider: &frames::FrameDivider, point: [f64; 2], generation: u64) -> frames::DividerDrag {
    let axis = usize::from(divider.axis == frames::DividerAxis::Rows);
    frames::DividerDrag {
        frameset: divider.frameset, axis: divider.axis, boundary: divider.boundary,
        pointer_offset: point[axis] - divider.coordinate, generation,
    }
}

fn begin_frame_divider_drag(page: &Rc<RefCell<PageState>>, widget: &WebView, x: f64, y: f64) -> bool {
    let Some(capture) = frame_divider_at(page, [x, y]) else { return false };
    widget.set_cursor_from_name(Some(capture.cursor()));
    page.borrow_mut().divider_drag = Some(capture);
    true
}

fn drag_frame_divider(page: &Rc<RefCell<PageState>>, widget: &WebView, point: [f64; 2]) -> bool {
    let Some(capture) = page.borrow().divider_drag.clone() else { return false };
    let current = match &capture {
        FrameDividerCapture::Top(drag) => {
            let axis = usize::from(drag.axis == frames::DividerAxis::Rows);
            let changed = page.borrow().frames.lock().unwrap().resize_divider(*drag, point[axis]);
            if changed { rerender_page(page); }
            changed
        }
        FrameDividerCapture::Embedded { target, divider } => move_embedded_divider(page, target, *divider, point),
    };
    if !current {
        page.borrow_mut().divider_drag = None;
    }
    widget.set_cursor_from_name(current.then(|| capture.cursor()));
    true
}

fn move_embedded_divider(
    page: &Rc<RefCell<PageState>>, target: &child_events::NestedTarget, divider: frames::DividerDrag, point: [f64; 2],
) -> bool {
    let state = page.borrow();
    let Some(live) = state.live.as_ref().filter(|live| live.navigation == state.navigation_seq) else { return false };
    let frames = state.child_frames(target.outer.source).lock().unwrap();
    let Some(frame) = frames.child(target.outer.source.node())
        .filter(|frame| Arc::ptr_eq(&frame.document_token, &target.outer.token)) else { return false };
    let translated = if target.path.is_empty() {
        frame.child_point(point)
    } else {
        frame.live_leaf_at(&target.path, Some(point)).and_then(|(_, point)| point)
    };
    let Some(point) = translated else { return false };
    let axis = usize::from(divider.axis == frames::DividerAxis::Rows);
    let action = child_events::Action::ResizeFrameset {
        frameset: divider.frameset, axis: divider.axis, boundary: divider.boundary,
        coordinate: point[axis] - divider.pointer_offset,
    };
    let time = Instant::now();
    let command = if target.path.is_empty() {
        PageCmd::ChildInteraction(target.outer.clone(), action, time)
    } else {
        PageCmd::NestedInteraction(target.clone(), action, time, None)
    };
    live.sender.send(command).is_ok()
}

fn begin_child_scrollbar_action(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    x: f64,
    y: f64,
) -> bool {
    let Some((focus, generation, hit)) = child_scrollbar_at(page, x, y) else { return false };
    if with_document(page, |doc| focus.matches_document(doc)).unwrap_or(false) {
        set_frame_focus(page, widget, Some(focus));
    }
    match hit.part {
        frame_scroll::ScrollbarPart::Thumb { grab_offset } => {
            page.borrow_mut().scrollbar_drag = Some(frame_scroll::ScrollbarDrag {
                focus,
                node: hit.node,
                generation,
                axis: hit.axis,
                grab_offset,
            });
            widget.set_cursor_from_name(Some("grabbing"));
        }
        frame_scroll::ScrollbarPart::Track { target } => {
            let surfaces = {
                let page_ref = page.borrow();
                let mut state = page_ref.child_frames(focus).lock().unwrap();
                if state.presented != generation || state.generation != generation {
                    None
                } else {
                    frame_scroll::repaint(&mut state, hit.node, frame_scroll::Motion::To(target))
                }
            };
            show_frame_repaint(widget, surfaces);
        }
    }
    true
}

fn drag_child_scrollbar(page: &Rc<RefCell<PageState>>, widget: &WebView, x: f64, y: f64) -> bool {
    let Some(drag) = page.borrow().scrollbar_drag else { return false };
    let (valid, surfaces) = {
        let page_ref = page.borrow();
        let mut state = page_ref.child_frames(drag.focus).lock().unwrap();
        if state.presented != drag.generation || state.generation != drag.generation
            || state.child(drag.node).is_none()
        {
            (false, None)
        } else {
            let target = frame_scroll::dragged_offset(
                state.child(drag.node).expect("validated child"),
                drag.axis,
                drag.grab_offset,
                x,
                y,
            );
            (true, frame_scroll::repaint(
                &mut state,
                drag.node,
                frame_scroll::Motion::To(target),
            ))
        }
    };
    if !valid {
        page.borrow_mut().scrollbar_drag = None;
        widget.set_cursor_from_name(None);
        return false;
    }
    show_frame_repaint(widget, surfaces);
    true
}

fn focused_frame(page: &Rc<RefCell<PageState>>) -> Option<frames::Focus> {
    let focus = {
        let page = page.borrow();
        let focus = page.frame_focus?;
        page.child_frames(focus).lock().unwrap().child(focus.node())?;
        focus
    };
    with_document(page, |doc| {
        let page = page.borrow();
        let tree = page.tree.lock().unwrap();
        focusable_frame(doc, tree.as_deref(), focus).then_some(focus)
    }).flatten()
}

enum FrameFocusOutline {
    Rectangles(Vec<[f64; 4]>),
    MapArea(image_map::AreaOutline),
}

fn focused_frame_outline(page: &Rc<RefCell<PageState>>) -> Option<([f64; 4], FrameFocusOutline)> {
    let focus = focused_frame(page)?;
    let page = page.borrow();
    let state = page.child_frames(focus).lock().unwrap();
    if state.presented != state.generation {
        return None;
    }
    if let Some(nested) = page.nested_focus.as_ref().filter(|nested| nested.sequential && nested.target.outer.source == focus) {
        let frame = state.child(focus.node())?;
        if !state.child_was_presented(frame) || !Arc::ptr_eq(&frame.document_token, &nested.target.outer.token) { return None; }
        if let Some(outline) = image_map::outline_in_nested(
            &frame.document, &frame.tree, &frame.nested, &nested.target.path, nested.node,
        ).and_then(|outline| outline.project(frame.slot.bounds, [frame.image.width, frame.image.height], frame.offset)) {
            return Some((frame.slot.bounds, FrameFocusOutline::MapArea(outline)));
        }
        let rect = frame.tab_targets().into_iter().find_map(|target| match target {
            frames::FrameTabTarget::NestedFocus { path, node, rect }
                if node == nested.node && path.len() == nested.target.path.len()
                    && path.iter().zip(&nested.target.path).all(|(a, b)| a.node == b.node && Arc::ptr_eq(&a.token, &b.token)) => Some(rect),
            _ => None,
        })?;
        let [left, top, width, height] = frame.slot.bounds;
        let sx = width / f64::from(frame.image.width);
        let sy = height / f64::from(frame.image.height);
        return Some((frame.slot.bounds, FrameFocusOutline::Rectangles(vec![[left + (rect.0 - frame.offset[0]) * sx,
            top + (rect.1 - frame.offset[1]) * sy, rect.2 * sx, rect.3 * sy]])));
    }
    let frame = state.child(focus.node())?;
    if let Some(outline) = state.focused_node(focus.node())
        .and_then(|area| image_map::outline_in_tree(&frame.document, &frame.tree, area))
        .and_then(|outline| outline.project(frame.slot.bounds, [frame.image.width, frame.image.height], frame.offset))
    {
        return Some((frame.slot.bounds, FrameFocusOutline::MapArea(outline)));
    }
    state.focus_rects(focus.node()).map(|(bounds, rects)| (bounds, FrameFocusOutline::Rectangles(rects)))
}

fn advance_frame_element_focus(tab: &Tab, focus: frames::Focus, backward: bool) -> bool {
    let selected = {
        let page = tab.page.borrow();
        let state = page.child_frames(focus).lock().unwrap();
        if state.presented != state.generation { return true; }
        let Some(frame) = state.child(focus.node()).filter(|frame| state.child_was_presented(frame)) else { return false };
        let targets = frame.tab_targets();
        let current = targets.iter().position(|target| match target {
            frames::FrameTabTarget::Direct { node, .. } => page.nested_focus.is_none()
                && state.focused_node(focus.node()) == Some(*node),
            frames::FrameTabTarget::NestedFocus { path, node, .. } => page.nested_focus.as_ref().is_some_and(|current| {
                current.node == *node && current.target.outer.source == focus
                    && current.target.path.len() == path.len()
                    && current.target.path.iter().zip(path).all(|(a,b)| a.node == b.node && Arc::ptr_eq(&a.token, &b.token))
            }),
        });
        let index = match (current, backward) {
            (Some(index), true) => index.checked_sub(1),
            (Some(index), false) => Some(index + 1),
            (None, true) => targets.len().checked_sub(1),
            (None, false) => Some(0),
        };
        index.and_then(|index| targets.get(index).cloned())
    };
    let Some(selected) = selected else {
        clear_nested_focus(&tab.page);
        return false;
    };
    // A delayed pointer result must not restore an earlier focus after Tab.
    tab.page.borrow_mut().pointer_sequence += 1;
    let (target, rect) = match selected {
        frames::FrameTabTarget::Direct { node, rect } => {
            clear_nested_focus(&tab.page);
            let page = tab.page.borrow();
            let mut state = page.child_frames(focus).lock().unwrap();
            state.select_element(focus.node(), node);
            (None, rect)
        }
        frames::FrameTabTarget::NestedFocus { path, node, rect: _ } => {
            clear_nested_focus(&tab.page);
            offer_child_interaction(&tab.page, focus, |_, _| Some(child_events::Action::Focus(None)));
            let Some((host, outer_resource)) = with_document(&tab.page, |doc| {
                let owner = focus.node();
                Some((frames::InlineTarget::from_document(doc, owner)?,
                    embedded::EmbeddedKind::of(doc, owner).map(|kind| kind.revision(doc, owner))))
            }).flatten() else { return true };
            let page = tab.page.borrow();
            let mut state = page.child_frames(focus).lock().unwrap();
            let Some(frame) = state.child(focus.node()).filter(|frame| state.child_was_presented(frame)) else { return true };
            let Some((rect, offsets)) = embedded::plan_focus_reveal(
                &frame.document, &frame.tree, &frame.nested, &path, node,
            ) else { return true };
            let target = child_events::NestedTarget { outer: child_events::Target {
                source: focus, host, token: frame.document_token.clone(),
            }, outer_resource, path };
            state.clear_element_focus();
            (Some((target, node, offsets)), rect)
        }
    };
    let surfaces = {
        let page = tab.page.borrow();
        let mut state = page.child_frames(focus).lock().unwrap();
        frame_scroll::repaint(&mut state, focus.node(), frame_scroll::Motion::Reveal(rect))
    };
    if let Some((target, node, offsets)) = target {
        tab.page.borrow_mut().nested_focus = Some(child_events::NestedFocus { target: target.clone(), node, sequential: true });
        send_nested_input(&tab.page, target, child_events::Action::FocusReveal { node, offsets }, None);
    } else {
        offer_child_interaction(&tab.page, focus, |state, _| {
            Some(child_events::Action::Focus(state.focused_node(focus.node())))
        });
    }
    if !show_frame_repaint(&tab.webview, surfaces) { tab.webview.queue_draw(); }
    true
}

fn clear_frame_element_focus(page: &Rc<RefCell<PageState>>, focus: Option<frames::Focus>) {
    if let Some(focus) = focus {
        offer_child_interaction(page, focus, |_, _| Some(child_events::Action::Focus(None)));
        page.borrow().child_frames(focus).lock().unwrap().clear_element_focus();
    }
}

fn scroll_focused_frame(tab: &Tab, focus: frames::Focus, motion: frame_scroll::Motion) -> bool {
    let surfaces = {
        let page = tab.page.borrow();
        let mut state = page.child_frames(focus).lock().unwrap();
        if state.presented != state.generation {
            // Keep the outer scroll position while the focused viewport changes.
            return true;
        }
        frame_scroll::repaint(&mut state, focus.node(), motion)
    };
    show_frame_repaint(&tab.webview, surfaces)
}

fn present_child_fragments(tab: &Tab) {
    let (frames, iframes, worker) = {
        let page = tab.page.borrow();
        (page.frames.clone(), page.iframe_frames.clone(), page.live.as_ref().map(|live| live.sender.clone()))
    };
    for state in [frames, iframes] {
        let mut committed = Vec::new();
        let surfaces = {
            let mut state = state.lock().unwrap();
            committed.extend(state.take_rendered_history().into_iter()
                .map(|(node, (token, change))| (node, token, change)));
            frame_scroll::repaint_fragments(&mut state, |node, token, change| {
                committed.push((node, token, change));
            })
        };
        show_frame_repaint(&tab.webview, surfaces);
        if let Some(worker) = &worker {
            for (node, token, change) in committed {
                let _ = worker.send(PageCmd::ChildFragmentUrl(node, token, change));
            }
        }
    }
}

fn refresh_accessible_child_gauges(widget: &WebView, page: &Rc<RefCell<PageState>>) {
    let (dom, frames, iframes) = {
        let state = page.borrow();
        if state.loading_document {
            return;
        }
        (state.dom.clone(), state.frames.clone(), state.iframe_frames.clone())
    };
    let mut documents = Vec::new();
    for state in [frames, iframes] {
        let state = state.lock().unwrap();
        if state.scene.is_none() {
            continue;
        }
        // The producer publishes the frame snapshot before the corresponding DOM.
        let snapshot = dom.lock().unwrap();
        if state.presented != state.generation || state.presented != snapshot.0 {
            return;
        }
        if let Some(doc) = &snapshot.1 {
            documents.extend(embedded_gauge_accessibility::documents(doc, &state));
        }
    }
    widget.set_accessible_gauge_documents(documents);
}

fn show_frame_repaint(
    widget: &WebView,
    surfaces: Option<(cairo::ImageSurface, Option<cairo::ImageSurface>)>,
) -> bool {
    let Some((surface, blink)) = surfaces else { return false };
    let (width, height) = (surface.width(), surface.height());
    widget.show_pixels(packed_pixels(surface), width, height, blink.map(packed_pixels));
    let widget = widget.downgrade();
    glib::idle_add_local_once(move || {
        let Some(widget) = widget.upgrade() else { return };
        if let (Some(page), Some(scrolled)) = (widget.page(), widget.ancestor(ScrolledWindow::static_type())
            .and_then(|ancestor| ancestor.downcast::<ScrolledWindow>().ok()))
        {
            let state = page.borrow();
            if let Some(live) = &state.live {
                let mut offsets = HashMap::new();
                for frames in [&state.frames, &state.iframe_frames] {
                    let frames = frames.lock().unwrap();
                    if frames.presented == frames.generation {
                        offsets.extend(frames.scroll_offsets());
                    }
                }
                if !offsets.is_empty() {
                    let _ = live.sender.send(PageCmd::ChildViewportScroll(offsets));
                }
            }
            drop(state);
            refresh_accessible_child_gauges(&widget, &page);
            resume_lazy_images(&page, &scrolled);
        }
    });
    true
}

fn scroll_outer(widget: &WebView, motion: frame_scroll::Motion) -> glib::Propagation {
    let Some(scrolled) = widget.ancestor(ScrolledWindow::static_type())
        .and_then(|widget| widget.downcast::<ScrolledWindow>().ok()) else {
        return glib::Propagation::Proceed;
    };
    let horizontal = scrolled.hadjustment();
    let vertical = scrolled.vadjustment();
    let current = [horizontal.value(), vertical.value()];
    let target = motion.target(current, [horizontal.page_size(), vertical.page_size()]);
    for (adj, value) in [horizontal, vertical].into_iter().zip(target) {
        adj.set_value(value.clamp(0.0, (adj.upper() - adj.page_size()).max(0.0)));
    }
    glib::Propagation::Stop
}

/// A frame takes over from a focused parent control. The caller can keep an
/// already scheduled render for that control's blur instead of fetching again.
fn set_frame_focus(page: &Rc<RefCell<PageState>>, widget: &WebView, focus: Option<frames::Focus>) -> bool {
    let (previous, blurred_form) = {
        let mut state = page.borrow_mut();
        let previous = std::mem::replace(&mut state.frame_focus, focus);
        (previous, focus.is_some() && state.forms.focus.take().is_some())
    };
    if previous != focus {
        clear_nested_focus(page);
        clear_frame_element_focus(page, previous);
    }
    if previous.is_some() || focus.is_some() {
        widget.queue_draw();
    }
    blurred_form
}

/// Dispatch child hyperlinks the same way for pointer and keyboard activation.
/// Returns whether the enclosing page already has a navigation or render.
fn follow_child_link(
    page: &Rc<RefCell<PageState>>,
    source: frames::Focus,
    link: frames::FrameLink,
    entry: &Entry,
    status: &Label,
) -> bool {
    let Some((policy, opaque_origin)) = child_link_policy(page, source) else { return false };

    if let Some(mut download) = link.download {
        if policy.allows_downloads() {
            download.opaque_origin = opaque_origin;
            begin_download(page, download, status);
        }
        return false;
    }
    if !policy.permits(source.node(), &link.target, true) {
        return false;
    }
    navigate_child_link(page, source, link.target, link.url, entry, status)
}

fn child_link_policy(
    page: &Rc<RefCell<PageState>>, source: frames::Focus,
) -> Option<(page_runtime::LinkPolicy, bool)> {
    let page = page.borrow();
    let state = page.child_frames(source).lock().unwrap();
    let frame = state.child(source.node())?;
    Some((page_runtime::LinkPolicy::from_document(&frame.document), frame.document.policy.sandboxed_origin()))
}

fn child_navigation_initiator(
    page: &Rc<RefCell<PageState>>, source: frames::Focus,
) -> Option<donnatella_js::NavigationInitiator> {
    let page = page.borrow();
    let state = page.child_frames(source).lock().unwrap();
    let child = state.child(source.node())?;
    let mut initiator = child.initiator.clone()?;
    initiator.base_url.clone_from(&child.base_url);
    Some(initiator)
}

fn navigate_child_link(
    page: &Rc<RefCell<PageState>>,
    source: frames::Focus,
    target: frames::Target,
    url: String,
    entry: &Entry,
    status: &Label,
) -> bool {
    let url = if target == frames::Target::Top { url_with_default_scheme(url) } else { url };
    navigate_child_target(page, source, target, Submission::Get { url, form_policy: None }, entry, status)
}

fn navigate_child_target(
    page: &Rc<RefCell<PageState>>, source: frames::Focus, target: frames::Target,
    request: Submission, entry: &Entry, status: &Label,
) -> bool {
    match target {
        frames::Target::Frame(node) => {
            let target = match source {
                frames::Focus::Frameset(_) => frames::Focus::Frameset(node),
                frames::Focus::Inline(_) => frames::Focus::Inline(node),
            };
            let initiator = child_navigation_initiator(page, source);
            let renders = matches!(request, Submission::Get { .. });
            navigate_child_request(page, target, request, status, initiator, None);
            renders
        }
        frames::Target::Top => {
            let tab_id = page.borrow().tab_id;
            load_request(tab_id, page, request, entry, status);
            true
        }
        frames::Target::New(name) => {
            if let Some((policy, _)) = child_link_policy(page, source) {
                open_target(page, request, name, policy);
            }
            false
        }
    }
}

fn offer_child_interaction(
    page: &Rc<RefCell<PageState>>,
    source: frames::Focus,
    action: impl FnOnce(&frames::FrameState, &frames::FrameContent) -> Option<child_events::Action>,
) -> bool {
    offer_child_input(page, source, action).is_some()
}

fn offer_child_input(
    page: &Rc<RefCell<PageState>>,
    source: frames::Focus,
    action: impl FnOnce(&frames::FrameState, &frames::FrameContent) -> Option<child_events::Action>,
) -> Option<child_events::Target> {
    let host = with_document(page, |doc| frames::InlineTarget::from_document(doc, source.node())).flatten()?;
    let page = page.borrow();
    let live = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq)?;
    let state = page.child_frames(source).lock().unwrap();
    let frame = state.child(source.node()).filter(|frame| frame.scripted)?;
    let action = action(&state, frame)?;
    let target = child_events::Target { source, host, token: frame.document_token.clone() };
    live.sender.send(PageCmd::ChildInteraction(target.clone(), action, Instant::now())).ok()?;
    Some(target)
}

fn send_nested_input(
    page: &Rc<RefCell<PageState>>, target: child_events::NestedTarget,
    action: child_events::Action, pointer: Option<u64>,
) -> bool {
    let page = page.borrow();
    page.live.as_ref().is_some_and(|live| {
        live.navigation == page.navigation_seq
            && live.sender.send(PageCmd::NestedInteraction(target, action, Instant::now(), pointer)).is_ok()
    })
}

fn clear_nested_focus(page: &Rc<RefCell<PageState>>) {
    let focus = page.borrow_mut().nested_focus.take();
    if let Some(focus) = focus {
        send_nested_input(page, focus.target, child_events::Action::Focus(None), None);
    }
}

fn record_nested_focus(
    page: &Rc<RefCell<PageState>>, pointer: u64, target: child_events::NestedTarget, focus: Option<NodeId>,
) {
    let mut page = page.borrow_mut();
    if page.pointer_sequence != pointer || page.frame_focus != Some(target.outer.source) {
        return;
    }
    page.nested_focus = focus.map(|node| child_events::NestedFocus { target, node, sequential: false });
}

fn with_nested_picker<R>(
    page: &Rc<RefCell<PageState>>, navigation: u64, target: &child_events::NestedTarget,
    control: child_events::PickerControl, action: impl FnOnce(&frames::FrameContent, &Document) -> R,
) -> Option<R> {
    with_nested_document(page, navigation, target, |frame, doc| {
        control.is_current(doc).then(|| action(frame, doc))
    }).flatten()
}

fn with_nested_document<R>(
    page: &Rc<RefCell<PageState>>, navigation: u64, target: &child_events::NestedTarget,
    action: impl FnOnce(&frames::FrameContent, &Document) -> R,
) -> Option<R> {
    let source = target.outer.source;
    let owner = source.node();
    let valid = with_document(page, |doc| {
        target.outer.host.resolve(doc) == Some(owner)
            && embedded::EmbeddedKind::of(doc, owner).map(|kind| kind.revision(doc, owner)) == target.outer_resource
            && doc.dialog_allows_interaction(owner) && disclosure_visible(doc, owner)
    }).unwrap_or(false);
    let page = page.borrow();
    if !valid || page.navigation_seq != navigation { return None; }
    let frames = page.child_frames(source).lock().unwrap();
    let frame = frames.child(owner)?;
    if !frames.child_was_presented(frame) || !Arc::ptr_eq(&target.outer.token, &frame.document_token) {
        return None;
    }
    let (leaf, _) = frame.live_leaf_at(&target.path, None)?;
    Some(action(frame, &leaf.document))
}

fn show_nested_picker(
    tab: &Tab, navigation: u64, target: child_events::NestedTarget,
    picker: child_events::NestedPicker, status: &Label,
) {
    use child_events::{Action, NestedPicker};

    if let NestedPicker::Validation { node, revision, document, stamp } = picker {
        if !stamp.is_current() { return; }
        let source = target.outer.source;
        let owner = source.node();
        let valid = with_document(&tab.page, |doc| {
            target.outer.host.resolve(doc) == Some(owner)
                && embedded::EmbeddedKind::of(doc, owner).map(|kind| kind.revision(doc, owner)) == target.outer_resource
                && doc.dialog_allows_interaction(owner) && disclosure_visible(doc, owner)
        }).unwrap_or(false);
        if !valid || tab.page.borrow().navigation_seq != navigation { return; }
        let details = {
            let page = tab.page.borrow();
            let mut state = page.child_frames(source).lock().unwrap();
            let Some(frame) = state.child(owner).filter(|frame| state.child_was_presented(frame)
                && Arc::ptr_eq(&frame.document_token, &target.outer.token)) else { return };
            let _ = frame;
            let Some(frame) = state.child_mut(owner) else { return };
            if !stamp.is_current() || !frame.install_live_leaf_snapshot(&target.path, revision, document, Some(&stamp)) { return; }
            let Some((leaf, _)) = frame.live_leaf_at(&target.path, None) else { return };
            if !(child_events::PickerControl::Validation { node }).is_current(&leaf.document) { return; }
            let message = leaf.document.validation_message(node);
            let Some((rect, offsets)) = embedded::plan_focus_reveal(&frame.document, &frame.tree, &frame.nested, &target.path, node) else { return };
            let _ = frame;
            let surfaces = frame_scroll::repaint(&mut state, owner, frame_scroll::Motion::Reveal(rect));
            let Some(frame) = state.child(owner) else { return };
            let [left, top, width, height] = frame.slot.bounds;
            let sx = width / f64::from(frame.image.width);
            let sy = height / f64::from(frame.image.height);
            let anchor = [left + (rect.0 + rect.2 / 2.0 - frame.offset[0]) * sx,
                top + (rect.1 + rect.3 - frame.offset[1]) * sy];
            (message, anchor, offsets, surfaces)
        };
        if !stamp.is_current() { return; }
        set_frame_focus(&tab.page, &tab.webview, Some(source));
        clear_nested_focus(&tab.page);
        tab.page.borrow_mut().nested_focus = Some(child_events::NestedFocus { target: target.clone(), node, sequential: true });
        send_nested_input(&tab.page, target, child_events::Action::FocusReveal { node, offsets: details.2 }, None);
        show_frame_repaint(&tab.webview, details.3);
        status.set_label(&details.0);
        form_widgets::show_validation(&tab.webview, details.1[0], details.1[1], &details.0);
        tab.webview.queue_draw();
        return;
    }
    if let NestedPicker::Datalist { node, suggestions, initial, require_focus } = picker {
        show_nested_datalist(tab, navigation, target, node, suggestions, initial, require_focus);
        return;
    }
    let control = picker.control();
    let Some(anchor) = with_nested_picker(&tab.page, navigation, &target, control, |frame, _| {
        match &picker {
            NestedPicker::Select { node, .. } | NestedPicker::Temporal { node, .. } => {
                frame.live_control_anchor(&target.path, *node)
            }
            _ => None,
        }
    }) else { return; };
    let page = Rc::downgrade(&tab.page);
    let status = status.clone();
    let dispatch = move |result: Result<Action, String>| {
        let Some(page) = page.upgrade() else { return true; };
        let Some(valid) = with_nested_picker(&page, navigation, &target, control, |_, doc| {
            match &result {
                Ok(Action::Temporal { node, value, .. }) => doc.normalize_temporal_input_value(*node, value).is_some(),
                _ => true,
            }
        }) else { return true; };
        if !valid { return false; }
        match result {
            Ok(action) => { send_nested_input(&page, target.clone(), action, None); }
            Err(message) => status.set_label(&message),
        }
        true
    };
    match picker {
        NestedPicker::Select { node, choices, multiple } => {
            let Some([x, y]) = anchor else { return; };
            form_widgets::show_select(&tab.webview, x, y, choices, multiple, move |option, active| {
                dispatch(Ok(Action::Select { node, option, active }));
            });
        }
        NestedPicker::Color { node, color, alpha } => {
            form_widgets::choose_color(&tab.webview, color, alpha, move |color| {
                dispatch(Ok(Action::Color { node, color }));
            });
        }
        NestedPicker::Files { node, accept, multiple } => {
            form_widgets::choose_files(&tab.webview, multiple, accept.as_deref(), move |result| {
                dispatch(result.map(|files| Action::Files { node, files: Arc::from(files) }));
            });
        }
        NestedPicker::Temporal { node, kind, value } => {
            let Some([x, y]) = anchor else { return; };
            form_widgets::show_temporal_picker(&tab.webview, x, y, kind, &value, move |value| {
                dispatch(Ok(Action::Temporal { node, kind, value }))
            });
        }
        NestedPicker::Datalist { .. } | NestedPicker::Validation { .. } => unreachable!("handled above"),
    }
}

fn show_nested_datalist(
    tab: &Tab, navigation: u64, target: child_events::NestedTarget, node: NodeId,
    suggestions: Vec<datalist::Suggestion>, initial: Option<usize>, require_focus: bool,
) {
    use child_events::{Action, PickerControl};

    let valid_focus = move |page: &PageState, target: &child_events::NestedTarget| {
        !require_focus || page.nested_focus.as_ref().is_some_and(|focus| {
            focus.node == node && focus.target.path.last().zip(target.path.last())
                .is_some_and(|(focus, expected)| Arc::ptr_eq(&focus.token, &expected.token))
        })
    };
    let control = PickerControl::Datalist { node };
    if !valid_focus(&tab.page.borrow(), &target) { return; }
    let Some(anchor) = with_nested_picker(&tab.page, navigation, &target, control, |frame, _| {
        frame.live_control_anchor(&target.path, node)
    }) else { return; };
    if close_datalist(&tab.page) { tab.webview.grab_focus(); }
    let Some([x, y]) = anchor else { return; };
    let page = Rc::downgrade(&tab.page);
    let view = tab.webview.downgrade();
    let click_page = page.clone();
    let click_view = view.clone();
    let click_target = target.clone();
    let key_page = page.clone();
    let key_target = target.clone();
    let guard_page = page.clone();
    let choices = suggestions.clone();
    let Some(popup) = form_widgets::show_datalist(
        &tab.webview, x, y, &suggestions,
        move |index| {
            let (Some(page), Some(view)) = (click_page.upgrade(), click_view.upgrade()) else { return; };
            let Some(choice) = choices.get(index).cloned() else { return; };
            send_nested_input(&page, click_target.clone(), Action::ChooseDatalist { node, choice, require_focus }, None);
            close_datalist(&page);
            view.grab_focus();
        },
        move |key| {
            let (Some(page), Some(view)) = (key_page.upgrade(), view.upgrade()) else { return; };
            if key == gtk4::gdk::Key::Escape {
                close_datalist(&page);
                view.grab_focus();
            } else if require_focus {
                send_nested_input(&page, key_target.clone(), Action::Key {
                    node, key, shift: false, control: false, range_start: PhysicalSide::Left, textarea: None,
                }, None);
            }
        },
        move |popover| {
            if let Some(page) = page.upgrade() {
                let mut page = page.borrow_mut();
                if page.datalist.as_ref().is_some_and(|active| active.is_popover(popover)) {
                    page.datalist = None;
                }
            }
        },
        move || guard_page.upgrade().is_some_and(|page| {
            valid_focus(&page.borrow(), &target)
                && with_nested_picker(&page, navigation, &target, control, |_, _| ()).is_some()
        }),
    ) else { return; };
    if let Some(index) = initial {
        popup.select(Some(if index == usize::MAX { suggestions.len().saturating_sub(1) } else { index }));
    }
    tab.page.borrow_mut().datalist = Some(popup);
}

fn offer_nested_key(page: &Rc<RefCell<PageState>>, key: gtk4::gdk::Key, shift: bool, control: bool) -> bool {
    let input = {
        let state = page.borrow();
        let Some(focus) = &state.nested_focus else { return false; };
        let frames = state.child_frames(focus.target.outer.source).lock().unwrap();
        let Some(frame) = frames.child(focus.target.outer.source.node()) else { return false; };
        if !Arc::ptr_eq(&frame.document_token, &focus.target.outer.token) || !frames.child_was_presented(frame) {
            return false;
        }
        if focus.sequential && !frame.tab_targets().iter().any(|target| match target {
            frames::FrameTabTarget::NestedFocus { path, node, .. } => *node == focus.node
                && path.len() == focus.target.path.len()
                && path.iter().zip(&focus.target.path).all(|(a, b)| a.node == b.node && Arc::ptr_eq(&a.token, &b.token)),
            _ => false,
        }) { return false; }
        let Some((leaf, _)) = frame.live_leaf_at(&focus.target.path, None) else { return false; };
        let doc = &leaf.document;
        if !doc.is_live_node(focus.node) || !doc.is_connected(focus.node)
            || control && !doc.text_selection_applies(focus.node)
        {
            return false;
        }
        let field = control_box(&leaf.tree.root, focus.node);
        let range_start = field
            .and_then(|control| control.control_appearance.range_start)
            .unwrap_or(PhysicalSide::Left);
        let textarea = textarea_key_geometry(key, field);
        (focus.target.clone(), child_events::Action::Key { node: focus.node, key, shift, control, range_start, textarea })
    };
    send_nested_input(page, input.0, input.1, None)
}

fn offer_nested_click(page: &Rc<RefCell<PageState>>, source: frames::Focus, x: f64, y: f64, pointer: u64, input: PointerClick) -> bool {
    let Some((host, outer_resource)) = with_document(page, |doc| {
        let node = source.node();
        let host = frames::InlineTarget::from_document(doc, node)?;
        let revision = embedded::EmbeddedKind::of(doc, node).map(|kind| kind.revision(doc, node));
        Some((host, revision))
    }).flatten() else {
        return false;
    };
    let (target, action, previous, range_node, text_node) = {
        let state = page.borrow();
        let frames = state.child_frames(source).lock().unwrap();
        if frames.presented != frames.generation
            && frames.child(source.node()).is_some_and(|frame| !frame.nested.is_empty())
        {
            return true;
        }
        let Some(frame) = frames.child(source.node()).filter(|frame| frames.child_was_presented(frame)) else {
            return false;
        };
        let Some(hit) = frame.live_hit_at(x, y) else { return false; };
        let leaf = hit.document;
        let doc = &leaf.document;
        let [sx, sy] = leaf.viewport_offset();
        let input = input.at([hit.point[0] - sx, hit.point[1] - sy]);
        let control = hit_control(doc, hit.node).filter(|&node| !is_disabled(doc, node));
        let control_geometry = control.and_then(|node| control_box(&leaf.tree.root, node));
        let coordinates = control_geometry.map_or((0, 0), |geometry| image_submit_coordinates(geometry, hit.point));
        let caret = control.zip(control_geometry).and_then(|(node, geometry)| {
            doc.text_selection_applies(node).then(|| text_caret_at(doc, node, geometry, hit.point))
                .flatten().map(|offset| (node, offset))
        });
        let focus = control.or_else(|| std::iter::successors(Some(hit.node), |&node| doc.parent(node))
            .find(|&node| link_focus::is_link(doc, node)));
        let range = control_geometry.filter(|_| control == Some(hit.node))
            .and_then(|geometry| geometry.range_track())
            .and_then(|track| track.position(hit.point))
            .map(|(position, thumb_radius)| child_events::RangePress { id: pointer, position, thumb_radius });
        let previous = state.nested_focus.as_ref().and_then(|focus| focus.target.path.last())
            .zip(hit.path.last()).is_some_and(|(old, new)| !Arc::ptr_eq(&old.token, &new.token));
        let map = image_map::image_box(doc, &leaf.tree.root, hit.node).and_then(|image_box| {
            let rect = image_rect(image_box);
            let point = (hit.point[0], hit.point[1]);
            image_map::area_at(doc, hit.node, point, rect).map(|area| child_events::Action::MapClick {
                image: hit.node, area, point, rect,
            })
        });
        let server_map = image_map::image_box(doc, &leaf.tree.root, hit.node).and_then(|image_box| {
            let rect = image_rect(image_box);
            let point = (hit.point[0], hit.point[1]);
            image_map::server_suffix(doc, hit.node, point, rect).map(|_| child_events::Action::ServerMapClick {
                image: hit.node, focus, point, rect, input,
            })
        });
        let is_map = map.is_some() || server_map.is_some();
        let text_node = caret.filter(|_| !is_map).map(|(node, _)| node);
        let action = map.or(server_map).unwrap_or(child_events::Action::Click {
            hit: hit.node, focus, coordinates, range, nested_fragment: None, caret, input,
        });
        (child_events::NestedTarget {
            outer: child_events::Target { source, host, token: frame.document_token.clone() },
            outer_resource,
            path: hit.path,
        }, action, previous, if is_map { None } else { range.map(|_| hit.node) }, text_node)
    };
    if previous {
        clear_nested_focus(page);
    }
    let capture = range_node.map(|node| ChildRangeCapture::Nested { target: target.clone(), node });
    let drag_focus = text_node.map(|_| NativeFocus::default());
    let offered = send_nested_input(page, target.clone(),
        child_events::Action::PointerPress(pointer, Box::new(action), drag_focus.clone()), Some(pointer));
    if offered {
        if let Some(state) = page.borrow_mut().range_pointer.as_mut().filter(|state| state.id == pointer && state.pressed) {
            state.text = text_node.zip(drag_focus).map(|(node, focus)| {
                TextPointer::new(TextPointerTarget::Nested { target: target.clone(), node }, focus)
            });
            state.active_child = Some(ActiveChildPointer::Nested(target));
            state.child = capture;
        }
    }
    offered
}

fn offer_child_click(page: &Rc<RefCell<PageState>>, source: frames::Focus, x: f64, y: f64, pointer: u64, input: PointerClick) -> bool {
    if offer_nested_click(page, source, x, y, pointer, input) {
        return true;
    }
    clear_nested_focus(page);
    let scripted = {
        let page = page.borrow();
        let state = page.child_frames(source).lock().unwrap();
        state.child(source.node()).is_some_and(|frame| frame.scripted)
    };
    if !scripted { return false; }
    let mut child_pointer = None;
    let mut text_node = None;
    let mut drag_focus = None;
    let offered = offer_child_input(page, source, |state, frame| {
        if !state.child_was_presented(frame) {
            return None;
        }
        let hit = frame.hit_at(x, y)?;
        let [client_x, client_y] = frame.child_position(x, y)?;
        let input = input.at([client_x - frame.offset[0], client_y - frame.offset[1]]);
        if let Some((image, area, point, rect)) = frame.map_at(x, y) {
            return Some(child_events::Action::PointerPress(pointer, Box::new(child_events::Action::MapClick { image, area, point, rect }), None));
        }
        if let Some((image, point, rect)) = frame.server_map_at(x, y) {
            return Some(child_events::Action::PointerPress(pointer, Box::new(child_events::Action::ServerMapClick {
                image, focus: frame.link_node(image), point, rect, input,
            }), None));
        }
        let control = frame.control_at(x, y);
        let focus = control.map(|(node, _)| node).or_else(|| frame.link_node(hit));
        let coordinates = control.map_or((0, 0), |(_, coordinates)| coordinates);
        let range = if control.is_some_and(|(node, _)| hit == node) {
            frame.range_position_at(hit, [x, y]).map(|(position, thumb_radius)| {
                child_pointer = Some(ChildRangePointer {
                    source, node: hit, token: frame.document_token.clone(), local: None,
                });
                child_events::RangePress { id: pointer, position, thumb_radius }
            })
        } else {
            None
        };
        let caret = control.and_then(|(node, _)| frame.caret_at(node, [x, y]).map(|offset| (node, offset)));
        text_node = caret.map(|(node, _)| node);
        drag_focus = text_node.map(|_| NativeFocus::default());
        Some(child_events::Action::PointerPress(pointer, Box::new(child_events::Action::Click {
            hit, focus, coordinates, range, nested_fragment: None, caret, input,
        }), drag_focus.clone()))
    });
    if let Some(target) = offered {
        if let Some(current) = page.borrow_mut().range_pointer.as_mut().filter(|current| current.id == pointer) {
            current.text = text_node.zip(drag_focus).map(|(node, focus)| {
                TextPointer::new(TextPointerTarget::Direct { target: target.clone(), node }, focus)
            });
            current.active_child = Some(ActiveChildPointer::Direct(target));
            current.child = child_pointer.map(ChildRangeCapture::Direct);
        }
    }
    true
}

fn focused_child_text_control(page: &Rc<RefCell<PageState>>, source: frames::Focus) -> bool {
    let page = page.borrow();
    let state = page.child_frames(source).lock().unwrap();
    state.child(source.node()).is_some_and(|frame| {
        frame.scripted && state.focused_node(source.node())
            .is_some_and(|node| frame.document.text_selection_applies(node))
    })
}

fn offer_child_key(page: &Rc<RefCell<PageState>>, source: frames::Focus, key: gtk4::gdk::Key, shift: bool, control: bool) -> bool {
    offer_child_interaction(page, source, |state, frame| {
        if !state.child_was_presented(frame) { return None; }
        let node = state.focused_node(source.node())
            .filter(|&node| frame.document.dialog_allows_interaction(node))
            .or_else(|| FormState::default().focus_target(&frame.document))?;
        let textarea = textarea_key_geometry(key, control_box(&frame.tree.root, node));
        Some(child_events::Action::Key { node, key, range_start: frame.range_start(node), shift, control, textarea })
    })
}

fn textarea_key_geometry(
    key: gtk4::gdk::Key,
    field: Option<&donnatella_layout::BoxNode>,
) -> Option<Box<donnatella_render::TextareaGeometry>> {
    use gtk4::gdk::Key;
    if matches!(key, Key::Up | Key::KP_Up | Key::Down | Key::KP_Down
        | Key::Home | Key::KP_Home | Key::End | Key::KP_End)
    {
        field.and_then(donnatella_render::TextareaGeometry::from_box).map(Box::new)
    } else {
        None
    }
}

fn move_nested_range_pointer(
    page: &Rc<RefCell<PageState>>, target: child_events::NestedTarget, node: NodeId,
    id: u64, point: Option<[f64; 2]>, released: bool,
) {
    if point.is_none() && !released { return; }
    let position = point.and_then(|point| {
        let page = page.borrow();
        let source = target.outer.source;
        let state = page.child_frames(source).lock().unwrap();
        if !state.has_child_document(source.node(), &target.outer.token) { return None; }
        let frame = state.child(source.node())?;
        let (leaf, point) = frame.live_leaf_at(&target.path, Some(point))?;
        control_box(&leaf.tree.root, node)?.range_track()?.position(point?)
            .map(|(position, _)| position)
    });
    if position.is_some() || released {
        send_nested_input(page, target, child_events::Action::RangeMove { id, position, released }, None);
    }
}

fn move_child_range_pointer(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    mut child: ChildRangePointer,
    id: u64,
    point: Option<[f64; 2]>,
    released: bool,
) {
    if point.is_none() && !released {
        return;
    }
    let source = child.source;
    if let Some(mut drag) = child.local {
        let changed = {
            let outer = page.borrow();
            let mut state = outer.child_frames(source).lock().unwrap();
            if !state.has_child_document(source.node(), &child.token) {
                return;
            }
            let Some(frame) = state.child_mut(source.node()) else { return };
            let position = point.and_then(|point| frame.range_position_at(child.node, point)).map(|(position, _)| position);
            let mut doc = frame.document.clone();
            frame.forms.apply_to_snapshot(&mut doc, false);
            update_range_drag(&mut doc, &mut frame.forms, &mut drag, position, released)
        };
        if !released {
            child.local = Some(drag);
            if let Some(pointer) = page.borrow_mut().range_pointer.as_mut().filter(|pointer| pointer.id == id) {
                pointer.child = Some(ChildRangeCapture::Direct(child));
            }
        }
        if changed {
            repaint_child_controls(page, widget, source);
        }
    } else {
        offer_child_interaction(page, source, |state, frame| {
            if !state.has_child_document(source.node(), &child.token) {
                return None;
            }
            let position = point.and_then(|point| frame.range_position_at(child.node, point)).map(|(position, _)| position);
            Some(child_events::Action::RangeMove { id, position, released })
        });
    }
}

fn queue_form_request(
    requests: &mut Vec<(frames::Target, Submission)>, destination: frames::Target, request: Submission,
) {
    if destination != frames::Target::New(None) {
        requests.retain(|(target, _)| target != &destination);
    }
    requests.push((destination, request));
}

fn perform_child_action_batch(
    first: ControlAction,
    additional: Vec<ControlAction>,
    tab: &Tab,
    source: frames::Focus,
    entry: &Entry,
    status: &Label,
    open_auxiliary: &dyn Fn(Submission, Option<String>, page_runtime::LinkPolicy),
) -> bool {
    if additional.is_empty() {
        return perform_child_control_action(first, &tab.page, &tab.webview, source, entry, status);
    }
    let navigation = tab.page.borrow().navigation_seq;
    let Some((policy, _)) = child_link_policy(&tab.page, source) else { return false };
    let mut requests = Vec::new();
    let mut navigating = false;
    for action in std::iter::once(first).chain(additional) {
        if let ControlAction::Navigate { request, target, user_activation } = action {
            if let Some(destination) = child_form_destination(&tab.page, source, target.as_deref(), user_activation, status) {
                queue_form_request(&mut requests, destination, request);
            }
        } else {
            navigating |= perform_child_control_action(action, &tab.page, &tab.webview, source, entry, status);
            if tab.page.borrow().navigation_seq != navigation {
                return navigating;
            }
        }
    }
    let mut top_request = None;
    let mut auxiliary_requests = Vec::new();
    for (target, request) in requests {
        match target {
            frames::Target::Top => top_request = Some(request),
            frames::Target::New(name) => auxiliary_requests.push((request, name)),
            target => navigating |= navigate_child_target(&tab.page, source, target, request, entry, status),
        }
    }
    if let Some(request) = top_request {
        load_request(tab.id, &tab.page, request, entry, status);
        navigating = true;
    }
    for (request, name) in auxiliary_requests {
        open_auxiliary(request, name, policy);
    }
    navigating
}

fn finish_child_interaction(
    tab: &Tab,
    target: child_events::Target,
    result: child_events::Result,
    output: child_runtime::HistoryOutput,
    entry: &Entry,
    status: &Label,
    open_auxiliary: &dyn Fn(Submission, Option<String>, page_runtime::LinkPolicy),
) {
    use child_events::Effect;
    let source = target.source;
    let node = source.node();
    if !with_document(&tab.page, |doc| {
        target.host.resolve(doc) == Some(node) && disclosure_visible(doc, node) && doc.dialog_allows_interaction(node)
    }).unwrap_or(false) {
        return;
    }
    let validation_stale = matches!(&output.action, Some(ControlAction::Validation { .. }))
        && output.validation_snapshot.as_ref().is_none_or(|(_, _, stamp)| !stamp.is_current());
    let edited_history = !output.edits.is_empty();
    apply_scripted_child_history(&tab.page, &target, output.edits, output.scroll_updates);
    let link = {
        let page = tab.page.borrow();
        let mut state = page.child_frames(source).lock().unwrap();
        if !state.has_child_document(node, &target.token) {
            return;
        }
        let Some(frame) = state.child_mut(node) else { return; };
        if result.revision < frame.revision && matches!(&result.effect, Effect::NestedFragment(_)) {
            return;
        }
        if !validation_stale && result.revision >= frame.revision {
            let mut document = result.document;
            if !edited_history && frame.document.url.as_deref().zip(document.url.as_deref())
                .is_some_and(|(current, worker)| fragment::same_document(current, worker))
            {
                document.set_url(frame.document.url.clone());
            }
            frame.base_url = embedded::document_base_url(&document);
            frame.document = document;
            frame.forms = result.forms;
            frame.revision = result.revision;
        }
        if page.frame_focus == Some(source) {
            if let Some(focus) = result.focus {
                if let Some(focus) = focus {
                    state.select_element(node, focus);
                } else {
                    state.clear_element_focus();
                }
            }
        }
        match result.effect {
            Effect::Link(hit) => state.child(node).and_then(|frame| frame.link_from_hit(&state.slots, hit)),
            Effect::ServerMap { image, ref suffix } => state.child(node).and_then(|frame| frame.server_map_link(&state.slots, image, suffix)),
            _ => None,
        }
    };
    if let Some(request) = output.request {
        match navigate_scripted_child(&tab.page, &target, request, output.refresh_referrer) {
            ChildGet::Fragment => {
                if result.dirty { rerender_page(&tab.page); }
                return;
            }
            ChildGet::Document => return,
            ChildGet::Rejected => {}
        }
    }
    let effect = if validation_stale { Effect::None } else { output.action.map_or(result.effect, Effect::Control) };
    let navigating = match effect {
        Effect::Control(action) => perform_child_action_batch(action, output.additional_actions, tab,
            source, entry, status, open_auxiliary),
        Effect::Link(_) | Effect::ServerMap { .. } => link.is_some_and(|link| follow_child_link(&tab.page, source, link, entry, status)),
        Effect::NestedFragment(fragment) => {
            activate_nested_fragment_target(&tab.page, &tab.webview, source, &target.token, &fragment);
            false
        }
        Effect::Scroll(motion) => {
            if focused_frame(&tab.page) == Some(source) && !scroll_focused_frame(tab, source, motion)
                && !with_document(&tab.page, |doc| doc.active_modal_dialog().is_some()).unwrap_or(false)
            {
                scroll_outer(&tab.webview, motion);
            }
            false
        }
        Effect::CssWheel(remainder) => {
            if let Some(remainder) = remainder {
                finish_direct_css_wheel(&tab.webview, target, remainder);
            }
            false
        }
        Effect::None => {
            if !result.mouse_motion {
                repaint_child_controls(&tab.page, &tab.webview, source);
            }
            false
        }
    };
    if result.suggest && focused_frame(&tab.page) == Some(source) {
        if let Some(target) = focused_child_datalist(&tab.page, source) {
            show_datalist_for_target(&tab.page, &tab.webview, target, None);
        }
    }
    if result.dirty && !navigating {
        rerender_page(&tab.page);
    }
}

fn child_control_key(page: &Rc<RefCell<PageState>>, focus: frames::Focus, key: gtk4::gdk::Key) -> Option<ControlAction> {
    let page = page.borrow();
    let mut state = page.child_frames(focus).lock().unwrap();
    if state.presented != state.generation {
        return None;
    }
    let node = state.focused_control(focus.node())?;
    let frame = state.child_mut(focus.node())?;
    let range_start = frame.range_start(node);
    let mut doc = frame.document.clone();
    if doc.is_input_type(node, "range") {
        frame.forms.apply_to_snapshot(&mut doc, false);
    }
    let base_listbox = control_box(&frame.tree.root, node)
        .is_some_and(donnatella_layout::BoxNode::is_base_select_listbox);
    let action = child_key_default(&mut doc, &mut frame.forms, node, key, range_start, base_listbox);
    frame.forms.focus = None;
    action
}

fn child_key_default(doc: &mut Document, forms: &mut FormState, node: NodeId, key: gtk4::gdk::Key, range_start: PhysicalSide, base_listbox: bool) -> Option<ControlAction> {
    use gtk4::gdk::Key;
    if doc.is_input_type(node, "range") && !is_disabled(doc, node) {
        if let Some(edit) = range_key_edit(key, range_start) {
            if adjust_range(doc, forms, node, edit) {
                forms.commit_value_edit(doc, node);
            }
            return Some(ControlAction::Refresh);
        }
    }
    let text = text_like(doc, node);
    let path = node_path(doc, node);
    let action = match key {
        Key::Return | Key::KP_Enter if enter_submits(doc, node) => implicit_form_action(doc, forms, node),
        Key::Return | Key::KP_Enter if doc.is_html_element(node, "textarea") => {
            forms.edit(doc, &path, |value| value.push('\n'));
            ControlAction::Refresh
        }
        Key::Down | Key::Up if doc.is_html_element(node, "select") => {
            step_select(doc, forms, node, key == Key::Down);
            ControlAction::Refresh
        }
        Key::Return | Key::KP_Enter if text => implicit_form_action(doc, forms, node),
        Key::Return | Key::KP_Enter | Key::space if base_listbox => activate_base_listbox(doc, forms, node, node),
        Key::Return | Key::KP_Enter => activate_control(doc, forms, node, (0, 0), None),
        Key::space if !text => activate_control(doc, forms, node, (0, 0), None),
        Key::BackSpace if text => {
            forms.edit(doc, &path, text_edit::remove_last_grapheme);
            ControlAction::Refresh
        }
        _ => {
            let ch = key.to_unicode().filter(|ch| text && !ch.is_control())?;
            forms.edit(doc, &path, |value| value.push(ch));
            ControlAction::Refresh
        }
    };
    Some(action)
}

fn child_control_at(page: &Rc<RefCell<PageState>>, focus: frames::Focus, x: f64, y: f64, pointer: u64) -> Option<ControlAction> {
    let outer = page.borrow();
    let mut state = outer.child_frames(focus).lock().unwrap();
    if state.presented != state.generation {
        return None;
    }
    let frame = state.child(focus.node())?;
    let (node, coordinates) = frame.control_at(x, y)?;
    let hit = frame.hit_at(x, y)?;
    let base_listbox = control_box(&frame.tree.root, node)
        .is_some_and(donnatella_layout::BoxNode::is_base_select_listbox);
    let range = (hit == node)
        .then(|| frame.range_position_at(node, [x, y])).flatten();
    state.select_element(focus.node(), node);
    let frame = state.child_mut(focus.node())?;
    let mut doc = frame.document.clone();
    let drag = range.and_then(|(position, radius)| {
        frame.forms.apply_to_snapshot(&mut doc, false);
        start_range_drag(&mut doc, &mut frame.forms, node, position, position, radius)
    });
    let action = if base_listbox {
        activate_base_listbox(&mut doc, &mut frame.forms, node, hit)
    } else {
        activate_control(&mut doc, &mut frame.forms, node, coordinates, None)
    };
    frame.forms.focus = None;
    let child = drag.map(|drag| ChildRangePointer {
        source: focus, node, token: frame.document_token.clone(), local: Some(drag),
    });
    drop(state);
    drop(outer);
    if let Some(current) = page.borrow_mut().range_pointer.as_mut().filter(|current| current.id == pointer) {
        current.child = child.map(ChildRangeCapture::Direct);
    }
    Some(action)
}

fn repaint_child_controls(page: &Rc<RefCell<PageState>>, widget: &WebView, focus: frames::Focus) {
    let surfaces = {
        let page = page.borrow();
        let mut state = page.child_frames(focus).lock().unwrap();
        let metrics = donnatella_render::PangoMetrics::new();
        let node = focus.node();
        let Some(paint) = state.child(node).and_then(|frame| frame.paint_controls(&metrics)) else { return };
        let Some(scene) = &state.scene else { return };
        let surfaces = match scene.render_with_child_update(&state.content, &metrics, Some((node, &paint))) {
            Ok(surfaces) => surfaces,
            Err(error) => {
                eprintln!("[donnatella] child controls paint error: {error}");
                return;
            }
        };
        state.child_mut(node).expect("painted child remains available").install_form_paint(paint);
        Some(surfaces)
    };
    if !show_frame_repaint(widget, surfaces) {
        widget.queue_draw();
    }
}

fn choose_child_files(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    source: frames::Focus,
    node: NodeId,
    multiple: bool,
    accept: Option<&str>,
    status: &Label,
) {
    let (navigation, token) = {
        let page = page.borrow();
        let state = page.child_frames(source).lock().unwrap();
        let Some(frame) = state.child(source.node()) else { return };
        (page.navigation_seq, frame.document_token.clone())
    };
    let Some(host) = with_document(page, |doc| frames::InlineTarget::from_document(doc, source.node())).flatten() else {
        return;
    };
    let page = Rc::downgrade(page);
    let view = widget.downgrade();
    let status = status.clone();
    form_widgets::choose_files(widget, multiple, accept, move |result| {
        let (Some(page), Some(view)) = (page.upgrade(), view.upgrade()) else { return };
        if page.borrow().navigation_seq != navigation
            || !with_document(&page, |doc| {
                host.resolve(doc) == Some(source.node()) && disclosure_visible(doc, source.node())
            }).unwrap_or(false)
        {
            return;
        }
        let scripted = {
            let state = page.borrow();
            let mut frames = state.child_frames(source).lock().unwrap();
            if !frames.child_document_is_current(source.node(), &token) {
                return;
            }
            let Some(frame) = frames.child_mut(source.node()) else { return };
            if node as usize >= frame.document.node_count()
                || !frame.document.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
                || !frame.document.is_html_element(node, "input")
                || !input_type(&frame.document, node).eq_ignore_ascii_case("file")
                || is_disabled(&frame.document, node)
            {
                return;
            }
            frame.scripted
        };
        let files = match result {
            Ok(files) => Arc::from(files),
            Err(message) => {
                status.set_label(&message);
                return;
            }
        };
        if scripted {
            offer_child_interaction(&page, source, |_, frame| Arc::ptr_eq(&token, &frame.document_token)
                .then_some(child_events::Action::Files { node, files }));
            return;
        }
        {
            let state = page.borrow();
            let mut frames = state.child_frames(source).lock().unwrap();
            let Some(frame) = frames.child_mut(source.node()) else { return; };
            frame.forms.files.insert(node, files);
        }
        repaint_child_controls(&page, &view, source);
    });
}

/// Returns whether this action already requested an enclosing render or navigation.
fn child_form_destination(
    page: &Rc<RefCell<PageState>>, source: frames::Focus, name: Option<&str>, user_activation: bool, status: &Label,
) -> Option<frames::Target> {
    let page = page.borrow();
    let state = page.child_frames(source).lock().unwrap();
    let frame = state.child(source.node())?;
    let policy = page_runtime::LinkPolicy::from_document(&frame.document);
    let destination = frames::target(&state.slots, source.node(), name);
    if !frame.document.policy.forms_allowed() || !policy.permits(source.node(), &destination, user_activation) {
        status.set_label("Sandboxed frame blocked the form submission");
        return None;
    }
    Some(destination)
}

fn perform_child_control_action(
    action: ControlAction,
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    source: frames::Focus,
    entry: &Entry,
    status: &Label,
) -> bool {
    match action {
        ControlAction::Blocked(reason) => status.set_label(reason),
        ControlAction::Refresh => repaint_child_controls(page, widget, source),
        ControlAction::Validation { node } => {
            let details = {
                let page = page.borrow();
                let mut state = page.child_frames(source).lock().unwrap();
                let Some(frame) = state.child(source.node()).filter(|frame| state.child_was_presented(frame)) else { return false };
                if !frame.document.is_connected(node) || !frame.document.control_validation_fails(node) { return false; }
                let message = frame.document.validation_message(node);
                let rect = frame.targets.iter().find(|target| target.node == node).and_then(|target| target.rects.first()).copied();
                state.select_element(source.node(), node);
                let surfaces = rect.and_then(|rect| frame_scroll::repaint(&mut state, source.node(), frame_scroll::Motion::Reveal(rect)));
                let anchor = state.child(source.node()).and_then(|frame| frame.control_anchor(node));
                (message, anchor, surfaces)
            };
            set_frame_focus(page, widget, Some(source));
            status.set_label(&details.0);
            show_frame_repaint(widget, details.2);
            if let Some([left, top, width, height]) = details.1 {
                form_widgets::show_validation(widget, left + width / 2.0, top + height, &details.0);
            }
            widget.queue_draw();
        }
        ControlAction::Upload { node, multiple, accept, .. } => {
            choose_child_files(page, widget, source, node, multiple, accept.as_deref(), status);
        }
        ControlAction::TemporalPicker { node, kind, value } => {
            show_child_temporal_picker(page, widget, source, node, kind, &value);
        }
        ControlAction::ColorPicker { node, color, alpha } => {
            show_child_color_picker(page, widget, source, node, color, alpha);
        }
        ControlAction::Suggestions { node } => {
            let Some(host) = with_document(page, |doc| {
                frames::InlineTarget::from_document(doc, source.node())
            }).flatten() else { return false };
            let target = {
                let outer = page.borrow();
                let state = outer.child_frames(source).lock().unwrap();
                let Some(frame) = state.child(source.node()) else { return false };
                DatalistTarget {
                    path: node_path(&frame.document, node),
                    child: Some(ChildDatalist { focus: source, host, token: frame.document_token.clone(), require_focus: false }),
                }
            };
            show_datalist_for_target(page, widget, target, None);
        }
        ControlAction::Download(download) => {
            begin_download(page, download, status);
            return false;
        }
        ControlAction::FollowLink(link) => {
            let destination = {
                let page = page.borrow();
                let state = page.child_frames(source).lock().unwrap();
                frames::target(&state.slots, source.node(), link.target.as_deref())
            };
            let Some((current, _)) = child_link_policy(page, source) else { return false };
            if !current.intersect(link.policy).permits(source.node(), &destination, link.user_activation) {
                return false;
            }
            return navigate_child_link(page, source, destination, link.url, entry, status);
        }
        ControlAction::Navigate { request, target, user_activation } => {
            return child_form_destination(page, source, target.as_deref(), user_activation, status).is_some_and(|destination| {
                navigate_child_target(page, source, destination, request, entry, status)
            });
        }
        ControlAction::Select { node, choices, multiple, .. } => {
            let Some(host) = with_document(page, |doc| {
                frames::InlineTarget::from_document(doc, source.node())
            }).flatten() else { return false };
            let (x, y, navigation, document_token) = {
                let page = page.borrow();
                let state = page.child_frames(source).lock().unwrap();
                if state.presented != state.generation { return false; }
                let Some(frame) = state.child(source.node()) else { return false };
                let Some([x, y, width, height]) = frame.control_anchor(node) else { return false };
                (x + width / 2.0, y + height, page.navigation_seq, frame.document_token.clone())
            };
            let page = Rc::downgrade(page);
            let callback_widget = widget.downgrade();
            form_widgets::show_select(widget, x, y, choices, multiple, move |option, active| {
                let (Some(page), Some(widget)) = (page.upgrade(), callback_widget.upgrade()) else { return };
                if page.borrow().navigation_seq != navigation
                    || !with_document(&page, |doc| {
                        host.resolve(doc) == Some(source.node()) && disclosure_visible(doc, source.node())
                    }).unwrap_or(false)
                {
                    return;
                }
                let scripted = {
                    let page = page.borrow();
                    let mut state = page.child_frames(source).lock().unwrap();
                    if !state.child_document_is_current(source.node(), &document_token) {
                        return;
                    }
                    let Some(frame) = state.child_mut(source.node()) else { return };
                    if node as usize >= frame.document.node_count()
                        || !frame.document.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
                        || !frame.document.is_html_element(node, "select")
                    {
                        return;
                    }
                    if !frame.scripted {
                        frame.forms.select(&mut frame.document, node, option, active);
                    }
                    frame.scripted.then_some(node)
                };
                if let Some(node) = scripted {
                    offer_child_interaction(&page, source, |_, frame| Arc::ptr_eq(&document_token, &frame.document_token)
                        .then_some(child_events::Action::Select { node, option, active }));
                    return;
                }
                repaint_child_controls(&page, &widget, source);
            });
        }
        _ => {}
    }
    false
}

fn show_child_temporal_picker(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    source: frames::Focus,
    node: NodeId,
    kind: TemporalInputKind,
    value: &str,
) {
    let Some(host) = with_document(page, |doc| {
        frames::InlineTarget::from_document(doc, source.node())
    }).flatten() else { return };
    let (x, y, navigation, token) = {
        let page = page.borrow();
        let state = page.child_frames(source).lock().unwrap();
        let Some(frame) = state.child(source.node()).filter(|frame| state.child_was_presented(frame)) else { return };
        let Some([x, y, width, height]) = frame.control_anchor(node) else { return };
        (x + width / 2.0, y + height, page.navigation_seq, frame.document_token.clone())
    };
    let page = Rc::downgrade(page);
    let view = widget.downgrade();
    form_widgets::show_temporal_picker(widget, x, y, kind, value, move |value| {
        let (Some(page), Some(widget)) = (page.upgrade(), view.upgrade()) else { return true };
        if page.borrow().navigation_seq != navigation
            || !with_document(&page, |doc| {
                host.resolve(doc) == Some(source.node()) && disclosure_visible(doc, source.node())
            }).unwrap_or(false)
        {
            return true;
        }
        let changed = {
            let page = page.borrow();
            let mut state = page.child_frames(source).lock().unwrap();
            if !state.has_child_document(source.node(), &token) {
                return true;
            }
            let Some(frame) = state.child_mut(source.node()) else { return true };
            if frame.document.temporal_input_kind(node) != Some(kind) || !form_state::temporal_picker_allowed(&frame.document, node) {
                return true;
            }
            if frame.document.normalize_temporal_input_value(node, &value).is_none() {
                return false;
            }
            if frame.scripted {
                None
            } else {
                let mut doc = frame.document.clone();
                frame.forms.apply_to_snapshot(&mut doc, false);
                frame.forms.choose_temporal_value(&mut doc, node, value.clone())
            }
        };
        match changed {
            None => {
                offer_child_interaction(&page, source, |_, frame| {
                    Arc::ptr_eq(&token, &frame.document_token).then_some(child_events::Action::Temporal { node, kind, value })
                });
            }
            Some(true) => repaint_child_controls(&page, &widget, source),
            Some(false) => {}
        }
        true
    });
}

fn show_child_color_picker(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    source: frames::Focus,
    node: NodeId,
    color: donnatella_css::Color,
    alpha: bool,
) {
    let Some(host) = with_document(page, |doc| {
        frames::InlineTarget::from_document(doc, source.node())
    }).flatten() else { return };
    let (navigation, token) = {
        let page = page.borrow();
        let state = page.child_frames(source).lock().unwrap();
        let Some(frame) = state.child(source.node()).filter(|frame| state.child_was_presented(frame)) else { return };
        (page.navigation_seq, frame.document_token.clone())
    };
    let page = Rc::downgrade(page);
    let view = widget.downgrade();
    form_widgets::choose_color(widget, color, alpha, move |color| {
        let (Some(page), Some(widget)) = (page.upgrade(), view.upgrade()) else { return };
        if page.borrow().navigation_seq != navigation
            || !with_document(&page, |doc| {
                host.resolve(doc) == Some(source.node()) && disclosure_visible(doc, source.node())
            }).unwrap_or(false)
        {
            return;
        }
        let changed = {
            let page = page.borrow();
            let mut state = page.child_frames(source).lock().unwrap();
            if !state.has_child_document(source.node(), &token) {
                return;
            }
            let Some(frame) = state.child_mut(source.node()) else { return };
            if frame.scripted {
                None
            } else {
                let mut doc = frame.document.clone();
                frame.forms.apply_to_snapshot(&mut doc, false);
                Some(frame.forms.choose_color(&mut doc, node, color))
            }
        };
        match changed {
            None => {
                offer_child_interaction(&page, source, |_, frame| {
                    Arc::ptr_eq(&token, &frame.document_token).then_some(child_events::Action::Color { node, color })
                });
            }
            Some(true) => repaint_child_controls(&page, &widget, source),
            Some(false) => {}
        }
    });
}

#[derive(Clone, Copy)]
pub(crate) enum LinkPress {
    Anchor(NodeId),
    MapArea(NodeId),
}

fn child_pointer_hit(
    frame: &frames::FrameContent, path: Option<&[embedded::LiveHop]>,
    [x, y]: [f64; 2], input: PointerClick,
) -> Option<child_events::PointerHit> {
    let (doc, tree, node, point, viewport_offset) = if let Some(path) = path {
        let hit = frame.live_hit_at(x, y)?;
        if !embedded::LiveHop::same_path(path, &hit.path) {
            return None;
        }
        (&hit.document.document, hit.document.tree.as_ref(), hit.node, hit.point, hit.document.viewport_offset())
    } else {
        if frame.live_hit_at(x, y).is_some() { return None; }
        (&frame.document, &frame.tree, frame.hit_at(x, y)?, frame.child_position(x, y)?, frame.offset)
    };
    let image = image_map::image_box(doc, &tree.root, node).map(image_rect);
    Some(child_events::PointerHit { node, point, viewport_offset, image, input })
}

fn child_pointer_release(
    page: &PageState, target: &child_events::Target, path: Option<&[embedded::LiveHop]>,
    release: Option<[f64; 2]>, id: u64, input: PointerClick,
) -> child_events::Action {
    let Some(point) = release else { return child_events::Action::PointerRelease(None) };
    let frames = page.child_frames(target.source).lock().unwrap();
    let Some(frame) = frames.child(target.source.node())
        .filter(|frame| Arc::ptr_eq(&frame.document_token, &target.token))
    else {
        return child_events::Action::PointerRelease(None);
    };
    if let Some(hit) = child_pointer_hit(frame, path, point, input) {
        return child_events::Action::PointerRelease(Some(hit));
    }
    // A real release can leave the original viewport or hit a different
    // child. Project the point through the initiating document's captured path.
    let projected = if let Some(path) = path {
        frame.live_leaf_at(path, Some(point)).and_then(|(leaf, point)| {
            point.map(|point| (point, leaf.viewport_offset()))
        })
    } else {
        frame.child_point(point).map(|point| (point, frame.offset))
    };
    if let Some((point, scroll)) = projected {
        let input = input.at([point[0] - scroll[0], point[1] - scroll[1]]);
        return child_events::Action::PointerReleaseOutside { id, input };
    }
    child_events::Action::PointerRelease(None)
}

fn static_child_link_hit(frame: &frames::FrameContent, [x, y]: [f64; 2]) -> Option<(NodeId, NodeId)> {
    if let Some((image, area, _, _)) = frame.map_at(x, y) {
        return image_map::area_href(&frame.document, image, area).map(|_| (area, area));
    }
    let hit = frame.hit_at(x, y)?;
    Some((pressed_anchor(&frame.document, hit)?, hit))
}

fn begin_static_child_link(page: &Rc<RefCell<PageState>>, widget: &WebView, source: frames::Focus, point: [f64; 2]) {
    let pressed = {
        let state = page.borrow();
        let mut frames = state.child_frames(source).lock().unwrap();
        let Some(frame) = frames.child_mut(source.node()).filter(|frame| !frame.scripted) else { return };
        let Some((link, hit)) = static_child_link_hit(frame, point) else { return };
        frame.document.set_pointer_active(Some(hit));
        ActiveChildPointer::Static { source, token: frame.document_token.clone(), link }
    };
    if let Some(pointer) = page.borrow_mut().range_pointer.as_mut() {
        pointer.active_child = Some(pressed);
    }
    repaint_child_controls(page, widget, source);
}

fn finish_static_child_link(
    page: &Rc<RefCell<PageState>>, widget: &WebView, source: frames::Focus,
    token: &Arc<()>, link: NodeId, release: Option<[f64; 2]>,
) -> Option<frames::FrameLink> {
    let release = release.filter(|[x, y]| match source {
        frames::Focus::Frameset(_) => true,
        frames::Focus::Inline(node) => page_hit(page, *x, *y) == Some(node)
            && with_document(page, |doc| doc.dialog_allows_interaction(node)).unwrap_or(false),
    });
    let action = {
        let state = page.borrow();
        let mut frames = state.child_frames(source).lock().unwrap();
        let frame = frames.child_mut(source.node()).filter(|frame| Arc::ptr_eq(&frame.document_token, token))?;
        frame.document.set_pointer_active(None);
        release.filter(|&point| static_child_link_hit(frame, point).map(|(link, _)| link) == Some(link))
            .and_then(|[x, y]| frames.child(source.node())?.link_at_click(&frames.slots, x, y))
    };
    repaint_child_controls(page, widget, source);
    action
}

fn repaint_nested_static_link(
    page: &Rc<RefCell<PageState>>, widget: &WebView, press: &NestedStaticPress, active: bool,
) {
    let surfaces = {
        let page = page.borrow();
        let mut frames = page.child_frames(press.source).lock().unwrap();
        let node = press.source.node();
        if !frames.child_document_is_current(node, &press.token) {
            return;
        }
        let metrics = donnatella_render::PangoMetrics::new();
        let Some(frame) = frames.child_mut(node) else { return };
        let live_path = press.host.as_ref().map_or(&[][..], |host| host.path.as_slice());
        if !frame.set_nested_pointer_active(live_path, &press.link, active, &metrics) {
            return;
        }
        let Some(scene) = &frames.scene else { return };
        match scene.render(&frames.content, &metrics) {
            Ok(surfaces) => Some(surfaces),
            Err(error) => {
                eprintln!("[donnatella] nested static link paint error: {error}");
                return;
            }
        }
    };
    show_frame_repaint(widget, surfaces);
}

fn begin_nested_static_link(
    page: &Rc<RefCell<PageState>>, widget: &WebView, source: frames::Focus, [x, y]: [f64; 2],
) -> bool {
    if let frames::Focus::Inline(node) = source {
        if !with_document(page, |doc| form_state::disclosure_visible(doc, node)).unwrap_or(false) {
            return false;
        }
    }
    let (link, token, path) = {
        let page = page.borrow();
        let frames = page.child_frames(source).lock().unwrap();
        if frames.presented != frames.generation {
            return false;
        }
        let Some(frame) = frames.child(source.node()).filter(|frame| frames.child_was_presented(frame))
            else { return false };
        let token = frame.document_token.clone();
        if let Some(hit) = frame.live_hit_at(x, y) {
            let Some(link) = hit.static_link() else { return false };
            (link, token, Some(hit.path))
        } else {
            let Some(link) = frame.nested_static_link_at([x, y]) else { return false };
            (link, token, None)
        }
    };
    let host = if let Some(path) = path {
        let target = with_document(page, |doc| {
            let node = source.node();
            let host = frames::InlineTarget::from_document(doc, node)?;
            let outer_resource = embedded::EmbeddedKind::of(doc, node).map(|kind| kind.revision(doc, node));
            Some(child_events::NestedTarget {
                outer: child_events::Target { source, host, token: token.clone() }, outer_resource, path,
            })
        }).flatten();
        let Some(target) = target else { return false };
        Some(target)
    } else {
        None
    };
    let press = NestedStaticPress { source, token, link, host };
    clear_nested_focus(page);
    repaint_nested_static_link(page, widget, &press, true);
    if let Some(pointer) = page.borrow_mut().range_pointer.as_mut() {
        pointer.active_child = Some(ActiveChildPointer::NestedStatic(press));
    }
    true
}

fn finish_nested_static_link(
    page: &Rc<RefCell<PageState>>, widget: &WebView, press: NestedStaticPress,
    release: Option<[f64; 2]>, input: PointerClick,
) {
    let NestedStaticPress { source, token, link, host } = &press;
    let action = release.and_then(|[x, y]| {
        if let frames::Focus::Inline(node) = *source {
            if page_hit(page, x, y) != Some(node) || !with_document(page, |doc| {
                doc.dialog_allows_interaction(node) && form_state::disclosure_visible(doc, node)
            }).unwrap_or(false) {
                return None;
            }
        }
        let page = page.borrow();
        let frames = page.child_frames(*source).lock().unwrap();
        if !frames.child_document_is_current(source.node(), token) {
            return None;
        }
        let frame = frames.child(source.node())?;
        let (released, doc, nested, point, offset) = if let Some(host) = host {
            let hit = frame.live_hit_at(x, y)?;
            if !embedded::LiveHop::same_path(&host.path, &hit.path) {
                return None;
            }
            let leaf = hit.document;
            (hit.static_link()?, &leaf.document, &leaf.nested, hit.point, leaf.viewport_offset())
        } else {
            (frame.nested_static_link_at([x, y])?, &frame.document, &frame.nested,
                frame.child_position(x, y)?, frame.offset)
        };
        if !link.same_link(&released) {
            return None;
        }
        let fragment = embedded::EmbeddedDocument::static_fragment_for_link(doc, nested, released)?;
        Some((fragment, frame.scripted, input.at([point[0] - offset[0], point[1] - offset[1]])))
    });
    repaint_nested_static_link(page, widget, &press, false);
    if let Some((fragment, scripted, input)) = action {
        if host.is_some() || scripted {
            let action = child_events::Action::Click {
                hit: fragment.path[0], focus: None, coordinates: (0, 0),
                range: None, nested_fragment: Some(fragment), caret: None, input,
            };
            if let Some(target) = press.host {
                send_nested_input(page, target, action, None);
            } else {
                offer_child_input(page, *source, |_, frame| {
                    Arc::ptr_eq(&frame.document_token, token).then_some(action)
                });
            }
        } else {
            activate_nested_fragment_target(page, widget, *source, token, &fragment);
        }
    }
}

fn clear_active_pointer(
    page: &Rc<RefCell<PageState>>, widget: &WebView, release: Option<[f64; 2]>,
) -> (Option<LinkPress>, Option<(frames::Focus, frames::FrameLink)>) {
    let (press, changed, child, id, input) = {
        let mut state = page.borrow_mut();
        if release.is_none() {
            state.divider_drag = None;
        }
        let (active, child, id, input) = state.range_pointer.as_mut().map_or((None, None, 0, PointerClick::default()), |pointer| {
            if release.is_none() {
                pointer.text = None;
                pointer.form_mouse = None;
            }
            (pointer.active_element.take(), pointer.active_child.take(), pointer.id, pointer.input)
        });
        (state.link_press.take(), active.is_some() && !state.loading_document, child, id, input)
    };
    let mut child_link = None;
    match child {
        Some(ActiveChildPointer::Direct(target)) => {
            let page = page.borrow();
            if let Some(live) = page.live.as_ref().filter(|live| live.navigation == page.navigation_seq) {
                let action = child_pointer_release(&page, &target, None, release, id, input);
                let _ = live.sender.send(PageCmd::ChildInteraction(target, action, Instant::now()));
            }
        }
        Some(ActiveChildPointer::Nested(target)) => {
            let action = child_pointer_release(&page.borrow(), &target.outer, Some(&target.path), release, id, input);
            send_nested_input(page, target, action, release.map(|_| id));
        }
        Some(ActiveChildPointer::Static { source, token, link }) => {
            child_link = finish_static_child_link(page, widget, source, &token, link, release)
                .map(|link| (source, link));
        }
        Some(ActiveChildPointer::NestedStatic(press)) => {
            finish_nested_static_link(page, widget, press, release, input);
        }
        None => {}
    }
    if changed {
        rerender_page(page);
    }
    (press, child_link)
}

fn activate_pointer_element(page: &Rc<RefCell<PageState>>, node: NodeId, link: Option<LinkPress>) {
    {
        let mut state = page.borrow_mut();
        if state.loading_document {
            return;
        }
        if let Some(pointer) = state.range_pointer.as_mut() {
            pointer.active_element = Some(node);
        }
        state.link_press = link;
    }
    rerender_page(page);
}

fn pressed_anchor(doc: &Document, hit: NodeId) -> Option<NodeId> {
    if !doc.dialog_allows_interaction(hit) || hit_control(doc, hit).is_some() {
        return None;
    }
    let link = ancestor_element(doc, hit, "a")?;
    doc.has_attribute(link, "href").then_some(link)
}

fn map_click_at(page: &Rc<RefCell<PageState>>, hit: NodeId, point: (f64, f64)) -> Option<page_runtime::MapClick> {
    with_document(page, |doc| {
        if !image_map::has_map(doc, hit) || !doc.dialog_allows_interaction(hit) {
            return None;
        }
        let rect = with_image_box(page, doc, hit, image_rect)?;
        let area = image_map::area_at(doc, hit, point, rect)?;
        Some(page_runtime::MapClick { image: hit, area, point, rect })
    }).flatten()
}

fn release_link(page: &Rc<RefCell<PageState>>, widget: &WebView, x: f64, y: f64, url_entry: &Entry, status: &Label) {
    let form_press = {
        let mut state = page.borrow_mut();
        state.range_pointer.as_mut().and_then(|pointer| {
            pointer.form_mouse.take().map(|press| (press, pointer.id, pointer.input))
        })
    };
    if let Some((press, pointer, input)) = form_press {
        if let Some(release) = page_hit(page, x, y) {
            let input = viewport_click(page, x, y, input);
            let hit = with_document(page, |doc| press.click_target(doc, release)).flatten();
            if let Some(hit) = hit {
                offer_to_page(page, Activation::Click { hit, x, y, pointer, input, form_mouse_release: Some((press, release)) });
            } else {
                offer_to_page(page, Activation::FormMouseButton { hit: release, input, pressed: false, text: None });
            }
        }
    }
    let (press, child) = clear_active_pointer(page, widget, Some([x, y]));
    if let Some((source, link)) = child {
        follow_child_link(page, source, link, url_entry, status);
    }
    let Some(press) = press else { return };
    let Some(hit) = page_hit(page, x, y) else { return };
    match press {
        LinkPress::Anchor(link) => {
            if with_document(page, |doc| pressed_anchor(doc, hit)).flatten() != Some(link) {
                return;
            }
            let (pointer, input) = {
                let page = page.borrow();
                (page.pointer_sequence, page.range_pointer.as_ref().map_or_else(PointerClick::default, |p| p.input))
            };
            let input = viewport_click(page, x, y, input);
            if !offer_to_page(page, Activation::Click { hit, x, y, pointer, input, form_mouse_release: None }) {
                click_default(page, widget, hit, (x, y), pointer, None, None, None, false, url_entry, status);
            }
        }
        LinkPress::MapArea(area) => {
            if let Some(click) = map_click_at(page, hit, (x, y)).filter(|click| click.area == area) {
                if !offer_to_page(page, Activation::MapClick(click)) {
                    click_map_default(page, widget, click, url_entry, status);
                }
            }
        }
    }
}

fn page_hit(page: &Rc<RefCell<PageState>>, x: f64, y: f64) -> Option<NodeId> {
    let state = page.borrow();
    let tree = state.tree.lock().unwrap();
    tree.as_ref().and_then(|tree| donnatella_layout::hit_test_visible_overflow(&tree.root, x, y))
}

fn viewport_point(page: &Rc<RefCell<PageState>>, x: f64, y: f64) -> [f64; 2] {
    let [sx, sy] = page.borrow().viewport.upgrade().map_or([0.0; 2], |viewport| {
        [viewport.hadjustment().value(), viewport.vadjustment().value()]
    });
    [x - sx, y - sy]
}

fn viewport_click(page: &Rc<RefCell<PageState>>, x: f64, y: f64, input: PointerClick) -> PointerClick {
    input.at(viewport_point(page, x, y))
}

fn handle_click(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    x: f64,
    y: f64,
    input: PointerClick,
    url_entry: &Entry,
    status: &Label,
) {
    #[cfg(feature = "media")]
    widget.clear_media_control();
    clear_active_pointer(page, widget, None);
    let press_viewport_point = viewport_point(page, x, y);
    let pointer = {
        let mut state = page.borrow_mut();
        state.pointer_sequence += 1;
        let id = state.pointer_sequence;
        state.range_pointer = Some(RangePointer {
            id, input, point: [x, y], viewport_point: press_viewport_point, next_viewport_scroll: None,
            pressed: true, drag: None, child: None, text: None,
            active_element: None, form_mouse: None, active_child: None,
        });
        id
    };
    title_tooltip::dismiss_keyboard(page);
    title_tooltip::dismiss_keyboard(page);
    close_datalist(page);
    page.borrow_mut().scrollbar_drag = None;
    if dialog_input::press(page, x, y) {
        return;
    }
    if begin_child_scrollbar_action(page, widget, x, y) {
        return;
    }
    if begin_frame_divider_drag(page, widget, x, y) {
        return;
    }
    let frame_action = {
        let state = page.borrow().frames.clone();
        let state = state.lock().unwrap();
        if state.slots.is_empty() {
            None
        } else {
            let focus = state.content.iter().find(|frame| frame.contains(x, y))
                .map(|frame| frames::Focus::Frameset(frame.slot.node));
            Some((focus, frames::link_at_click(&state.slots, &state.content, x, y)))
        }
    };
    if let Some((focus, action)) = frame_action {
        set_frame_focus(page, widget, focus);
        if let Some(source) = focus {
            if begin_nested_static_link(page, widget, source, [x, y])
                || offer_child_click(page, source, x, y, pointer, input)
            {
                return;
            }
            if let Some(control) = child_control_at(page, source, x, y, pointer) {
                perform_child_control_action(control, page, widget, source, url_entry, status);
            } else if action.is_some() {
                begin_static_child_link(page, widget, source, [x, y]);
            }
        }
        return;
    }
    let Some(hit) = page_hit(page, x, y) else {
        set_frame_focus(page, widget, None);
        return;
    };
    if let Some(action) = inline_child_link(page, hit, x, y, true) {
        let source = frames::Focus::Inline(hit);
        let blurred_form = set_frame_focus(page, widget, Some(source));
        let navigating = if begin_nested_static_link(page, widget, source, [x, y])
            || offer_child_click(page, source, x, y, pointer, input)
        {
            false
        } else if let Some(control) = child_control_at(page, source, x, y, pointer) {
            perform_child_control_action(control, page, widget, source, url_entry, status)
        } else {
            if action.is_some() {
                begin_static_child_link(page, widget, source, [x, y]);
            }
            false
        };
        if blurred_form && !navigating {
            rerender_page(page);
        }
        return;
    }
    if with_document(page, |doc| doc.dialog_allows_interaction(hit)).unwrap_or(false) {
        set_frame_focus(page, widget, None);
    }
    if let Some(click) = map_click_at(page, hit, (x, y)) {
        let link = with_document(page, |doc| image_map::area_href(doc, click.image, click.area).is_some())
            .unwrap_or(false);
        if link && !page.borrow().loading_document {
            activate_pointer_element(page, click.area, Some(LinkPress::MapArea(click.area)));
        } else {
            activate_pointer_element(page, click.area, None);
            if !offer_to_page(page, Activation::MapClick(click)) {
                click_map_default(page, widget, click, url_entry, status);
            }
        }
        return;
    }
    let interactive = with_document(page, |doc| doc.dialog_allows_interaction(hit)).unwrap_or(false);
    if interactive && !page.borrow().loading_document {
        let link = with_document(page, |doc| pressed_anchor(doc, hit)).flatten();
        activate_pointer_element(page, hit, link.map(LinkPress::Anchor));
        if link.is_some() {
            return;
        }
    }
    let input = viewport_click(page, x, y, input);
    if input.pointer_type == "mouse" {
        let form_press = with_document(page, |doc| {
            let press = page_runtime::FormMousePress::new(doc, hit)?;
            let text = press.text_control(doc).and_then(|control| {
                let offset = with_control_box(page, control, |box_node| text_caret_at(doc, control, box_node, [x, y])).flatten()?;
                Some(page_runtime::TextMousePress { control, offset, accepted: Arc::new(AtomicBool::new(false)) })
            });
            Some((press, text))
        }).flatten();
        if let Some((press, text)) = form_press {
            if offer_to_page(page, Activation::FormMouseButton { hit, input, pressed: true, text: text.clone() }) {
                let mut state = page.borrow_mut();
                let drag_focus = state.live.as_ref().map(|live| live.focus.clone());
                if let Some(capture) = state.range_pointer.as_mut() {
                    capture.form_mouse = Some(press);
                    if let Some((text, focus)) = text.zip(drag_focus) {
                        capture.text = Some(TextPointer::new(TextPointerTarget::Local {
                            node: text.control, anchor: text.offset, accepted: Some(text.accepted),
                        }, focus));
                    }
                }
                return;
            }
        }
    }
    if !interactive || !offer_to_page(page, Activation::Click { hit, x, y, pointer, input, form_mouse_release: None }) {
        click_default(page, widget, hit, (x, y), pointer, None, None, None, false, url_entry, status);
    }
}

fn click_map_default(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    click: page_runtime::MapClick,
    url_entry: &Entry,
    status: &Label,
) {
    let action = with_document(page, |doc| {
        if !click.is_current(doc) {
            return ControlAction::None;
        }
        let focused = page.borrow_mut().forms.focus.take().is_some();
        if let Some(href) = image_map::area_href(doc, click.image, click.area) {
            link_action(doc, click.area, image_map::link_url(doc, href))
        } else if focused {
            ControlAction::Refresh
        } else {
            ControlAction::None
        }
    }).unwrap_or(ControlAction::None);
    perform_control_action(action, page, widget, click.point.0, click.point.1, url_entry, status);
}

/// What a click does when the page's handlers let it.
fn click_default(
    page: &Rc<RefCell<PageState>>,
    widget: &WebView,
    hit: NodeId,
    (x, y): (f64, f64),
    pointer: u64,
    label_control: Option<NodeId>,
    checkable_default: Option<NodeId>,
    base_listbox: Option<bool>,
    preserve_focus: bool,
    url_entry: &Entry,
    status: &Label,
) {
    #[cfg(feature = "media")]
    if let Some(request) = with_document(page, |doc| {
        if doc.dialog_allows_interaction(hit) {
            media::request(doc, hit)
        } else {
            None
        }
    }).flatten() {
        let Some((point, pressed)) = page.borrow().range_pointer.as_ref().filter(|current| current.id == pointer)
            .map(|current| (current.point, current.pressed)) else { return };
        if let Some(scrub) = widget.start_scrub(&request, [x, y], point, pressed) {
            let focus_changed = with_document(page, |doc| {
                let mut state = page.borrow_mut();
                if state.forms.focus_target(doc) == Some(request.node) {
                    return false;
                }
                state.forms.focus_control(doc, request.node);
                true
            }).unwrap_or(false);
            if focus_changed {
                rerender_page(page);
            }
            if let media::Scrub::Commit(action) = scrub {
                if !seek_media_control(page, action) {
                    widget.clear_media_control();
                }
            } else {
                widget.set_cursor_from_name(Some("ew-resize"));
            }
            return;
        }
        let request = Arc::new(request);
        match widget.toggle_media(&request) {
            Ok(Some(playing)) => status.set_label(if playing { "Playing media" } else { "Media paused" }),
            Err(error) => status.set_label(&error),
            Ok(None) if widget.begin_media_request(&request) => {
                let state = page.borrow();
                let tab_id = state.tab_id;
                let navigation = state.navigation_seq;
                status.set_label("Loading media");
                load_media(tab_id, navigation, request);
            }
            Ok(None) => (),
        }
        return;
    }
    let action = with_document(page, |doc| {
        if !doc.dialog_allows_interaction(label_control.unwrap_or(hit)) {
            return ControlAction::None;
        }
        if let Some(control) = page_runtime::click_control(doc, hit, label_control) {
            if doc.is_html_element(control, "select") && base_listbox.unwrap_or_else(|| {
                with_control_box(page, control, donnatella_layout::BoxNode::is_base_select_listbox).unwrap_or(false)
            }) {
                return activate_base_listbox(doc, &mut page.borrow_mut().forms, control, hit);
            }
            let image_coordinates = if label_control.is_some() {
                (0, 0)
            } else {
                with_control_box(page, control, |control| image_submit_coordinates(control, [x, y]))
                    .unwrap_or_default()
            };
            if hit == control {
                begin_range_pointer(page, doc, control, [x, y], pointer);
            }
            let caret = (!preserve_focus && hit == control && doc.text_selection_applies(control)).then(|| {
                with_control_box(page, control, |b| text_caret_at(doc, control, b, [x, y])).flatten()
            }).flatten();
            let mut state = page.borrow_mut();
            let focus = preserve_focus.then(|| (state.forms.focus.clone(), state.forms.map_image.clone()));
            let action = activate_control(doc, &mut state.forms, control, image_coordinates, checkable_default);
            if let Some((focus, map_image)) = focus {
                state.forms.focus = focus;
                state.forms.map_image = map_image;
            }
            if let Some(offset) = caret.filter(|_| state.forms.focus_target(doc) == Some(control)) {
                if let Some(live) = state.live.as_ref().filter(|live| live.navigation == state.navigation_seq) {
                    let sender = live.sender.clone();
                    let drag_focus = live.focus.clone();
                    let mut selection = text_edit::Action::Place(offset);
                    let tree = state.tree.clone();
                    if let Some(capture) = state.range_pointer.as_mut().filter(|capture| capture.id == pointer) {
                        let point = capture.point;
                        let mut text = TextPointer::new(TextPointerTarget::Local { node: control, anchor: offset, accepted: None }, drag_focus);
                        if point != [x, y] {
                            // A fast drag can move or finish before the worker accepts the press.
                            let sample = with_control_box_tree(&tree, control, |box_node| {
                                text_drag_at(doc, control, box_node, point, false)
                            }).flatten();
                            if let Some((update, _)) = sample {
                                selection = text_edit::Action::Drag { anchor: offset, focus: update.offset, scroll: update.scroll };
                            }
                            text.update(sample, Instant::now());
                        }
                        if capture.pressed {
                            capture.text = Some(text);
                        }
                    }
                    let _ = sender.send(PageCmd::SelectText(Some(Box::new(state.forms.clone())), control, selection, None));
                }
            }
            return action;
        }
        if label_control.is_some() || preserve_focus {
            return ControlAction::None;
        }
        let focused = page.borrow_mut().forms.focus.take().is_some();
        if let Some(link) = ancestor_element(doc, hit, "a") {
            if let Some(href) = doc.get_attribute(link, "href") {
                let mut url = image_map::link_url(doc, href);
                if doc.is_html_element(link, "a") && doc.is_html_element(hit, "img") && doc.has_attribute(hit, "ismap") {
                    if let Some(suffix) = with_image_box(page, doc, hit, |b| image_map::server_suffix(doc, hit, (x, y), image_rect(b))).flatten() {
                        url.push_str(&suffix);
                    }
                }
                return link_action(doc, link, url);
            }
        }
        if let Some((control, details)) = hit_disclosure(doc, hit) {
            page.borrow_mut().forms.toggle_disclosure(doc, control, details);
            return ControlAction::Refresh;
        }
        if focused { ControlAction::Refresh } else { ControlAction::None }
    }).unwrap_or(ControlAction::None);
    perform_control_action(action, page, widget, x, y, url_entry, status);
}

struct ChildMouseMotion {
    target: child_events::NestedTarget,
    motion: mouse_motion::Motion,
}

fn child_mouse_motion(
    page: &Rc<RefCell<PageState>>, source: frames::Focus, x: f64, y: f64, mut input: MousePosition,
) -> Option<ChildMouseMotion> {
    let outer = source.node();
    let (host, outer_resource) = with_document(page, |doc| {
        if !doc.dialog_allows_interaction(outer) || !disclosure_visible(doc, outer) {
            return None;
        }
        Some((frames::InlineTarget::from_document(doc, outer)?,
            embedded::EmbeddedKind::of(doc, outer).map(|kind| kind.revision(doc, outer))))
    }).flatten()?;
    let page = page.borrow();
    let frames = page.child_frames(source).lock().unwrap();
    let frame = frames.child(outer).filter(|frame| frames.child_was_presented(frame))?;
    let (path, doc, tree, hit, point, offset) = if let Some(leaf) = frame.live_hit_at(x, y) {
        (leaf.path, &leaf.document.document, leaf.document.tree.as_ref(), leaf.node, leaf.point, leaf.document.viewport_offset())
    } else {
        if !frame.scripted {
            return None;
        }
        (Vec::new(), &frame.document, &frame.tree, frame.hit_at(x, y)?, frame.child_position(x, y)?, frame.offset)
    };
    let map = image_map::image_box(doc, &tree.root, hit).and_then(|image_box| {
        let rect = image_rect(image_box);
        let point = (point[0], point[1]);
        let area = image_map::area_at(doc, hit, point, rect)?;
        Some(page_runtime::MapClick { image: hit, area, point, rect })
    });
    input.client = [(point[0] - offset[0]).floor() as i32, (point[1] - offset[1]).floor() as i32];
    Some(ChildMouseMotion {
        target: child_events::NestedTarget {
            outer: child_events::Target { source, host, token: frame.document_token.clone() },
            outer_resource,
            path,
        },
        motion: mouse_motion::Motion { hit, map, input },
    })
}

fn offer_mouse_motion(page: &Rc<RefCell<PageState>>, motion: Option<mouse_motion::Motion>) {
    offer_pointer_motion(page, motion, None);
}

fn offer_pointer_motion(
    page: &Rc<RefCell<PageState>>, motion: Option<mouse_motion::Motion>, child: Option<ChildMouseMotion>,
) {
    let mut state = page.borrow_mut();
    state.motion_sequence = state.motion_sequence.wrapping_add(1);
    let sequence = state.motion_sequence;
    let next = child.as_ref().map(|child| child.target.clone());
    let previous = std::mem::replace(&mut state.mouse_child, next);
    let Some(live) = state.live.as_ref().filter(|live| live.navigation == state.navigation_seq) else {
        return;
    };
    let send = |target: child_events::NestedTarget, action| {
        let time = Instant::now();
        let command = if target.path.is_empty() {
            PageCmd::ChildInteraction(target.outer, action, time)
        } else {
            PageCmd::NestedInteraction(target, action, time, None)
        };
        let _ = live.sender.send(command);
    };
    if let Some(previous) = previous.filter(|previous| child.as_ref().is_none_or(|child| {
        child.target.outer.source != previous.outer.source
            || !Arc::ptr_eq(&child.target.outer.token, &previous.outer.token)
            || !embedded::LiveHop::same_path(&child.target.path, &previous.path)
    })) {
        send(previous, child_events::Action::MouseMotion(None, None));
    }
    let _ = live.sender.send(PageCmd::MouseMotion(sequence, motion));
    if let Some(child) = child {
        let cursor = child.motion.map.is_some().then_some(sequence);
        send(child.target, child_events::Action::MouseMotion(Some(child.motion), cursor));
    }
}

/// Hover: show the link target in the status bar.
fn handle_motion(
    page: &Rc<RefCell<PageState>>, widget: &WebView, x: f64, y: f64,
    mut input: MousePosition, status: &Label,
) {
    if move_range_pointer(page, widget, [x, y], false) {
        offer_mouse_motion(page, None);
        return;
    }
    #[cfg(feature = "media")]
    if widget.move_scrub(x, false).is_some() {
        offer_mouse_motion(page, None);
        widget.set_cursor_from_name(Some("ew-resize"));
        return;
    }
    if page.borrow().divider_drag.is_some() {
        offer_mouse_motion(page, None);
        return;
    }
    if drag_child_scrollbar(page, widget, x, y) {
        offer_mouse_motion(page, None);
        return;
    }
    if let Some((_, _, hit)) = child_scrollbar_at(page, x, y) {
        offer_mouse_motion(page, None);
        widget.set_cursor_from_name(Some(hit.axis.cursor()));
        return;
    }
    if let Some(capture) = frame_divider_at(page, [x, y]) {
        offer_mouse_motion(page, None);
        widget.set_cursor_from_name(Some(capture.cursor()));
        return;
    }
    let frameset_hover = {
        let frames = page.borrow().frames.clone();
        let state = frames.lock().unwrap();
        (!state.slots.is_empty()).then(|| {
            let source = state.content.iter().find(|frame| frame.contains(x, y))
                .map(|frame| frame.slot.node);
            let preview = source.and_then(|node| state.nested_map_preview(node, x, y))
                .unwrap_or_else(|| frames::link_at(&state.slots, &state.content, x, y).map(|link| link.url));
            (source, preview)
        })
    };
    if let Some((source, preview)) = frameset_hover {
        let child = source.and_then(|source| child_mouse_motion(page, frames::Focus::Frameset(source), x, y, input));
        if child.as_ref().is_none_or(|child| child.motion.map.is_none()) {
            widget.set_cursor_from_name(None);
        }
        offer_pointer_motion(page, None, child);
        status.set_label(&preview.map_or_else(String::new, |url| format!("→ {url}")));
        return;
    }
    let Some(hit) = page_hit(page, x, y) else {
        offer_mouse_motion(page, None);
        widget.set_cursor_from_name(None);
        return;
    };
    let child = child_mouse_motion(page, frames::Focus::Inline(hit), x, y, input);
    input.client = viewport_point(page, x, y).map(|value| value.floor() as i32);
    let map = map_click_at(page, hit, (x, y));
    if map.is_none() && child.as_ref().is_none_or(|child| child.motion.map.is_none()) {
        widget.set_cursor_from_name(None);
    }
    offer_pointer_motion(page, Some(mouse_motion::Motion { hit, map, input }), child);
    let nested_preview = {
        let frames = page.borrow().iframe_frames.clone();
        let preview = frames.lock().unwrap().nested_map_preview(hit, x, y);
        preview
    };
    if let Some(preview) = nested_preview {
        if with_document(page, |doc| doc.dialog_allows_interaction(hit)
            && form_state::disclosure_visible(doc, hit)).unwrap_or(false)
        {
            status.set_label(&preview.map_or_else(String::new, |url| format!("→ {url}")));
        }
        return;
    }
    if let Some(action) = inline_child_link(page, hit, x, y, false) {
        if let Some(link) = action { status.set_label(&format!("→ {}", link.url)); }
        return;
    }
    let doc = {
        let dom_slot = page.borrow().dom.clone();
        let mut guard = dom_slot.lock().unwrap();
        guard.1.take()
    };
    let Some(doc) = doc else { return };
    if !doc.dialog_allows_interaction(hit) {
        page.borrow().dom.lock().unwrap().1 = Some(doc);
        return;
    }
    let href = match image_map_hit(page, &doc, hit, x, y) {
        Some(image_map::MapHit::Link { href, .. }) => Some(href),
        Some(image_map::MapHit::NoLink) => None,
        None => ancestor_element(&doc, hit, "a").and_then(|a| doc.get_attribute(a, "href")),
    };
    let label = href.map(|href| image_map::link_url(&doc, href));
    { let dom_slot = page.borrow().dom.clone(); dom_slot.lock().unwrap().1 = Some(doc); }
    if let Some(url) = label {
        status.set_label(&format!("→ {}", url));
    }
}

// ---------------------------------------------------------------- B2: view source

/// Open a read-only monospace window showing the raw response body of the
/// current tab. `PageState::html` is the pre-parse source exactly as fetched
/// (lossy UTF-8), stored by the load path — no re-serialization.
fn show_source(window: &ApplicationWindow, tabs: &Rc<RefCell<Vec<Tab>>>, notebook: &Notebook) {
    let Some(tab) = current_tab(tabs, notebook) else {
        return;
    };
    let (url, html) = {
        let p = tab.page.borrow();
        (p.url.clone(), p.html.clone())
    };
    let win = gtk4::Window::builder()
        .title(format!("View source — {url}"))
        .transient_for(window)
        .default_width(880)
        .default_height(640)
        .build();
    let text = if html.is_empty() {
        format!("(no source yet — {url} is still loading)")
    } else {
        html
    };
    let tv = gtk4::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .left_margin(8)
        .right_margin(8)
        .top_margin(6)
        .bottom_margin(6)
        .build();
    tv.buffer().set_text(&text);
    let sw = ScrolledWindow::new();
    sw.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
    sw.set_child(Some(&tv));
    sw.set_vexpand(true);
    let head = Label::new(Some(&format!("{url}  —  {} bytes, raw source", text.len())));
    head.set_xalign(0.0);
    head.set_margin_start(8);
    head.set_margin_top(4);
    head.set_margin_bottom(4);
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.append(&head);
    vbox.append(&sw);
    win.set_child(Some(&vbox));
    win.present();
}

#[cfg(test)]
mod child_reload_tests {
    use super::*;

    #[test]
    fn reload_completion_needs_the_latest_ticket_and_current_owner() {
        let mut parent = donnatella_html::parse("<object data='/old'></object>");
        let node = parent.get_elements_by_tag_name("object")[0];
        let host = frames::InlineTarget::from_document(&parent, node).unwrap();
        let slot = frames::FrameSlot { node, name: None, src: None, bounds: [0., 0., 160., 100.] };
        let url = "https://example.test/old";
        let mut frame = embedded::render_embedded_document("<p>old", url, "text/html", 160, 100, &|_| None)
            .unwrap().into_frame(slot);
        let previous = child_history::Entry {
            response: Arc::new(child_history::Response {
                document: frame.document.clone(),
                markup: "<p>old".into(),
                refresh_header: None,
                image_preloads: Default::default(),
                inherited_origin: false,
                blank_initiator: None,
                network_get: true,
                initial_blank: false,
                navigation_image: None,
            }),
            url: url.into(),
            state: None,
            viewport_offset: None,
            element_scroll: None,
            scroll_restoration: Default::default(),
        };
        let target = child_events::Target { source: frames::Focus::Inline(node), host: host.clone(),
            token: frame.document_token.clone() };
        frame.history_entry = Some(previous.clone());
        let mut state = frames::FrameState::default();
        state.content.push(frame);
        state.history.publish_entry(node, host, &previous);
        let mut request = || ChildReload {
            target: target.clone(),
            resource_revision: Some(parent.object_resource_revision(node)),
            ticket: state.start_reload(node),
            position: 0,
            previous: previous.clone(),
            response: Some(previous.clone()),
        };
        let older = request();
        let mut latest = request();
        let state = Mutex::new(state);
        assert!(!finish_child_reload(&parent, &state, older));

        parent.set_attribute(node, "data", "/other");
        parent.set_attribute(node, "data", "/old");
        assert!(!finish_child_reload(&parent, &state, ChildReload { target: latest.target.clone(),
            ticket: latest.ticket.clone(), previous: latest.previous.clone(), response: latest.response.clone(), ..latest }));
        assert!(state.lock().unwrap().history.pending_response(node).is_none());

        latest.ticket = state.lock().unwrap().start_reload(node);
        latest.resource_revision = Some(parent.object_resource_revision(node));
        assert!(finish_child_reload(&parent, &state, latest));
        assert!(state.lock().unwrap().history.pending_response(node).is_some());
    }
}

#[cfg(test)]
mod validation_feedback_tests {
    use super::*;

    #[test]
    fn native_invalid_submission_targets_the_control_and_honors_formnovalidate() {
        let mut doc = donnatella_html::parse("<form id=f action='/ok'><input id=i required><button id=b formnovalidate>Go</button></form>");
        doc.url = Some("https://example.test/".into());
        doc.scripting_enabled = false;
        let form = doc.get_element_by_id("f").unwrap();
        let input = doc.get_element_by_id("i").unwrap();
        let button = doc.get_element_by_id("b").unwrap();
        let mut state = FormState::default();
        assert!(matches!(submit_form(&mut doc, &mut state, form, None), ControlAction::Validation { node } if node == input));
        let submitter = Submitter { node: button, image_coordinates: (0, 0) };
        assert!(matches!(submit_form(&mut doc, &mut state, form, Some(submitter)), ControlAction::Navigate { .. }));
    }
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    #[test]
    fn private_session_isolated_from_profile() {
        // Run in a fresh process so concurrent tests never see a mode change.
        const CHILD: &str = "DONNATELLA_PRIVATE_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            for _ in 0..2 {
                let status = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "privacy_tests::private_session_isolated_from_profile"])
                    .env(CHILD, "1")
                    .env("XDG_DATA_HOME", dir.path())
                    .env("XDG_CACHE_HOME", dir.path())
                    .status().unwrap();
                assert!(status.success());
            }
            return;
        }
        let site = "https://example.org";
        let regular = profile_store();
        regular.store_set_cookie(site, "id=regular");
        regular.local_set(site, "key", "regular");
        regular.session_set(site, "key", "regular");
        PRIVATE_MODE.store(true, Ordering::Relaxed);
        let client = page_client();
        assert!(client.cache.is_none());
        let private = client.cookies.unwrap();
        assert!(private.cookie_header(site).is_none());
        assert!(private.local_get(site, "key").is_none());
        assert!(private.session_get(site, "key").is_none());
        private.store_set_cookie(site, "id=private");
        private.local_set(site, "key", "private");
        private.session_set(site, "key", "private");
        assert_eq!(store().document_cookie_get(site), "id=private");
        assert_eq!(regular.document_cookie_get(site), "id=regular");
        assert_eq!(regular.local_get(site, "key").as_deref(), Some("regular"));
        assert_eq!(regular.session_get(site, "key").as_deref(), Some("regular"));
    }

    #[test]
    fn embedded_policy_propagates_to_workers_and_restores_parent() {
        let target = donnatella_net::Url::parse("http://example.org/").unwrap();
        let _parent = DocumentPolicy::enter("http://example.org/");
        {
            let _child = DocumentPolicy::enter("https://example.org/");
            let (send, receive) = std::sync::mpsc::channel();
            let url = target.clone();
            spawn_worker(move || {
                send.send(PAGE_POLICY.with_borrow(|policy| policy.check(&url).is_err())).unwrap();
            });
            assert!(receive.recv().unwrap());
        }
        assert!(PAGE_POLICY.with_borrow(|policy| policy.check(&target).is_ok()));
    }
}
