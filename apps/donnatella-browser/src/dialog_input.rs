use std::cell::RefCell;
use std::rc::Rc;

use donnatella_dom::{DialogCloseMode, Document, NodeId};

use crate::{PageCmd, PageState, rerender_page, with_document};

#[derive(Clone, Copy)]
pub(crate) enum CloseRequest {
    Escape,
    OutsideClick,
}

impl CloseRequest {
    pub(crate) fn allowed(self, doc: &Document, dialog: NodeId) -> bool {
        if doc.top_open_dialog() != Some(dialog) {
            return false;
        }
        match self {
            Self::Escape => doc.dialog_close_mode(dialog) != DialogCloseMode::None,
            Self::OutsideClick => doc.dialog_close_mode(dialog) == DialogCloseMode::Any,
        }
    }
}

pub(crate) struct PointerDown {
    navigation: u64,
    ancestor: Option<NodeId>,
    dialog: NodeId,
}

pub(crate) struct PopoverPointerDown {
    navigation: u64,
    boundary: Option<NodeId>,
    top: NodeId,
}

fn popover_boundary(doc: &Document, hit: Option<NodeId>) -> Option<NodeId> {
    hit.filter(|&node| doc.is_live_node(node)).and_then(|node| doc.popover_ancestor_for_target(node))
}

fn hit(page: &Rc<RefCell<PageState>>, x: f64, y: f64) -> Option<NodeId> {
    let state = page.borrow();
    let tree = state.tree.lock().unwrap();
    donnatella_layout::hit_test_visible_overflow(&tree.as_ref()?.root, x, y)
}

fn dialog_ancestor(doc: &Document, hit: Option<NodeId>) -> Option<NodeId> {
    let hit = hit.filter(|&node| (node as usize) < doc.node_count() && doc.dialog_allows_interaction(node));
    std::iter::successors(hit, |&node| doc.parent(node))
        .find(|&node| doc.is_html_element(node, "dialog") && doc.has_attribute(node, "open"))
}

/// Remember which open dialog received the press. A modal's backdrop is
/// outside the dialog and does not activate the content behind it.
pub(crate) fn press(page: &Rc<RefCell<PageState>>, x: f64, y: f64) -> bool {
    {
        let mut state = page.borrow_mut();
        state.dialog_pointer_down = None;
        state.popover_pointer_down = None;
    }
    let hit = hit(page, x, y);
    let navigation = page.borrow().navigation_seq;
    let snapshot = with_document(page, |doc| {
        let inert = doc.active_modal_dialog().is_some()
            && hit.is_none_or(|node| (node as usize) >= doc.node_count() || !doc.dialog_allows_interaction(node));
        let down = doc.top_open_dialog().filter(|&id| CloseRequest::OutsideClick.allowed(doc, id)).map(|dialog| {
            PointerDown { navigation, ancestor: dialog_ancestor(doc, hit), dialog }
        });
        let popover = doc.top_dismissible_popover().map(|top| PopoverPointerDown {
            navigation, boundary: popover_boundary(doc, hit), top,
        });
        (inert, down, popover)
    });
    if let Some((inert, down, popover)) = snapshot {
        let mut state = page.borrow_mut();
        state.dialog_pointer_down = down;
        state.popover_pointer_down = popover;
        inert
    } else {
        false
    }
}

pub(crate) fn release(page: &Rc<RefCell<PageState>>, x: f64, y: f64) {
    let popover = page.borrow_mut().popover_pointer_down.take();
    if let Some(down) = popover.filter(|down| down.navigation == page.borrow().navigation_seq && down.boundary != Some(down.top)) {
        let hit = hit(page, x, y);
        if with_document(page, |doc| popover_boundary(doc, hit) == down.boundary).unwrap_or(false) {
            send(page, PageCmd::DismissPopovers { hit, top: down.top });
        }
    }
    let Some(down) = page.borrow_mut().dialog_pointer_down.take() else { return };
    if page.borrow().navigation_seq != down.navigation || down.ancestor == Some(down.dialog) {
        return;
    }
    let hit = hit(page, x, y);
    if with_document(page, |doc| dialog_ancestor(doc, hit) == down.ancestor).unwrap_or(false) {
        request(page, down.dialog, CloseRequest::OutsideClick);
    }
}

pub(crate) fn escape(page: &Rc<RefCell<PageState>>) -> bool {
    let popover = with_document(page, |doc| {
        let popover = doc.top_dismissible_popover()?;
        doc.top_layer().iter().rev().find(|&&node| node == popover || doc.is_modal_dialog(node))
            .filter(|&&node| node == popover).copied()
    }).flatten();
    if popover.is_some_and(|node| send(page, PageCmd::ClosePopover(node))) {
        return true;
    }
    let Some(dialog) = with_document(page, |doc| doc.top_open_dialog()).flatten() else { return false };
    request(page, dialog, CloseRequest::Escape)
}

fn send(page: &Rc<RefCell<PageState>>, cmd: PageCmd) -> bool {
    let state = page.borrow();
    state.live.as_ref().is_some_and(|live| live.navigation == state.navigation_seq
        && live.sender.send(cmd).is_ok())
}

fn request(page: &Rc<RefCell<PageState>>, dialog: NodeId, reason: CloseRequest) -> bool {
    let Some((allowed, modal)) = with_document(page, |doc| {
        (reason.allowed(doc, dialog), doc.is_modal_dialog(dialog))
    }) else { return false };
    if !allowed {
        return modal;
    }
    let sent = send(page, PageCmd::RequestDialogClose(dialog, reason));
    if !sent && with_document(page, |doc| page.borrow_mut().forms.close_dialog(doc, dialog, None)).unwrap_or(false) {
        rerender_page(page);
    }
    true
}
