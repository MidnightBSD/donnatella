//! Native GTK popups for the browser's painted form controls.

use crate::forms::{SelectOption, UploadedFile};
use crate::webview::WebView;
use donnatella_dom::NodeId;
use gtk4::{gdk, gio, glib, prelude::*};
use std::{cell::RefCell, path::Path, rc::Rc};

pub(crate) fn show_select(
    widget: &WebView,
    x: f64,
    y: f64,
    choices: Vec<SelectOption>,
    multiple: bool,
    callback: impl Fn(NodeId, bool) + 'static,
) {
    if choices.is_empty() || widget.root().is_none() {
        return;
    }

    let popover = gtk4::Popover::new();
    popover.set_parent(widget);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(
        x.round() as i32,
        y.round() as i32,
        1,
        1,
    )));
    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scroller.set_propagate_natural_height(true);
    scroller.set_propagate_natural_width(true);
    scroller.set_max_content_height(280);
    popover.set_child(Some(&scroller));

    if multiple {
        let callback = Rc::new(callback);
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        for choice in choices {
            let item = gtk4::CheckButton::new();
            item.set_child(Some(&option_label(&choice.label)));
            item.set_active(choice.selected);
            item.set_sensitive(!choice.disabled);
            let callback = Rc::clone(&callback);
            item.connect_toggled(move |item| callback(choice.node, item.is_active()));
            list.append(&item);
        }
        scroller.set_child(Some(&list));
    } else {
        let list = gtk4::ListBox::new();
        list.set_activate_on_single_click(true);
        for choice in &choices {
            let row = gtk4::ListBoxRow::new();
            row.set_child(Some(&option_label(&choice.label)));
            row.set_activatable(!choice.disabled);
            row.set_sensitive(!choice.disabled);
            list.append(&row);
            if choice.selected {
                list.select_row(Some(&row));
            }
        }
        let weak_popover = popover.downgrade();
        list.connect_row_activated(move |_, row| {
            if let Some(choice) = choices
                .get(row.index() as usize)
                .filter(|choice| !choice.disabled)
            {
                if let Some(popover) = weak_popover.upgrade() {
                    popover.popdown();
                }
                callback(choice.node, true);
            }
        });
        scroller.set_child(Some(&list));
    }

    // Give the custom anchor no references back from its popover. Remove
    // the child on both dismissal and destruction of its anchor surface.
    let weak_popover = popover.downgrade();
    let unrealize = widget.connect_unrealize(move |_| {
        if let Some(popover) = weak_popover.upgrade() {
            popover.popdown();
            if popover.parent().is_some() {
                popover.unparent();
            }
        }
    });
    let unrealize = RefCell::new(Some(unrealize));
    let weak_widget = widget.downgrade();
    popover.connect_closed(move |popover| {
        if let (Some(widget), Some(handler)) =
            (weak_widget.upgrade(), unrealize.borrow_mut().take())
        {
            widget.disconnect(handler);
        }
        if popover.parent().is_some() {
            popover.unparent();
        }
    });
    popover.popup();
    popover.present();
}

fn option_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(&text.replace('\0', "\u{fffd}")));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    label.set_max_width_chars(48);
    label
}

pub(crate) fn choose_files(
    widget: &WebView,
    multiple: bool,
    accept: Option<&str>,
    callback: impl FnOnce(Result<Vec<UploadedFile>, String>) + 'static,
) {
    let parent = widget
        .root()
        .and_then(|root| root.downcast::<gtk4::Window>().ok());
    let dialog = gtk4::FileDialog::builder()
        .title(if multiple {
            "Choose Files"
        } else {
            "Choose File"
        })
        .modal(true)
        .build();
    if let Some(accept) = accept {
        configure_filters(&dialog, accept);
    }

    glib::MainContext::default().spawn_local(async move {
        let selection = if multiple {
            dialog
                .open_multiple_future(parent.as_ref())
                .await
                .map(|model| {
                    (0..model.n_items())
                        .filter_map(|index| model.item(index)?.downcast::<gio::File>().ok())
                        .collect::<Vec<_>>()
                })
        } else {
            dialog
                .open_future(parent.as_ref())
                .await
                .map(|file| vec![file])
        };
        let files = match selection {
            Ok(files) if files.is_empty() => return,
            Ok(files) => files,
            Err(error)
                if error.matches(gtk4::DialogError::Cancelled)
                    || error.matches(gtk4::DialogError::Dismissed)
                    || error.matches(gio::IOErrorEnum::Cancelled) =>
            {
                return
            }
            Err(error) => {
                callback(Err(error.message().to_owned()));
                return;
            }
        };
        let mut uploads = Vec::with_capacity(files.len());
        for file in files {
            let Some(name) = file.basename().and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            }) else {
                callback(Err("The selected file has no filename.".into()));
                return;
            };
            let (bytes, _) = match file.load_contents_future().await {
                Ok(contents) => contents,
                Err(_) => {
                    callback(Err(format!("Could not read {name}.")));
                    return;
                }
            };
            let (content_type, _) = gio::content_type_guess(Some(Path::new(&name)), Some(&bytes[..]));
            let content_type = gio::content_type_get_mime_type(&content_type).map_or_else(
                || "application/octet-stream".into(),
                |mime| mime.to_string(),
            );
            uploads.push(UploadedFile {
                name,
                content_type,
                bytes: bytes.to_vec(),
            });
        }
        callback(Ok(uploads));
    });
}

fn configure_filters(dialog: &gtk4::FileDialog, accept: &str) {
    let accepted = gtk4::FileFilter::new();
    accepted.set_name(Some("Accepted files"));
    let mut rules = 0;
    for value in accept.split(',').map(str::trim) {
        if let Some(suffix) = value.strip_prefix('.').filter(|suffix| !suffix.is_empty()) {
            if !suffix
                .chars()
                .any(|ch| matches!(ch, '/' | '\\' | '\0') || ch.is_control())
            {
                accepted.add_suffix(suffix);
                rules += 1;
            }
        } else if is_mime_filter(value) {
            accepted.add_mime_type(value);
            rules += 1;
        }
    }
    if rules == 0 {
        return;
    }
    let all = gtk4::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&accepted);
    filters.append(&all);
    dialog.set_filters(Some(&filters));
    dialog.set_default_filter(Some(&accepted));
}

fn is_mime_filter(value: &str) -> bool {
    let Some((kind, subtype)) = value.split_once('/') else {
        return false;
    };
    let mime_token = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'+-.^_`|~".contains(&byte))
    };
    mime_token(kind)
        && (mime_token(subtype)
            || subtype == "*"
                && ["audio", "image", "video"]
                    .iter()
                    .any(|item| kind.eq_ignore_ascii_case(item)))
}
