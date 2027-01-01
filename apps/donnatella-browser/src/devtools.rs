//! Developer tools panel (backlog B1): console, DOM inspector, storage viewer.
//!
//! The panel is a hidden bottom box in the main window, toggled with F12 or
//! the "Developer tools" menu item. It has three tabs:
//! - **Console**: `console.*` output and uncaught exceptions, drained from
//!   the JS host sink (see [`console_inbox`]).
//! - **DOM**: tree of the current page's post-script DOM (snapshot shared by
//!   the render worker via `PageState::dom`), with a details pane showing the
//!   selected node's attributes and computed style.
//! - **Storage**: cookies, localStorage and sessionStorage for the current
//!   page's origin, backed by the sqlite store; with clear actions.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

use donnatella_dom::{Document, NodeId, NodeKind, DOCUMENT_NODE};

use crate::{current_tab, store, Tab};

/// Messages from JS `console.*` / uncaught exceptions, produced by render
/// workers and drained by the devtools console tab on the UI thread.
pub fn console_inbox() -> &'static Mutex<Vec<(String, String)>> {
    static INBOX: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    INBOX.get_or_init(|| Mutex::new(Vec::new()))
}

// ---------------------------------------------------------------- DOM item

mod dom_item_imp {
    use super::*;

    #[derive(Default)]
    pub struct DomItemImp {
        pub label: RefCell<String>,
        pub node_id: Cell<u32>,
        pub children: RefCell<Option<gtk4::gio::ListStore>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DomItemImp {
        const NAME: &'static str = "DonnatellaDomItem";
        type Type = super::DomItem;
    }

    impl ObjectImpl for DomItemImp {}
}

glib::wrapper! {
    /// One row in the DOM inspector tree.
    pub struct DomItem(ObjectSubclass<dom_item_imp::DomItemImp>);
}

impl DomItem {
    fn new(label: String, node_id: NodeId) -> Self {
        let obj: Self = glib::Object::new();
        *obj.imp().label.borrow_mut() = label;
        obj.imp().node_id.set(node_id);
        obj
    }

    pub fn label(&self) -> String {
        self.imp().label.borrow().clone()
    }

    pub fn node_id(&self) -> NodeId {
        self.imp().node_id.get()
    }

    fn set_children(&self, store: gtk4::gio::ListStore) {
        *self.imp().children.borrow_mut() = Some(store);
    }

    fn children_model(&self) -> Option<gtk4::gio::ListModel> {
        self.imp()
            .children
            .borrow()
            .as_ref()
            .map(|s| s.clone().upcast::<gtk4::gio::ListModel>())
    }
}

fn truncate(s: &str, max: usize) -> String {
    let t: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        format!("{}…", t)
    } else {
        t
    }
}

fn label_for(doc: &Document, node: NodeId) -> String {
    match doc.kind(node) {
        NodeKind::Transferred => "#transferred".to_string(),
        NodeKind::Document => "#document".to_string(),
        NodeKind::Doctype { name, .. } => format!("<!DOCTYPE {}>", name),
        NodeKind::Element { name, attributes, .. } => {
            let mut s = format!("<{}", name);
            for a in attributes {
                s.push_str(&format!(" {}=\"{}\"", a.name, truncate(&a.value, 30)));
                if s.len() > 90 {
                    s.push_str(" …");
                    break;
                }
            }
            s.push('>');
            s
        }
        NodeKind::Text { data } | NodeKind::Cdata { data } => format!("\"{}\"", truncate(data.trim(), 60)),
        NodeKind::Comment { data } => format!("<!--{}-->", truncate(data.trim(), 40)),
        NodeKind::ProcessingInstruction { target, data } => {
            format!("<?{} {}?>", target, truncate(data.trim(), 30))
        }
    }
}

fn build_dom_item(doc: &Document, node: NodeId) -> DomItem {
    let item = DomItem::new(label_for(doc, node), node);
    let store = gtk4::gio::ListStore::new::<DomItem>();
    for &c in doc.children(node) {
        // skip whitespace-only text nodes in the inspector
        if matches!(doc.kind(c), NodeKind::Text { data } | NodeKind::Cdata { data } if data.trim().is_empty()) {
            continue;
        }
        store.append(&build_dom_item(doc, c));
    }
    item.set_children(store);
    item
}

fn build_tree_model(doc: &Document) -> gtk4::TreeListModel {
    let root_store = gtk4::gio::ListStore::new::<DomItem>();
    root_store.append(&build_dom_item(doc, DOCUMENT_NODE));
    gtk4::TreeListModel::new(
        root_store.clone().upcast::<gtk4::gio::ListModel>(),
        false,
        false,
        |obj| obj.downcast_ref::<DomItem>().and_then(|d| d.children_model()),
    )
}

/// Properties shown in the computed-style pane.
const STYLE_PROPS: &[&str] = &[
    "display", "position", "float", "clear", "width", "height", "min-height", "max-height",
    "margin", "padding", "border", "border-radius", "background", "background-color",
    "color", "font-family", "font-size", "font-weight", "font-style", "line-height",
    "text-align", "text-decoration", "text-indent", "text-transform", "letter-spacing",
    "word-spacing", "white-space", "visibility", "opacity", "overflow", "z-index",
    "box-sizing", "list-style-type", "vertical-align",
];

fn format_node_details(
    doc: &Document,
    node: NodeId,
    style: Option<&donnatella_css::ComputedStyle>,
) -> String {
    let mut out = String::new();
    match doc.kind(node) {
        NodeKind::Transferred => out.push_str("#transferred\n"),
        NodeKind::Element { name, attributes, .. } => {
            out.push_str(&format!("<{}>\n", name));
            for a in attributes {
                out.push_str(&format!("  {} = \"{}\"\n", a.name, a.value));
            }
        }
        NodeKind::Text { data } | NodeKind::Cdata { data } => out.push_str(&format!("text: {:?}\n", truncate(data.trim(), 200))),
        NodeKind::Comment { data } => out.push_str(&format!("comment: {:?}\n", truncate(data.trim(), 200))),
        NodeKind::Doctype { name, .. } => out.push_str(&format!("<!DOCTYPE {}>\n", name)),
        NodeKind::Document => out.push_str("#document\n"),
        NodeKind::ProcessingInstruction { target, .. } => out.push_str(&format!("<?{}>\n", target)),
    }
    if let Some(cs) = style {
        out.push_str("\ncomputed style:\n");
        for p in STYLE_PROPS {
            if let Some(v) = cs.get(p) {
                out.push_str(&format!("  {}: {}\n", p, v));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- devtools

pub struct Devtools {
    pub root: gtk4::Box,
    console_view: gtk4::TextView,
    dom_selection: gtk4::SingleSelection,
    dom_details: gtk4::TextView,
    dom_version_seen: Rc<Cell<u64>>,
    storage_box: gtk4::Box,
    visible: Rc<Cell<bool>>,
    tabs: Rc<RefCell<Vec<Tab>>>,
    notebook: gtk4::Notebook,
}

impl Devtools {
    pub fn build(tabs: &Rc<RefCell<Vec<Tab>>>, notebook: &gtk4::Notebook) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.set_size_request(-1, 280);
        root.set_visible(false);

        let devtools_tabs = gtk4::Notebook::new();
        devtools_tabs.set_vexpand(true);

        // ---- console tab ----
        let console_view = gtk4::TextView::new();
        console_view.set_editable(false);
        console_view.set_cursor_visible(false);
        console_view.set_monospace(true);
        console_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        let console_scroll = gtk4::ScrolledWindow::new();
        console_scroll.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
        console_scroll.set_child(Some(&console_view));
        console_scroll.set_vexpand(true);
        let console_clear = gtk4::Button::with_label("Clear");
        {
            let buf = console_view.buffer();
            console_clear.connect_clicked(move |_| buf.set_text(""));
        }
        let console_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let console_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        console_bar.append(&gtk4::Label::new(Some("Console")));
        console_bar.append(&console_clear);
        console_box.append(&console_bar);
        console_box.append(&console_scroll);
        devtools_tabs.append_page(&console_box, Some(&gtk4::Label::new(Some("Console"))));

        // ---- DOM tab ----
        let dom_details = gtk4::TextView::new();
        dom_details.set_editable(false);
        dom_details.set_monospace(true);
        dom_details.set_wrap_mode(gtk4::WrapMode::WordChar);
        let details_scroll = gtk4::ScrolledWindow::new();
        details_scroll.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
        details_scroll.set_child(Some(&dom_details));

        let list_view = gtk4::ListView::new(None::<gtk4::SingleSelection>, None::<gtk4::ListItemFactory>);
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(|_, obj| {
            let list_item = obj.downcast_ref::<gtk4::ListItem>().unwrap();
            let expander = gtk4::TreeExpander::new();
            let label = gtk4::Label::new(None);
            label.set_xalign(0.0);
            expander.set_child(Some(&label));
            list_item.set_child(Some(&expander));
        });
        factory.connect_bind(|_, obj| {
            let list_item = obj.downcast_ref::<gtk4::ListItem>().unwrap();
            let Some(row) = list_item.item().and_then(|i| i.downcast::<gtk4::TreeListRow>().ok()) else {
                return;
            };
            let Some(item) = row.item().and_then(|i| i.downcast::<DomItem>().ok()) else {
                return;
            };
            let Some(expander) = list_item.child().and_then(|c| c.downcast::<gtk4::TreeExpander>().ok()) else {
                return;
            };
            expander.set_list_row(Some(&row));
            if let Some(label) = expander.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
                label.set_label(&item.label());
            }
        });
        list_view.set_factory(Some(&factory));
        let tree_scroll = gtk4::ScrolledWindow::new();
        tree_scroll.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
        tree_scroll.set_child(Some(&list_view));

        let dom_paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        dom_paned.set_start_child(Some(&tree_scroll));
        dom_paned.set_end_child(Some(&details_scroll));
        dom_paned.set_position(400);
        dom_paned.set_vexpand(true);

        let dom_refresh = gtk4::Button::with_label("Refresh");
        let dom_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        dom_bar.append(&gtk4::Label::new(Some("DOM")));
        dom_bar.append(&dom_refresh);
        let dom_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        dom_box.append(&dom_bar);
        dom_box.append(&dom_paned);
        devtools_tabs.append_page(&dom_box, Some(&gtk4::Label::new(Some("DOM"))));

        // placeholder model; rebuilt on each DOM refresh
        let empty = gtk4::gio::ListStore::new::<DomItem>();
        let tree = gtk4::TreeListModel::new(
            empty.clone().upcast::<gtk4::gio::ListModel>(),
            false,
            false,
            |obj| obj.downcast_ref::<DomItem>().and_then(|d| d.children_model()),
        );
        let dom_selection = gtk4::SingleSelection::new(Some(tree.clone()));
        dom_selection.set_autoselect(false);
        list_view.set_model(Some(&dom_selection));

        // ---- storage tab ----
        let storage_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        storage_box.set_margin_start(8);
        storage_box.set_margin_top(8);
        let storage_scroll = gtk4::ScrolledWindow::new();
        storage_scroll.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Automatic);
        storage_scroll.set_child(Some(&storage_box));
        storage_scroll.set_vexpand(true);
        let storage_refresh = gtk4::Button::with_label("Refresh");
        let storage_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        storage_bar.append(&gtk4::Label::new(Some("Storage")));
        storage_bar.append(&storage_refresh);
        let storage_tab_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        storage_tab_box.append(&storage_bar);
        storage_tab_box.append(&storage_scroll);
        devtools_tabs.append_page(&storage_tab_box, Some(&gtk4::Label::new(Some("Storage"))));

        root.append(&devtools_tabs);

        let dt = Devtools {
            root,
            console_view,
            dom_selection,
            dom_details: dom_details.clone(),
            dom_version_seen: Rc::new(Cell::new(0)),
            storage_box: storage_box.clone(),
            visible: Rc::new(Cell::new(false)),
            tabs: tabs.clone(),
            notebook: notebook.clone(),
        };

        // selection -> details pane
        {
            let tabs = dt.tabs.clone();
            let notebook = dt.notebook.clone();
            let details = dt.dom_details.clone();
            dt.dom_selection.connect_selection_changed(move |sel, _, _| {
                let Some(item) = sel.selected_item() else { return };
                let Ok(row) = item.downcast::<gtk4::TreeListRow>() else { return };
                let Some(dom_item) = row.item().and_then(|i| i.downcast::<DomItem>().ok()) else { return };
                let node = dom_item.node_id();
                let Some(tab) = current_tab(&tabs, &notebook) else { return };
                let snapshot = {
                    let p = tab.page.borrow();
                    let css = p.css_cache.lock().unwrap().clone();
                    let doc = p.dom.lock().unwrap().1.take();
                    (doc, css)
                };
                let text = match &snapshot.0 {
                    Some(doc) => {
                        let styles = donnatella_layout::style_document(doc, &snapshot.1);
                        format_node_details(doc, node, styles.get(&node))
                    }
                    None => "(no DOM snapshot yet — load a page)".to_string(),
                };
                if let Some(doc) = snapshot.0 {
                    tab.page.borrow().dom.lock().unwrap().1 = Some(doc);
                }
                details.buffer().set_text(&text);
            });
        }

        // refresh buttons (capture lightweight handles)
        {
            let selection = dt.dom_selection.clone();
            let version_seen = dt.dom_version_seen.clone();
            let visible = dt.visible.clone();
            let tabs = dt.tabs.clone();
            let notebook = dt.notebook.clone();
            dom_refresh.connect_clicked(move |_| {
                refresh_dom(&selection, &version_seen, &visible, &tabs, &notebook, true)
            });
        }
        {
            let storage_box = dt.storage_box.clone();
            let tabs = dt.tabs.clone();
            let notebook = dt.notebook.clone();
            storage_refresh.connect_clicked(move |_| refresh_storage(&storage_box, &tabs, &notebook));
        }

        dt
    }

    pub fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
        self.root.set_visible(visible);
        if visible {
            refresh_dom(&self.dom_selection, &self.dom_version_seen, &self.visible, &self.tabs, &self.notebook, false);
            refresh_storage(&self.storage_box, &self.tabs, &self.notebook);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    /// Called from the 100 ms UI tick: drain console messages and rebuild the
    /// DOM tree if the current page produced a newer snapshot.
    pub fn tick(&self) {
        self.pump_console();
        refresh_dom(&self.dom_selection, &self.dom_version_seen, &self.visible, &self.tabs, &self.notebook, false);
    }

    /// Append newly captured console messages. Called from the 100 ms UI tick.
    pub fn pump_console(&self) {
        let msgs: Vec<(String, String)> = std::mem::take(&mut *console_inbox().lock().unwrap());
        if msgs.is_empty() {
            return;
        }
        let buf = self.console_view.buffer();
        let mut text = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
        for (level, msg) in msgs {
            text.push_str(&format!("[{}] {}\n", level, msg));
        }
        // cap the buffer at ~2000 lines
        let nlines = text.lines().count();
        if nlines > 2000 {
            let keep: String = text.lines().skip(nlines - 2000).collect::<Vec<_>>().join("\n");
            text = keep + "\n";
        }
        buf.set_text(&text);
        if self.is_visible() {
            let mark = buf.create_mark(None, &buf.end_iter(), false);
            self.console_view.scroll_to_mark(&mark, 0.0, false, 0.0, 0.0);
            buf.delete_mark(&mark);
        }
    }
}

/// Rebuild the DOM tree if the current page produced a newer snapshot.
fn refresh_dom(
    selection: &gtk4::SingleSelection,
    version_seen: &Rc<Cell<u64>>,
    visible: &Rc<Cell<bool>>,
    tabs: &Rc<RefCell<Vec<Tab>>>,
    notebook: &gtk4::Notebook,
    force: bool,
) {
    if !visible.get() {
        return;
    }
    let Some(tab) = current_tab(tabs, notebook) else { return };
    let (version, has_doc) = {
        let page = tab.page.borrow();
        let slot = page.dom.lock().unwrap();
        (slot.0, slot.1.is_some())
    };
    if !has_doc || (!force && version == version_seen.get()) {
        return;
    }
    version_seen.set(version);
    let doc = tab.page.borrow().dom.lock().unwrap().1.take();
    if let Some(doc) = doc {
        let tree = build_tree_model(&doc);
        selection.set_model(Some(&tree));
        tab.page.borrow().dom.lock().unwrap().1 = Some(doc);
    }
}

/// Rebuild the storage tab for the current page's origin.
fn refresh_storage(
    storage_box: &gtk4::Box,
    tabs: &Rc<RefCell<Vec<Tab>>>,
    notebook: &gtk4::Notebook,
) {
    while let Some(c) = storage_box.first_child() {
        storage_box.remove(&c);
    }
    let Some(tab) = current_tab(tabs, notebook) else { return };
    let url = tab.page.borrow().url.clone();
    let origin = donnatella_storage::origin_of(&url);
    let header = gtk4::Label::new(Some(&format!("{}   (origin {})", url, origin)));
    header.set_xalign(0.0);
    storage_box.append(&header);
    fill_storage(storage_box, &url, &origin);
}

fn fill_storage(storage_box: &gtk4::Box, url: &str, origin: &str) {
    let st = store();

    let cookies = st.cookies_for_url(url);
    storage_box.append(&section_header("Cookies", {
        let url = url.to_string();
        let box_ref = storage_box.clone();
        move || {
            store().cookies_clear_for_url(&url);
            while let Some(c) = box_ref.first_child() {
                box_ref.remove(&c);
            }
        }
    }));
    if cookies.is_empty() {
        storage_box.append(&row("(none)"));
    }
    for c in &cookies {
        let flags = [
            if c.http_only { Some("HttpOnly") } else { None },
            if c.secure { Some("Secure") } else { None },
            if c.host_only { Some("host-only") } else { None },
            Some(match c.same_site {
                donnatella_storage::SameSite::Strict => "SameSite=Strict",
                donnatella_storage::SameSite::Lax => "SameSite=Lax",
                donnatella_storage::SameSite::None => "SameSite=None",
            }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        let expires = c
            .expires
            .map(|e| format!("expires {}", e))
            .unwrap_or_else(|| "session".to_string());
        storage_box.append(&row(&format!(
            "{} = {}   [{}{}{}]",
            c.name,
            truncate(&c.value, 60),
            c.domain,
            if flags.is_empty() { c.path.clone() } else { format!("{}, {}", c.path, flags) },
            format!(", {}", expires)
        )));
    }

    let items = st.local_items(origin);
    storage_box.append(&section_header("localStorage", {
        let origin = origin.to_string();
        let box_ref = storage_box.clone();
        move || {
            store().local_clear(&origin);
            while let Some(c) = box_ref.first_child() {
                box_ref.remove(&c);
            }
        }
    }));
    if items.is_empty() {
        storage_box.append(&row("(empty)"));
    }
    for (k, v) in &items {
        storage_box.append(&row(&format!("{} = {}", k, truncate(v, 80))));
    }

    let sitems = st.session_items(origin);
    storage_box.append(&section_header("sessionStorage", {
        let origin = origin.to_string();
        let box_ref = storage_box.clone();
        move || {
            store().session_clear(&origin);
            while let Some(c) = box_ref.first_child() {
                box_ref.remove(&c);
            }
        }
    }));
    if sitems.is_empty() {
        storage_box.append(&row("(empty)"));
    }
    for (k, v) in &sitems {
        storage_box.append(&row(&format!("{} = {}", k, truncate(v, 80))));
    }
}

fn row(text: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_selectable(true);
    l
}

fn section_header(title: &str, on_clear: impl Fn() + 'static) -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let l = gtk4::Label::new(Some(title));
    l.set_xalign(0.0);
    l.set_hexpand(true);
    let clear = gtk4::Button::with_label("Clear");
    clear.connect_clicked(move |_| on_clear());
    b.append(&l);
    b.append(&clear);
    b
}
