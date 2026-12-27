//! The long-lived side of a page. A thread per page owns its script engine and
//! live document; the UI sends it renders and the user's actions.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, UiEvent};

use crate::form_state::{
    disclosure_visible, hit_control, initial_value as value_of, input_type, keeps_live_value,
    node_path, path_to_node, FormState, NodePath,
};
use crate::forms::{form_owner, is_disabled, is_submit_button};
use crate::{ControlAction, submission_navigation_from_entries};

/// Browser glue for capturing a scripted submission before the script can
/// change the form again. Only the pending navigation leaves the worker.
#[derive(Default)]
pub(crate) struct ScriptSubmissions {
    pending: RefCell<Option<ControlAction>>,
}

impl ScriptSubmissions {
    pub(crate) fn attach(self: &Rc<Self>, engine: &JsEngine, allowed: bool) {
        let state = self.clone();
        engine.set_form_submitter(allowed, Rc::new(move |doc, form, submitter, entries| {
            let action = submission_navigation_from_entries(doc, form, submitter, true, entries);
            if !matches!(action, ControlAction::None) {
                *state.pending.borrow_mut() = Some(action);
            }
        }));
    }

    pub(crate) fn take(&self) -> Option<ControlAction> {
        self.pending.borrow_mut().take()
    }
}

/// What the user did, so the default action can follow the page's handlers.
#[derive(Debug, Clone)]
pub(crate) enum Activation {
    Click { hit: NodeId, x: f64, y: f64, pointer: u64 },
    Keyboard { path: NodePath },
    ImplicitSubmit { path: NodePath },
    /// A key pressed in a focused control; not canceled, the UI applies it.
    KeyDown { path: NodePath, key: gtk4::gdk::Key, shift: bool },
    /// Sent once the key's default action is in the forms.
    KeyUp { path: NodePath, key: gtk4::gdk::Key, shift: bool },
}

/// Report an activation to the page. Returns whether its default was canceled.
pub(crate) fn activate_at(engine: &mut JsEngine, activation: &Activation, input_time: Instant) -> bool {
    if let Activation::KeyDown { path, key, shift } | Activation::KeyUp { path, key, shift } = activation {
        let node = path_to_node(&engine.host.doc.borrow(), path);
        let Some(node) = node.filter(|&node| {
            let doc = engine.host.doc.borrow();
            visible_target(&doc, node) && !is_disabled(&doc, node)
        }) else {
            return false;
        };
        let name = crate::child_events::key_value(*key);
        if matches!(activation, Activation::KeyUp { .. }) {
            let _ = engine.dispatch_shifted_keyboard_event(node, UiEvent::cancelable("keyup"), &name, *shift);
            return true;
        }
        if *key != gtk4::gdk::Key::Escape {
            engine.notify_user_activation(input_time);
        }
        return engine
            .dispatch_shifted_keyboard_event(node, UiEvent::cancelable("keydown"), &name, *shift)
            .unwrap_or(false);
    }
    let (target, implicit) = {
        let doc = engine.host.doc.borrow();
        match activation {
            Activation::Click { hit, .. } => {
                if !visible_target(&doc, *hit)
                    || hit_control(&doc, *hit).is_some_and(|node| is_disabled(&doc, node))
                {
                    return true;
                }
                (Some(*hit), None)
            }
            Activation::Keyboard { path } => {
                let node = path_to_node(&doc, path)
                    .filter(|&node| visible_target(&doc, node) && !is_disabled(&doc, node));
                let Some(node) = node else { return true };
                (Some(node), None)
            }
            Activation::KeyDown { .. } | Activation::KeyUp { .. } => return false,
            Activation::ImplicitSubmit { path } => {
                let Some(field) = path_to_node(&doc, path).filter(|&node| visible_target(&doc, node)) else {
                    return true;
                };
                let Some((form, button)) = implicit_submission(&doc, field) else { return true };
                (button, Some((field, (form, button))))
            }
        }
    };
    engine.notify_user_activation(input_time);
    if target.is_some_and(|node| engine.dispatch_ui_event(node, UiEvent::cancelable("click")).unwrap_or(false)) {
        return true;
    }
    let submission = |doc: &Document| {
        if let Some((field, _)) = implicit {
            return implicit_submission(doc, field);
        }
        let node = target.filter(|&node| visible_target(doc, node)).and_then(|node| hit_control(doc, node))?;
        if is_disabled(doc, node) || !is_submit_button(doc, node) {
            return None;
        }
        form_owner(doc, node).map(|form| (form, Some(node)))
    };
    let reset_form = |doc: &Document| {
        let node = target.filter(|&node| visible_target(doc, node)).and_then(|node| hit_control(doc, node))?;
        if !matches!(doc.element_name(node), Some("input" | "button"))
            || is_disabled(doc, node) || input_type(doc, node) != "reset"
        {
            return None;
        }
        form_owner(doc, node)
    };
    let reset = reset_form(&engine.host.doc.borrow());
    if let Some(form) = reset {
        return engine.dispatch_ui_event(form, UiEvent::cancelable("reset")).unwrap_or(true)
            || reset_form(&engine.host.doc.borrow()) != reset;
    }
    let before = submission(&engine.host.doc.borrow());
    if implicit.is_some_and(|(_, expected)| before != Some(expected)) {
        return true;
    }
    before.is_some_and(|(form, button)| {
        engine.dispatch_submit_event(form, button).unwrap_or(true)
            || submission(&engine.host.doc.borrow()) != before
    })
}

pub(crate) fn picker_is_default_target(doc: &Document, activation: &Activation, node: NodeId) -> bool {
    let target = match activation {
        Activation::Click { hit, .. } => hit_control(doc, *hit),
        Activation::Keyboard { path } => path_to_node(doc, path),
        Activation::ImplicitSubmit { .. } | Activation::KeyDown { .. } | Activation::KeyUp { .. } => None,
    };
    target == Some(node)
}

/// Resolve an accepted native activation against the live document.
pub(crate) fn native_submission(doc: &Document, activation: &Activation) -> Option<(NodeId, Option<NodeId>)> {
    match activation {
        // key events submit nothing themselves; their default action does
        Activation::KeyDown { .. } | Activation::KeyUp { .. } => None,
        Activation::ImplicitSubmit { path } => implicit_submission(doc, path_to_node(doc, path)?),
        Activation::Click { hit, .. } => {
            let node = hit_control(doc, *hit)?;
            (visible_target(doc, node) && !is_disabled(doc, node) && is_submit_button(doc, node))
                .then(|| form_owner(doc, node).map(|form| (form, Some(node))))
                .flatten()
        }
        Activation::Keyboard { path } => {
            let node = path_to_node(doc, path)?;
            (visible_target(doc, node) && !is_disabled(doc, node) && is_submit_button(doc, node))
                .then(|| form_owner(doc, node).map(|form| (form, Some(node))))
                .flatten()
        }
    }
}

fn visible_target(doc: &Document, node: NodeId) -> bool {
    doc.is_live_node(node) && doc.is_connected(node)
        && disclosure_visible(doc, node)
}

fn implicit_submission(doc: &Document, field: NodeId) -> Option<(NodeId, Option<NodeId>)> {
    if !visible_target(doc, field) {
        return None;
    }
    let (form, submitter) = crate::implicit_submitter(doc, field)?;
    Some((form, submitter.map(|button| button.node)))
}

/// The form state already written into the live document, and what the
/// document held before the user changed it.
#[derive(Default)]
pub(crate) struct LiveForms {
    applied: FormState,
    values: HashMap<NodePath, String>,
    checked: HashMap<NodePath, bool>,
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
        let (old_focus, mut dialog_closes) = {
            let doc = engine.host.doc.borrow();
            let pending: Vec<_> = forms.closed_dialogs.iter()
                .filter(|(path, close)| self.applied.closed_dialogs.get(*path) != Some(*close))
                .filter_map(|(path, close)| {
                    let node = path_to_node(&doc, path)?;
                    doc.is_html_element(node, "dialog")
                        .then(|| (close.sequence, node, close.value.clone()))
                })
                .collect();
            (self.applied.focus_target(&doc), pending)
        };
        dialog_closes.sort_by_key(|&(sequence, _, _)| sequence);
        for (_, node, value) in dialog_closes {
            engine.close_submitted_dialog(node, value);
        }

        let mut events: Vec<(NodeId, UiEvent)> = Vec::new();
        let native_focus;
        let mut committed_value_events: Vec<(NodeId, UiEvent)> = Vec::new();
        {
            let mut doc = engine.host.doc.borrow_mut();
            let new_focus = forms.focus_target(&doc);
            native_focus = (self.applied.focus != forms.focus).then_some(new_focus);

            // fields the user reset go back to what the page had
            for path in self.applied.values.keys().filter(|path| !forms.values.contains_key(*path)) {
                if let (Some(node), Some(value)) = (path_to_node(&doc, path), self.values.remove(path)) {
                    if !keeps_live_value(&doc, node) {
                        doc.set_attribute(node, "value", &value);
                    }
                }
            }
            for path in self.applied.checked.keys().filter(|path| !forms.checked.contains_key(*path)) {
                if let (Some(node), Some(checked)) = (path_to_node(&doc, path), self.checked.remove(path)) {
                    set_flag(&mut doc, node, "checked", checked);
                }
            }
            for &node in self.applied.files.keys().filter(|node| !forms.files.contains_key(*node)) {
                doc.clear_selected_files(node);
            }

            let mut delta = forms.clone();
            delta.live_value_resets.retain(|path, revision| self.applied.live_value_resets.get(path) != Some(revision));
            delta.values.retain(|path, value| {
                // A render can report a scripted value while a newer request
                // still carries the previous UI snapshot. Only a native edit
                // may write the value back or dispatch an input event.
                if let Some(revision) = delta.live_value_edits.get(path) {
                    self.applied.live_value_edits.get(path) != Some(revision)
                } else {
                    self.applied.values.get(path) != Some(value)
                }
            });
            delta.checked.retain(|path, checked| self.applied.checked.get(path) != Some(checked));
            delta.selections.retain(|path, chosen| self.applied.selections.get(path) != Some(chosen));
            delta.files.retain(|node, files| !self.applied.files.get(node).is_some_and(|old| Arc::ptr_eq(old, files)));
            delta.closed_dialogs.clear();
            delta.disclosure_open.retain(|path, open| self.applied.disclosure_open.get(path) != Some(open));

            for path in delta.live_value_resets.keys() {
                self.values.remove(path);
            }
            for path in delta.values.keys() {
                if let Some(node) = path_to_node(&doc, path) {
                    if committed_input_type(&doc, node) {
                        committed_value_events.push((node, UiEvent::notification("input")));
                    } else {
                        let before = value_of(&doc, node);
                        self.values.entry(path.clone()).or_insert(before);
                        events.push((node, UiEvent::notification("input")));
                        if text_keyup {
                            events.push((node, UiEvent::notification("keyup")));
                        }
                    }
                }
            }
            for (path, revision) in &forms.value_commits {
                if self.applied.value_commits.get(path) != Some(revision) {
                    if let Some(node) = path_to_node(&doc, path)
                        .filter(|&node| committed_input_type(&doc, node))
                    {
                        committed_value_events.push((node, UiEvent::notification("change")));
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
                    events.push((node, UiEvent::notification("input")));
                    events.push((node, UiEvent::notification("change")));
                }
            }
            for (&node, files) in &delta.files {
                if doc.is_live_node(node) && doc.is_connected(node)
                    && doc.is_input_type(node, "file") && !is_disabled(&doc, node)
                {
                    doc.set_selected_files(node, files.clone());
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
        if let Some(node) = native_focus {
            let _ = engine.set_native_focus(node);
        }
        for (node, event) in committed_value_events {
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

fn set_flag(doc: &mut Document, node: NodeId, name: &str, on: bool) {
    if on {
        doc.set_attribute(node, name, "");
    } else {
        doc.remove_attribute(node, name);
    }
}

fn committed_input_type(doc: &Document, node: NodeId) -> bool {
    doc.is_input_type(node, "color") || doc.is_input_type(node, "range") || doc.temporal_input_kind(node).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activate(engine: &mut JsEngine, activation: &Activation) -> bool {
        activate_at(engine, activation, Instant::now())
    }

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
        Activation::Click { hit: engine.host.doc.borrow().get_element_by_id(id).unwrap(), x: 0.0, y: 0.0, pointer: 0 }
    }

    const FORM: &str = "<form id=f><input id=u name=u><input id=p type=password name=p>
        <button id=go>Go</button></form><a id=a href=/x onclick='return false'>x</a>";

    #[test]
    fn a_script_can_cancel_a_submit_and_a_link() {
        let mut page = engine(FORM, "var seen = [];
            document.getElementById('f').addEventListener('submit', function (e) {
                e.preventDefault(); seen.push(this.id + ':' + e.submitter.id); });
            document.addEventListener('click', function (e) { seen.push(e.target.id); });");
        let go = click(&page, "go");
        assert!(activate(&mut page, &go));
        let field = node_path(&page.host.doc.borrow(), page.host.doc.borrow().get_element_by_id("p").unwrap());
        assert!(activate(&mut page, &Activation::ImplicitSubmit { path: field }));
        let link = click(&page, "a");
        assert!(activate(&mut page, &link));
        let user = click(&page, "u");
        assert!(!activate(&mut page, &user));
        assert_eq!(text(&mut page, "seen.join()"), "go,f:go,go,f:go,a,u");
    }

    #[test]
    fn implicit_submission_reports_a_null_submitter_and_respects_blocking_fields() {
        let mut page = engine("<form id=f><input id=one></form>", r#"
            var seen = [];
            document.getElementById('f').addEventListener('submit', e => seen.push(e.submitter === null));
        "#);
        let path = {
            let doc = page.host.doc.borrow();
            node_path(&doc, doc.get_element_by_id("one").unwrap())
        };
        assert!(!activate(&mut page, &Activation::ImplicitSubmit { path: path.clone() }));
        page.eval("document.getElementById('f').appendChild(document.createElement('input'))").unwrap();
        assert!(activate(&mut page, &Activation::ImplicitSubmit { path }));
        assert_eq!(text(&mut page, "seen.join()"), "true");
    }

    #[test]
    fn repeated_dialog_submissions_dispatch_close_even_with_the_same_value() {
        let mut page = engine(
            "<dialog id=d><form method=dialog><button value=ok>OK</button></form></dialog>",
            "var d = document.getElementById('d'), closed = []; d.showModal();
             d.addEventListener('close', e => closed.push(e.target.returnValue));
             d.addEventListener('cancel', () => closed.push('cancel'));",
        );
        let dialog = page.host.doc.borrow().get_element_by_id("d").unwrap();
        let mut forms = FormState::default();
        let mut live = LiveForms::default();
        for _ in 0..2 {
            let mut snapshot = page.host.doc.borrow().clone();
            assert!(forms.close_dialog(&mut snapshot, dialog, Some("ok".into())));
            live.apply(&mut page, &forms);
            assert!(!page.host.doc.borrow().has_attribute(dialog, "open"));
            page.pump_timers().unwrap();
            page.eval("d.showModal()").unwrap();
            live.apply(&mut page, &forms);
            assert!(page.host.doc.borrow().has_attribute(dialog, "open"));
        }
        assert_eq!(text(&mut page, "closed.join()"), "ok,ok");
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
    fn range_edits_notify_immediately_and_commit_only_once() {
        let mut page = engine(
            "<input id=r type=range min=0 max=10 value=2>",
            "var r = document.getElementById('r'), seen = [];
             for (const type of ['input', 'change', 'keyup'])
                 r.addEventListener(type, () => seen.push(type + r.value));",
        );
        let range = page.host.doc.borrow().get_element_by_id("r").unwrap();
        let mut forms = FormState::default();
        let mut live = LiveForms::default();
        for value in ["5", "10"] {
            forms.record_value_edit(&page.host.doc.borrow(), range, value.into());
            live.apply(&mut page, &forms);
        }
        assert_eq!(text(&mut page, "seen.join()"), "input5,input10");
        forms.commit_value_edit(&page.host.doc.borrow(), range);
        live.apply(&mut page, &forms);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.join()"), "input5,input10,change10");

        forms.record_value_edit(&page.host.doc.borrow(), range, "9".into());
        forms.commit_value_edit(&page.host.doc.borrow(), range);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.join()"), "input5,input10,change10,input9,change9");
    }

    #[test]
    fn native_date_selection_notifies_once_and_preserves_the_reset_value() {
        let mut page = engine(
            "<form id=f><input id=d type=date value=2024-02-28></form>",
            "var d = document.getElementById('d'), seen = [];
             for (const type of ['input', 'change', 'keyup'])
                 d.addEventListener(type, () => seen.push(type + d.value));",
        );
        let (form, date, mut snapshot) = {
            let doc = page.host.doc.borrow();
            (doc.get_element_by_id("f").unwrap(), doc.get_element_by_id("d").unwrap(), doc.clone())
        };
        let mut forms = FormState::default();
        let mut live = LiveForms::default();
        assert_eq!(forms.choose_temporal_value(&mut snapshot, date, "2024-02-30".into()), None);
        assert_eq!(snapshot.numeric_input_value(date).as_deref(), Some("2024-02-28"));
        assert_eq!(forms.choose_temporal_value(&mut snapshot, date, "2024-02-29".into()), Some(true));
        assert_eq!(forms.choose_temporal_value(&mut snapshot, date, "2024-02-29".into()), Some(false));
        live.apply(&mut page, &forms);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.join()"), "input2024-02-29,change2024-02-29");
        assert_eq!(text(&mut page, "d.defaultValue"), "2024-02-28");
        forms.reset(&page.host.doc.borrow(), form);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "d.value"), "2024-02-28");
        snapshot.set_attribute(date, "readonly", "");
        assert_eq!(forms.choose_temporal_value(&mut snapshot, date, String::new()), None);
    }

    #[test]
    fn temporal_picker_rejects_invalid_values_and_normalizes_local_datetime() {
        let mut doc = donnatella_html::parse(
            "<input id=m type=month><input id=w type=week><input id=t type=time><input id=d type=datetime-local>",
        );
        let mut forms = FormState::default();
        for (id, invalid, value, expected) in [
            ("m", "2024-13", "2024-02", "2024-02"),
            ("w", "2021-W53", "2020-W53", "2020-W53"),
            ("t", "24:00", "08:05:07.25", "08:05:07.25"),
            ("d", "2024-02-30T08:05", "2024-02-29 08:05:07.250", "2024-02-29T08:05:07.25"),
        ] {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(forms.choose_temporal_value(&mut doc, node, invalid.into()), None, "{id}");
            assert_eq!(forms.choose_temporal_value(&mut doc, node, value.into()), Some(true), "{id}");
            assert_eq!(doc.numeric_input_value(node).as_deref(), Some(expected), "{id}");
            assert_eq!(forms.choose_temporal_value(&mut doc, node, String::new()), Some(true), "{id}");
            assert_eq!(doc.numeric_input_value(node).as_deref(), Some(""), "{id}");
        }
    }

    #[test]
    fn native_live_value_edits_and_resets_preserve_the_markup_default() {
        let mut page = engine(
            "<form id=f action=/result><textarea id=t name=note>seed</textarea><button id=reset type=reset>Reset</button></form>",
            "var f = document.getElementById('f'), t = document.getElementById('t'), seen = [];
             t.addEventListener('input', () => seen.push([t.value, t.defaultValue, t.textContent].join(':')));
             f.onreset = e => { t.defaultValue = 'latest'; if (seen.length === 1) e.preventDefault(); };",
        );
        let (form, textarea, path) = {
            let doc = page.host.doc.borrow();
            let node = doc.get_element_by_id("t").unwrap();
            (doc.get_element_by_id("f").unwrap(), node, node_path(&doc, node))
        };
        let mut forms = FormState::default();
        let mut live = LiveForms::default();
        assert!(forms.edit(&page.host.doc.borrow(), &path, |value| value.push('!')));
        live.apply(&mut page, &forms);
        let reset = click(&page, "reset");
        assert!(activate(&mut page, &reset));
        assert_eq!(text(&mut page, "seen.join()"), "seed!:seed:seed");
        assert_eq!(text(&mut page, "t.value"), "seed!");

        assert!(forms.edit(&page.host.doc.borrow(), &path, |value| value.push('!')));
        live.apply(&mut page, &forms);
        assert!(!activate(&mut page, &reset));
        forms.reset(&page.host.doc.borrow(), form);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "t.value"), "latest");
        page.eval("t.defaultValue = 'updated';").unwrap();
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "t.value"), "updated");

        assert!(forms.edit(&page.host.doc.borrow(), &path, |value| value.push('?')));
        live.apply(&mut page, &forms);
        page.eval("HTMLFormElement.prototype.reset.call(f); t.defaultValue = 'script default';").unwrap();
        let changed = live.script_values(&page.host.doc.borrow());
        assert_eq!(changed, vec![(path.clone(), "updated?".into(), "script default".into())]);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "t.value"), "script default");
        assert_eq!(text(&mut page, "seen.length"), "3");
        forms.values.insert(path, "script default".into());
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.length"), "3");

        page.eval("t.value = 'from handler';").unwrap();
        let mut doc = page.host.doc.borrow().clone();
        let crate::ControlAction::Navigate { request: crate::forms::Submission::Get { url }, .. } =
            crate::submit_form(&mut doc, &mut forms, form, None) else { panic!("submit expected") };
        assert_eq!(url, "https://example.test/result?note=from+handler");
        assert_eq!(doc.text_content(textarea), "script default");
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

    #[test]
    fn a_page_hears_keys_and_may_cancel_them() {
        use gtk4::gdk::Key;
        let mut page = engine(
            "<textarea id=q></textarea>",
            "var seen = [];
             for (const type of ['keydown', 'keyup']) document.addEventListener(type, e => {
                 seen.push([type, e.key, e.keyCode, e.shiftKey].join(':'));
                 if (e.keyCode === 13) e.preventDefault();
             });",
        );
        let path = node_path(&page.host.doc.borrow(), page.host.doc.borrow().get_element_by_id("q").unwrap());
        let down = |key, shift| Activation::KeyDown { path: path.clone(), key, shift };
        assert!(!activate(&mut page, &down(Key::a, false)));
        assert!(activate(&mut page, &down(Key::Return, true)));
        activate(&mut page, &Activation::KeyUp { path: path.clone(), key: Key::a, shift: false });
        assert_eq!(text(&mut page, "seen.join()"), "keydown:a:65:false,keydown:Enter:13:true,keyup:a:65:false");
    }
}
