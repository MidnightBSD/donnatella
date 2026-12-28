use std::{cell::RefCell, rc::Rc};

use gtk4::prelude::*;

use crate::{PageCmd, PageState};

#[derive(Clone, Default)]
pub(crate) struct StyleSets {
    titles: Vec<String>,
    selected: Option<String>,
}

impl StyleSets {
    pub(crate) fn current(engine: &donnatella_js::JsEngine) -> Self {
        Self {
            titles: engine.stylesheet_set_titles(),
            selected: engine.host.doc.borrow().selected_stylesheet_set().map(str::to_owned),
        }
    }
}

fn can_choose(page: &PageState) -> bool {
    (!page.style_sets.titles.is_empty() || page.style_sets.selected.is_some())
        && !page.loading_document
        && page.live.as_ref().is_some_and(|live| live.navigation == page.navigation_seq)
}

pub(crate) fn menu_item(
    parent: &gtk4::Popover,
    current_page: impl Fn() -> Option<Rc<RefCell<PageState>>> + 'static,
) -> gtk4::MenuButton {
    let menu = gtk4::MenuButton::builder().label("Page style").build();
    let popover = gtk4::Popover::new();
    popover.set_position(gtk4::PositionType::Left);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(320)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .child(&list)
        .build();
    popover.set_child(Some(&scroller));
    menu.set_popover(Some(&popover));

    let current_page = Rc::new(current_page);
    parent.connect_show({
        let menu = menu.downgrade();
        let current_page = current_page.clone();
        move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.set_sensitive(current_page().is_some_and(|page| can_choose(&page.borrow())));
            }
        }
    });
    let parent = parent.downgrade();
    popover.connect_show(move |popover| {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        let Some(page) = current_page().filter(|page| can_choose(&page.borrow())) else { return };
        let (sets, navigation) = {
            let page = page.borrow();
            (page.style_sets.clone(), page.navigation_seq)
        };
        let default = gtk4::CheckButton::with_label("Page default");
        default.set_active(sets.selected.is_none());
        list.append(&default);
        let mut choices = vec![(default.clone(), None)];
        for title in sets.titles {
            let button = gtk4::CheckButton::with_label(&title);
            button.set_group(Some(&default));
            button.set_active(sets.selected.as_deref() == Some(title.as_str()));
            list.append(&button);
            choices.push((button, Some(title)));
        }
        for (button, title) in choices {
            let parent = parent.clone();
            let popover = popover.downgrade();
            let page = Rc::downgrade(&page);
            let current_page = current_page.clone();
            button.connect_toggled(move |button| {
                if !button.is_active() {
                    return;
                }
                if let Some(page) = page.upgrade().filter(|page| {
                    current_page().is_some_and(|current| Rc::ptr_eq(&current, page))
                }) {
                    let page = page.borrow();
                    if page.navigation_seq == navigation && can_choose(&page) {
                        if let Some(live) = &page.live {
                            let _ = live.sender.send(PageCmd::SelectStylesheetSet(title.clone()));
                        }
                    }
                }
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                if let Some(parent) = parent.upgrade() {
                    parent.popdown();
                }
            });
        }
    });
    menu
}
