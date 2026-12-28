//! Native GTK popups for the browser's painted form controls.

use crate::forms::{SelectOption, UploadedFile};
use crate::webview::WebView;
use donnatella_dom::{NodeId, TemporalInputKind};
use donnatella_layout::box_tree::temporal_format_hint;
use gtk4::{gdk, gio, glib, prelude::*};
use std::{cell::RefCell, path::Path, rc::Rc};

pub(crate) struct DatalistPopup {
    popover: gtk4::Popover,
    list: gtk4::ListBox,
    rows: Vec<gtk4::ListBoxRow>,
}

impl DatalistPopup {
    pub(crate) fn is_popover(&self, popover: &gtk4::Popover) -> bool {
        self.popover == *popover
    }

    pub(crate) fn select(&self, index: Option<usize>) {
        let row = index.and_then(|index| self.rows.get(index));
        self.list.select_row(row);
    }

    pub(crate) fn close(&self) {
        self.popover.popdown();
        if self.popover.parent().is_some() {
            self.popover.unparent();
        }
    }
}

pub(crate) fn show_datalist(
    widget: &WebView,
    x: f64,
    y: f64,
    suggestions: &[crate::datalist::Suggestion],
    callback: impl Fn(usize) + 'static,
    on_key: impl Fn(gdk::Key) + 'static,
    on_close: impl Fn(&gtk4::Popover) + 'static,
    is_current: impl Fn() -> bool + 'static,
) -> Option<DatalistPopup> {
    if suggestions.is_empty() || widget.root().is_none() {
        return None;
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
    scroller.set_max_content_height(240);
    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.set_activate_on_single_click(true);
    let mut rows = Vec::with_capacity(suggestions.len());
    for suggestion in suggestions {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(true);
        let label_text = if suggestion.label.is_empty() || suggestion.label == suggestion.value {
            suggestion.value.clone()
        } else {
            format!("{}    {}", suggestion.value, suggestion.label)
        };
        row.set_child(Some(&option_label(&label_text)));
        list.append(&row);
        rows.push(row);
    }
    let callback = Rc::new(callback);
    let list_for_key = list.downgrade();
    let count = rows.len();
    let callback_for_key = Rc::clone(&callback);
    let is_current = Rc::new(is_current);
    let key_current = Rc::clone(&is_current);
    let key_popover = popover.downgrade();
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| {
        if !key_current() {
            if let Some(popover) = key_popover.upgrade() { popover.popdown(); }
            return glib::Propagation::Stop;
        }
        let Some(list) = list_for_key.upgrade() else { return glib::Propagation::Proceed };
        match key {
            gdk::Key::Down | gdk::Key::Up => {
                let selected = list.selected_row().map(|row| row.index() as usize);
                let next = match (selected, key == gdk::Key::Down) {
                    (None, true) => 0,
                    (None, false) => count - 1,
                    (Some(index), true) => (index + 1) % count,
                    (Some(index), false) => index.checked_sub(1).unwrap_or(count - 1),
                };
                list.select_row(list.row_at_index(next as i32).as_ref());
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if let Some(index) = list.selected_row().map(|row| row.index() as usize) {
                    callback_for_key(index);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
            gdk::Key::Escape | gdk::Key::BackSpace => {
                on_key(key);
                glib::Propagation::Stop
            }
            _ => {
                if key.to_unicode().is_some_and(|ch| !ch.is_control()) {
                    on_key(key);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        }
    });
    list.add_controller(keys);
    let click_popover = popover.downgrade();
    list.connect_row_activated(move |_, row| {
        if !is_current() {
            if let Some(popover) = click_popover.upgrade() { popover.popdown(); }
            return;
        }
        if let Ok(index) = usize::try_from(row.index()) {
            callback(index);
        }
    });
    scroller.set_child(Some(&list));
    popover.set_child(Some(&scroller));
    popover.connect_closed(move |popover| {
        if popover.parent().is_some() {
            popover.unparent();
        }
        on_close(popover);
    });
    popover.popup();
    popover.present();
    list.grab_focus();
    Some(DatalistPopup { popover, list, rows })
}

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

    let focus_row = if multiple {
        let mut group = None;
        let callback = Rc::new(callback);
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        for choice in choices {
            if let Some(heading) = new_option_group_heading(&choice, &mut group) {
                list.append(&heading);
            }
            let item = gtk4::CheckButton::new();
            item.set_child(Some(&select_option_label(&choice)));
            item.set_active(choice.selected);
            item.set_sensitive(!choice.disabled);
            let callback = Rc::clone(&callback);
            item.connect_toggled(move |item| callback(choice.node, item.is_active()));
            list.append(&item);
        }
        scroller.set_child(Some(&list));
        None
    } else {
        let list = gtk4::ListBox::new();
        list.set_activate_on_single_click(true);
        let choices = Rc::new(choices);
        for choice in choices.iter() {
            let row = gtk4::ListBoxRow::new();
            row.set_child(Some(&select_option_label(choice)));
            row.set_activatable(!choice.disabled);
            row.set_sensitive(!choice.disabled);
            list.append(&row);
            if choice.selected {
                list.select_row(Some(&row));
            }
        }
        let grouped_choices = choices.clone();
        list.set_header_func(move |row: &gtk4::ListBoxRow, before: Option<&gtk4::ListBoxRow>| {
            let mut group = before.and_then(|row| grouped_choices.get(row.index() as usize))
                .and_then(|choice| choice.group.as_ref().map(|(node, _)| *node));
            let heading = grouped_choices.get(row.index() as usize)
                .and_then(|choice| new_option_group_heading(choice, &mut group));
            row.set_header(heading.as_ref());
        });
        let enabled: Vec<_> = choices.iter().enumerate()
            .filter_map(|(index, choice)| (!choice.disabled).then_some(index as i32))
            .collect();
        let first_enabled = enabled.first().and_then(|&index| list.row_at_index(index));
        let focus_row = list.selected_row().or(first_enabled);
        let list_for_key = list.downgrade();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, _| {
            if !matches!(key, gdk::Key::Down | gdk::Key::Up) {
                return glib::Propagation::Proceed;
            }
            let Some(list) = list_for_key.upgrade() else { return glib::Propagation::Proceed };
            let selected = list.selected_row()
                .and_then(|row| enabled.iter().position(|&index| index == row.index()));
            let next = if key == gdk::Key::Down {
                selected.map_or(0, |index| index + 1)
            } else {
                selected.map_or(enabled.len().saturating_sub(1), |index| index.saturating_sub(1))
            };
            if let Some(row) = enabled.get(next).and_then(|&index| list.row_at_index(index)) {
                list.select_row(Some(&row));
                row.grab_focus();
            }
            glib::Propagation::Stop
        });
        list.add_controller(keys);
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
        focus_row
    };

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
    if let Some(row) = focus_row {
        row.grab_focus();
    }
}

pub(crate) fn show_temporal_picker(
    widget: &WebView,
    x: f64,
    y: f64,
    kind: TemporalInputKind,
    value: &str,
    choose: impl Fn(String) -> bool + 'static,
) {
    if widget.root().is_none() {
        return;
    }
    let popover = gtk4::Popover::new();
    popover.set_parent(widget);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x.round() as i32, y.round() as i32, 1, 1)));
    let field = gtk4::Entry::new();
    let hint = temporal_format_hint(kind);
    field.set_placeholder_text(Some(hint));
    field.set_activates_default(true);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let now = glib::DateTime::now_local().ok();
    let initial = if value.is_empty() {
        now.as_ref().map(|now| default_temporal_value(kind, now)).unwrap_or_default()
    } else {
        value.to_owned()
    };
    field.set_text(&initial);
    match kind {
        TemporalInputKind::Month => content.append(&month_controls(&field, &initial)),
        TemporalInputKind::Time => content.append(&time_controls(&field, &initial, false)),
        _ => {
            content.append(&calendar_control(&field, &initial, kind));
            if kind == TemporalInputKind::DateTimeLocal {
                content.append(&time_controls(&field, &initial, true));
            }
        }
    }
    let choose = Rc::new(choose);
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    actions.set_halign(gtk4::Align::End);
    let confirm = gtk4::Button::with_label(match kind {
        TemporalInputKind::Date => "Set date",
        TemporalInputKind::Month => "Set month",
        TemporalInputKind::Week => "Set week",
        TemporalInputKind::Time => "Set time",
        TemporalInputKind::DateTimeLocal => "Set date and time",
    });
    confirm.add_css_class("suggested-action");
    let clear = gtk4::Button::with_label("Clear");
    actions.append(&clear);
    actions.append(&confirm);
    let error = gtk4::Label::new(Some(&format!("Enter a valid value in {hint} format.")));
    error.set_visible(false);
    content.append(&field);
    content.append(&error);
    content.append(&actions);
    popover.set_child(Some(&content));
    popover.set_default_widget(Some(&confirm));

    let weak = popover.downgrade();
    let calendar_choice = Rc::clone(&choose);
    let entry = field.clone();
    confirm.connect_clicked(move |_| {
        if calendar_choice(entry.text().to_string()) {
            if let Some(popover) = weak.upgrade() { popover.popdown(); }
        } else {
            error.set_visible(true);
            entry.grab_focus();
        }
    });
    let weak = popover.downgrade();
    clear.connect_clicked(move |_| {
        if choose(String::new()) {
            if let Some(popover) = weak.upgrade() { popover.popdown(); }
        }
    });
    popover.connect_closed(|popover| {
        if popover.parent().is_some() {
            popover.unparent();
        }
    });
    popover.popup();
    field.grab_focus();
    field.select_region(0, -1);
}

fn calendar_date(value: &str) -> Option<glib::DateTime> {
    let (year, rest) = value.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    glib::DateTime::from_utc(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?, 0, 0, 0.0).ok()
}

fn day_text(date: &glib::DateTime) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day_of_month())
}

fn week_text(date: &glib::DateTime) -> String {
    format!("{:04}-W{:02}", date.week_numbering_year(), date.week_of_year())
}

fn datetime_parts(value: &str) -> (&str, &str) {
    value.split_once(['T', ' ']).unwrap_or((value, ""))
}

fn default_temporal_value(kind: TemporalInputKind, now: &glib::DateTime) -> String {
    let time = || format!("{:02}:{:02}", now.hour(), now.minute());
    match kind {
        TemporalInputKind::Date => day_text(now),
        TemporalInputKind::Month => format!("{:04}-{:02}", now.year(), now.month()),
        TemporalInputKind::Week => week_text(now),
        TemporalInputKind::Time => time(),
        TemporalInputKind::DateTimeLocal => format!("{}T{}", day_text(now), time()),
    }
}

fn week_monday(value: &str) -> Option<glib::DateTime> {
    let (year, week) = value.split_once("-W")?;
    let first_thursday_week = glib::DateTime::from_utc(year.parse().ok()?, 1, 4, 0, 0, 0.0).ok()?;
    let monday = first_thursday_week.add_days(1 - first_thursday_week.day_of_week()).ok()?;
    monday.add_weeks(week.parse::<i32>().ok()?.checked_sub(1)?).ok()
}

fn calendar_control(field: &gtk4::Entry, initial: &str, kind: TemporalInputKind) -> gtk4::Calendar {
    let calendar = gtk4::Calendar::new();
    let date = if kind == TemporalInputKind::Week {
        calendar.set_show_week_numbers(true);
        week_monday(initial)
    } else {
        calendar_date(datetime_parts(initial).0)
    };
    if let Some(date) = date {
        calendar.set_date(&date);
    }
    let field = field.downgrade();
    calendar.connect_day_selected(move |calendar| {
        let Some(field) = field.upgrade() else { return };
        let date = calendar.date();
        let selected = match kind {
            TemporalInputKind::Week => week_text(&date),
            TemporalInputKind::DateTimeLocal => {
                let value = field.text();
                let time = datetime_parts(&value).1;
                let time = if time.is_empty() { "00:00" } else { time };
                format!("{}T{time}", day_text(&date))
            }
            _ => day_text(&date),
        };
        field.set_text(&selected);
    });
    calendar
}

fn month_controls(field: &gtk4::Entry, initial: &str) -> gtk4::Box {
    let names = (1..=12).map(|month| {
        glib::DateTime::from_utc(2000, month, 1, 0, 0, 0.0)
            .and_then(|date| date.format("%B"))
            .map(|name| name.to_string())
            .unwrap_or_else(|_| month.to_string())
    }).collect::<Vec<_>>();
    let names = names.iter().map(String::as_str).collect::<Vec<_>>();
    let months = gtk4::DropDown::from_strings(&names);
    let year = gtk4::SpinButton::with_range(1.0, 999_999.0, 1.0);
    if let Some((initial_year, initial_month)) = initial.split_once('-') {
        year.set_value(initial_year.parse().unwrap_or(1.0));
        months.set_selected(initial_month.parse::<u32>().unwrap_or(1).clamp(1, 12) - 1);
    }
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let year_label = gtk4::Label::new(Some("Year"));
    row.append(&months);
    row.append(&year_label);
    row.append(&year);
    let (field, month_ref, year_ref) = (field.downgrade(), months.downgrade(), year.downgrade());
    let update = Rc::new(move || {
        let (Some(field), Some(month), Some(year)) = (field.upgrade(), month_ref.upgrade(), year_ref.upgrade()) else {
            return;
        };
        field.set_text(&format!("{:04}-{:02}", year.value_as_int(), month.selected() + 1));
    });
    let update_month = Rc::clone(&update);
    months.connect_selected_notify(move |_| update_month());
    year.connect_value_changed(move |_| update());
    row
}

fn time_controls(field: &gtk4::Entry, initial: &str, datetime: bool) -> gtk4::Box {
    let (date, time) = if datetime { datetime_parts(initial) } else { ("", initial) };
    let date = date.to_owned();
    let controls = [
        gtk4::SpinButton::with_range(0.0, 23.0, 1.0),
        gtk4::SpinButton::with_range(0.0, 59.0, 1.0),
        gtk4::SpinButton::with_range(0.0, 59.999, 1.0),
    ];
    controls[2].set_digits(3);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    for ((control, label), part) in controls.iter().zip(["Hour", "Minute", "Second"])
        .zip(time.split(':').chain(std::iter::repeat("0")))
    {
        control.set_value(part.parse().unwrap_or(0.0));
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        column.append(&gtk4::Label::new(Some(label)));
        column.append(control);
        row.append(&column);
    }
    let [hour, minute, second] = controls.each_ref().map(|control| control.downgrade());
    let field = field.downgrade();
    let update = Rc::new(move || {
        let (Some(field), Some(hour), Some(minute), Some(second)) =
            (field.upgrade(), hour.upgrade(), minute.upgrade(), second.upgrade()) else { return };
        let mut time = format!("{:02}:{:02}", hour.value_as_int(), minute.value_as_int());
        let millis = (second.value() * 1000.0).round() as u32;
        if millis > 0 {
            time.push_str(&format!(":{:02}", millis / 1000));
            if millis % 1000 != 0 {
                time.push_str(format!(".{:03}", millis % 1000).trim_end_matches('0'));
            }
        }
        if datetime {
            let current = field.text();
            let (current_date, _) = datetime_parts(&current);
            let current_date = if current_date.is_empty() { &date } else { current_date };
            field.set_text(&format!("{current_date}T{time}"));
        } else {
            field.set_text(&time);
        }
    });
    for control in controls {
        let update = Rc::clone(&update);
        control.connect_value_changed(move |_| update());
    }
    row
}

fn select_option_label(choice: &SelectOption) -> gtk4::Label {
    let label = option_label(&choice.label);
    if choice.group.is_some() {
        label.set_margin_start(label.margin_start() + 12);
    }
    label
}

fn new_option_group_heading(choice: &SelectOption, previous: &mut Option<NodeId>) -> Option<gtk4::Label> {
    let current = choice.group.as_ref().map(|(node, _)| *node);
    let old = std::mem::replace(previous, current);
    let (_, label) = choice.group.as_ref()?;
    if current == old || label.is_empty() {
        return None;
    }
    let heading = option_label(label);
    heading.add_css_class("heading");
    Some(heading)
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
                Err(error) => {
                    callback(Err(format!("Could not read {name}. {}", error.message())));
                    return;
                }
            };
            let (content_type, _) = gio::content_type_guess(Some(Path::new(&name)), Some(&bytes[..]));
            let content_type = gio::content_type_get_mime_type(&content_type).map_or_else(
                || "application/octet-stream".into(),
                |mime| mime.to_string(),
            );
            let last_modified = file.query_info_future(
                "time::modified,time::modified-usec",
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            ).await.ok()
                .and_then(|info| info.modification_date_time())
                .map_or_else(|| glib::real_time() / 1000, |date| {
                    date.to_unix() * 1000 + i64::from(date.microsecond()) / 1000
                });
            uploads.push(UploadedFile {
                name,
                content_type,
                bytes: std::sync::Arc::from(&bytes[..]),
                last_modified,
            });
        }
        callback(Ok(uploads));
    });
}

pub(crate) fn choose_color(
    widget: &WebView,
    initial: donnatella_css::Color,
    alpha: bool,
    callback: impl FnOnce(donnatella_css::Color) + 'static,
) {
    let Some(parent) = widget.root().and_downcast::<gtk4::Window>() else { return };
    let dialog = gtk4::ColorDialog::builder().title("Choose color").with_alpha(alpha).modal(true).build();
    let initial = gdk::RGBA::new(
        f32::from(initial.r) / 255.0,
        f32::from(initial.g) / 255.0,
        f32::from(initial.b) / 255.0,
        initial.a as f32,
    );
    dialog.choose_rgba(Some(&parent), Some(&initial), gio::Cancellable::NONE, move |result| {
        let Ok(color) = result else { return };
        if color == initial {
            return;
        }
        let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        callback(donnatella_css::Color {
            r: channel(color.red()),
            g: channel(color.green()),
            b: channel(color.blue()),
            a: f64::from(color.alpha()),
        });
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

/// Show the browser's validation feedback beside the invalid control.
pub(crate) fn show_validation(widget: &WebView, x: f64, y: f64, message: &str) {
    let popover = gtk4::Popover::new();
    popover.set_parent(widget);
    popover.set_autohide(true);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x.round() as i32, y.round() as i32, 1, 1)));
    let label = gtk4::Label::new(Some(message));
    label.set_wrap(true);
    label.set_max_width_chars(48);
    popover.set_child(Some(&label));
    popover.connect_closed(|popover| {
        if popover.parent().is_some() { popover.unparent(); }
    });
    popover.popup();
    popover.present();
}
