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
//! a global inbox (`Arc<Mutex<Vec<...>>>`); a 100 ms main-context timeout
//! drains it and updates widgets.

mod devtools;
mod webview;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use gtk4::prelude::*;
use gtk4::{glib, Application, ApplicationWindow, Button, Entry, Label, Notebook, ScrolledWindow};
use webview::{PageState, WebView};

const HOME_HTML: &str = "<!DOCTYPE html><html><head><title>Donnatella home</title>\
<style>body{font-family:sans-serif;margin:2em}h1{color:#a33}a{color:#36c}</style></head>\
<body><h1>donnatella</h1><p>A from-scratch web rendering engine in Rust \
(HTML 4/5 + XHTML, CSS, ECMAScript via boa, cairo/pango painting, own HTTP stack).</p>\
<p>Type a URL above, e.g. <a href=\"https://example.com/\">https://example.com/</a> \
or a local <a href=\"file:///tmp/demo.html\">file</a>.</p></body></html>";

/// Messages from worker threads to the UI thread.
enum InboxMsg {
    Loaded {
        tab_id: usize,
        url: String,
        html: String,
        content_type: String,
    },
    LoadError {
        tab_id: usize,
        message: String,
    },
    Rendered {
        tab_id: usize,
        /// Render generation; stale results (superseded by a newer render) are dropped.
        seq: u64,
        /// Premultiplied BGRA pixels, row-major, `width*4` stride.
        pixels: Vec<u8>,
        width: i32,
        height: i32,
        title: String,
    },
    /// A script navigated via `location.href` / `location.assign`.
    Navigate { tab_id: usize, url: String },
}

fn inbox() -> &'static Mutex<Vec<InboxMsg>> {
    static INBOX: OnceLock<Mutex<Vec<InboxMsg>>> = OnceLock::new();
    INBOX.get_or_init(|| Mutex::new(Vec::new()))
}

/// Shared cookie jar + localStorage store (sqlite at the default path,
/// in-memory fallback).
pub(crate) fn store() -> std::sync::Arc<donnatella_storage::Store> {
    static STORE: OnceLock<std::sync::Arc<donnatella_storage::Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            match donnatella_storage::Store::open(&donnatella_storage::Store::default_path()) {
                Ok(s) => std::sync::Arc::new(s),
                Err(e) => {
                    eprintln!("[donnatella] storage open failed ({}), using in-memory", e);
                    std::sync::Arc::new(donnatella_storage::Store::in_memory().expect("in-memory store"))
                }
            }
        })
        .clone()
}

/// Fetch with the shared cookie jar: sends `Cookie`, stores `Set-Cookie`.
fn fetch_url(url: &str) -> Option<donnatella_net::FetchResponse> {
    let client = donnatella_net::Client {
        cookies: Some(store()),
        ..Default::default()
    };
    donnatella_net::fetch_with(&client, url).ok()
}

fn main() {
    let app = Application::new(
        Some("org.midnightbsd.donnatella"),
        gtk4::gio::ApplicationFlags::default(),
    );
    app.connect_activate(build_ui);
    app.run();
}

#[derive(Clone)]
pub(crate) struct Tab {
    id: usize,
    webview: WebView,
    tab_title: Label,
    page: Rc<RefCell<PageState>>,
}

fn build_ui(app: &Application) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title("Donnatella")
        .default_width(1024)
        .default_height(700)
        .build();

    // ---- header bar ----
    let header = gtk4::HeaderBar::new();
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
        .placeholder_text("Enter URL…")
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
    header.set_title_widget(Some(&url_entry));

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

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.append(&notebook);
    vbox.append(&status);
    window.set_child(Some(&vbox));
    window.set_titlebar(Some(&header));

    let tabs: Rc<RefCell<Vec<Tab>>> = Rc::new(RefCell::new(Vec::new()));
    let private_mode = Rc::new(Cell::new(false));
    let next_id = Rc::new(Cell::new(0usize));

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
    let mi_source = Button::with_label("View source (Ctrl+U)");
    let mi_private = gtk4::ToggleButton::with_label("Private mode");
    let mi_devtools = gtk4::ToggleButton::with_label("Developer tools (F12)");
    let mi_about = Button::with_label("About");
    menu_box.append(&mi_new_tab);
    menu_box.append(&mi_close_tab);
    menu_box.append(&mi_source);
    menu_box.append(&mi_private);
    menu_box.append(&mi_devtools);
    menu_box.append(&mi_about);
    let popover = gtk4::Popover::new();
    popover.set_child(Some(&menu_box));
    menu_btn.set_popover(Some(&popover));

    let make_new_tab = {
        let window = window.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        let tabs = tabs.clone();
        let next_id = next_id.clone();
        move || {
            let id = next_id.get();
            next_id.set(id + 1);
            make_tab(&window, &notebook, &url_entry, &status, &tabs, id, "about:home");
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
            if let Some(page) = notebook.current_page() {
                if notebook.n_pages() > 1 {
                    notebook.remove_page(Some(page));
                    tabs.borrow_mut().retain(|t| t.id != page as usize);
                }
            }
        }
    });
    mi_private.connect_toggled({
        let private_mode = private_mode.clone();
        let status = status.clone();
        move |b| {
            let on = b.is_active();
            private_mode.set(on);
            status.set_label(if on { "private mode on" } else { "private mode off" });
        }
    });
    mi_devtools.connect_toggled({
        let devtools = devtools.clone();
        move |b| devtools.set_visible(b.is_active())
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
    // Ctrl+U opens the raw source view for the current tab
    {
        let win2 = window.clone();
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
            let url = entry.text().to_string();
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
                let url = {
                    let mut p = tab.page.borrow_mut();
                    if p.history_pos > 0 {
                        p.history_pos -= 1;
                        Some(p.history[p.history_pos].clone())
                    } else {
                        None
                    }
                };
                if let Some(url) = url {
                    load_url(tab.id, &tab.page, url, &url_entry, &status);
                }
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
                let url = {
                    let mut p = tab.page.borrow_mut();
                    if p.history_pos + 1 < p.history.len() {
                        p.history_pos += 1;
                        Some(p.history[p.history_pos].clone())
                    } else {
                        None
                    }
                };
                if let Some(url) = url {
                    load_url(tab.id, &tab.page, url, &url_entry, &status);
                }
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
                load_url(tab.id, &tab.page, url, &url_entry, &status);
            }
        }
    });
    home.connect_clicked({
        let f = make_new_tab.clone();
        move |_| f()
    });

    notebook.connect_switch_page({
        let tabs = tabs.clone();
        let notebook = notebook.clone();
        let url_entry = url_entry.clone();
        move |_, _, _| {
            if let Some(tab) = current_tab(&tabs, &notebook) {
                url_entry.set_text(&tab.page.borrow().url);
            }
        }
    });

    // drain worker results on the main context
    {
        let tabs = tabs.clone();
        let status = status.clone();
        let url_entry = url_entry.clone();
        let devtools = devtools.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            devtools.tick();
            let msgs: Vec<InboxMsg> = std::mem::take(&mut *inbox().lock().unwrap());
            for msg in msgs {
                match msg {
                    InboxMsg::Loaded {
                        tab_id,
                        url,
                        html,
                        content_type,
                    } => {
                        eprintln!("[donnatella] inbox Loaded tab={} url={} bytes={} ctype={}", tab_id, url, html.len(), content_type);
                        if let Some(tab) = tabs.borrow().iter().find(|t| t.id == tab_id).cloned() {
                            {
                                let mut p = tab.page.borrow_mut();
                                p.url = url.clone();
                                p.html = html;
                                p.content_type = content_type;
                                let pos = p.history_pos;
                                p.history.truncate(pos + 1);
                                p.history.push(url.clone());
                                p.history_pos = p.history.len() - 1;
                                // new page: drop cached CSS/scripts from the previous one
                                p.css_cache.lock().unwrap().clear();
                                p.js_cache.lock().unwrap().clear();
                                p.img_cache.lock().unwrap().clear();
                            }
                            status.set_label(&format!("loaded {}", url));
                            let w = gtk4::prelude::WidgetExt::width(&tab.webview) as f64;
                            let w = if w > 0.0 { w } else { 960.0 };
                            // remember the render width so the resize handler
                            // doesn't immediately re-render at the same width
                            tab.page.borrow().last_width.set(w);
                            render_page(tab.id, &tab.page, w);
                        }
                    }
                    InboxMsg::Navigate { tab_id, url } => {
                        eprintln!("[donnatella] inbox Navigate tab={} url={}", tab_id, url);
                        if let Some(tab) = tabs.borrow().iter().find(|t| t.id == tab_id).cloned() {
                            load_url(tab.id, &tab.page, url, &url_entry, &status);
                        }
                    }
                    InboxMsg::LoadError { tab_id, message } => {
                        let _ = tab_id;
                        status.set_label(&message);
                    }
                    InboxMsg::Rendered {
                        tab_id,
                        seq,
                        pixels,
                        width,
                        height,
                        title,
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
                            tab.webview.show_pixels(pixels, width, height);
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
    _window: &ApplicationWindow,
    notebook: &Notebook,
    url_entry: &Entry,
    status: &Label,
    tabs: &Rc<RefCell<Vec<Tab>>>,
    id: usize,
    url: &str,
) {
    let webview = WebView::new();
    let scrolled = ScrolledWindow::new();
    scrolled.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
    scrolled.set_child(Some(&webview));
    scrolled.set_vexpand(true);

    let page = Rc::new(RefCell::new(PageState {
        url: url.to_string(),
        title: String::new(),
        history: vec![url.to_string()],
        history_pos: 0,
        html: String::new(),
        content_type: String::new(),
        last_width: Cell::new(0.0),
        viewport_height: Cell::new(0.0),
        tab_id: id,
        css_cache: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
        js_cache: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        img_cache: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        pending_width: Cell::new(None),
        resize_scheduled: Cell::new(false),
        render_seq: Cell::new(0),
        dom: std::sync::Arc::new(std::sync::Mutex::new((0, None))),
        tree: std::sync::Arc::new(std::sync::Mutex::new(None)),
    }));
    webview.set_page(page.clone());

    // phase 7 interaction: click = link/form navigation, hover = link preview
    webview.set_click_handler(Box::new({
        let page = page.clone();
        let url_entry = url_entry.clone();
        let status = status.clone();
        move |x, y| handle_click(&page, x, y, &url_entry, &status)
    }));
    webview.set_motion_handler(Box::new({
        let page = page.clone();
        let status = status.clone();
        move |x, y| handle_motion(&page, x, y, &status)
    }));

    // re-render (debounced) when the widget width changes, e.g. on fullscreen
    webview.set_resize_handler(Box::new({
        let page = page.clone();
        // track the visible viewport height (scrolled window allocation) so
        // percentage heights (height: 100%) and fixed containing blocks
        // resolve against the real viewport, not the full page
        let scrolled_h = scrolled.clone();
        move |width| {
            let w = width as f64;
            if w <= 0.0 {
                return;
            }
            {
                let p = page.borrow();
                let h = scrolled_h.height();
                if h > 0 {
                    p.viewport_height.set(f64::from(h));
                }
                if p.html.is_empty() || (w - p.last_width.get()).abs() <= 2.0 {
                    return;
                }
                p.pending_width.set(Some(w));
                if p.resize_scheduled.get() {
                    return;
                }
                p.resize_scheduled.set(true);
            }
            let page2 = page.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
                let w = {
                    let p = page2.borrow();
                    p.resize_scheduled.set(false);
                    match p.pending_width.take() {
                        Some(w) if (w - p.last_width.get()).abs() > 2.0 => {
                            p.last_width.set(w);
                            Some(w)
                        }
                        _ => None,
                    }
                };
                if let Some(w) = w {
                    let tab_id = page2.borrow().tab_id;
                    render_page(tab_id, &page2, w);
                }
            });
        }
    }));

    let tab_label = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let lbl = Label::new(Some("new tab"));
    let close = Button::with_label("×");
    close.set_has_frame(false);
    tab_label.append(&lbl);
    tab_label.append(&close);
    let page_num = notebook.append_page(&scrolled, Some(&tab_label));
    notebook.set_current_page(Some(page_num));
    close.connect_clicked({
        let notebook = notebook.clone();
        let tabs = tabs.clone();
        let page = page.clone();
        move |_| {
            if notebook.n_pages() > 1 {
                if let Some(pn) = notebook.current_page() {
                    notebook.remove_page(Some(pn));
                }
                tabs.borrow_mut().retain(|t| !Rc::ptr_eq(&t.page, &page));
            }
        }
    });

    tabs.borrow_mut().push(Tab {
        id,
        webview: webview.clone(),
        tab_title: lbl.clone(),
        page: page.clone(),
    });
    url_entry.set_text(url);
    status.set_label(&format!("loading {}", url));
    load_url(id, &page, url.to_string(), url_entry, status);
}

/// Spawn a worker thread with a large stack: parsing, CSS cascade and layout
/// recurse over the DOM, and real-world pages can nest deeply enough to
/// overflow the default 2 MiB thread stack (SIGBUS on BSD).
fn spawn_worker<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(f)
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
    eprintln!("[donnatella] load_url tab={} url={}", tab_id, url);
    // browsers accept scheme-less input: assume https
    let url = if !url.contains("://") && !url.starts_with("about:") && !url.starts_with("file:") {
        format!("https://{}", url)
    } else {
        url
    };
    url_entry.set_text(&url);
    status.set_label(&format!("loading {}…", url));
    let _ = page;
    spawn_worker(move || {
        let (body, ctype) = if url == "about:home" {
            (HOME_HTML.as_bytes().to_vec(), "text/html".to_string())
        } else if url == "about:blank" {
            (b"<html><body></body></html>".to_vec(), "text/html".to_string())
        } else {
            match fetch_url(&url) {
                Some(r) => (
                    r.body.clone(),
                    r.header("content-type").unwrap_or("text/html").to_string(),
                ),
                None => {
                    let msg = format!("error loading {}", url);
                    eprintln!("[donnatella] fetch error for {}", url);
                    inbox().lock().unwrap().push(InboxMsg::LoadError { tab_id, message: msg });
                    return;
                }
            }
        };
        let html = String::from_utf8_lossy(&body).into_owned();
        inbox().lock().unwrap().push(InboxMsg::Loaded {
            tab_id,
            url,
            html,
            content_type: ctype,
        });
    });
}

/// Parse + style + JS + layout + paint a stored page at `width`, then show it.
fn render_page(tab_id: usize, page: &Rc<RefCell<PageState>>, width: f64) {
    let (url, html, ctype, seq, vh) = {
        let p = page.borrow();
        let seq = p.render_seq.get() + 1;
        p.render_seq.set(seq);
        (
            p.url.clone(),
            p.html.clone(),
            p.content_type.clone(),
            seq,
            p.viewport_height.get(),
        )
    };
    if html.is_empty() {
        return;
    }
    // clone the shared caches out so the worker only moves Send types (Arc)
    let css_cache = page.borrow().css_cache.clone();
    let js_cache = page.borrow().js_cache.clone();
    let img_cache = page.borrow().img_cache.clone();
    let dom_slot = page.borrow().dom.clone();
    let tree_slot = page.borrow().tree.clone();
    spawn_worker(move || {
        eprintln!("[donnatella] render tab={} phase=parse bytes={}", tab_id, html.len());
        let mut doc = if ctype.contains("xml")
            || url.ends_with(".xhtml")
            || html.trim_start().starts_with("<?xml")
        {
            match donnatella_xml::parse(&html) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("[donnatella] xml parse error: {}", e);
                    donnatella_html::parse(&html)
                }
            }
        } else {
            donnatella_html::parse(&html)
        };
        doc.url = Some(url.clone());
        eprintln!("[donnatella] render tab={} phase=parsed", tab_id);

        // author CSS: inline <style> + <link rel=stylesheet>; cached per page
        // (after @import expansion) so resize re-renders don't re-download.
        // Each sheet's @imports resolve against that sheet's own URL.
        let css = {
            let cached = css_cache.lock().unwrap().clone();
            if !cached.is_empty() {
                cached
            } else {
                let join = |base: &str, u: &str| -> String {
                    donnatella_net::Url::parse(base)
                        .and_then(|b| b.join(u))
                        .map(|u| u.to_string())
                        .unwrap_or_else(|_| u.to_string())
                };
                let loader = |u: &str| fetch_url(u).map(|r| String::from_utf8_lossy(&r.body).into_owned());
                let mut css = String::new();
                for &s in &doc.get_elements_by_tag_name("style") {
                    let text = doc.text_content(s);
                    css.push_str(&donnatella_css::expand_imports(&text, &url, &join, &loader));
                    css.push('\n');
                }
                for &l in &doc.get_elements_by_tag_name("link") {
                    if doc
                        .get_attribute(l, "rel")
                        .map(|r| r.split_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet")))
                        .unwrap_or(false)
                    {
                        if let Some(href) = doc.get_attribute(l, "href") {
                            let abs = join(&url, href);
                            match fetch_url(&abs) {
                                Some(r) => {
                                    let text = String::from_utf8_lossy(&r.body).into_owned();
                                    css.push_str(&donnatella_css::expand_imports(&text, &abs, &join, &loader));
                                    css.push('\n');
                                }
                                None => eprintln!("[donnatella] css fetch {} failed", abs),
                            }
                        }
                    }
                }
                *css_cache.lock().unwrap() = css.clone();
                css
            }
        };

        // ECMAScript; external scripts are cached per page as well
        let mut engine = match donnatella_js::JsEngine::with_storage(
            doc,
            Some(Box::new(move |u: &str| {
                if let Some((_, code)) = js_cache
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(k, _)| k == u)
                {
                    return Some(code.clone().into_bytes());
                }
                match fetch_url(u) {
                    Some(r) => {
                        js_cache.lock().unwrap().push((
                            u.to_string(),
                            String::from_utf8_lossy(&r.body).into_owned(),
                        ));
                        Some(r.body)
                    }
                    None => None,
                }
            })),
            Some(store()),
        ) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("[donnatella] js init error: {}", e);
                return;
            }
        };
        eprintln!("[donnatella] render tab={} phase=js css_bytes={}", tab_id, css.len());
        if let Err(e) = engine.run_document_scripts() {
            eprintln!("[donnatella] script error: {}", e);
        }
        // forward console output / uncaught exceptions to the devtools panel
        for m in engine.host.take_console() {
            devtools::console_inbox().lock().unwrap().push(m);
        }
        // run chained zero-delay timers too (e.g. jQuery's ready callback)
        let _ = engine.pump_timers_until_quiet(50);
        // fire DOMContentLoaded / load for document-level listeners
        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "DOMContentLoaded");
        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "load");
        let _ = engine.pump_timers_until_quiet(50);
        for m in engine.host.take_console() {
            devtools::console_inbox().lock().unwrap().push(m);
        }
        if let Some(nav) = engine.take_navigation() {
            inbox().lock().unwrap().push(InboxMsg::Navigate { tab_id, url: nav });
        }
        let doc = std::mem::replace(
            &mut *engine.host.doc.borrow_mut(),
            donnatella_dom::Document::new(),
        );
        eprintln!("[donnatella] render tab={} phase=laid_out_pre", tab_id);

        // fetch + decode <img> resources (http(s)/file/data:), cached per tab
        let mut images: std::collections::HashMap<donnatella_dom::NodeId, donnatella_render::Image> =
            std::collections::HashMap::new();
        {
            let base = doc.url.clone();
            let mut els = doc.get_elements_by_tag_name("img");
            els.extend(doc.get_elements_by_tag_name("image"));
            for &el in &els {
                let src = ["src", "href", "xlink:href"]
                    .iter()
                    .find_map(|a| doc.get_attribute(el, a).filter(|s| !s.is_empty()))
                    .map(|s| s.to_string());
                let src = match src {
                    Some(s) => s,
                    None => continue,
                };
                let abs = match &base {
                    Some(b) => donnatella_net::Url::parse(b)
                        .and_then(|u| u.join(&src))
                        .map(|u| u.to_string())
                        .unwrap_or(src.clone()),
                    None => src.clone(),
                };
                let mut cache = img_cache.lock().unwrap();
                let img = match cache.get(&abs) {
                    Some(cached) => cached.clone(),
                    None => {
                        let fetched = fetch_url(&abs).and_then(|r| donnatella_render::decode_image(&r.body));
                        cache.insert(abs.clone(), fetched.clone());
                        fetched
                    }
                };
                drop(cache);
                if let Some(img) = img {
                    images.insert(el, img);
                }
            }
        }
        // CSS background-image: url(...) per element
        for (el, img) in donnatella_render::collect_background_images(&doc, &css, width as f64, &|u| {
            fetch_url(u).map(|r| r.body)
        }) {
            images.entry(el).or_insert(img);
        }
        eprintln!("[donnatella] render tab={} images={}", tab_id, images.len());
        // @font-face webfonts: download + register with fontconfig *before*
        // creating the pango metrics so the fresh fontmap sees them
        let nfonts = donnatella_render::webfont::install_webfonts(&css, doc.url.as_deref(), &|u| {
            fetch_url(u).map(|r| r.body)
        });
        eprintln!("[donnatella] render tab={} webfonts={}", tab_id, nfonts);
        let natural: std::collections::HashMap<donnatella_dom::NodeId, (u32, u32)> =
            images.iter().map(|(k, v)| (*k, (v.width, v.height))).collect();

        let metrics = donnatella_render::PangoMetrics::new();
        let tree = donnatella_render::layout_with_pango_and_images_vh(
            &doc,
            &css,
            width,
            if vh > 0.0 { Some(vh) } else { None },
            &metrics,
            &natural,
        );
        eprintln!("[donnatella] render tab={} phase=layout done height={}", tab_id, tree.root.height);
        // content may overflow a height:100% root box; size the surface to fit
        let height = (donnatella_render::content_height(&tree).ceil() as i32).max(8);
        let mut surface = match donnatella_render::render_to_surface_with_metrics(width as i32, height, &tree, &images, &metrics) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[donnatella] render error: {}", e);
                return;
            }
        };
        let w = surface.width();
        let stride = surface.stride() as usize;
        surface.flush();
        let data = surface.data().expect("surface data");
        let mut pixels = Vec::with_capacity(w as usize * height as usize * 4);
        for y in 0..height as usize {
            pixels.extend_from_slice(&data[y * stride..y * stride + w as usize * 4]);
        }
        let title = doc
            .get_elements_by_tag_name("title")
            .first()
            .map(|&t| doc.text_content(t))
            .unwrap_or_default();
        eprintln!("[donnatella] render tab={} phase=painted {}x{}", tab_id, w, height);
        // hand the post-script DOM to the devtools inspector (version = render seq)
        *dom_slot.lock().unwrap() = (seq, Some(doc));
        // and the laid-out box tree for hit testing (clicks / hover)
        *tree_slot.lock().unwrap() = Some(tree);
        for m in engine.host.take_console() {
            devtools::console_inbox().lock().unwrap().push(m);
        }
        inbox().lock().unwrap().push(InboxMsg::Rendered {
            tab_id,
            seq,
            pixels,
            width: w,
            height,
            title,
        });
    });
}

// ---------------------------------------------------------------- phase 7: interaction

/// Percent-encode a query component (RFC 3986 unreserved + a few safe marks).
fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Walk up the DOM from `node`; return the first ancestor-or-self element
/// whose tag is `name`.
fn ancestor_element(doc: &donnatella_dom::Document, mut node: donnatella_dom::NodeId, name: &str) -> Option<donnatella_dom::NodeId> {
    loop {
        if let donnatella_dom::NodeKind::Element { name: n, .. } = doc.kind(node) {
            if n == name {
                return Some(node);
            }
        }
        match doc.parent(node) {
            Some(p) => node = p,
            None => return None,
        }
    }
}

/// Hit test the last rendered tree at widget coords and act: navigate for
/// links, submit for form buttons.
fn handle_click(
    page: &Rc<RefCell<PageState>>,
    x: f64,
    y: f64,
    url_entry: &Entry,
    status: &Label,
) {
    let hit = {
        let p = page.borrow();
        let tree_guard = p.tree.lock().unwrap();
        let r = tree_guard
            .as_ref()
            .and_then(|t| donnatella_layout::hit_test(&t.root, x, y));
        r
    };
    let Some(hit) = hit else { return };
    // take the DOM snapshot (devtools slot) for ancestor walks
    let doc = {
        let dom_slot = page.borrow().dom.clone();
        let mut guard = dom_slot.lock().unwrap();
        guard.1.take()
    };
    let Some(doc) = doc else {
        return;
    };
    let result = (|| -> Option<String> {
        // link?
        if let Some(a) = ancestor_element(&doc, hit, "a") {
            if let Some(href) = doc.get_attribute(a, "href") {
                let base = doc.url.clone().unwrap_or_default();
                return donnatella_net::Url::parse(&base)
                    .and_then(|b| b.join(href))
                    .map(|u| u.to_string())
                    .ok()
                    .or(Some(href.to_string()));
            }
        }
        // form submit button?
        let is_submit = |n: donnatella_dom::NodeId| -> bool {
            match doc.kind(n) {
                donnatella_dom::NodeKind::Element { name, .. } => {
                    if name == "button" {
                        return doc
                            .get_attribute(n, "type")
                            .map(|t| t.eq_ignore_ascii_case("submit"))
                            .unwrap_or(true);
                    }
                    if name == "input" {
                        return doc
                            .get_attribute(n, "type")
                            .map(|t| t.eq_ignore_ascii_case("submit") || t.eq_ignore_ascii_case("image"))
                            .unwrap_or(false);
                    }
                    false
                }
                _ => false,
            }
        };
        let mut n = hit;
        let submit_node = loop {
            if is_submit(n) {
                break Some(n);
            }
            match doc.parent(n) {
                Some(p) => n = p,
                None => break None,
            }
        };
        if let Some(sn) = submit_node {
            if let Some(form) = ancestor_element(&doc, sn, "form") {
                return Some(form_get_url(&doc, form));
            }
        }
        None
    })();
    // put the DOM snapshot back
    { let dom_slot = page.borrow().dom.clone(); dom_slot.lock().unwrap().1 = Some(doc); }
    if let Some(url) = result {
        let tab_id = page.borrow().tab_id;
        load_url(tab_id, page, url, url_entry, status);
    }
}

/// Build the GET submission URL for `form`: action + "?" + encoded fields.
fn form_get_url(doc: &donnatella_dom::Document, form: donnatella_dom::NodeId) -> String {
    let base = doc.url.clone().unwrap_or_default();
    let action = doc.get_attribute(form, "action").unwrap_or("");
    let mut target = donnatella_net::Url::parse(&base)
        .and_then(|b| b.join(action))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| action.to_string());
    let mut pairs: Vec<String> = Vec::new();
    let mut controls: Vec<donnatella_dom::NodeId> = Vec::new();
    for tag in ["input", "textarea", "select"] {
        controls.extend(doc.get_elements_by_tag_name(tag));
    }
    for c in controls {
        // only controls inside this form
        if ancestor_element(doc, c, "form") != Some(form) {
            continue;
        }
        let Some(name) = doc.get_attribute(c, "name") else { continue };
        if name.is_empty() {
            continue;
        }
        let tag = match doc.kind(c) {
            donnatella_dom::NodeKind::Element { name, .. } => name.clone(),
            _ => continue,
        };
        let ty = doc
            .get_attribute(c, "type")
            .map(|t| t.to_ascii_lowercase())
            .unwrap_or_default();
        if tag == "input" {
            if matches!(ty.as_str(), "checkbox" | "radio") && doc.get_attribute(c, "checked").is_none() {
                continue;
            }
            if matches!(ty.as_str(), "submit" | "image" | "button" | "reset") {
                continue;
            }
            // checkbox/radio default to "on" when no value attribute
            let value = doc
                .get_attribute(c, "value")
                .map(|s| s.to_string())
                .unwrap_or_else(|| if matches!(ty.as_str(), "checkbox" | "radio") { "on".to_string() } else { String::new() });
            pairs.push(format!("{}={}", url_encode(name), url_encode(&value)));
        } else if tag == "textarea" {
            pairs.push(format!("{}={}", url_encode(name), url_encode(&doc.text_content(c))));
        } else if tag == "select" {
            // first selected option, else first option
            let mut value = String::new();
            for &opt in &doc.get_elements_by_tag_name("option") {
                if ancestor_element(doc, opt, "select") != Some(c) {
                    continue;
                }
                if value.is_empty() {
                    value = doc.get_attribute(opt, "value").map(|s| s.to_string())
                        .unwrap_or_else(|| doc.text_content(opt));
                }
                if doc.get_attribute(opt, "selected").is_some() {
                    value = doc.get_attribute(opt, "value").map(|s| s.to_string())
                        .unwrap_or_else(|| doc.text_content(opt));
                    break;
                }
            }
            pairs.push(format!("{}={}", url_encode(name), url_encode(&value)));
        }
    }
    if !pairs.is_empty() {
        let sep = if target.contains('?') { "&" } else { "?" };
        target.push_str(sep);
        target.push_str(&pairs.join("&"));
    }
    target
}

/// Hover: show the link target in the status bar.
fn handle_motion(page: &Rc<RefCell<PageState>>, x: f64, y: f64, status: &Label) {
    let hit = {
        let p = page.borrow();
        let tree_guard = p.tree.lock().unwrap();
        tree_guard
            .as_ref()
            .and_then(|t| donnatella_layout::hit_test(&t.root, x, y))
    };
    let Some(hit) = hit else { return };
    let doc = {
        let dom_slot = page.borrow().dom.clone();
        let mut guard = dom_slot.lock().unwrap();
        guard.1.take()
    };
    let Some(doc) = doc else { return };
    let label = ancestor_element(&doc, hit, "a")
        .and_then(|a| doc.get_attribute(a, "href"))
        .map(|href| {
            let base = doc.url.clone().unwrap_or_default();
            donnatella_net::Url::parse(&base)
                .and_then(|b| b.join(href))
                .map(|u| u.to_string())
                .unwrap_or_else(|_| href.to_string())
        });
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
