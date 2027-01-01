//! Bookmark star, editor and menu backed by the profile's SQLite store.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use donnatella_storage::{Bookmark, BookmarkFolder};
use gtk4::prelude::*;

/// Name shown for the top level, which is not a stored folder.
const TOP_LEVEL: &str = "Bookmarks";
/// Folders nested deeper than this are not shown.
const MAX_DEPTH: usize = 32;

pub(crate) struct Controls {
    /// Sits at the end of the URL bar: filled when the address is saved.
    pub(crate) star: gtk4::MenuButton,
    pub(crate) menu: gtk4::MenuButton,
}

/// Build the star and the bookmarks menu. `current_page` gives the URL and
/// title of the page in the selected tab.
pub(crate) fn controls(
    window: &gtk4::ApplicationWindow,
    url_entry: &gtk4::Entry,
    current_page: impl Fn() -> Option<(String, String)> + 'static,
    open_page: impl Fn(&str) + 'static,
) -> Controls {
    let editor = Editor::new(url_entry, Rc::new(current_page));
    // Ctrl+D opens the editor for the current page. Capture phase, so that
    // neither the URL entry nor the page sees the key first.
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let star = editor.star.downgrade();
        move |_, key, _, mods| {
            if key == gtk4::gdk::Key::d && mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
                if let Some(star) = star.upgrade() {
                    star.popup();
                }
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
    let menu = Menu::new(editor.clone(), Rc::new(open_page));
    let controls = Controls { star: editor.star.clone(), menu: menu.button.clone() };
    // The signal handlers hold weak references. The window keeps the two
    // alive until it is destroyed.
    let alive = (editor, menu);
    window.connect_destroy(move |_| {
        let _ = &alive;
    });
    controls
}

/// The folders a bookmark can be filed in, parents before their folders,
/// each named by its path. The first is the top level.
fn folder_choices(folders: &[BookmarkFolder]) -> Vec<(Option<i64>, String)> {
    fn walk(
        parent: Option<i64>,
        prefix: &str,
        depth: usize,
        folders: &[BookmarkFolder],
        out: &mut Vec<(Option<i64>, String)>,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for folder in folders.iter().filter(|folder| folder.parent == parent) {
            let path = format!("{prefix} / {}", folder.name);
            out.push((Some(folder.id), path.clone()));
            walk(Some(folder.id), &path, depth + 1, folders, out);
        }
    }
    let mut choices = vec![(None, TOP_LEVEL.to_owned())];
    walk(None, TOP_LEVEL, 0, folders, &mut choices);
    choices
}

fn display_title(bookmark: &Bookmark) -> &str {
    if bookmark.title.trim().is_empty() {
        &bookmark.url
    } else {
        &bookmark.title
    }
}

fn set_status(label: &gtk4::Label, text: &str) {
    label.set_text(text);
    label.set_visible(true);
}

fn field_label(text: &str) -> gtk4::Label {
    gtk4::Label::builder().label(text).xalign(0.0).build()
}

// ------------------------------------------------------------- editor

/// The popover under the star: name and folder of one bookmark.
struct Editor {
    star: gtk4::MenuButton,
    star_mark: gtk4::Label,
    popover: gtk4::Popover,
    heading: gtk4::Label,
    address: gtk4::Label,
    name: gtk4::Entry,
    folder: gtk4::DropDown,
    folder_ids: RefCell<Vec<Option<i64>>>,
    new_folder: gtk4::Entry,
    add_folder: gtk4::Button,
    save: gtk4::Button,
    remove: gtk4::Button,
    status: gtk4::Label,
    url_entry: gtk4::Entry,
    current_page: Rc<dyn Fn() -> Option<(String, String)>>,
    /// URL and default title to edit at the next opening, in place of the
    /// current page.
    pending: RefCell<Option<(String, String)>>,
    /// URL the open editor is for.
    target: RefCell<Option<String>>,
}

impl Editor {
    fn new(url_entry: &gtk4::Entry, current_page: Rc<dyn Fn() -> Option<(String, String)>>) -> Rc<Self> {
        // A child, not a label: a labelled menu button also draws an arrow.
        let star_mark = gtk4::Label::new(Some("☆"));
        let star = gtk4::MenuButton::builder().child(&star_mark).build();
        let popover = gtk4::Popover::new();
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        body.set_size_request(320, -1);
        let heading = field_label("");
        heading.add_css_class("heading");
        let address = gtk4::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .max_width_chars(44)
            .build();
        address.add_css_class("dim-label");
        let name = gtk4::Entry::new();
        name.update_property(&[gtk4::accessible::Property::Label("Bookmark name")]);
        let folder = gtk4::DropDown::from_strings(&[TOP_LEVEL]);
        folder.update_property(&[gtk4::accessible::Property::Label("Bookmark folder")]);
        let new_folder = gtk4::Entry::builder()
            .placeholder_text("New folder inside the selected one")
            .hexpand(true)
            .build();
        new_folder.update_property(&[gtk4::accessible::Property::Label("New folder name")]);
        let add_folder = gtk4::Button::with_label("Add folder");
        let folder_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        folder_row.append(&new_folder);
        folder_row.append(&add_folder);
        let save = gtk4::Button::with_label("Save");
        save.add_css_class("suggested-action");
        save.set_hexpand(true);
        let remove = gtk4::Button::with_label("Remove bookmark");
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        actions.append(&remove);
        actions.append(&save);
        let status = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        body.append(&heading);
        body.append(&address);
        body.append(&field_label("Name"));
        body.append(&name);
        body.append(&field_label("Folder"));
        body.append(&folder);
        body.append(&folder_row);
        body.append(&status);
        body.append(&actions);
        popover.set_child(Some(&body));
        star.set_popover(Some(&popover));

        let editor = Rc::new(Self {
            star,
            star_mark,
            popover,
            heading,
            address,
            name,
            folder,
            folder_ids: RefCell::new(vec![None]),
            new_folder,
            add_folder,
            save,
            remove,
            status,
            url_entry: url_entry.clone(),
            current_page,
            pending: RefCell::new(None),
            target: RefCell::new(None),
        });
        editor.popover.connect_show({
            let editor = Rc::downgrade(&editor);
            move |_| {
                if let Some(editor) = editor.upgrade() {
                    editor.prepare();
                }
            }
        });
        let on_save = {
            let editor = Rc::downgrade(&editor);
            move || {
                if let Some(editor) = editor.upgrade() {
                    editor.save();
                }
            }
        };
        editor.save.connect_clicked({
            let on_save = on_save.clone();
            move |_| on_save()
        });
        editor.name.connect_activate(move |_| on_save());
        editor.remove.connect_clicked({
            let editor = Rc::downgrade(&editor);
            move |_| {
                if let Some(editor) = editor.upgrade() {
                    editor.remove();
                }
            }
        });
        let on_add_folder = {
            let editor = Rc::downgrade(&editor);
            move || {
                if let Some(editor) = editor.upgrade() {
                    editor.add_folder();
                }
            }
        };
        editor.add_folder.connect_clicked({
            let on_add_folder = on_add_folder.clone();
            move |_| on_add_folder()
        });
        editor.new_folder.connect_activate(move |_| on_add_folder());
        // The star follows the address shown, including one a tab switch or
        // a redirect put there.
        url_entry.connect_changed({
            let editor = Rc::downgrade(&editor);
            move |_| {
                if let Some(editor) = editor.upgrade() {
                    editor.sync_star();
                }
            }
        });
        editor.sync_star();
        editor
    }

    /// Fill or empty the star for the address in the URL bar.
    fn sync_star(&self) {
        let url = self.url_entry.text();
        let saved = !url.is_empty() && matches!(crate::profile_store().bookmark(&url), Ok(Some(_)));
        let (label, hint) = if saved {
            ("★", "Edit this bookmark (Ctrl+D)")
        } else {
            ("☆", "Bookmark this page (Ctrl+D)")
        };
        self.star_mark.set_text(label);
        self.star.set_tooltip_text(Some(hint));
        self.star.update_property(&[gtk4::accessible::Property::Label(hint)]);
    }

    /// Open the editor for a page other than the current one.
    fn edit(&self, url: &str, title: &str) {
        *self.pending.borrow_mut() = Some((url.to_owned(), title.to_owned()));
        self.star.popup();
    }

    fn prepare(&self) {
        self.status.set_visible(false);
        self.new_folder.set_text("");
        let page = self.pending.borrow_mut().take().or_else(|| (self.current_page)());
        let Some((url, page_title)) = page.filter(|(url, _)| !url.is_empty()) else {
            *self.target.borrow_mut() = None;
            self.heading.set_text("No page to bookmark");
            self.address.set_text("");
            self.name.set_text("");
            self.fill_folders(None);
            self.set_editable(false);
            self.remove.set_visible(false);
            return;
        };
        let existing = match crate::profile_store().bookmark(&url) {
            Ok(existing) => existing,
            Err(error) => {
                set_status(&self.status, &format!("Could not read bookmarks: {error}"));
                None
            }
        };
        self.heading.set_text(if existing.is_some() { "Edit bookmark" } else { "Add bookmark" });
        self.address.set_text(&url);
        self.address.set_tooltip_text(Some(&url));
        // A new bookmark starts with the page's own title.
        self.name.set_text(existing.as_ref().map_or(page_title.trim(), |saved| saved.title.as_str()));
        self.fill_folders(existing.as_ref().and_then(|saved| saved.folder));
        self.set_editable(true);
        self.remove.set_visible(existing.is_some());
        *self.target.borrow_mut() = Some(url);
        self.name.grab_focus();
    }

    fn set_editable(&self, editable: bool) {
        for widget in [
            self.name.upcast_ref::<gtk4::Widget>(),
            self.folder.upcast_ref(),
            self.new_folder.upcast_ref(),
            self.add_folder.upcast_ref(),
            self.save.upcast_ref(),
        ] {
            widget.set_sensitive(editable);
        }
    }

    /// List the folders again and select `selected`.
    fn fill_folders(&self, selected: Option<i64>) {
        let folders = match crate::profile_store().bookmark_folders() {
            Ok(folders) => folders,
            Err(error) => {
                set_status(&self.status, &format!("Could not read folders: {error}"));
                Vec::new()
            }
        };
        let choices = folder_choices(&folders);
        let names: Vec<&str> = choices.iter().map(|(_, name)| name.as_str()).collect();
        self.folder.set_model(Some(&gtk4::StringList::new(&names)));
        let index = choices.iter().position(|(id, _)| *id == selected).unwrap_or(0);
        *self.folder_ids.borrow_mut() = choices.iter().map(|(id, _)| *id).collect();
        self.folder.set_selected(index as u32);
    }

    fn selected_folder(&self) -> Option<i64> {
        self.folder_ids.borrow().get(self.folder.selected() as usize).copied().flatten()
    }

    fn save(&self) {
        let Some(url) = self.target.borrow().clone() else {
            return;
        };
        let title = self.name.text();
        match crate::profile_store().save_bookmark(&url, title.trim(), self.selected_folder()) {
            Ok(()) => {
                self.popover.popdown();
                self.sync_star();
            }
            Err(error) => set_status(&self.status, &format!("Could not save bookmark: {error}")),
        }
    }

    fn remove(&self) {
        let Some(url) = self.target.borrow().clone() else {
            return;
        };
        match crate::profile_store().remove_bookmark(&url) {
            Ok(_) => {
                self.popover.popdown();
                self.sync_star();
            }
            Err(error) => set_status(&self.status, &format!("Could not remove bookmark: {error}")),
        }
    }

    fn add_folder(&self) {
        let name = self.new_folder.text();
        let name = name.trim();
        if name.is_empty() {
            self.new_folder.grab_focus();
            return;
        }
        match crate::profile_store().add_bookmark_folder(name, self.selected_folder()) {
            Ok(id) => {
                self.status.set_visible(false);
                self.new_folder.set_text("");
                self.fill_folders(Some(id));
            }
            Err(error) => set_status(&self.status, &format!("Could not add folder: {error}")),
        }
    }
}

// --------------------------------------------------------------- menu

/// The "Bookmarks" button: every saved page, by folder.
struct Menu {
    button: gtk4::MenuButton,
    popover: gtk4::Popover,
    tree: gtk4::Box,
    status: gtk4::Label,
    editor: Rc<Editor>,
    open_page: Rc<dyn Fn(&str)>,
    /// Folders shown open. Kept while the window lives.
    expanded: RefCell<HashSet<i64>>,
}

impl Menu {
    fn new(editor: Rc<Editor>, open_page: Rc<dyn Fn(&str)>) -> Rc<Self> {
        let button = gtk4::MenuButton::builder()
            .label("Bookmarks")
            .tooltip_text("Saved pages")
            .build();
        let popover = gtk4::Popover::new();
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        // The scroll window may measure at the row buttons' minimum size
        // when horizontal scrolling is disabled. Reserve space for the title.
        body.set_size_request(380, -1);
        let add = gtk4::Button::with_label("Bookmark current page…");
        let tree = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .max_content_height(360)
            .propagate_natural_height(true)
            .child(&tree)
            .build();
        let new_folder = gtk4::Entry::builder().placeholder_text("New folder").hexpand(true).build();
        new_folder.update_property(&[gtk4::accessible::Property::Label("New folder name")]);
        let add_folder = gtk4::Button::with_label("Add folder");
        let folder_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        folder_row.append(&new_folder);
        folder_row.append(&add_folder);
        let status = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        body.append(&add);
        body.append(&scroller);
        body.append(&folder_row);
        body.append(&status);
        popover.set_child(Some(&body));
        button.set_popover(Some(&popover));

        let menu = Rc::new(Self {
            button,
            popover,
            tree,
            status,
            editor,
            open_page,
            expanded: RefCell::new(HashSet::new()),
        });
        menu.popover.connect_show({
            let menu = Rc::downgrade(&menu);
            let add = add.clone();
            let new_folder = new_folder.clone();
            move |_| {
                let Some(menu) = menu.upgrade() else {
                    return;
                };
                menu.status.set_visible(false);
                new_folder.set_text("");
                add.set_sensitive((menu.editor.current_page)().is_some());
                menu.refresh();
            }
        });
        add.connect_clicked({
            let menu = Rc::downgrade(&menu);
            move |_| {
                if let Some(menu) = menu.upgrade() {
                    menu.popover.popdown();
                    menu.editor.star.popup();
                }
            }
        });
        let on_add_folder = {
            let menu = Rc::downgrade(&menu);
            let new_folder = new_folder.clone();
            move || {
                let Some(menu) = menu.upgrade() else {
                    return;
                };
                let name = new_folder.text();
                let name = name.trim();
                if name.is_empty() {
                    new_folder.grab_focus();
                    return;
                }
                match crate::profile_store().add_bookmark_folder(name, None) {
                    Ok(id) => {
                        new_folder.set_text("");
                        menu.expanded.borrow_mut().insert(id);
                        menu.status.set_visible(false);
                        menu.refresh();
                    }
                    Err(error) => set_status(&menu.status, &format!("Could not add folder: {error}")),
                }
            }
        };
        add_folder.connect_clicked({
            let on_add_folder = on_add_folder.clone();
            move |_| on_add_folder()
        });
        new_folder.connect_activate(move |_| on_add_folder());
        menu
    }

    /// Build the tree again from the store.
    fn refresh(self: &Rc<Self>) {
        while let Some(child) = self.tree.first_child() {
            self.tree.remove(&child);
        }
        let store = crate::profile_store();
        let (folders, bookmarks) = match (store.bookmark_folders(), store.bookmarks()) {
            (Ok(folders), Ok(bookmarks)) => (folders, bookmarks),
            (Err(error), _) | (_, Err(error)) => {
                set_status(&self.status, &format!("Could not read bookmarks: {error}"));
                return;
            }
        };
        if folders.is_empty() && bookmarks.is_empty() {
            self.tree.append(&gtk4::Label::new(Some("No bookmarks")));
            return;
        }
        let mut folders_in: HashMap<Option<i64>, Vec<BookmarkFolder>> = HashMap::new();
        for folder in folders {
            folders_in.entry(folder.parent).or_default().push(folder);
        }
        let mut bookmarks_in: HashMap<Option<i64>, Vec<Bookmark>> = HashMap::new();
        for bookmark in bookmarks {
            bookmarks_in.entry(bookmark.folder).or_default().push(bookmark);
        }
        self.fill(&self.tree, None, 0, &folders_in, &bookmarks_in);
    }

    /// Append the folders, then the bookmarks, filed directly in `parent`.
    fn fill(
        self: &Rc<Self>,
        container: &gtk4::Box,
        parent: Option<i64>,
        depth: usize,
        folders_in: &HashMap<Option<i64>, Vec<BookmarkFolder>>,
        bookmarks_in: &HashMap<Option<i64>, Vec<Bookmark>>,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        let folders = folders_in.get(&parent).map_or(&[][..], Vec::as_slice);
        let bookmarks = bookmarks_in.get(&parent).map_or(&[][..], Vec::as_slice);
        if parent.is_some() && folders.is_empty() && bookmarks.is_empty() {
            let empty = field_label("Empty");
            empty.add_css_class("dim-label");
            container.append(&empty);
        }
        for folder in folders {
            let contents = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            contents.set_margin_start(18);
            self.fill(&contents, Some(folder.id), depth + 1, folders_in, bookmarks_in);
            container.append(&self.folder_row(folder, &contents));
            container.append(&contents);
        }
        for bookmark in bookmarks {
            container.append(&self.bookmark_row(bookmark));
        }
    }

    fn folder_row(self: &Rc<Self>, folder: &BookmarkFolder, contents: &gtk4::Box) -> gtk4::Box {
        let id = folder.id;
        let open = self.expanded.borrow().contains(&id);
        contents.set_visible(open);
        let title = gtk4::Label::builder()
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .max_width_chars(28)
            .xalign(0.0)
            .build();
        let toggle = gtk4::Button::builder().child(&title).hexpand(true).build();
        toggle.add_css_class("flat");
        let show_state = {
            let title = title.clone();
            let toggle = toggle.clone();
            let name = folder.name.clone();
            move |open: bool| {
                title.set_text(&format!("{} {name}", if open { "▾" } else { "▸" }));
                toggle.update_property(&[gtk4::accessible::Property::Label(&format!("Folder {name}"))]);
                toggle.update_state(&[gtk4::accessible::State::Expanded(Some(open))]);
            }
        };
        show_state(open);
        let rename_entry = gtk4::Entry::builder().hexpand(true).visible(false).build();
        rename_entry.update_property(&[gtk4::accessible::Property::Label(&format!(
            "New name for folder {}",
            folder.name
        ))]);
        let rename = gtk4::Button::with_label("Rename");
        rename.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Rename folder {}",
            folder.name
        ))]);
        let remove = gtk4::Button::with_label("Remove");
        remove.set_tooltip_text(Some("Remove the folder; what is in it moves up a level"));
        remove.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Remove folder {}",
            folder.name
        ))]);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        row.append(&toggle);
        row.append(&rename_entry);
        row.append(&rename);
        row.append(&remove);

        toggle.connect_clicked({
            let menu = Rc::downgrade(self);
            let contents = contents.downgrade();
            move |_| {
                let (Some(menu), Some(contents)) = (menu.upgrade(), contents.upgrade()) else {
                    return;
                };
                let open = !contents.is_visible();
                if open {
                    menu.expanded.borrow_mut().insert(id);
                } else {
                    menu.expanded.borrow_mut().remove(&id);
                }
                contents.set_visible(open);
                show_state(open);
            }
        });
        rename.connect_clicked({
            let toggle = toggle.downgrade();
            let rename_entry = rename_entry.downgrade();
            let name = folder.name.clone();
            move |rename| {
                let (Some(toggle), Some(rename_entry)) = (toggle.upgrade(), rename_entry.upgrade()) else {
                    return;
                };
                // A second press gives up the rename.
                let editing = toggle.is_visible();
                rename.set_label(if editing { "Cancel" } else { "Rename" });
                toggle.set_visible(!editing);
                rename_entry.set_visible(editing);
                if editing {
                    rename_entry.set_text(&name);
                    rename_entry.grab_focus();
                }
            }
        });
        rename_entry.connect_activate({
            let menu = Rc::downgrade(self);
            move |entry| {
                let Some(menu) = menu.upgrade() else {
                    return;
                };
                let name = entry.text();
                let name = name.trim();
                if name.is_empty() {
                    return;
                }
                match crate::profile_store().rename_bookmark_folder(id, name) {
                    Ok(_) => {
                        menu.status.set_visible(false);
                        menu.refresh();
                    }
                    Err(error) => set_status(&menu.status, &format!("Could not rename folder: {error}")),
                }
            }
        });
        remove.connect_clicked({
            let menu = Rc::downgrade(self);
            move |_| {
                let Some(menu) = menu.upgrade() else {
                    return;
                };
                match crate::profile_store().remove_bookmark_folder(id) {
                    Ok(_) => {
                        menu.expanded.borrow_mut().remove(&id);
                        menu.refresh();
                        set_status(&menu.status, "Folder removed; what was in it moved up a level");
                    }
                    Err(error) => set_status(&menu.status, &format!("Could not remove folder: {error}")),
                }
            }
        });
        row
    }

    fn bookmark_row(self: &Rc<Self>, bookmark: &Bookmark) -> gtk4::Box {
        let label = display_title(bookmark);
        let title = gtk4::Label::builder()
            .label(label)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .max_width_chars(28)
            .xalign(0.0)
            .build();
        let open = gtk4::Button::builder()
            .child(&title)
            .hexpand(true)
            .tooltip_text(&bookmark.url)
            .build();
        let edit = gtk4::Button::with_label("Edit");
        edit.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Edit bookmark for {label}"
        ))]);
        let remove = gtk4::Button::with_label("Remove");
        remove.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Remove bookmark for {label}"
        ))]);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        row.append(&open);
        row.append(&edit);
        row.append(&remove);

        open.connect_clicked({
            let menu = Rc::downgrade(self);
            let url = bookmark.url.clone();
            move |_| {
                if let Some(menu) = menu.upgrade() {
                    menu.popover.popdown();
                    (menu.open_page)(&url);
                }
            }
        });
        edit.connect_clicked({
            let menu = Rc::downgrade(self);
            let url = bookmark.url.clone();
            let title = bookmark.title.clone();
            move |_| {
                if let Some(menu) = menu.upgrade() {
                    menu.popover.popdown();
                    menu.editor.edit(&url, &title);
                }
            }
        });
        remove.connect_clicked({
            let menu = Rc::downgrade(self);
            let url = bookmark.url.clone();
            move |_| {
                let Some(menu) = menu.upgrade() else {
                    return;
                };
                match crate::profile_store().remove_bookmark(&url) {
                    Ok(_) => {
                        menu.refresh();
                        menu.editor.sync_star();
                        set_status(&menu.status, "Bookmark removed");
                    }
                    Err(error) => set_status(&menu.status, &format!("Could not remove bookmark: {error}")),
                }
            }
        });
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: i64, name: &str, parent: Option<i64>) -> BookmarkFolder {
        BookmarkFolder { id, name: name.into(), parent }
    }

    #[test]
    fn folder_choices_list_paths_with_parents_first() {
        let folders = [
            folder(3, "News", None),
            folder(1, "Work", None),
            folder(2, "Rust", Some(1)),
            folder(4, "Crates", Some(2)),
        ];
        let choices = folder_choices(&folders);
        let expected = [
            (None, "Bookmarks"),
            (Some(3), "Bookmarks / News"),
            (Some(1), "Bookmarks / Work"),
            (Some(2), "Bookmarks / Work / Rust"),
            (Some(4), "Bookmarks / Work / Rust / Crates"),
        ];
        assert_eq!(choices.len(), expected.len());
        for ((id, path), (expected_id, expected_path)) in choices.iter().zip(expected) {
            assert_eq!((*id, path.as_str()), (expected_id, expected_path));
        }
    }

    #[test]
    fn folder_choices_stop_at_folders_that_contain_each_other() {
        let folders = [folder(1, "A", Some(2)), folder(2, "B", Some(1))];
        assert_eq!(folder_choices(&folders), [(None, "Bookmarks".to_owned())]);
    }

    #[test]
    fn a_bookmark_without_a_title_shows_its_address() {
        let mut bookmark = Bookmark { url: "https://example.test/".into(), title: "  ".into(), folder: None };
        assert_eq!(display_title(&bookmark), "https://example.test/");
        bookmark.title = "Example".into();
        assert_eq!(display_title(&bookmark), "Example");
    }
}
