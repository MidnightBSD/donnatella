//! Runtime state for the in-page customizable single-select picker.

use std::rc::Rc;

use boa_engine::{Context, JsResult};
use donnatella_css::PseudoElement;
use donnatella_dom::NodeId;

use crate::{JsEngine, UiEvent, focus, host::DomHost};

pub(crate) fn supports(host: &DomHost, select: NodeId) -> bool {
    host.element_box(select)
        .is_some_and(|element| element.custom_select_picker)
}

pub(crate) fn show(host: &Rc<DomHost>, select: NodeId, ctx: &mut Context) -> JsResult<bool> {
    if !supports(host, select) {
        return Ok(false);
    }
    if host.doc.borrow().open_select_picker() == Some(select) {
        return Ok(true);
    }
    if !host.doc.borrow_mut().show_select_picker(select) {
        return Ok(false);
    }
    // Picker descendants are laid out only after opening.
    host.mark_dirty();
    let target = focus::native_focus_target(host, select);
    if target == select {
        focus::change_focus(host, Some(select), ctx)?;
    } else {
        focus::focus_listbox_option(host, target, ctx)?;
    }
    Ok(true)
}

pub(crate) fn hide(host: &Rc<DomHost>, restore: bool, ctx: &mut Context) -> JsResult<bool> {
    let Some(select) = host.doc.borrow_mut().hide_select_picker() else {
        return Ok(false);
    };
    host.mark_dirty();
    if restore {
        let eligible = {
            let doc = host.doc.borrow();
            doc.focus_allowed(select) && !doc.form_control_disabled(select)
        };
        focus::change_focus(host, eligible.then_some(select), ctx)?;
    }
    Ok(true)
}

impl JsEngine {
    pub fn has_custom_select_picker(&self, select: NodeId) -> bool {
        supports(&self.host, select)
    }

    pub fn show_custom_select_picker(&mut self, select: NodeId) -> JsResult<bool> {
        let opened = show(&self.host, select, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(opened)
    }

    pub fn hide_custom_select_picker(&mut self, restore_focus: bool) -> JsResult<bool> {
        let closed = hide(&self.host, restore_focus, &mut self.ctx)?;
        self.ctx.run_jobs()?;
        Ok(closed)
    }

    pub fn select_picker_contains_point(&self, select: NodeId, [x, y]: [i32; 2]) -> bool {
        use donnatella_dom::DOCUMENT_NODE;
        self.host.element_boxes();
        let panel = self
            .host
            .geometry
            .borrow()
            .pseudo_boxes
            .get(&(select, PseudoElement::SelectPicker))
            .copied();
        let [left, top] = self.host.scroll_position(DOCUMENT_NODE);
        let (x, y) = (f64::from(x) + left, f64::from(y) + top);
        panel.is_some_and(|panel| {
            x >= panel.x && x < panel.x + panel.width && y >= panel.y && y < panel.y + panel.height
        })
    }

    /// Commit a rendered, enabled option. Picking the current option simply
    /// closes the picker and restores focus to the select.
    pub fn pick_custom_select_option(&mut self, select: NodeId, option: NodeId) -> JsResult<bool> {
        if self.host.doc.borrow().open_select_picker() != Some(select)
            || !self
                .listbox_options(select)
                .is_some_and(|options| options.contains(&option))
        {
            return Ok(false);
        }
        let changed = {
            let mut doc = self.host.doc.borrow_mut();
            let changed = !doc.option_selected(option);
            if changed {
                doc.set_option_selected(option, true);
            }
            changed
        };
        self.hide_custom_select_picker(true)?;
        if changed {
            self.dispatch_ui_event(select, UiEvent::notification("input"))?;
            self.dispatch_ui_event(select, UiEvent::notification("change"))?;
        }
        Ok(true)
    }
}
