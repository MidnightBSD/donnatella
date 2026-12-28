use std::{rc::Rc, time::Instant};

use boa_engine::JsResult;
use donnatella_dom::{AccessKeyCommand, NodeId};

use crate::bindings::{ActivationTargets, ElCap};
use crate::{JsEngine, PointerClick, UiEvent, focus};

impl JsEngine {
    /// Run the access-key command in this browsing context after a native key press.
    pub fn activate_access_key(&mut self, key: char, input_time: Instant) -> bool {
        if !self.host.has_browsing_context.get() {
            return false;
        }
        let command = self.host.doc.borrow().access_key_target(key);
        let Some(command) = command else { return false };
        self.notify_user_activation(input_time);
        let result = match command {
            AccessKeyCommand::Activate(node) => self.run_access_key_command(node),
            AccessKeyCommand::Focus(node) => focus::focus_element(&self.host, node, &mut self.ctx)
                .and_then(|()| self.ctx.run_jobs()),
        };
        if let Err(error) = result {
            self.report_error(&error);
        }
        true
    }

    fn run_access_key_command(&mut self, node: NodeId) -> JsResult<()> {
        let select = self.host.doc.borrow().access_key_option_owner(node);
        if let Some(select) = select {
            return self.activate_option_access_key(select, node);
        }

        let focus_first = !self.host.doc.borrow().has_access_key_click_action(node);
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
