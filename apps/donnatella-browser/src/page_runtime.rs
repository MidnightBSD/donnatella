//! The long-lived side of a page. A thread per page owns its script engine and
//! live document; the UI sends it renders and the user's actions.

use std::collections::{HashMap, HashSet};

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, UiEvent};

use crate::form_state::{hit_control, node_path, path_to_node, FormState, NodePath};
use crate::forms::{default_submitter, form_owner, is_disabled, is_submit_button, options};

/// What the user did, so the default action can follow the page's handlers.
#[derive(Debug, Clone)]
pub(crate) enum Activation {
    Click { hit: NodeId, x: f64, y: f64 },
    Keyboard { path: NodePath },
    ImplicitSubmit { path: NodePath },
}

/// Report an activation to the page. Returns whether its default was canceled.
pub(crate) fn activate(engine: &mut JsEngine, activation: &Activation) -> bool {
    let (target, button, form) = {
        let doc = engine.host.doc.borrow();
        match activation {
            Activation::Click { hit, .. } => {
                let control = hit_control(&doc, *hit);
                if control.is_some_and(|control| is_disabled(&doc, control)) {
                    return false;
                }
                let button = control.filter(|&control| is_submit_button(&doc, control));
                (Some(*hit), None, button.and_then(|button| form_owner(&doc, button)))
            }
            Activation::Keyboard { path } => {
                let node = path_to_node(&doc, path).filter(|&node| !is_disabled(&doc, node));
                let button = node.filter(|&node| is_submit_button(&doc, node));
                (node, None, button.and_then(|button| form_owner(&doc, button)))
            }
            Activation::ImplicitSubmit { path } => {
                let form = path_to_node(&doc, path).and_then(|node| form_owner(&doc, node));
                let button = form.and_then(|form| default_submitter(&doc, form));
                if button.is_some_and(|button| is_disabled(&doc, button)) {
                    return false;
                }
                (None, button, form)
            }
        }
    };
    let mut send = |node, kind| {
        engine.dispatch_ui_event(node, UiEvent::cancelable(kind)).unwrap_or(false)
    };
    // Enter in a field clicks the form's default button first
    if target.or(button).is_some_and(|node| send(node, "click")) {
        return true;
    }
    form.is_some_and(|form| send(form, "submit"))
}

/// The form state already written into the live document, and what the
/// document held before the user changed it.
#[derive(Default)]
pub(crate) struct LiveForms {
    applied: FormState,
    values: HashMap<NodePath, String>,
    checked: HashMap<NodePath, bool>,
    selections: HashMap<NodePath, Vec<(NodeId, bool)>>,
    toggles: HashSet<u64>,
}

impl LiveForms {
    /// Write what changed since the last call into the live document and raise
    /// the matching events. Script changes to other fields are left alone.
    pub(crate) fn apply(&mut self, engine: &mut JsEngine, forms: &FormState) {
        self.apply_changes(engine, forms, true);
    }

    pub(crate) fn apply_child(&mut self, engine: &mut JsEngine, forms: &FormState) {
        self.apply_changes(engine, forms, false);
    }

    fn apply_changes(&mut self, engine: &mut JsEngine, forms: &FormState, text_keyup: bool) {
        let mut events: Vec<(NodeId, UiEvent)> = Vec::new();
        {
            let mut doc = engine.host.doc.borrow_mut();
            let old_focus = self.applied.focus_target(&doc);
            let new_focus = forms.focus_target(&doc);

            // fields the user reset go back to what the page had
            for path in self.applied.values.keys().filter(|path| !forms.values.contains_key(*path)) {
                if let (Some(node), Some(value)) = (path_to_node(&doc, path), self.values.remove(path)) {
                    set_value(&mut doc, node, &value);
                }
            }
            for path in self.applied.checked.keys().filter(|path| !forms.checked.contains_key(*path)) {
                if let (Some(node), Some(checked)) = (path_to_node(&doc, path), self.checked.remove(path)) {
                    set_flag(&mut doc, node, "checked", checked);
                }
            }
            for path in self.applied.selections.keys().filter(|path| !forms.selections.contains_key(*path)) {
                for (option, selected) in self.selections.remove(path).unwrap_or_default() {
                    set_flag(&mut doc, option, "selected", selected);
                }
            }

            let mut delta = forms.clone();
            delta.values.retain(|path, value| self.applied.values.get(path) != Some(value));
            delta.checked.retain(|path, checked| self.applied.checked.get(path) != Some(checked));
            delta.selections.retain(|path, chosen| self.applied.selections.get(path) != Some(chosen));
            delta.files.retain(|path, _| !self.applied.files.contains_key(path));
            delta.closed_dialogs.retain(|path, value| self.applied.closed_dialogs.get(path) != Some(value));
            delta.disclosure_open.retain(|path, open| self.applied.disclosure_open.get(path) != Some(open));

            for path in delta.values.keys() {
                if let Some(node) = path_to_node(&doc, path) {
                    let before = value_of(&doc, node);
                    self.values.entry(path.clone()).or_insert(before);
                    events.push((node, UiEvent::notification("input")));
                    if text_keyup {
                        events.push((node, UiEvent::notification("keyup")));
                    }
                }
            }
            for (path, _) in &delta.checked {
                if let Some(node) = path_to_node(&doc, path) {
                    let before = doc.has_attribute(node, "checked");
                    self.checked.entry(path.clone()).or_insert(before);
                    events.push((node, UiEvent::notification("input")));
                    events.push((node, UiEvent::notification("change")));
                }
            }
            for path in delta.selections.keys() {
                if let Some(node) = path_to_node(&doc, path) {
                    let before = options(&doc, node).into_iter()
                        .map(|option| (option.node, doc.has_attribute(option.node, "selected")))
                        .collect();
                    self.selections.entry(path.clone()).or_insert(before);
                    events.push((node, UiEvent::notification("input")));
                    events.push((node, UiEvent::notification("change")));
                }
            }
            if old_focus != new_focus {
                if let Some(node) = old_focus {
                    doc.remove_attribute(node, "focused");
                    // a text field reports its change when it is left
                    let path = node_path(&doc, node);
                    if self.values.get(&path).is_some_and(|before| *before != value_of(&doc, node)) {
                        events.push((node, UiEvent::notification("change")));
                    }
                    events.push((node, UiEvent { kind: "blur", bubbles: false, cancelable: false }));
                    events.push((node, UiEvent::notification("focusout")));
                }
                if let Some(node) = new_focus {
                    events.push((node, UiEvent { kind: "focus", bubbles: false, cancelable: false }));
                    events.push((node, UiEvent::notification("focusin")));
                }
            }
            delta.apply(&mut doc);
            // applying set attributes directly; queue only the user's toggles
            doc.take_details_toggles();
            for (path, old, new, revision) in &forms.pending_disclosure_toggles {
                if self.toggles.insert(*revision) {
                    if let Some(node) = path_to_node(&doc, path).filter(|&node| doc.is_html_element(node, "details")) {
                        doc.queue_details_toggle(node, *old, *new);
                    }
                }
            }
        }
        self.applied = forms.clone();
        for (node, event) in events {
            let _ = engine.dispatch_ui_event(node, event);
        }
    }

    /// Fields whose value a script has since changed: (path, typed, now).
    pub(crate) fn script_values(&mut self, doc: &Document) -> Vec<(NodePath, String, String)> {
        let changed: Vec<_> = self.applied.values.iter()
            .filter_map(|(path, typed)| {
                let now = value_of(doc, path_to_node(doc, path)?);
                (now != *typed).then(|| (path.clone(), typed.clone(), now))
            })
            .collect();
        for (path, _, now) in &changed {
            self.applied.values.insert(path.clone(), now.clone());
        }
        changed
    }
}

fn value_of(doc: &Document, node: NodeId) -> String {
    if doc.element_name(node) == Some("textarea") {
        doc.text_content(node)
    } else {
        doc.get_attribute(node, "value").unwrap_or("").to_owned()
    }
}

fn set_value(doc: &mut Document, node: NodeId, value: &str) {
    if doc.element_name(node) == Some("textarea") {
        doc.set_text_content(node, value);
    } else {
        doc.set_attribute(node, "value", value);
    }
}

fn set_flag(doc: &mut Document, node: NodeId, name: &str, on: bool) {
    if on {
        doc.set_attribute(node, name, "");
    } else {
        doc.remove_attribute(node, name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(html: &str, script: &str) -> JsEngine {
        let mut doc = donnatella_html::parse(html);
        doc.url = Some("https://example.test/".into());
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(script).unwrap();
        engine
    }

    fn text(engine: &mut JsEngine, script: &str) -> String {
        engine.eval(script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy()
    }

    fn click(engine: &JsEngine, id: &str) -> Activation {
        Activation::Click { hit: engine.host.doc.borrow().get_element_by_id(id).unwrap(), x: 0.0, y: 0.0 }
    }

    const FORM: &str = "<form id=f><input id=u name=u><input id=p type=password name=p>
        <button id=go>Go</button></form><a id=a href=/x onclick='return false'>x</a>";

    #[test]
    fn a_script_can_cancel_a_submit_and_a_link() {
        let mut page = engine(FORM, "var seen = [];
            document.getElementById('f').addEventListener('submit', function (e) {
                e.preventDefault(); seen.push(this.id); });
            document.addEventListener('click', function (e) { seen.push(e.target.id); });");
        let go = click(&page, "go");
        assert!(activate(&mut page, &go));
        let field = node_path(&page.host.doc.borrow(), page.host.doc.borrow().get_element_by_id("p").unwrap());
        assert!(activate(&mut page, &Activation::ImplicitSubmit { path: field }));
        let link = click(&page, "a");
        assert!(activate(&mut page, &link));
        let user = click(&page, "u");
        assert!(!activate(&mut page, &user));
        assert_eq!(text(&mut page, "seen.join()"), "go,f,go,f,a,u");
    }

    #[test]
    fn typing_reaches_the_live_document_and_scripts_can_change_it_back() {
        let mut page = engine(FORM, "var inputs = 0;
            document.getElementById('p').addEventListener('input', function () { inputs++; });");
        let path = {
            let doc = page.host.doc.borrow();
            node_path(&doc, doc.get_element_by_id("p").unwrap())
        };
        let mut forms = FormState::default();
        forms.values.insert(path.clone(), "secret".into());
        let mut live = LiveForms::default();
        live.apply(&mut page, &forms);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "document.getElementById('p').value + inputs"), "secret1");

        // a later render must not undo what the script did
        page.eval("document.getElementById('p').value = ''").unwrap();
        live.apply(&mut page, &forms);
        let changed = live.script_values(&page.host.doc.borrow());
        assert_eq!(changed, vec![(path, "secret".into(), String::new())]);
        assert_eq!(text(&mut page, "document.getElementById('p').value"), "");
    }

    #[test]
    fn a_script_logs_in_with_a_same_origin_request() {
        let mut page = engine("<p></p>", "var out = [];
            function ask(url) {
                var x = new XMLHttpRequest();
                x.onload = function () { out.push(x.status, x.responseText); location.href = '/home'; };
                x.onerror = function () { out.push('refused'); };
                x.open('POST', url);
                x.setRequestHeader('Content-Type', 'application/json');
                x.setRequestHeader('Cookie', 'forged=1');
                x.send('{}');
            }");
        page.set_requester(Box::new(|request| {
            assert_eq!(request.url, "https://example.test/api/login");
            assert_eq!(request.headers, vec![
                ("Content-Type".into(), "application/json".into()),
                ("Origin".into(), "https://example.test".into()),
            ]);
            Some(donnatella_js::ScriptResponse {
                url: request.url.clone(), status: 200, status_text: "OK".into(),
                headers: Vec::new(), body: b"yes".to_vec(),
            })
        }));
        page.eval("ask('/api/login'); ask('https://elsewhere.test/api/login');").unwrap();
        page.pump_timers_until_quiet(10).unwrap();
        assert_eq!(text(&mut page, "out.join()"), "200,yes,refused");
        assert_eq!(page.take_navigation().as_deref(), Some("https://example.test/home"));
    }
}
