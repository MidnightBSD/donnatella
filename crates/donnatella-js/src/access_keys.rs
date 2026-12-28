use std::{rc::Rc, time::Instant};

use boa_engine::JsResult;
use donnatella_dom::NodeId;

use crate::bindings::{ActivationTargets, ElCap};
use crate::{JsEngine, PointerClick, UiEvent, focus};

impl JsEngine {
    /// Run the access-key command in this browsing context after a native key press.
    pub fn activate_access_key(&mut self, key: char, input_time: Instant) -> bool {
        if !self.host.has_browsing_context.get() {
            return false;
        }
        let target = self.host.doc.borrow().access_key_target(key);
        let Some(node) = target else { return false };
        self.notify_user_activation(input_time);
        if let Err(error) = self.run_access_key_command(node) {
            self.report_error(&error);
        }
        true
    }

    fn run_access_key_command(&mut self, node: NodeId) -> JsResult<()> {
        let select = {
            let doc = self.host.doc.borrow();
            (doc.is_html_element(node, "option") && doc.content_attribute(node, "value") != Some(""))
                .then(|| doc.option_select(node)).flatten()
        };
        if let Some(select) = select {
            return self.activate_option_access_key(select, node);
        }

        let focus_first = {
            let doc = self.host.doc.borrow();
            !(doc.is_html_element(node, "a") && doc.has_attribute(node, "href")
                || doc.is_html_element(node, "button")
                || ["submit", "reset", "image", "button", "radio", "checkbox"]
                    .into_iter().any(|kind| doc.is_input_type(node, kind)))
        };
        let cap = ElCap::new(self.host.clone(), node);
        if focus_first {
            focus::focus_element(&self.host, node, &mut self.ctx)?;
        }
        let cap = cap.current();
        if !Rc::ptr_eq(&self.host, &cap.host) || !self.host.doc.borrow().focus_allowed(cap.node) {
            return Ok(());
        }
        let node = cap.node;
        let label = self.host.doc.borrow().label_click_target(node);
        let targets = ActivationTargets::of(&cap, true);
        let click = self.dispatch_native_click(node, PointerClick::default())?;
        if click.allowed {
            if let Some(control) = click.label_control {
                let control = ElCap::new(self.host.clone(), control);
                ActivationTargets::of(&control, true).activate(&control, &mut self.ctx)?;
            } else if label.is_none() {
                targets.activate(&cap, &mut self.ctx)?;
            }
        }
        self.ctx.run_jobs()
    }

    fn activate_option_access_key(&mut self, select: NodeId, option: NodeId) -> JsResult<()> {
        let changed = {
            let mut doc = self.host.doc.borrow_mut();
            let was_selected = doc.option_selected(option);
            let selected = !doc.has_attribute(select, "multiple") || !was_selected;
            // Even picking an already selected option makes its selection dirty.
            doc.set_option_selected(option, selected);
            selected != was_selected
        };
        self.host.mark_dirty();
        if changed {
            self.dispatch_ui_event(select, UiEvent::notification("input"))?;
            self.dispatch_ui_event(select, UiEvent::notification("change"))?;
        }
        Ok(())
    }
}
