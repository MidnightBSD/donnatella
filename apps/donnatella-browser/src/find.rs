//! Find in page: the bar under the page (Ctrl+F), which marks every place a
//! phrase is shown in the current tab and steps through them.
//!
//! The search is `donnatella_layout::find_text` over the tab's latest box
//! tree, so it finds what is painted. The marks are drawn by the web view on
//! top of the page's picture; nothing is rendered again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use donnatella_layout::TextMatch;
use gtk4::prelude::*;
use gtk4::{glib, Notebook};

use crate::{current_tab, Tab};

pub(crate) struct FindBar {
    bar: gtk4::Box,
    entry: gtk4::Entry,
    count: gtk4::Label,
    match_case: gtk4::CheckButton,
    tabs: Rc<RefCell<Vec<Tab>>>,
    notebook: Notebook,
    matches: RefCell<Vec<TextMatch>>,
    /// The match that is stepped to, an index into `matches`.
    current: Cell<usize>,
    /// The tab the matches belong to.
    tab: Cell<Option<usize>>,
}

/// Where a new search starts, and whether the page moves to show the match.
#[derive(Clone, Copy, PartialEq)]
enum Search {
    /// The phrase changed: take the first match at or below the top of the view.
    New,
    /// The page was painted again: stay on the same match and do not scroll.
    Repaint,
}

/// The match to start on: the first whose top is at or below `top`, else the first.
fn first_from(matches: &[TextMatch], top: f64) -> usize {
    matches.iter().position(|found| found.rects.first().is_some_and(|rect| rect[1] + rect[3] > top)).unwrap_or(0)
}

/// The match `step` places on from `current`, going round at the ends.
fn stepped(current: usize, count: usize, forward: bool) -> usize {
    if count == 0 {
        0
    } else if forward {
        (current + 1) % count
    } else {
        (current + count - 1) % count
    }
}

/// What the bar says about `count` matches with `current` (from 0) selected.
fn summary(current: usize, count: usize) -> String {
    match count {
        0 => "No matches".into(),
        count => format!("{} of {count}", current + 1),
    }
}

/// Where a scroll position must move to so that `from..from + size` is in
/// the `page` long view at `value`, or `None` when it already is. A match is
/// placed a third of the way down, with the lines before it in view.
fn scroll_target(value: f64, page: f64, upper: f64, from: f64, size: f64) -> Option<f64> {
    if page <= 0.0 || (from >= value && from + size <= value + page) {
        return None;
    }
    Some((from - (page - size).max(0.0) / 3.0).clamp(0.0, (upper - page).max(0.0)))
}

impl FindBar {
    pub(crate) fn new(tabs: &Rc<RefCell<Vec<Tab>>>, notebook: &Notebook) -> Rc<Self> {
        let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        bar.set_margin_start(8);
        bar.set_margin_end(8);
        bar.set_margin_top(4);
        bar.set_margin_bottom(4);
        bar.set_visible(false);

        let entry = gtk4::Entry::new();
        entry.set_placeholder_text(Some("Find in page"));
        entry.set_width_chars(28);
        entry.set_primary_icon_name(Some("edit-find-symbolic"));
        let previous = gtk4::Button::with_label("▲");
        previous.set_tooltip_text(Some("Previous match (Shift+Enter)"));
        let next = gtk4::Button::with_label("▼");
        next.set_tooltip_text(Some("Next match (Enter)"));
        let match_case = gtk4::CheckButton::with_label("Match case");
        let count = gtk4::Label::new(None);
        count.set_xalign(0.0);
        count.set_hexpand(true);
        let close = gtk4::Button::with_label("✕");
        close.set_has_frame(false);
        close.set_tooltip_text(Some("Close (Escape)"));
        for widget in [
            entry.upcast_ref::<gtk4::Widget>(), previous.upcast_ref(), next.upcast_ref(),
            match_case.upcast_ref(), count.upcast_ref(), close.upcast_ref(),
        ] {
            bar.append(widget);
        }

        let find = Rc::new(Self {
            bar,
            entry,
            count,
            match_case,
            tabs: tabs.clone(),
            notebook: notebook.clone(),
            matches: RefCell::new(Vec::new()),
            current: Cell::new(0),
            tab: Cell::new(None),
        });

        let weak = Rc::downgrade(&find);
        find.entry.connect_changed({
            let weak = weak.clone();
            move |_| if let Some(find) = weak.upgrade() { find.search(Search::New) }
        });
        find.match_case.connect_toggled({
            let weak = weak.clone();
            move |_| if let Some(find) = weak.upgrade() { find.search(Search::New) }
        });
        find.entry.connect_activate({
            let weak = weak.clone();
            move |_| if let Some(find) = weak.upgrade() { find.step(true) }
        });
        next.connect_clicked({
            let weak = weak.clone();
            move |_| if let Some(find) = weak.upgrade() { find.step(true) }
        });
        previous.connect_clicked({
            let weak = weak.clone();
            move |_| if let Some(find) = weak.upgrade() { find.step(false) }
        });
        close.connect_clicked({
            let weak = weak.clone();
            move |_| if let Some(find) = weak.upgrade() { find.close() }
        });
        // Shift+Enter does not activate an entry, and Escape closes the bar
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(find) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gtk4::gdk::Key::Escape => find.close(),
                gtk4::gdk::Key::Return | gtk4::gdk::Key::KP_Enter
                    if mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK) => find.step(false),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        find.entry.add_controller(keys);
        find
    }

    pub(crate) fn widget(&self) -> &gtk4::Box {
        &self.bar
    }

    pub(crate) fn is_open(&self) -> bool {
        self.bar.is_visible()
    }

    /// Show the bar with its text selected, ready to be typed over.
    pub(crate) fn open(&self) {
        self.bar.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.search(Search::New);
    }

    pub(crate) fn close(&self) {
        if !self.is_open() {
            return;
        }
        self.bar.set_visible(false);
        self.matches.borrow_mut().clear();
        self.tab.set(None);
        for tab in self.tabs.borrow().iter() {
            tab.webview.set_find_marks(Vec::new(), Vec::new());
        }
        if let Some(tab) = current_tab(&self.tabs, &self.notebook) {
            tab.webview.grab_focus();
        }
    }

    /// Go to the next or the previous match, going round at the ends.
    pub(crate) fn step(&self, forward: bool) {
        if !self.is_open() {
            return self.open();
        }
        let count = self.matches.borrow().len();
        if count == 0 {
            return;
        }
        self.current.set(stepped(self.current.get(), count, forward));
        self.show(true);
    }

    /// A tab was painted again: its text may have moved or changed.
    pub(crate) fn repainted(&self, tab_id: usize) {
        if self.is_open() && self.tab.get() == Some(tab_id) {
            self.search(Search::Repaint);
        }
    }

    /// Another tab is on show: the marks follow it.
    pub(crate) fn tab_switched(&self) {
        if self.is_open() {
            self.search(Search::New);
        }
    }

    fn search(&self, search: Search) {
        let Some(tab) = current_tab(&self.tabs, &self.notebook) else { return };
        for other in self.tabs.borrow().iter().filter(|other| other.id != tab.id) {
            other.webview.set_find_marks(Vec::new(), Vec::new());
        }
        let query = self.entry.text();
        let tree = tab.page.borrow().tree.lock().unwrap().clone();
        let matches = match tree {
            Some(tree) if !query.is_empty() => donnatella_layout::find_text(
                &tree.root, &query, self.match_case.is_active(), &donnatella_render::PangoMetrics::new(),
            ),
            _ => Vec::new(),
        };
        let same_tab = self.tab.replace(Some(tab.id)) == Some(tab.id);
        let current = if search == Search::Repaint && same_tab {
            self.current.get().min(matches.len().saturating_sub(1))
        } else {
            let top = tab.page.borrow().viewport.upgrade().map_or(0.0, |view| view.vadjustment().value());
            first_from(&matches, top)
        };
        self.current.set(current);
        *self.matches.borrow_mut() = matches;
        self.show(search == Search::New);
    }

    /// Draw the marks and say how many there are; `reveal` scrolls to the
    /// current one.
    fn show(&self, reveal: bool) {
        let Some(tab) = current_tab(&self.tabs, &self.notebook) else { return };
        let matches = self.matches.borrow();
        let current = self.current.get();
        let mut others = Vec::new();
        let mut selected = Vec::new();
        for (index, found) in matches.iter().enumerate() {
            if index == current { &mut selected } else { &mut others }.extend(found.rects.iter().copied());
        }
        if reveal {
            if let (Some(rect), Some(view)) = (selected.first(), tab.page.borrow().viewport.upgrade()) {
                for (adjustment, from, size) in [(view.vadjustment(), rect[1], rect[3]), (view.hadjustment(), rect[0], rect[2])] {
                    let target = scroll_target(adjustment.value(), adjustment.page_size(), adjustment.upper(), from, size);
                    if let Some(target) = target {
                        adjustment.set_value(target);
                    }
                }
            }
        }
        tab.webview.set_find_marks(others, selected);
        let empty = self.entry.text().is_empty();
        self.count.set_text(&if empty { String::new() } else { summary(current, matches.len()) });
        if matches.is_empty() && !empty {
            self.entry.add_css_class("error");
        } else {
            self.entry.remove_css_class("error");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(top: f64) -> TextMatch {
        TextMatch { rects: vec![[0.0, top, 10.0, 20.0]] }
    }

    #[test]
    fn a_new_search_starts_at_the_first_match_in_view() {
        let matches = [at(0.0), at(100.0), at(500.0)];
        assert_eq!(first_from(&matches, 0.0), 0);
        // the match at 100..120 is still partly in view at 110
        assert_eq!(first_from(&matches, 110.0), 1);
        assert_eq!(first_from(&matches, 130.0), 2);
        // nothing below: start again from the top
        assert_eq!(first_from(&matches, 900.0), 0);
        assert_eq!(first_from(&[], 0.0), 0);
    }

    #[test]
    fn stepping_goes_round_at_the_ends() {
        assert_eq!(stepped(0, 3, true), 1);
        assert_eq!(stepped(2, 3, true), 0);
        assert_eq!(stepped(0, 3, false), 2);
        assert_eq!(stepped(0, 1, false), 0);
        assert_eq!(stepped(0, 0, true), 0);
    }

    #[test]
    fn the_summary_counts_from_one() {
        assert_eq!(summary(0, 0), "No matches");
        assert_eq!(summary(0, 1), "1 of 1");
        assert_eq!(summary(4, 12), "5 of 12");
    }

    #[test]
    fn the_page_scrolls_only_when_the_match_is_out_of_view() {
        // a 600px view of a 3000px page
        assert_eq!(scroll_target(0.0, 600.0, 3000.0, 100.0, 20.0), None);
        assert_eq!(scroll_target(0.0, 600.0, 3000.0, 580.0, 20.0), None);
        // partly below the view
        assert!(scroll_target(0.0, 600.0, 3000.0, 590.0, 20.0).is_some());
        // a third of the way down
        let target = scroll_target(0.0, 600.0, 3000.0, 1500.0, 20.0).unwrap();
        assert!((1500.0 - target - 580.0 / 3.0).abs() < 0.01, "{target}");
        // above the view, and never past either end
        assert_eq!(scroll_target(900.0, 600.0, 3000.0, 10.0, 20.0), Some(0.0));
        assert_eq!(scroll_target(0.0, 600.0, 3000.0, 2990.0, 10.0), Some(2400.0));
        assert_eq!(scroll_target(0.0, 0.0, 3000.0, 2990.0, 10.0), None);
    }
}
