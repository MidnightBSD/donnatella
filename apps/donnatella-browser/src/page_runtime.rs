//! The long-lived side of a page. A thread per page owns its script engine and
//! live document; the UI sends it renders and the user's actions.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use donnatella_dom::{Document, NodeId, TextSelection};
use donnatella_js::{JsEngine, PointerClick, UiEvent};
use donnatella_render::{PangoMetrics, TextareaGeometry};

use crate::form_state::{
    disclosure_visible, hit_control, initial_value as value_of, input_type, keeps_live_value, labelable,
    node_path, path_to_node, FormState, NodePath,
};
use crate::forms::{form_owner, is_disabled, is_submit_button};
use crate::{ControlAction, submission_navigation_from_entries};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkPolicy {
    Unrestricted,
    Sandboxed(donnatella_dom::Sandbox),
}

impl LinkPolicy {
    pub(crate) fn from_sandbox(sandbox: Option<&str>) -> Self {
        sandbox.map_or(Self::Unrestricted, |value| Self::Sandboxed(donnatella_dom::Sandbox::parse(value)))
    }

    pub(crate) fn from_document(document: &Document) -> Self {
        document.policy.sandbox().map_or(Self::Unrestricted, Self::Sandboxed)
    }

    pub(crate) fn intersect(self, child: Self) -> Self {
        match (self, child) {
            (Self::Unrestricted, policy) | (policy, Self::Unrestricted) => policy,
            (Self::Sandboxed(parent), Self::Sandboxed(child)) => Self::Sandboxed(parent.intersect(child)),
        }
    }

    pub(crate) fn allows_downloads(self) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::Sandboxed(sandbox) => sandbox.downloads,
        }
    }

    pub(crate) fn permits(self, source: NodeId, target: &crate::frames::Target, user_activation: bool) -> bool {
        let Self::Sandboxed(sandbox) = self else { return true };
        match target {
            crate::frames::Target::Frame(node) => *node == source,
            crate::frames::Target::Top => sandbox.top || (sandbox.top_with_activation && user_activation),
            crate::frames::Target::New(_) => sandbox.popups,
        }
    }

    /// Returns the auxiliary context's permanent sandbox, if one is needed.
    pub(crate) fn popup_sandbox(self) -> Option<donnatella_dom::Sandbox> {
        match self {
            Self::Sandboxed(sandbox) if !sandbox.escaping_popups => Some(sandbox),
            _ => None,
        }
    }

    pub(crate) fn permits_top_level(self, target: &crate::frames::Target) -> bool {
        match target {
            crate::frames::Target::New(_) => self.permits(donnatella_dom::DOCUMENT_NODE, target, false),
            _ => true,
        }
    }
}

pub(crate) struct ScriptedLink {
    pub(crate) url: String,
    pub(crate) target: Option<String>,
    pub(crate) user_activation: bool,
    pub(crate) policy: LinkPolicy,
}

fn scripted_link(
    doc: &Document, node: NodeId, user_activation: bool, allow_local_files: bool, policy: LinkPolicy,
) -> Option<ScriptedLink> {
    let href = doc.content_attribute(node, "href")?;
    let url = crate::image_map::resolved_link_url(doc, href)?.to_string();
    let source = if allow_local_files { "file:///" } else { "about:blank" };
    if !crate::embedded::allowed_from(source, &url) {
        return None;
    }
    let target = crate::frames::link_target(doc, node).map(str::to_owned);
    Some(ScriptedLink { url, target, user_activation, policy })
}

struct PendingScriptAction {
    form: Option<NodeId>,
    action: ControlAction,
}

/// Capture scripted requests before listeners can mutate their source elements.
#[derive(Default)]
pub(crate) struct ScriptActions {
    pending: RefCell<VecDeque<PendingScriptAction>>,
}

impl ScriptActions {
    pub(crate) fn attach(self: &Rc<Self>, engine: &JsEngine, allowed: bool, link_policy: LinkPolicy) {
        let allow_local_files = engine.allows_local_files();
        let state = self.clone();
        let host = Rc::downgrade(&engine.host);
        engine.set_form_submitter(allowed, Rc::new(move |doc, form, submitter, entries| {
            let user_activation = host.upgrade().is_some_and(|host| host.has_transient_activation());
            let action = submission_navigation_from_entries(doc, form, submitter, entries, allow_local_files, user_activation);
            if !matches!(action, ControlAction::None) {
                state.schedule(Some(form), action);
            }
        }));
        let state = self.clone();
        engine.set_link_activation_handler(Rc::new(move |doc, node, user_activation, opaque_origin| {
            if let Some(link) = scripted_link(doc, node, user_activation, allow_local_files, link_policy) {
                let action = if let Some(mut download) = crate::downloads::Request::from_link(doc, node, &link.url) {
                    if !link_policy.allows_downloads() { return; }
                    download.opaque_origin = opaque_origin;
                    ControlAction::Download(download)
                } else {
                    ControlAction::FollowLink(link)
                };
                state.schedule(None, action);
            }
        }));
    }

    fn schedule(&self, form: Option<NodeId>, action: ControlAction) {
        let mut pending = self.pending.borrow_mut();
        // A form with new submission data replaces only its own planned task.
        // Link activations retain their existing single pending action.
        pending.retain(|entry| entry.form != form);
        pending.push_back(PendingScriptAction { form, action });
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.borrow().is_empty()
    }

    pub(crate) fn take(&self) -> Option<ControlAction> {
        self.pending.borrow_mut().pop_front().map(|entry| entry.action)
    }

    pub(crate) fn take_all(&self) -> impl ExactSizeIterator<Item = ControlAction> + use<> {
        std::mem::take(&mut *self.pending.borrow_mut()).into_iter().map(|entry| entry.action)
    }
}

/// The region and image geometry that were presented when the user clicked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MapClick {
    pub(crate) image: NodeId,
    pub(crate) area: NodeId,
    pub(crate) point: (f64, f64),
    pub(crate) rect: crate::link_focus::Rect,
}

impl MapClick {
    pub(crate) fn is_current(self, doc: &Document) -> bool {
        [self.image, self.area].into_iter().all(|node| {
            visible_target(doc, node) && doc.dialog_allows_interaction(node)
                && crate::image_map::allows_focus(doc, node)
        }) && crate::image_map::area_at(doc, self.image, self.point, self.rect) == Some(self.area)
    }
}

/// What the user did, so the default action can follow the page's handlers.
#[derive(Debug, Clone)]
pub(crate) enum Activation {
    Click { hit: NodeId, x: f64, y: f64, pointer: u64, input: PointerClick, form_mouse_release: Option<(FormMousePress, NodeId)> },
    FormMouseButton { hit: NodeId, input: PointerClick, pressed: bool, text: Option<TextMousePress> },
    MapClick(MapClick),
    Keyboard { path: NodePath },
    ImplicitSubmit { path: NodePath },
    /// A key pressed in a focused control; not canceled, the UI applies it.
    KeyDown { path: NodePath, key: gtk4::gdk::Key, shift: bool, control: bool },
    /// Sent once the key's default action is in the forms.
    KeyUp { path: NodePath, key: gtk4::gdk::Key, shift: bool, control: bool },
}

#[derive(Debug, Clone)]
pub(crate) struct TextMousePress {
    pub(crate) control: NodeId,
    pub(crate) offset: u32,
    pub(crate) accepted: Arc<AtomicBool>,
}

/// Report an activation to the page. Returns whether its default was canceled.
pub(crate) fn activate_at(engine: &mut JsEngine, activation: &Activation, input_time: Instant) -> bool {
    activate_at_with_outcome(engine, activation, input_time).canceled
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ActivationOutcome {
    pub(crate) canceled: bool,
    pub(crate) label_control: Option<NodeId>,
    /// A checkbox/radio activation was already committed by the JS
    /// click algorithm; the UI default must only focus/sync this control.
    pub(crate) checkable_default: Option<NodeId>,
    pub(crate) picker_focus: Option<NodeId>,
    pub(crate) submission: Option<(NodeId, Option<NodeId>)>,
}

fn outcome(canceled: bool) -> ActivationOutcome {
    ActivationOutcome { canceled, ..ActivationOutcome::default() }
}

pub(crate) fn activate_at_with_outcome(
    engine: &mut JsEngine,
    activation: &Activation,
    input_time: Instant,
) -> ActivationOutcome {
    if let Activation::FormMouseButton { hit, input, pressed, .. } = activation {
        if *pressed {
            return outcome(!press_form_button(engine, *hit, *input, input_time));
        }
        release_form_button(engine, *hit, *input);
        return outcome(true);
    }
    if let Activation::KeyDown { path, key, shift, control } | Activation::KeyUp { path, key, shift, control } = activation {
        let node = path_to_node(&engine.host.doc.borrow(), path);
        let Some(node) = node.filter(|&node| {
            let doc = engine.host.doc.borrow();
            visible_target(&doc, node) && !is_disabled(&doc, node)
        }) else {
            return outcome(false);
        };
        let name = crate::child_events::key_value(*key);
        if matches!(activation, Activation::KeyUp { .. }) {
            let _ = engine.dispatch_modified_keyboard_event(node, UiEvent::cancelable("keyup"), &name, *shift, *control);
            return outcome(true);
        }
        if *key != gtk4::gdk::Key::Escape {
            engine.notify_user_activation(input_time);
        }
        return outcome(engine
            .dispatch_modified_keyboard_event(node, UiEvent::cancelable("keydown"), &name, *shift, *control)
            .unwrap_or(false));
    }
    if let Activation::MapClick(click) = activation {
        if !click.is_current(&engine.host.doc.borrow()) {
            return outcome(true);
        }
        engine.notify_user_activation(input_time);
        return outcome(engine.dispatch_ui_event(click.area, UiEvent::cancelable("click")).unwrap_or(false)
            || !click.is_current(&engine.host.doc.borrow()));
    }
    if let Activation::Click { hit, input, form_mouse_release: Some((press, release)), .. } = activation {
        release_form_button(engine, *release, *input);
        if press.click_target(&engine.host.doc.borrow(), *release) != Some(*hit) {
            return outcome(true);
        }
    }
    let previously_open = match activation {
        Activation::Click { hit, .. } => crate::listbox_input::dismiss_outside_picker(engine, *hit),
        _ => None,
    };
    let (target, implicit) = {
        let doc = engine.host.doc.borrow();
        match activation {
            Activation::Click { hit, .. } => {
                if !visible_target(&doc, *hit)
                    || (doc.label_click_target(*hit).is_none()
                        && hit_control(&doc, *hit).is_some_and(|node| is_disabled(&doc, node)))
                {
                    return outcome(true);
                }
                (Some(*hit), None)
            }
            Activation::Keyboard { path } => {
                let node = path_to_node(&doc, path)
                    .filter(|&node| visible_target(&doc, node) && !is_disabled(&doc, node));
                let Some(node) = node else { return outcome(true) };
                (Some(node), None)
            }
            Activation::MapClick(_) | Activation::FormMouseButton { .. } | Activation::KeyDown { .. } | Activation::KeyUp { .. } => return outcome(false),
            Activation::ImplicitSubmit { path } => {
                let Some(field) = path_to_node(&doc, path).filter(|&node| visible_target(&doc, node)) else {
                    return outcome(true);
                };
                let Some((form, button)) = implicit_submission(&doc, field) else { return outcome(true) };
                (button, Some((field, (form, button))))
            }
        }
    };
    engine.notify_user_activation(input_time);
    let click = if let Some(node) = target {
        let input = match activation {
            Activation::Click { input, .. } => *input,
            _ => PointerClick::default(),
        };
        let Ok(click) = engine.dispatch_native_click(node, input) else { return outcome(true) };
        if !click.allowed { return outcome(true); }
        click
    } else {
        donnatella_js::NativeClick::default()
    };
    let default_control = |doc: &Document| {
        target.and_then(|node| click_control(doc, node, click.label_control))
            .filter(|&node| visible_target(doc, node))
    };
    if let Activation::Click { hit, input, .. } = activation {
        let control = default_control(&engine.host.doc.borrow());
        if let Some(select) = control.filter(|&node| engine.has_custom_select_picker(node)) {
            if crate::listbox_input::dropdown_click(engine, select, *hit, previously_open, *input) {
                return ActivationOutcome { canceled: true, picker_focus: Some(select), ..ActivationOutcome::default() };
            }
        }
    }
    let submission = |doc: &Document| {
        if let Some((field, _)) = implicit {
            return implicit_submission(doc, field);
        }
        let node = default_control(doc)?;
        if is_disabled(doc, node) || !is_submit_button(doc, node) {
            return None;
        }
        form_owner(doc, node).map(|form| (form, Some(node)))
    };
    let reset_form = |doc: &Document| {
        let node = default_control(doc)?;
        if !matches!(doc.element_name(node), Some("input" | "button"))
            || is_disabled(doc, node) || input_type(doc, node) != "reset"
        {
            return None;
        }
        form_owner(doc, node)
    };
    let reset = reset_form(&engine.host.doc.borrow());
    if let Some(form) = reset {
        let canceled = engine.dispatch_reset_event(form).unwrap_or(true)
            || reset_form(&engine.host.doc.borrow()) != reset;
        return ActivationOutcome { canceled, label_control: click.label_control, ..ActivationOutcome::default() };
    }
    let before = submission(&engine.host.doc.borrow());
    if implicit.is_none() && before.is_none() {
        let control = {
            let doc = engine.host.doc.borrow();
            default_control(&doc)
        };
        if let Some(control) = control {
            let _ = engine.activate_button_command(control);
        }
    }
    if implicit.is_some_and(|(_, expected)| before != Some(expected)) {
        return outcome(true);
    }
    let canceled = before.is_some_and(|(form, button)| {
        engine.dispatch_submit_event(form, button).unwrap_or(true)
    });
    ActivationOutcome {
        canceled,
        label_control: click.label_control,
        checkable_default: click.checkable_default,
        submission: before.filter(|_| !canceled),
        ..ActivationOutcome::default()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FormMousePress {
    hit: NodeId,
    owner: NodeId,
    started_in_text_control: bool,
}

impl FormMousePress {
    pub(crate) fn new(doc: &Document, hit: NodeId) -> Option<Self> {
        let owner = form_mouse_target(doc, hit)?;
        Some(Self { hit, owner, started_in_text_control: doc.text_selection_applies(owner) })
    }

    pub(crate) fn started_in_text_control(self) -> bool {
        self.started_in_text_control
    }

    pub(crate) fn text_control(self, doc: &Document) -> Option<NodeId> {
        doc.text_selection_applies(self.owner).then_some(self.owner)
    }

    pub(crate) fn click_target(self, doc: &Document, release: NodeId) -> Option<NodeId> {
        if form_mouse_target(doc, self.hit) != Some(self.owner)
            || !visible_target(doc, release) || !doc.dialog_allows_interaction(release)
        {
            return None;
        }
        if self.text_control(doc).is_none() && form_mouse_target(doc, release) != Some(self.owner) {
            return None;
        }
        std::iter::successors(Some(release), |&node| doc.parent(node))
            .find(|&node| doc.is_element(node) && doc.is_shadow_including_descendant(self.hit, node))
    }
}

/// Form targets whose native default activation waits for the button release.
fn form_mouse_target(doc: &Document, hit: NodeId) -> Option<NodeId> {
    if !visible_target(doc, hit) || !doc.dialog_allows_interaction(hit) {
        return None;
    }
    if let Some(label) = doc.label_click_target(hit) {
        return Some(label);
    }
    let node = hit_control(doc, hit).filter(|&node| !is_disabled(doc, node))?;
    (doc.text_selection_applies(node) || doc.is_html_element(node, "button")
        || doc.is_html_element(node, "input")
            && matches!(input_type(doc, node).as_str(), "button" | "submit" | "reset" | "image" | "checkbox" | "radio"))
        .then_some(node)
}

pub(crate) fn press_form_button(engine: &mut JsEngine, hit: NodeId, input: PointerClick, time: Instant) -> bool {
    let (target, was_label) = {
        let doc = engine.host.doc.borrow();
        let Some(target) = form_mouse_target(&doc, hit) else { return false };
        (target, doc.is_html_element(target, "label"))
    };
    engine.notify_user_activation(time);
    if !engine.dispatch_native_mouse_button(hit, input, true).unwrap_or(false) {
        return false;
    }
    let focus = {
        let doc = engine.host.doc.borrow();
        let current = form_mouse_target(&doc, hit);
        if current == Some(target) {
            // A label's control takes focus after the label click listeners.
            (!was_label || doc.is_focusable(target)).then_some(target)
        } else if was_label && !doc.is_connected(target) {
            None
        } else {
            return false;
        }
    };
    let _ = engine.set_native_focus(focus);
    true
}

pub(crate) fn release_form_button(engine: &mut JsEngine, hit: NodeId, input: PointerClick) {
    let connected = engine.host.doc.borrow().is_connected(hit);
    let target = if connected { Some(hit) } else { engine.native_mouse_hit(input.client) };
    let Some(hit) = target else { return };
    let allowed = {
        let doc = engine.host.doc.borrow();
        visible_target(&doc, hit) && doc.dialog_allows_interaction(hit)
            && (doc.label_click_target(hit).is_some()
                || !hit_control(&doc, hit).is_some_and(|node| is_disabled(&doc, node)))
    };
    if allowed {
        let _ = engine.dispatch_native_mouse_button(hit, input, false);
    }
}

pub(crate) fn click_control(doc: &Document, hit: NodeId, label_control: Option<NodeId>) -> Option<NodeId> {
    match label_control {
        Some(node) => (visible_target(doc, node) && labelable(doc, node)).then_some(node),
        None => visible_target(doc, hit).then(|| hit_control(doc, hit)).flatten(),
    }
}

pub(crate) fn picker_is_default_target(doc: &Document, activation: &Activation, label_control: Option<NodeId>, node: NodeId) -> bool {
    let target = match activation {
        Activation::Click { hit, .. } => click_control(doc, *hit, label_control),
        Activation::Keyboard { path } => path_to_node(doc, path),
        Activation::MapClick(_) | Activation::FormMouseButton { .. } | Activation::ImplicitSubmit { .. } | Activation::KeyDown { .. } | Activation::KeyUp { .. } => None,
    };
    target == Some(node)
}

fn visible_target(doc: &Document, node: NodeId) -> bool {
    doc.is_live_node(node) && doc.is_connected(node)
        && disclosure_visible(doc, node)
}

pub(crate) fn text_key_action(doc: &Document, node: NodeId, key: gtk4::gdk::Key, shift: bool, control: bool) -> Option<crate::text_edit::Action> {
    use crate::text_edit::Action;
    use gtk4::gdk::Key;
    if !doc.text_selection_applies(node) {
        return None;
    }
    if control {
        return matches!(key, Key::a | Key::A).then_some(Action::SelectAll);
    }
    Some(match key {
        Key::Left | Key::KP_Left => Action::Left { extend: shift },
        Key::Right | Key::KP_Right => Action::Right { extend: shift },
        Key::Home | Key::KP_Home => Action::Home { extend: shift },
        Key::End | Key::KP_End => Action::End { extend: shift },
        Key::Up | Key::KP_Up if doc.is_html_element(node, "textarea") =>
            Action::Vertical { down: false, extend: shift },
        Key::Down | Key::KP_Down if doc.is_html_element(node, "textarea") =>
            Action::Vertical { down: true, extend: shift },
        Key::BackSpace => Action::Backspace,
        Key::Delete | Key::KP_Delete => Action::Delete,
        Key::Return | Key::KP_Enter if doc.is_html_element(node, "textarea")
            && (shift || !crate::forms::enter_submits(doc, node)) => Action::Insert("\n".into()),
        _ => Action::Insert(key.to_unicode().filter(|ch| !ch.is_control())?.to_string()),
    })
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
    toggles: HashSet<u64>,
    vertical: Option<VerticalCaret>,
}

struct VerticalCaret {
    node: NodeId,
    value: String,
    selection: TextSelection,
    upstream: bool,
    geometry: TextareaGeometry,
    x: i32,
}

impl LiveForms {
    pub(crate) fn edit_text_key(
        &mut self,
        engine: &mut JsEngine,
        node: NodeId,
        action: crate::text_edit::Action,
        geometry: Option<TextareaGeometry>,
    ) -> Option<bool> {
        use crate::text_edit::{Action, anchor_focus};
        let extend = match action {
            Action::Vertical { extend, .. } => extend,
            Action::Home { extend } | Action::End { extend } if geometry.is_some() => extend,
            _ => return self.edit_text(engine, node, action),
        };
        let previous = self.vertical.take();
        if engine.focused_node() != Some(node) {
            return Some(false);
        }
        let geometry = geometry?;
        let (value, selection, upstream) = {
            let doc = engine.host.doc.borrow();
            if !doc.is_html_element(node, "textarea") {
                return Some(false);
            }
            (doc.text_control_edit_value(node)?, doc.text_selection(node)?, doc.text_caret_upstream(node))
        };
        let units = anchor_focus(selection).1 as usize;
        let mut consumed = 0;
        let offset = value.char_indices().find_map(|(byte, ch)| {
            consumed += ch.len_utf16();
            (consumed > units).then_some(byte)
        }).unwrap_or(value.len());
        let caret = (offset, upstream);
        let metrics = PangoMetrics::new();
        let (offset, upstream, preferred_x) = if let Action::Vertical { down, .. } = action {
            let preferred_x = previous.filter(|previous| {
                previous.node == node && previous.value == value && previous.selection == selection
                    && previous.upstream == upstream && previous.geometry == geometry
            }).map(|previous| previous.x);
            let ((offset, upstream), x) = geometry.vertical_caret(&metrics, &value, caret, down, preferred_x);
            (offset, upstream, Some(x))
        } else {
            let (offset, upstream) = geometry.line_edge(&metrics, &value, caret, matches!(action, Action::End { .. }));
            (offset, upstream, None)
        };
        let offset = value[..offset].encode_utf16().count() as u32;
        let changed = self.edit_text(engine, node, Action::MoveTo { offset, extend, upstream })?;
        if let Some(x) = preferred_x {
            let selection = engine.host.doc.borrow().text_selection(node)?;
            self.vertical = Some(VerticalCaret { node, value, selection, upstream, geometry, x });
        }
        Some(changed)
    }

    /// Apply a native key to the active document after keydown is accepted.
    /// Some indicates the key was handled, even if it did not change the value.
    pub(crate) fn edit_text(&mut self, engine: &mut JsEngine, node: NodeId, action: crate::text_edit::Action) -> Option<bool> {
        use crate::text_edit::{Action, plan};
        self.vertical = None;
        let event = match &action {
            Action::Insert(text) if text == "\n" => Some(("insertLineBreak", None)),
            Action::Insert(text) => Some(("insertText", Some(text.as_str()))),
            Action::Paste(text) => Some(("insertFromPaste", Some(text.as_str()))),
            Action::Cut => Some(("deleteByCut", None)),
            Action::Backspace => Some(("deleteContentBackward", None)),
            Action::Delete => Some(("deleteContentForward", None)),
            _ => None,
        };
        let focus_stamp = matches!(&action, Action::Paste(_) | Action::Cut).then(|| engine.host.focus_stamp());
        let initial_edit = {
            let doc = engine.host.doc.borrow();
            if !visible_target(&doc, node) || !doc.dialog_allows_interaction(node) { return Some(false); }
            plan(&doc, node, action.clone())?
        };
        if let Some((input_type, data)) = event.filter(|_| initial_edit.value_changed) {
            if engine.dispatch_text_input_event(node, UiEvent::cancelable("beforeinput"), input_type, data).unwrap_or(true) {
                return Some(false);
            }
        }
        if focus_stamp.as_ref().is_some_and(|stamp| !engine.host.matches_focus_stamp(stamp)
            || engine.focused_node() != Some(node))
        {
            return Some(false);
        }
        let (previous, changed) = {
            let mut doc = engine.host.doc.borrow_mut();
            if !visible_target(&doc, node) || !doc.dialog_allows_interaction(node) { return Some(false); }
            let Some(edit) = plan(&doc, node, action.clone()) else { return Some(false); };
            if matches!(&action, Action::Cut) && edit != initial_edit { return Some(false); }
            let upstream = matches!(&action, Action::MoveTo { upstream: true, .. });
            let affinity_changed = matches!(&action, Action::MoveTo { .. } | Action::Place(_) | Action::Drag { .. })
                && upstream != doc.text_caret_upstream(node);
            let scroll = match &action { Action::Drag { scroll, .. } => *scroll, _ => None };
            let scroll_changed = matches!(&action, Action::Drag { .. })
                && scroll != doc.text_control_view_offset(node);
            if !edit.value_changed && !edit.selection_changed && !affinity_changed && !scroll_changed {
                return Some(false);
            }
            let previous = doc.text_selection(node)?;
            let value = doc.text_control_edit_value(node)?;
            if !edit.apply(&mut doc, node) { return Some(false); }
            doc.set_text_caret_upstream(node, upstream);
            doc.set_text_control_view_offset(node, scroll);
            let changed = doc.text_control_edit_value(node).as_deref() != Some(value.as_str());
            if changed {
                self.values.entry(node_path(&doc, node)).or_insert(value);
            }
            (previous, changed)
        };
        engine.native_text_selection_changed(node, previous);
        if let Some((input_type, data)) = event.filter(|_| changed) {
            let _ = engine.dispatch_text_input_event(node, UiEvent::notification("input"), input_type, data);
        }
        Some(changed)
    }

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
            if native_focus.is_some() {
                self.vertical = None;
            }

            // fields the user reset go back to what the page had
            for path in self.applied.values.keys().filter(|path| !forms.values.contains_key(*path)) {
                if let (Some(node), Some(value)) = (path_to_node(&doc, path), self.values.remove(path)) {
                    if !keeps_live_value(&doc, node) {
                        doc.set_attribute(node, "value", &value);
                    }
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
            delta.checked.retain(|path, checked| {
                self.applied.checked.get(path) != Some(checked)
                    || self.applied.live_value_edits.get(path) != delta.live_value_edits.get(path)
            });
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
            for (path, &checked) in &delta.checked {
                if let Some(node) = path_to_node(&doc, path) {
                    let notify = if doc.is_input_type(node, "checkbox") {
                        checked != doc.input_checked(node) || doc.input_indeterminate(node)
                    } else {
                        checked && doc.is_input_type(node, "radio") && !doc.input_checked(node)
                    };
                    if notify {
                        events.push((node, UiEvent::notification("input")));
                        events.push((node, UiEvent::notification("change")));
                    }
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
                    if doc.text_selection_applies(node) {
                        self.values.remove(&path);
                    }
                }
            }
            doc.apply_without_details_toggle_tasks(|doc| delta.apply(doc));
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
        Activation::Click { hit: engine.host.doc.borrow().get_element_by_id(id).unwrap(), x: 0.0, y: 0.0, pointer: 0, input: PointerClick::default(), form_mouse_release: None }
    }

    const FORM: &str = "<form id=f><input id=u name=u><input id=p type=password name=p>
        <button id=go>Go</button></form><a id=a href=/x onclick='return false'>x</a>";

    #[test]
    fn document_map_click_uses_the_region_and_revalidates_after_handlers() {
        let mut engine = engine(
            "<img id=i usemap='#m'><map name=m><area id=a href='/first' shape=rect coords='0,0,20,20'>             <area id=b shape=default></map>",
            "var seen = ''; document.addEventListener('click', e => { seen = e.target.id; });",
        );
        let click = {
            let doc = engine.host.doc.borrow();
            MapClick {
                image: doc.get_element_by_id("i").unwrap(),
                area: doc.get_element_by_id("a").unwrap(),
                point: (10.0, 10.0),
                rect: (0.0, 0.0, 40.0, 40.0),
            }
        };
        assert!(!activate(&mut engine, &Activation::MapClick(click)));
        assert_eq!(text(&mut engine, "seen"), "a");

        engine.eval("document.getElementById('a').onclick = e => e.preventDefault()").unwrap();
        assert!(activate(&mut engine, &Activation::MapClick(click)));
        engine.eval("document.getElementById('a').onclick = () => document.getElementById('i').removeAttribute('usemap')").unwrap();
        assert!(activate(&mut engine, &Activation::MapClick(click)));

        engine.eval("seen = ''; document.getElementById('i').setAttribute('usemap', '#m')").unwrap();
        let no_link = MapClick {
            area: engine.host.doc.borrow().get_element_by_id("b").unwrap(),
            point: (35.0, 35.0),
            ..click
        };
        assert!(!activate(&mut engine, &Activation::MapClick(no_link)));
        assert_eq!(text(&mut engine, "seen"), "b");
    }

    #[test]
    fn timer_post_is_visible_to_nested_scheduler() {
        let mut page = engine("<form id=f method=post action='/posted'><input name=q value=test></form>", "");
        let actions = Rc::new(ScriptActions::default());
        actions.attach(&page, true, LinkPolicy::Unrestricted);
        page.eval("setTimeout(() => document.getElementById('f').requestSubmit(), 0)").unwrap();
        page.pump_timers_until_quiet(50).unwrap();
        assert!(actions.has_pending());
        assert!(matches!(actions.take(), Some(ControlAction::Navigate { request: crate::forms::Submission::Post { .. }, .. })));
        assert!(!actions.has_pending());
    }

    #[test]
    fn scripted_submissions_replace_only_the_same_forms_pending_navigation() {
        let mut page = engine(
            "<form id=first action='/old' target=one></form>
             <form id=second action='/separate' target=two method=post>
               <input name=q value=body>
             </form>",
            "",
        );
        let actions = Rc::new(ScriptActions::default());
        actions.attach(&page, true, LinkPolicy::Unrestricted);
        page.eval(r#"
            const first = document.getElementById('first');
            const second = document.getElementById('second');
            first.submit();
            second.submit();
            Promise.resolve().then(() => {
                first.action = '/new';
                first.target = 'three';
                first.submit();
            });
        "#).unwrap();
        page.pump_timers_until_quiet(50).unwrap();

        let mut pending = actions.take_all();
        let Some(ControlAction::Navigate {
            request: crate::Submission::Post { url, body, .. }, target, ..
        }) = pending.next() else { panic!("the independent form's POST is queued first"); };
        assert_eq!(url, "https://example.test/separate");
        assert_eq!(body, b"q=body");
        assert_eq!(target.as_deref(), Some("two"));
        let Some(ControlAction::Navigate {
            request: crate::Submission::Get { url, .. }, target, ..
        }) = pending.next() else { panic!("the first form's new GET replaces its old task"); };
        assert_eq!(url, "https://example.test/new?");
        assert_eq!(target.as_deref(), Some("three"));
        assert!(pending.next().is_none());
        assert!(!actions.has_pending());
    }

    #[test]
    fn native_label_click_uses_the_control_that_received_the_trusted_click() {
        let mut engine = engine(
            "<label id=l for=a><span id=hit>Toggle</span></label>
             <input id=a type=checkbox><input id=b type=checkbox>",
            "var log = [], l = document.getElementById('l'), b = document.getElementById('b');
             l.onclick = e => { log.push(e.target.id, b.checked); l.htmlFor = 'b'; };
             b.onclick = e => { log.push(e.target.id, e.isTrusted, b.checked); l.htmlFor = 'a'; };
             b.oninput = e => log.push(e.type);
             b.onchange = e => log.push(e.type);",
        );
        let activation = click(&engine, "hit");
        let forwarded = engine.host.doc.borrow().get_element_by_id("b");
        let outcome = activate_at_with_outcome(&mut engine, &activation, Instant::now());
        assert!(!outcome.canceled);
        assert_eq!(outcome.label_control, forwarded);
        assert_eq!(outcome.checkable_default, forwarded);
        assert_eq!(text(&mut engine, "log.join(',')"), "hit,false,b,true,true,input,change");
    }

    #[test]
    fn native_label_forwards_branded_pointer_input_and_modifiers() {
        let mut engine = engine(
            "<label id=l for=c>Toggle</label><input id=c type=checkbox>",
            "var seen = [], l = document.getElementById('l'), c = document.getElementById('c');
             for (const target of [l, c]) target.onclick = e => {
               seen.push([e.target.id, e instanceof PointerEvent, e instanceof MouseEvent,
                   e.isTrusted, e.pointerType, e.pointerId, e.isPrimary, e.detail,
                   e.clientX, e.clientY, e.shiftKey, e.getModifierState('Alt')].join(':'));
             };",
        );
        let hit = {
            let doc = engine.host.doc.borrow();
            let label = doc.get_element_by_id("l").unwrap();
            doc.first_child(label).unwrap()
        };
        let input = PointerClick {
            pointer_type: "mouse", pointer_id: 1, detail: 2, client: [21, 33],
            shift: true, alt: true, ..PointerClick::default()
        };
        let activation = Activation::Click { hit, x: 21.0, y: 33.0, pointer: 0, input, form_mouse_release: None };
        assert!(!activate(&mut engine, &activation));
        assert_eq!(text(&mut engine, "seen.join('|')"),
            "l:true:true:true:mouse:1:true:2:21:33:true:true|c:true:true:true:mouse:1:true:2:21:33:true:true");

        engine.eval("seen = []; l.click()").unwrap();
        assert_eq!(text(&mut engine, "seen.join('|')"),
            "l:true:true:false::-1:false:0:0:0:false:false|c:true:true:false::-1:false:0:0:0:false:false");
    }

    #[test]
    fn native_label_click_cancellation_and_interactive_descendants() {
        let mut engine = engine(
            "<label id=l for=c><span id=hit>Toggle</span><a id=link href=/link>Link</a></label>
             <input id=c type=checkbox disabled>",
            "var log = [], l = document.getElementById('l'), c = document.getElementById('c');
             l.onclick = e => log.push(e.target.id);
             c.onclick = e => { log.push(e.target.id, c.checked); e.preventDefault(); };",
        );
        let activation = click(&engine, "hit");
        assert!(activate(&mut engine, &activation));
        assert_eq!(text(&mut engine, "log.join(',')"), "hit");
        engine.eval("log = []; c.disabled = false;").unwrap();
        assert!(activate(&mut engine, &activation));
        assert_eq!(text(&mut engine, "[...log, c.checked].join(',')"), "hit,c,true,false");

        engine.eval("log = []; l.onclick = e => { log.push(e.target.id); e.preventDefault(); };").unwrap();
        assert!(activate(&mut engine, &activation));
        assert_eq!(text(&mut engine, "log.join(',')"), "hit");

        engine.eval("log = []; l.onclick = e => log.push(e.target.id);").unwrap();
        let link = click(&engine, "link");
        assert!(!activate(&mut engine, &link));
        assert_eq!(text(&mut engine, "[...log, c.checked].join(',')"), "link,false");
    }

    #[test]
    fn native_label_inside_modal_does_not_forward_to_inert_control() {
        let mut engine = engine(
            "<dialog id=d><label id=l for=c>Toggle</label></dialog><input id=c type=checkbox>",
            "var seen = [], c = document.getElementById('c');
             c.onclick = () => seen.push('control');
             document.getElementById('l').onclick = () => seen.push('label');
             document.getElementById('d').showModal();",
        );
        let activation = click(&engine, "l");
        assert!(activate(&mut engine, &activation));
        assert_eq!(text(&mut engine, "[...seen, c.checked].join(',')"), "label,false");
    }

    #[test]
    fn native_checkable_click_pre_activates_and_rolls_back_when_canceled() {
        let mut page = engine(
            "<input id=c type=checkbox>",
            "var c = document.getElementById('c'), seen = []; c.indeterminate = true;\
             c.addEventListener('click', e => seen.push('click:' + c.checked + ':' + c.indeterminate + ':' + e.isTrusted));\
             for (const type of ['input', 'change']) c.addEventListener(type, e => seen.push(type + ':' + c.checked + ':' + e.isTrusted));",
        );
        let node = page.host.doc.borrow().get_element_by_id("c").unwrap();
        let stale_document = page.host.doc.borrow().clone();
        let activation = click(&page, "c");
        let accepted = activate_at_with_outcome(&mut page, &activation, Instant::now());
        assert!(!accepted.canceled);
        assert_eq!(accepted.checkable_default, Some(node));
        assert!(page.host.doc.borrow().input_checked(node));
        assert_eq!(text(&mut page, "seen.join('|')"),
            "click:true:false:true|input:true:true|change:true:true");
        let mut stale_forms = FormState::default();
        stale_forms.checked.insert(node_path(&stale_document, node), false);
        stale_forms.accept_native_checkable(&stale_document, node);
        let mut transferred = page.host.doc.borrow().clone();
        stale_forms.apply_to_snapshot(&mut transferred, false);
        assert!(transferred.input_checked(node), "UI transfer must preserve the worker's committed value");

        page.eval("seen = []; c.checked = false; c.indeterminate = true; c.onclick = e => { seen.push('click:' + c.checked); e.preventDefault(); }").unwrap();
        let canceled = activate_at_with_outcome(&mut page, &activation, Instant::now());
        assert!(canceled.canceled);
        assert_eq!(canceled.checkable_default, None);
        assert!(!page.host.doc.borrow().input_checked(node));
        assert!(page.host.doc.borrow().input_indeterminate(node));
        assert_eq!(text(&mut page, "seen.join('|')"), "click:true:false:true|click:true");
    }

    #[test]
    fn native_keyboard_radio_click_commits_the_shared_group_once() {
        let mut page = engine(
            "<input id=a type=radio name=g checked><input id=b type=radio name=g>",
            "var a = document.getElementById('a'), b = document.getElementById('b'), seen = [];\
             b.addEventListener('click', e => seen.push('click:' + b.checked + ':' + e.isTrusted));\
             b.addEventListener('input', () => seen.push('input')); b.addEventListener('change', () => seen.push('change'));",
        );
        let node = page.host.doc.borrow().get_element_by_id("b").unwrap();
        let path = node_path(&page.host.doc.borrow(), node);
        let result = activate_at_with_outcome(
            &mut page,
            &Activation::Keyboard { path },
            Instant::now(),
        );
        assert!(!result.canceled);
        assert_eq!(result.checkable_default, Some(node));
        let doc = page.host.doc.borrow();
        assert!(!doc.input_checked(doc.get_element_by_id("a").unwrap()));
        assert!(doc.input_checked(node));
        drop(doc);
        assert_eq!(text(&mut page, "seen.join('|')"), "click:true:true|input|change");
    }

    #[test]
    fn scripted_link_uses_post_click_attributes_and_blocks_reentry() {
        let mut page = engine(
            "<base href='/initial/' target='named'><a id=a href=old><span id=label>Go</span></a>",
            "",
        );
        let actions = Rc::new(ScriptActions::default());
        actions.attach(&page, true, LinkPolicy::Unrestricted);
        page.eval(r#"
            const a = document.getElementById('a');
            let clicks = 0;
            a.addEventListener('click', event => {
                if (event.isTrusted) throw new Error('expected a synthetic click');
                clicks++;
                a.click();
                a.href = 'new';
                document.querySelector('base').href = '/updated/';
            });
            a.click();
        "#).unwrap();
        let Some(ControlAction::FollowLink(link)) = actions.take() else { panic!("missing link activation") };
        assert_eq!(link.url, "https://example.test/updated/new");
        assert_eq!(link.target.as_deref(), Some("named"));
        assert!(!link.user_activation);
        assert_eq!(text(&mut page, "String(clicks)"), "1");
        page.eval("document.getElementById('label').click()").unwrap();
        assert!(matches!(actions.take(), Some(ControlAction::FollowLink(_))));
        page.eval("a.onclick = () => false; a.click()").unwrap();
        assert!(actions.take().is_none());
    }

    #[test]
    fn scripted_link_respects_document_liveness_and_local_file_rules() {
        let mut page = engine("<map><area id=area href='/area'></map>", "");
        let actions = Rc::new(ScriptActions::default());
        actions.attach(&page, false, LinkPolicy::from_sandbox(Some("allow-scripts")));
        page.eval("document.getElementById('area').click()").unwrap();
        let Some(ControlAction::FollowLink(link)) = actions.take() else { panic!("missing area activation") };
        assert_eq!(link.url, "https://example.test/area");
        page.eval(r#"
            for (const element of [
                document.createElement('area'),
                document.implementation.createHTMLDocument('').createElement('a'),
            ]) {
                element.href = 'https://example.test/ignored';
                element.click();
            }
            const detached = document.createElement('a');
            detached.href = 'file:///ignored';
            detached.click();
        "#).unwrap();
        assert!(actions.take().is_none());
        page.eval("detached.href = '/detached'; detached.click()").unwrap();
        let Some(ControlAction::FollowLink(link)) = actions.take() else { panic!("missing detached anchor activation") };
        assert_eq!(link.url, "https://example.test/detached");
    }

    #[test]
    fn scripted_downloads_respect_sandbox_and_click_cancellation() {
        let html = "<map><area id=area href='/file' download='map.txt'></map>";
        let actions = Rc::new(ScriptActions::default());
        let mut page = engine(html, "");
        actions.attach(&page, false, LinkPolicy::from_sandbox(Some("allow-scripts")));
        page.eval("document.getElementById('area').click()").unwrap();
        assert!(actions.take().is_none());

        actions.attach(&page, false, LinkPolicy::from_sandbox(Some("allow-scripts allow-downloads")));
        page.eval("document.getElementById('area').click()").unwrap();
        assert!(matches!(actions.take(), Some(ControlAction::Download(_))));
        page.eval("const a = document.getElementById('area'); a.onclick = () => false; a.click()").unwrap();
        assert!(actions.take().is_none());
    }

    #[test]
    fn response_sandbox_restricts_navigation_and_passes_popup_permissions() {
        use crate::frames::Target;
        let url = "https://example.test/source";
        let mut doc = donnatella_html::parse("<a href='/next' target='_blank'>Open</a>");
        for (tokens, popup, inherited) in [
            ("", false, false),
            ("allow-popups-to-escape-sandbox", false, false),
            ("allow-popups", true, true),
            ("allow-popups allow-popups-to-escape-sandbox", true, false),
        ] {
            doc.set_policy(donnatella_dom::Policy::response(url, &[
                ("Content-Security-Policy".into(), format!("sandbox allow-top-navigation-by-user-activation {tokens}")),
            ]));
            let policy = LinkPolicy::from_document(&doc);
            assert!(!policy.permits(1, &Target::Top, false));
            assert!(policy.permits(1, &Target::Top, true));
            assert_eq!(policy.permits_top_level(&Target::New(None)), popup);
            if popup {
                let inherited_sandbox = policy.popup_sandbox();
                assert_eq!(inherited_sandbox.is_some(), inherited);
                if let Some(sandbox) = inherited_sandbox {
                    let mut next = donnatella_dom::Policy::response("https://example.test/other", &[]);
                    next.restrict_sandbox(sandbox);
                    assert!(next.sandboxed_origin());
                    assert!(!next.forms_allowed());
                }
            }
        }
    }

    #[test]
    fn scripted_link_targets_apply_the_committed_sandbox_policy() {
        use crate::frames::Target;
        let ordinary = LinkPolicy::from_sandbox(Some("allow-scripts allow-forms"));
        assert!(ordinary.permits(1, &Target::Frame(1), false));
        assert!(!ordinary.permits(1, &Target::Frame(2), true));
        assert!(!ordinary.permits(1, &Target::Top, true));
        assert!(!ordinary.permits(1, &Target::New(None), true));
        let top = LinkPolicy::from_sandbox(Some("allow-top-navigation-by-user-activation"));
        assert!(!top.permits(1, &Target::Top, false));
        assert!(top.permits(1, &Target::Top, true));
        assert!(LinkPolicy::from_sandbox(Some("allow-top-navigation")).permits(1, &Target::Top, false));
        let inherited = LinkPolicy::from_sandbox(Some("allow-popups"));
        assert!(inherited.permits(1, &Target::New(None), true));
        assert!(inherited.popup_sandbox().is_some());
        let escape = LinkPolicy::from_sandbox(Some("allow-popups allow-popups-to-escape-sandbox"));
        assert!(escape.permits(1, &Target::New(None), false));
        assert!(escape.popup_sandbox().is_none());
    }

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
    fn reassociated_submitter_keeps_the_original_submission() {
        for native in [false, true] {
            for event in ["submit", "formdata"] {
                let mut page = engine(
                    "<form id=original action=/original target=original-frame>
                        <input name=q value=original>
                        <button id=go name=clicked value=yes formaction=/override formmethod=post
                                formenctype=text/plain formtarget=override-frame>Send</button>
                     </form>
                     <form id=other action=/wrong><input name=q value=wrong></form>",
                    "var original = document.getElementById('original'), go = document.getElementById('go');",
                );
                page.eval(&format!("original.addEventListener('{event}', () => go.setAttribute('form', 'other'))"))
                    .unwrap();
                let action = if native {
                    let click = click(&page, "go");
                    let activated = activate_at_with_outcome(&mut page, &click, Instant::now());
                    let (form, button) = activated.submission.expect("accepted native submission");
                    assert!(!activated.canceled);
                    let submitter = button.map(|node| crate::forms::Submitter { node, image_coordinates: (0, 0) });
                    crate::native_submission_action(&mut page, form, submitter)
                } else {
                    let actions = Rc::new(ScriptActions::default());
                    actions.attach(&page, true, LinkPolicy::Unrestricted);
                    page.eval("original.requestSubmit(go)").unwrap();
                    actions.take()
                };
                assert_eq!(text(&mut page, "go.form.id"), "other");
                let expected_entries = if event == "submit" { "q=original\r\n" } else { "q=original\r\nclicked=yes\r\n" };
                let Some(ControlAction::Navigate {
                    request: crate::forms::Submission::Post { url, content_type, body, .. }, target, ..
                }) = action else { panic!("expected POST from native={native}, event={event}") };
                assert_eq!(url, "https://example.test/override");
                assert_eq!(target.as_deref(), Some("override-frame"));
                assert_eq!(content_type, "text/plain");
                assert_eq!(body, expected_entries.as_bytes());
            }
        }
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
    fn implicit_submission_counts_owned_inputs_in_the_form_tree() {
        let mut page = engine("<div id=host></div>", r#"
            var shadow = document.getElementById('host').attachShadow({mode: 'open'});
            shadow.innerHTML = '<form id=f><input id=field type=unknown><input type=date>' +
                '<textarea id=search enterkeyhint=search></textarea></form>' +
                '<input id=other form=f type=number>';
        "#);
        let (form, field, search) = {
            let doc = page.host.doc.borrow();
            let host = doc.get_element_by_id("host").unwrap();
            let root = doc.shadow_root(host).unwrap().node;
            let find = |id| doc.get_element_by_id_in_tree(root, id).unwrap();
            (find("f"), find("field"), find("search"))
        };
        assert!(crate::implicit_submitter(&page.host.doc.borrow(), field).is_none());
        page.eval("shadow.getElementById('other').remove()").unwrap();
        {
            let doc = page.host.doc.borrow();
            assert!(matches!(crate::implicit_submitter(&doc, field), Some((owner, None)) if owner == form));
            assert!(crate::implicit_submitter(&doc, search).is_none());
            assert!(!crate::forms::enter_submits(&doc, search));
        }
        page.eval("shadow.getElementById('f').appendChild(document.createElement('button'))").unwrap();
        let doc = page.host.doc.borrow();
        assert!(crate::forms::enter_submits(&doc, search));
        assert!(matches!(crate::implicit_submitter(&doc, search), Some((owner, Some(_))) if owner == form));
    }

    #[test]
    fn repeated_dialog_submissions_dispatch_close_even_with_the_same_value() {
        let mut page = engine(
            "<dialog id=d><form method=dialog><button value=ok>OK</button></form></dialog>",
            "var d = document.getElementById('d'), closeEvents = []; d.showModal();
             d.addEventListener('close', e => closeEvents.push(e.target.returnValue));
             d.addEventListener('cancel', () => closeEvents.push('cancel'));",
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
        assert_eq!(text(&mut page, "closeEvents.join()"), "ok,ok");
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
    fn native_text_input_edits_preserve_default_value_and_script_changes() {
        let mut page = engine(
            "<form id=f><input id=i name=q value=seed></form>",
            "var input = document.getElementById('i'), seen = [];
             input.addEventListener('input', () => seen.push(input.value));",
        );
        let (form, field, path) = {
            let doc = page.host.doc.borrow();
            let field = doc.get_element_by_id("i").unwrap();
            (doc.get_element_by_id("f").unwrap(), field, node_path(&doc, field))
        };
        let mut forms = FormState::default();
        let mut live = LiveForms::default();

        assert!(forms.edit(&page.host.doc.borrow(), &path, |value| value.push('!')));
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.join()"), "seed!");
        assert_eq!(page.host.doc.borrow().get_attribute(field, "value"), Some("seed"));
        page.eval("input.defaultValue = 'latest'; input.value = 'scripted';").unwrap();
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "input.value"), "scripted");
        assert_eq!(text(&mut page, "seen.length"), "1");

        forms.reset(&page.host.doc.borrow(), form);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "input.value"), "latest");
    }

    #[test]
    fn native_checkbox_edits_preserve_scripted_state_and_reset_to_the_default() {
        let mut page = engine(
            "<form id=f><input type=checkbox id=c></form>",
            "var c = document.getElementById('c'), seen = [];
             c.onchange = () => seen.push(c.checked);",
        );
        let (form, checkbox) = {
            let doc = page.host.doc.borrow();
            (doc.get_element_by_id("f").unwrap(), doc.get_element_by_id("c").unwrap())
        };
        let mut forms = FormState::default();
        let mut live = LiveForms::default();

        forms.toggle(&mut page.host.doc.borrow().clone(), checkbox);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.join()"), "true");
        page.eval("c.checked = false;").unwrap();
        live.apply(&mut page, &forms);
        let mut snapshot = page.host.doc.borrow().clone();
        forms.apply_to_snapshot(&mut snapshot, true);
        assert!(!snapshot.input_checked(checkbox));

        forms.toggle(&mut snapshot, checkbox);
        assert!(snapshot.input_checked(checkbox));
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.join()"), "true,true");
        assert_eq!(text(&mut page, "c.defaultChecked"), "false");

        forms.reset(&page.host.doc.borrow(), form);
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "c.checked"), "false");
    }

    #[test]
    fn native_textarea_input_exposes_length_validity_and_script_value_clears_it() {
        let mut page = engine(
            "<textarea id=t minlength=4></textarea>",
            "var t = document.getElementById('t'), seen = []; \
             t.addEventListener('input', () => { t.defaultValue = t.value; \
               seen.push(t.validity.tooShort && !t.checkValidity()); });",
        );
        let node = page.host.doc.borrow().get_element_by_id("t").unwrap();
        let mut forms = LiveForms::default();
        assert_eq!(forms.edit_text(&mut page, node, crate::text_edit::Action::Insert("x".into())), Some(true));
        assert_eq!(text(&mut page, "seen.join()"), "true");
        assert_eq!(text(&mut page, "t.validity.tooShort"), "true");
        page.eval("t.value = 'a'").unwrap();
        assert_eq!(text(&mut page, "t.validity.tooShort"), "false");
    }

    #[test]
    fn native_textarea_vertical_keys_preserve_the_column_and_selection_anchor() {
        use donnatella_dom::SelectionDirection;
        use donnatella_layout::{BoxKind, BoxNode, ResolvedProps, box_tree::ControlKind};
        use gtk4::gdk::Key;

        let mut page = engine(
            "<textarea id=t readonly>a😀bcd\nx\na😀bcd</textarea><input id=i>",
            "var t = document.getElementById('t'), inputs = 0;
             t.focus(); t.setSelectionRange(3, 3);
             t.oninput = t.onbeforeinput = () => inputs++;",
        );
        let node = page.host.doc.borrow().get_element_by_id("t").unwrap();
        let mut forms = LiveForms::default();
        let mut field = BoxNode::new(BoxKind::Replaced, Some(node), ResolvedProps::default());
        field.width = 300.0;
        field.height = 75.0;
        field.control_appearance.kind = ControlKind::Textarea { cols: 20, rows: 3 };
        let mut edit = |page: &mut JsEngine, key, extend| {
            let action = text_key_action(&page.host.doc.borrow(), node, key, extend, false).unwrap();
            let geometry = TextareaGeometry::from_box(&field);
            assert_eq!(forms.edit_text_key(page, node, action, geometry), Some(false));
            page.host.doc.borrow().text_selection(node).unwrap()
        };

        assert_eq!(edit(&mut page, Key::Down, false).start, 8);
        assert_eq!(edit(&mut page, Key::KP_Down, false).start, 12);
        assert_eq!(edit(&mut page, Key::Up, true), TextSelection {
            start: 8, end: 12, direction: SelectionDirection::Backward,
        });
        assert_eq!(edit(&mut page, Key::Up, true), TextSelection {
            start: 3, end: 12, direction: SelectionDirection::Backward,
        });
        assert_eq!(edit(&mut page, Key::Down, true).start, 8);
        assert_eq!(edit(&mut page, Key::Down, true).start, 12);
        assert_eq!(text(&mut page, "inputs"), "0");
        let doc = page.host.doc.borrow();
        let input = doc.get_element_by_id("i").unwrap();
        assert!(text_key_action(&doc, input, Key::Down, false, false).is_none());
    }

    #[test]
    fn native_textarea_home_end_preserve_soft_wrap_edges_and_shift_anchor() {
        use donnatella_dom::SelectionDirection::{Backward, Forward};
        use donnatella_layout::{BoxKind, BoxNode, ResolvedProps, box_tree::ControlKind};
        use gtk4::gdk::Key;

        let mut page = engine(
            "<textarea id=t readonly>éééééééééééééééééééé\nnext</textarea><input id=i value=hello>",
            "var t=document.getElementById('t'), i=document.getElementById('i'); t.focus(); t.setSelectionRange(1, 1);",
        );
        let node = page.host.doc.borrow().get_element_by_id("t").unwrap();
        let mut field = BoxNode::new(BoxKind::Replaced, Some(node), ResolvedProps::default());
        field.width = 60.0;
        field.height = 60.0;
        field.control_appearance.kind = ControlKind::Textarea { cols: 10, rows: 3 };
        let geometry = TextareaGeometry::from_box(&field).unwrap();
        let value = page.host.doc.borrow().text_control_edit_value(node).unwrap();
        let (byte, upstream) = geometry.line_edge(&PangoMetrics::new(), &value, (2, false), true);
        let edge = value[..byte].encode_utf16().count() as u32;
        assert!(upstream && edge > 1 && edge < 20);

        let mut forms = LiveForms::default();
        let mut edit = |page: &mut JsEngine, key, extend| {
            let action = text_key_action(&page.host.doc.borrow(), node, key, extend, false).unwrap();
            assert_eq!(forms.edit_text_key(page, node, action, Some(geometry.clone())), Some(false));
            let doc = page.host.doc.borrow();
            (doc.text_selection(node).unwrap(), doc.text_caret_upstream(node))
        };
        let (selected, upstream) = edit(&mut page, Key::KP_End, true);
        assert_eq!(selected, TextSelection { start: 1, end: edge, direction: Forward });
        assert!(upstream);
        let (selected, upstream) = edit(&mut page, Key::Home, true);
        assert_eq!(selected, TextSelection { start: 0, end: 1, direction: Backward });
        assert!(!upstream);
        let (selected, upstream) = edit(&mut page, Key::End, false);
        assert_eq!((selected.start, selected.end, upstream), (edge, edge, true));
        page.eval("t.setSelectionRange(t.selectionStart, t.selectionEnd)").unwrap();
        let (selected, upstream) = edit(&mut page, Key::KP_Home, false);
        assert_eq!((selected.start, selected.end, upstream), (edge, edge, false));

        page.eval("i.focus(); i.setSelectionRange(2, 2)").unwrap();
        let input = page.host.doc.borrow().get_element_by_id("i").unwrap();
        let action = text_key_action(&page.host.doc.borrow(), input, Key::End, true, false).unwrap();
        assert_eq!(forms.edit_text_key(&mut page, input, action, None), Some(false));
        assert_eq!(page.host.doc.borrow().text_selection(input).unwrap(), TextSelection {
            start: 2, end: 5, direction: Forward,
        });
    }

    #[test]
    fn native_text_edit_respects_beforeinput_and_rechecks_the_selection() {
        let mut page = engine(
            "<input id=i value=seed>",
            "var input = document.getElementById('i'), seen = [];
             input.addEventListener('beforeinput', e => {
                 seen.push(e.inputType + ':' + e.data);
                 if (e.data === 'x') e.preventDefault();
                 else input.setSelectionRange(1, 3);
             });
             input.addEventListener('input', e => seen.push(input.value + ':' + e.isTrusted));",
        );
        let node = page.host.doc.borrow().get_element_by_id("i").unwrap();
        let mut forms = LiveForms::default();
        assert_eq!(forms.edit_text(&mut page, node, crate::text_edit::Action::Insert("x".into())), Some(false));
        assert_eq!(text(&mut page, "input.value"), "seed");
        assert_eq!(forms.edit_text(&mut page, node, crate::text_edit::Action::Insert("Q".into())), Some(true));
        assert_eq!(text(&mut page, "seen.join()"), "insertText:x,insertText:Q,sQd:true");
        assert_eq!(page.host.doc.borrow().text_selection(node).unwrap().start, 2);
    }

    #[test]
    fn native_grapheme_edit_reports_utf16_selection_and_trusted_deletion() {
        use gtk4::gdk::Key;

        let mut page = engine(
            "<textarea id=t>A👩🏾‍🔬B</textarea>",
            "var t = document.getElementById('t'), seen = [];
             t.setSelectionRange(1, 1);
             t.onbeforeinput = e => seen.push(e.inputType + ':' + t.value);
             t.oninput = e => seen.push(e.isTrusted + ':' + t.value);",
        );
        let node = page.host.doc.borrow().get_element_by_id("t").unwrap();
        let mut forms = LiveForms::default();
        let action = |page: &JsEngine, key| text_key_action(&page.host.doc.borrow(), node, key, false, false).unwrap();
        let right = action(&page, Key::Right);
        assert_eq!(forms.edit_text(&mut page, node, right), Some(false));
        assert_eq!(text(&mut page, "t.selectionStart + ',' + t.selectionEnd"), "8,8");
        let backspace = action(&page, Key::BackSpace);
        assert_eq!(forms.edit_text(&mut page, node, backspace), Some(true));
        assert_eq!(text(&mut page, "t.selectionStart + ',' + t.selectionEnd"), "1,1");
        assert_eq!(text(&mut page, "seen.join()"), "deleteContentBackward:A👩🏾‍🔬B,true:AB");
    }

    #[test]
    fn native_live_value_edits_and_resets_preserve_the_markup_default() {
        let mut page = engine(
            "<form id=f action=/result><textarea id=t name=note>seed</textarea><button id=reset type=reset>Reset</button></form>",
            "var f = document.getElementById('f'), t = document.getElementById('t'), seen = [], resets = [];
             t.addEventListener('input', () => seen.push([t.value, t.defaultValue, t.textContent].join(':')));
             f.onreset = e => {
                 resets.push(e instanceof Event && e.isTrusted && e.bubbles && e.cancelable &&
                     !e.composed && e.target === f);
                 t.defaultValue = 'latest';
                 if (seen.length === 1) e.preventDefault();
             };",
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
        assert_eq!(text(&mut page, "resets.join()"), "true,true,true");
        forms.values.insert(path, "script default".into());
        live.apply(&mut page, &forms);
        assert_eq!(text(&mut page, "seen.length"), "3");

        page.eval("t.value = 'from handler';").unwrap();
        let mut doc = page.host.doc.borrow().clone();
        let crate::ControlAction::Navigate { request: crate::forms::Submission::Get { url, .. }, .. } =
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
        page.set_requester(std::sync::Arc::new(|request| {
            if !request.url.starts_with("https://example.test/") { return None; }
            assert_eq!(request.url, "https://example.test/api/login");
            assert_eq!(request.headers, vec![
                ("Content-Type".into(), "application/json".into()),
            ]);
            Some(donnatella_js::ScriptResponse {
                url: request.url.clone(), status: 200, status_text: "OK".into(),
                headers: Vec::new(), body: b"yes".to_vec(),
            })
        }));
        page.eval("ask('/api/login'); ask('https://elsewhere.test/api/login');").unwrap();
        page.pump_timers_until_quiet(10).unwrap();
        page.pump_requests(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(text(&mut page, "out.sort().join()"), "200,refused,yes");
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
        let down = |key, shift| Activation::KeyDown { path: path.clone(), key, shift, control: false };
        assert!(!activate(&mut page, &down(Key::a, false)));
        assert!(activate(&mut page, &down(Key::Return, true)));
        activate(&mut page, &Activation::KeyUp { path: path.clone(), key: Key::a, shift: false, control: false });
        assert_eq!(text(&mut page, "seen.join()"), "keydown:a:65:false,keydown:Enter:13:true,keyup:a:65:false");
    }
}
