//! Browser bookmark menu backed by the profile's SQLite store.

use std::rc::Rc;

use gtk4::prelude::*;

pub(crate) fn menu(
    current_page: impl Fn() -> Option<(String, String)> + 'static,
    open_page: impl Fn(&str) + 'static,
) -> gtk4::MenuButton {
    let menu = gtk4::MenuButton::builder()
        .label("Bookmarks")
        .tooltip_text("Saved pages")
        .build();
    let popover = gtk4::Popover::new();
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    // The scroll window may measure at the row buttons' minimum size
    // when horizontal scrolling is disabled. Reserve space for the title.
    body.set_size_request(280, -1);
    let add = gtk4::Button::with_label("Add current page");
    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.set_placeholder(Some(&gtk4::Label::new(Some("No bookmarks"))));
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(320)
        .propagate_natural_height(true)
        .child(&list)
        .build();
    let status = gtk4::Label::new(None);
    status.set_visible(false);
    body.append(&add);
    body.append(&scroller);
    body.append(&status);
    popover.set_child(Some(&body));
    menu.set_popover(Some(&popover));

    let open_page: Rc<dyn Fn(&str)> = Rc::new(open_page);
    let current_page = Rc::new(current_page);
    popover.connect_show({
        let current_page = current_page.clone();
        let open_page = open_page.clone();
        let list = list.clone();
        let status = status.clone();
        let add = add.clone();
        move |popover| {
            status.set_visible(false);
            add.set_sensitive(current_page().is_some());
            refresh(&list, &status, popover, &open_page);
        }
    });
    add.connect_clicked({
        let popover = popover.downgrade();
        move |_| {
            let Some((url, title)) = current_page() else {
                return;
            };
            match crate::store().add_bookmark(&url, &title) {
                Ok(()) => {
                    set_status(&status, "Bookmark saved");
                    if let Some(popover) = popover.upgrade() {
                        refresh(&list, &status, &popover, &open_page);
                    }
                }
                Err(error) => set_status(&status, &format!("Could not save bookmark: {error}")),
            }
        }
    });
    menu
}

fn set_status(label: &gtk4::Label, text: &str) {
    label.set_text(text);
    label.set_visible(true);
}

fn refresh(
    list: &gtk4::ListBox,
    status: &gtk4::Label,
    popover: &gtk4::Popover,
    open_page: &Rc<dyn Fn(&str)>,
) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
    let bookmarks = match crate::store().bookmarks() {
        Ok(bookmarks) => bookmarks,
        Err(error) => {
            set_status(status, &format!("Could not read bookmarks: {error}"));
            return;
        }
    };
    for bookmark in bookmarks {
        let label = if bookmark.title.trim().is_empty() {
            &bookmark.url
        } else {
            &bookmark.title
        };
        let title = gtk4::Label::builder()
            .label(label)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .max_width_chars(40)
            .xalign(0.0)
            .build();
        let open = gtk4::Button::builder()
            .child(&title)
            .hexpand(true)
            .tooltip_text(&bookmark.url)
            .build();
        let remove = gtk4::Button::with_label("Remove");
        remove.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Remove bookmark for {label}"
        ))]);
        let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        buttons.append(&open);
        buttons.append(&remove);
        let row = gtk4::ListBoxRow::builder()
            .child(&buttons)
            .activatable(false)
            .selectable(false)
            .build();
        list.append(&row);
        open.connect_clicked({
            let url = bookmark.url.clone();
            let popover = popover.downgrade();
            let open_page = open_page.clone();
            move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                open_page(&url);
            }
        });
        remove.connect_clicked({
            let url = bookmark.url;
            let list = list.downgrade();
            let row = row.downgrade();
            let status = status.clone();
            move |_| match crate::store().remove_bookmark(&url) {
                Ok(_) => {
                    if let (Some(list), Some(row)) = (list.upgrade(), row.upgrade()) {
                        let index = row.index();
                        list.remove(&row);
                        if let Some(next) = list
                            .row_at_index(index)
                            .or_else(|| list.row_at_index(index - 1))
                        {
                            next.child_focus(gtk4::DirectionType::TabForward);
                        }
                    }
                    set_status(&status, "Bookmark removed");
                }
                Err(error) => set_status(&status, &format!("Could not remove bookmark: {error}")),
            }
        });
    }
}
