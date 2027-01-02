//! Native interaction with the runtime for one retained child response.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use donnatella_css::logical::PhysicalSide;
use donnatella_dom::{Document, NodeId, TemporalInputKind};
use donnatella_js::{JsEngine, NativeFocus, PointerClick, UiEvent};
use gtk4::gdk::Key;

use crate::form_state::{FormState, hit_control, input_type, node_path, text_like};
use crate::forms::{UploadedFile, form_owner, is_disabled, is_submit_button};
use crate::frames;
use crate::page_runtime::{LiveForms, ScriptActions};
use crate::{ControlAction, RangeDrag, activate_control, child_key_default, implicit_submitter,
    start_range_drag, update_range_drag};

#[derive(Clone)]
pub(crate) struct Target {
    pub source: frames::Focus,
    pub host: frames::InlineTarget,
    pub token: Arc<()>,
}

#[derive(Clone)]
pub(crate) struct NestedTarget {
    pub outer: Target,
    pub outer_resource: Option<u64>,
    pub path: Vec<crate::embedded::LiveHop>,
}

#[derive(Clone)]
pub(crate) struct NestedFocus {
    pub target: NestedTarget,
    pub node: NodeId,
    pub sequential: bool,
}

pub(crate) struct NestedValidation {
    pub path: Vec<crate::embedded::LiveHop>,
    pub node: NodeId,
    pub revision: u64,
    pub document: Document,
    pub stamp: donnatella_js::ValidationStamp,
}

pub(crate) enum NestedPicker {
    Validation { node: NodeId, revision: u64, document: Document, stamp: donnatella_js::ValidationStamp },
    Select { node: NodeId, choices: Vec<crate::forms::SelectOption>, multiple: bool },
    Color { node: NodeId, color: donnatella_css::Color, alpha: bool },
    Files { node: NodeId, accept: Option<String>, multiple: bool },
    Temporal { node: NodeId, kind: TemporalInputKind, value: String },
    Datalist { node: NodeId, suggestions: Vec<crate::datalist::Suggestion>, initial: Option<usize>, require_focus: bool },
}

#[derive(Clone, Copy)]
pub(crate) enum PickerControl {
    Validation { node: NodeId },
    Select { node: NodeId, multiple: bool },
    Color { node: NodeId, alpha: bool },
    Files { node: NodeId, multiple: bool },
    Temporal { node: NodeId, kind: TemporalInputKind },
    Datalist { node: NodeId },
}

impl NestedPicker {
    pub(crate) fn control(&self) -> PickerControl {
        match *self {
            Self::Validation { node, .. } => PickerControl::Validation { node },
            Self::Select { node, multiple, .. } => PickerControl::Select { node, multiple },
            Self::Color { node, alpha, .. } => PickerControl::Color { node, alpha },
            Self::Files { node, multiple, .. } => PickerControl::Files { node, multiple },
            Self::Temporal { node, kind, .. } => PickerControl::Temporal { node, kind },
            Self::Datalist { node, .. } => PickerControl::Datalist { node },
        }
    }
}

impl PickerControl {
    pub(crate) fn is_current(self, doc: &Document) -> bool {
        let node = match self {
            Self::Validation { node } | Self::Select { node, .. } | Self::Color { node, .. }
            | Self::Files { node, .. } | Self::Temporal { node, .. } | Self::Datalist { node } => node,
        };
        interactive(doc, node) && !is_disabled(doc, node) && match self {
            Self::Validation { .. } => doc.control_validation_fails(node),
            Self::Select { multiple, .. } => doc.is_html_element(node, "select")
                && doc.has_attribute(node, "multiple") == multiple,
            Self::Color { alpha, .. } => doc.is_input_type(node, "color")
                && doc.has_attribute(node, "alpha") == alpha,
            Self::Files { multiple, .. } => doc.is_input_type(node, "file")
                && doc.has_attribute(node, "multiple") == multiple,
            Self::Temporal { kind, .. } => doc.temporal_input_kind(node) == Some(kind)
                && crate::form_state::temporal_picker_allowed(doc, node),
            Self::Datalist { .. } => crate::datalist::is_suggestible_input(doc, node),
        }
    }
}

pub(crate) enum Action {
    MouseMotion(Option<crate::mouse_motion::Motion>, Option<u64>),
    Focus(Option<NodeId>),
    AccessKey(char),
    CssWheel { hit: NodeId, wheel: crate::frame_scroll::WheelInput, viewport: Option<bool> },
    ResizeFrameset { frameset: NodeId, axis: frames::DividerAxis, boundary: usize, coordinate: f64 },
    PointerPress(u64, Box<Action>, Option<NativeFocus>),
    PointerRelease(Option<PointerHit>),
    PointerReleaseOutside { id: u64, input: PointerClick },
    FocusReveal { node: NodeId, offsets: Vec<[f64; 2]> },
    Click {
        hit: NodeId,
        input: PointerClick,
        focus: Option<NodeId>,
        coordinates: (i32, i32),
        range: Option<RangePress>,
        nested_fragment: Option<frames::NestedFragment>,
        caret: Option<(NodeId, u32)>,
    },
    ServerMapClick {
        image: NodeId,
        input: PointerClick,
        focus: Option<NodeId>,
        point: (f64, f64),
        rect: (f64, f64, f64, f64),
    },
    MapClick {
        image: NodeId,
        area: NodeId,
        point: (f64, f64),
        rect: (f64, f64, f64, f64),
    },
    RangeMove {
        id: u64,
        position: Option<f64>,
        released: bool,
    },
    TextDrag { id: u64, offset: u32, scroll: Option<[u32; 2]>, viewport: Option<[f64; 2]> },
    Clipboard(crate::clipboard::Request),
    Key {
        node: NodeId,
        key: Key,
        range_start: PhysicalSide,
        shift: bool,
        control: bool,
        textarea: Option<Box<donnatella_render::TextareaGeometry>>,
    },
    Select {
        node: NodeId,
        option: NodeId,
        active: bool,
    },
    Files {
        node: NodeId,
        files: Arc<[UploadedFile]>,
    },
    Value {
        node: NodeId,
        value: String,
    },
    ChooseDatalist { node: NodeId, choice: crate::datalist::Suggestion, require_focus: bool },
    Temporal { node: NodeId, kind: TemporalInputKind, value: String },
    Color { node: NodeId, color: donnatella_css::Color },
}

pub(crate) struct PointerHit {
    pub node: NodeId,
    pub point: [f64; 2],
    pub viewport_offset: [f64; 2],
    pub image: Option<crate::link_focus::Rect>,
    pub input: PointerClick,
}

impl PointerHit {
    fn activation(self, doc: &Document) -> Action {
        let input = self.input.at([
            self.point[0] - self.viewport_offset[0], self.point[1] - self.viewport_offset[1],
        ]);
        let point = (self.point[0], self.point[1]);
        if let Some(rect) = self.image {
            if let Some(area) = crate::image_map::area_at(doc, self.node, point, rect) {
                return Action::MapClick { image: self.node, area, point, rect };
            }
            if crate::image_map::server_suffix(doc, self.node, point, rect).is_some() {
                return Action::ServerMapClick {
                    image: self.node, input, focus: crate::pressed_anchor(doc, self.node), point, rect,
                };
            }
        }
        Action::Click {
            hit: self.node, input, focus: crate::pressed_anchor(doc, self.node), coordinates: (0, 0),
            range: None, nested_fragment: None, caret: None,
        }
    }
}

impl Action {
    /// The hyperlink to activate and the element that should match :active.
    fn pointer_link(&self, doc: &Document) -> Option<(NodeId, NodeId)> {
        match *self {
            Self::MapClick { image, area, point, rect }
                if (crate::page_runtime::MapClick { image, area, point, rect }).is_current(doc)
                    && crate::image_map::area_href(doc, image, area).is_some() => Some((area, area)),
            Self::ServerMapClick { image, .. } | Self::Click { hit: image, .. }
                if interactive(doc, image) => crate::pressed_anchor(doc, image).map(|link| (link, image)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RangePress {
    pub id: u64,
    pub position: f64,
    pub thumb_radius: f64,
}

pub(crate) enum Effect {
    None,
    Control(ControlAction),
    Link(NodeId),
    ServerMap { image: NodeId, suffix: String },
    NestedFragment(frames::NestedFragment),
    Scroll(crate::frame_scroll::Motion),
    CssWheel(Option<crate::frame_scroll::WheelInput>),
}

pub(crate) struct RoutedExternalNavigation {
    pub(crate) path: Vec<crate::embedded::LiveHop>,
    pub(crate) navigation: ExternalNavigation,
}

pub(crate) struct ExternalNavigation {
    pub(crate) policy: crate::page_runtime::LinkPolicy,
    pub(crate) request: crate::Submission,
    pub(crate) destination: frames::Target,
}

pub(crate) struct Snapshot {
    pub forms: FormState,
    pub revision: u64,
}

pub(crate) struct Result {
    pub revision: u64,
    pub document: Document,
    pub forms: FormState,
    pub effect: Effect,
    pub dirty: bool,
    pub suggest: bool,
    pub cursor: Option<(u64, Option<crate::cursor::ResolvedCursor>)>,
    pub mouse_motion: bool,
    pub focus: Option<Option<NodeId>>,
}

#[derive(Default)]
pub(crate) struct State {
    pub forms: FormState,
    pub revision: u64,
    live: LiveForms,
    listbox_keys: crate::listbox_input::Keys,
    range_drag: Option<(u64, RangeDrag)>,
    text_drag: Option<(u64, NodeId, u32)>,
    pressed_link: Option<NodeId>,
    pressed_form_mouse: Option<(u64, crate::page_runtime::FormMousePress)>,
    mouse: crate::mouse_motion::State,
    pub(crate) script_actions: Rc<ScriptActions>,
}

impl State {
    #[cfg(test)]
    pub fn interact(&mut self, engine: &mut JsEngine, action: Action) -> Result {
        self.interact_at(engine, action, Instant::now())
    }

    pub fn interact_at(&mut self, engine: &mut JsEngine, action: Action, input_time: Instant) -> Result {
        self.sync_script_values(engine);
        let mut suggest = false;
        let mut datalist_changed = false;
        let mut pointer_changed = false;
        let mut frame_resized = false;
        let mut focus_update = None;
        let mut cursor = None;
        let mouse_motion = matches!(&action, Action::MouseMotion(..));
        let releasing = matches!(&action, Action::PointerRelease(_));
        let mut pointer_id = None;
        let mut preserve_click_focus = false;
        let mut drag_focus = None;
        let action = match action {
            Action::PointerPress(id, action, focus) => {
                self.text_drag = None;
                pointer_id = Some(id);
                drag_focus = focus;
                let link = action.pointer_link(&engine.host.doc.borrow());
                self.pressed_link = link.map(|(link, _)| link);
                self.pressed_form_mouse = match action.as_ref() {
                    Action::Click { hit, input, .. } if link.is_none() && input.pointer_type == "mouse" => {
                        crate::page_runtime::FormMousePress::new(&engine.host.doc.borrow(), *hit).map(|press| (id, press))
                    }
                    _ => None,
                };
                if let Some((_, hit)) = link {
                    self.range_drag = None;
                    let _ = engine.dismiss_popovers_at(Some(hit));
                    pointer_changed = engine.set_pointer_active(Some(hit));
                    Action::PointerRelease(None)
                } else if let (Some((_, press)), Action::Click { hit, input, caret, .. }) = (self.pressed_form_mouse, action.as_ref()) {
                    self.range_drag = None;
                    pointer_changed = engine.set_pointer_active(Some(*hit));
                    let allowed = crate::page_runtime::press_form_button(engine, *hit, *input, input_time);
                    let focus = engine.focused_node();
                    self.focus(engine, focus);
                    focus_update = Some(focus);
                    let control = press.text_control(&engine.host.doc.borrow());
                    if let Some((node, offset)) = caret.filter(|(node, _)| allowed && Some(*node) == control && Some(*node) == focus) {
                        if self.live.edit_text(engine, node, crate::text_edit::Action::Place(offset)).is_some() {
                            self.text_drag = Some((id, node, offset));
                            if let Some(focus) = drag_focus.take() {
                                engine.publish_focus_to(focus);
                            }
                        }
                    }
                    Action::PointerRelease(None)
                } else {
                    *action
                }
            }
            Action::PointerRelease(hit) => {
                self.text_drag = None;
                pointer_changed = engine.set_pointer_active(None);
                let pressed = self.pressed_link.take();
                if let Some((_, press)) = self.pressed_form_mouse.take() {
                    let action = hit.and_then(|mut hit| {
                        let input = hit.input.at([
                            hit.point[0] - hit.viewport_offset[0], hit.point[1] - hit.viewport_offset[1],
                        ]);
                        crate::page_runtime::release_form_button(engine, hit.node, input);
                        let doc = engine.host.doc.borrow();
                        hit.node = press.click_target(&doc, hit.node)?;
                        Some(hit.activation(&doc))
                    });
                    preserve_click_focus = true;
                    action.unwrap_or(Action::PointerRelease(None))
                } else {
                    let doc = engine.host.doc.borrow();
                    hit.zip(pressed).and_then(|(hit, pressed)| {
                        let action = hit.activation(&doc);
                        (action.pointer_link(&doc).map(|(link, _)| link) == Some(pressed)).then_some(action)
                    }).unwrap_or(Action::PointerRelease(None))
                }
            }
            Action::PointerReleaseOutside { id, input } => {
                if self.pressed_form_mouse.is_none_or(|(sequence, _)| sequence == id) {
                    self.text_drag = None;
                    self.pressed_link = None;
                    pointer_changed = engine.set_pointer_active(None);
                    let press = self.pressed_form_mouse.take()
                        .map(|(_, press)| press)
                        .filter(|press| press.started_in_text_control());
                    if let Some(press) = press {
                        let previous_focus = engine.focused_node();
                        let root = engine.host.doc.borrow().document_element();
                        if let Some(root) = root {
                            let _ = engine.dispatch_native_mouse_button(root, input, false);
                            let still_clicks = press.click_target(&engine.host.doc.borrow(), root) == Some(root);
                            if still_clicks {
                                let _ = engine.dispatch_native_click(root, input);
                            }
                        }
                        let focus = engine.focused_node();
                        if focus != previous_focus {
                            self.focus(engine, focus);
                            focus_update = Some(focus);
                        }
                    }
                }
                Action::PointerRelease(None)
            }
            action => action,
        };
        let effect = match action {
            Action::FocusReveal { .. } | Action::PointerRelease(_) | Action::PointerReleaseOutside { .. } | Action::PointerPress(..) => Effect::None,
            Action::CssWheel { hit, wheel, viewport } => {
                let remainder = engine.scroll_child_wheel(hit, wheel.delta, viewport, wheel.discrete)
                    .map(|delta| crate::frame_scroll::WheelInput { delta, ..wheel });
                Effect::CssWheel(remainder)
            }
            Action::ResizeFrameset { frameset, axis, boundary, coordinate } => {
                frame_resized = engine.resize_frameset_divider(frameset, axis, boundary, coordinate);
                Effect::None
            }
            Action::MouseMotion(motion, sequence) => {
                self.mouse.dispatch(engine, motion.as_ref());
                let (page, csp) = {
                    let doc = engine.host.doc.borrow();
                    (doc.url.clone().unwrap_or_default(), doc.policy.clone())
                };
                let _document = crate::DocumentPolicy::enter(&page);
                let _csp = crate::DocumentPolicy::with_csp(&csp);
                let resolved = self.mouse.cursor(engine, motion.as_ref(), |url| {
                    if !crate::embedded::allowed_from(&page, url) { return None; }
                    crate::fetch_kind(url, "img-src").map(|response| response.body)
                });
                cursor = sequence.map(|sequence| (sequence, resolved));
                Effect::None
            }
            Action::Focus(node) => {
                self.focus(engine, node);
                Effect::None
            }
            Action::AccessKey(key) => {
                let before = engine.focused_node();
                engine.activate_access_key(key, input_time);
                let focus = engine.focused_node();
                if focus != before {
                    self.focus(engine, focus);
                    focus_update = Some(focus);
                }
                Effect::None
            }
            Action::Click {
                hit,
                input,
                focus,
                coordinates,
                range,
                nested_fragment,
                caret,
            } => {
                let _ = engine.dismiss_popovers_at(Some(hit));
                self.range_drag = None;
                if interactive(&engine.host.doc.borrow(), hit) {
                    if !releasing { pointer_changed = engine.set_pointer_active(Some(hit)); }
                    engine.notify_user_activation(input_time);
                }
                let effect = self.click(engine, hit, coordinates, range, nested_fragment, input);
                if effect.is_some() || preserve_click_focus {
                    let focus = if preserve_click_focus { engine.focused_node() } else { focus };
                    self.focus(engine, focus);
                    focus_update = Some(focus);
                    if let Some((node, offset)) = caret.filter(|(node, _)| Some(*node) == focus) {
                        self.live.edit_text(engine, node, crate::text_edit::Action::Place(offset));
                        let doc = engine.host.doc.borrow();
                        if interactive(&doc, node) && doc.text_selection_applies(node)
                            && engine.focused_node() == Some(node)
                        {
                            self.text_drag = pointer_id.map(|id| (id, node, offset));
                            if let Some(focus) = drag_focus {
                                engine.publish_focus_to(focus);
                            }
                        }
                    }
                }
                effect.unwrap_or(Effect::None)
            }
            Action::ServerMapClick { image, focus, point, rect, input } => {
                self.range_drag = None;
                if interactive(&engine.host.doc.borrow(), image) {
                    if !releasing { pointer_changed = engine.set_pointer_active(Some(image)); }
                    engine.notify_user_activation(input_time);
                }
                match self.click(engine, image, (0, 0), None, None, input) {
                    None => Effect::None,
                    Some(effect) => {
                        let focus = if matches!(effect, Effect::Link(_)) {
                            let doc = engine.host.doc.borrow();
                            std::iter::successors(Some(image), |&node| doc.parent(node))
                                .find(|&node| crate::link_focus::is_link(&doc, node))
                        } else { focus };
                        self.focus(engine, focus);
                        focus_update = Some(focus);
                        if matches!(effect, Effect::Link(_)) {
                            let suffix = crate::image_map::server_suffix(&engine.host.doc.borrow(), image, point, rect);
                            suffix.map_or(effect, |suffix| Effect::ServerMap { image, suffix })
                        } else { effect }
                    }
                }
            }
            Action::MapClick { image, area, point, rect } => {
                self.range_drag = None;
                let current = |doc: &Document| {
                    interactive(doc, image) && interactive(doc, area)
                        && crate::image_map::allows_focus(doc, image)
                        && crate::image_map::allows_focus(doc, area)
                        && crate::image_map::area_at(doc, image, point, rect) == Some(area)
                };
                if current(&engine.host.doc.borrow()) {
                    if !releasing { pointer_changed = engine.set_pointer_active(Some(area)); }
                    engine.notify_user_activation(input_time);
                    if !send(engine, area, "click") && current(&engine.host.doc.borrow()) {
                        let link = crate::image_map::area_href(&engine.host.doc.borrow(), image, area).is_some();
                        let focus = link.then_some(area);
                        self.focus(engine, focus);
                        focus_update = Some(focus);
                        if link { Effect::Link(area) } else { Effect::None }
                    } else { Effect::None }
                } else { Effect::None }
            }
            Action::RangeMove { id, position, released } => {
                self.move_range(engine, id, position, released)
            }
            Action::TextDrag { id, offset, scroll, .. } => {
                if let Some((_, node, anchor)) = self.text_drag.filter(|(captured, _, _)| *captured == id) {
                    if engine.focused_node() == Some(node) {
                        self.live.edit_text(engine, node, crate::text_edit::Action::Drag { anchor, focus: offset, scroll });
                    }
                }
                Effect::None
            }
            Action::Clipboard(request) => {
                crate::clipboard::run(engine, &mut self.live, request, input_time);
                Effect::None
            }
            Action::Key { node, key, shift, control, .. }
                if self.listbox_keys.interact(engine, node, key, shift, control, input_time) => Effect::None,
            Action::Key { node, key, range_start, shift, control, textarea } if interactive(&engine.host.doc.borrow(), node) => {
                if key != Key::Escape {
                    engine.notify_user_activation(input_time);
                }
                let name = key_value(key);
                let canceled = engine
                    .dispatch_modified_keyboard_event(node, UiEvent::cancelable("keydown"), &name, shift, control)
                    .unwrap_or(false);
                self.sync_script_values(engine);
                let effect = if canceled || (key == Key::Escape && engine.request_popover_close().unwrap_or(false)) {
                    Effect::None
                } else if !shift && !control && matches!(key, Key::Down | Key::Up)
                    && engine.focused_node() == Some(node)
                    && (PickerControl::Datalist { node }).is_current(&engine.host.doc.borrow())
                {
                    Effect::Control(ControlAction::Suggestions { node })
                } else {
                    let text_action = crate::page_runtime::text_key_action(&engine.host.doc.borrow(), node, key, shift, control);
                    if let Some(action) = text_action {
                        suggest = self.live.edit_text_key(engine, node, action, textarea.map(|geometry| *geometry)).unwrap_or(false);
                        Effect::None
                    } else if control {
                        Effect::None
                    } else {
                        let (effect, edited) = self.key_default(engine, node, key, range_start);
                        suggest = edited;
                        effect
                    }
                };
                self.live.apply_child(engine, &self.forms);
                if interactive(&engine.host.doc.borrow(), node) {
                    let _ =
                        engine.dispatch_modified_keyboard_event(node, UiEvent::cancelable("keyup"), &name, shift, control);
                }
                effect
            }
            Action::Select {
                node,
                option,
                active,
            } => {
                let mut doc = engine.host.doc.borrow_mut();
                if interactive(&doc, node) && doc.is_html_element(node, "select") {
                    self.forms.select(&mut doc, node, option, active);
                }
                Effect::None
            }
            Action::Files { node, files } => {
                let doc = engine.host.doc.borrow();
                if interactive(&doc, node) && doc.is_input_type(node, "file") && !is_disabled(&doc, node)
                    && (files.len() <= 1 || doc.has_attribute(node, "multiple"))
                {
                    self.forms.files.insert(node, files);
                }
                Effect::None
            }
            Action::Value { node, value } => {
                let doc = engine.host.doc.borrow();
                if interactive(&doc, node) {
                    self.forms.set_value(&doc, node, value);
                }
                Effect::None
            }
            Action::ChooseDatalist { node, choice, require_focus } => {
                let doc = engine.host.doc.borrow();
                if (!require_focus || engine.focused_node() == Some(node)) && (PickerControl::Datalist { node }).is_current(&doc) {
                    let current = self.forms.current_value(&doc, node);
                    if crate::datalist::suggestions(&doc, node, &current).iter()
                        .any(|option| option.option == choice.option && option.value == choice.value)
                    {
                        datalist_changed = self.forms.set_value(&doc, node, choice.value);
                    }
                }
                Effect::None
            }
            Action::Temporal { node, kind, value } => {
                let mut doc = engine.host.doc.borrow().clone();
                if (PickerControl::Temporal { node, kind }).is_current(&doc)
                    && self.forms.choose_temporal_value(&mut doc, node, value) == Some(true)
                {
                    Effect::Control(ControlAction::Refresh)
                } else {
                    Effect::None
                }
            }
            Action::Color { node, color } => {
                let mut doc = engine.host.doc.borrow().clone();
                if interactive(&doc, node) && self.forms.choose_color(&mut doc, node, color) {
                    Effect::Control(ControlAction::Refresh)
                } else {
                    Effect::None
                }
            }
            Action::Key { .. } => Effect::None,
        };
        self.live.apply_child(engine, &self.forms);
        // A scripted child paints the live DOM after the close event. Applying
        // the close request again to that snapshot would hide a dialog that an
        // onclose handler reopened.
        self.forms.closed_dialogs.clear();
        self.sync_script_values(engine);
        let _ = engine.pump_timers();
        self.sync_script_values(engine);
        self.revision += 1;
        Result {
            revision: self.revision,
            document: engine.host.doc.borrow().clone(),
            forms: self.forms.clone(),
            effect,
            dirty: engine.take_dirty() || datalist_changed || pointer_changed || frame_resized,
            suggest,
            cursor,
            mouse_motion,
            focus: focus_update,
        }
    }

    pub(crate) fn text_drag_is_current(&self, engine: &JsEngine, id: u64) -> bool {
        self.text_drag.is_some_and(|(captured, node, _)| {
            if captured != id || engine.focused_node() != Some(node) { return false; }
            let doc = engine.host.doc.borrow();
            interactive(&doc, node) && doc.text_selection_applies(node)
        })
    }

    pub(crate) fn sync_script_values(&mut self, engine: &JsEngine) {
        for (path, _, value) in self.live.script_values(&engine.host.doc.borrow()) {
            self.forms.values.insert(path, value);
        }
    }

    fn focus(&mut self, engine: &mut JsEngine, node: Option<NodeId>) {
        {
            let doc = engine.host.doc.borrow();
            let node = node.filter(|&node| interactive(&doc, node) && !is_disabled(&doc, node));
            let image = node.filter(|&node| doc.is_html_element(node, "area"))
                .and_then(|area| doc.get_elements_by_tag_name("*").into_iter().find(|&image| {
                    crate::image_map::allows_focus(&doc, image)
                        && crate::image_map::area_href(&doc, image, area).is_some()
                }));
            if let (Some(area), Some(image)) = (node, image) {
                self.forms.focus_map_area(&doc, area, image);
            } else {
                self.forms.focus = node.map(|node| node_path(&doc, node));
                self.forms.map_image = None;
            }
        }
        self.live.apply_child(engine, &self.forms);
    }

    /// None denotes a canceled click. Resolve the target a second time after
    /// its listeners, since they can remove or disable their own control.
    fn click(
        &mut self,
        engine: &mut JsEngine,
        hit: NodeId,
        coordinates: (i32, i32),
        range: Option<RangePress>,
        nested_fragment: Option<frames::NestedFragment>,
        input: PointerClick,
    ) -> Option<Effect> {
        {
            let doc = engine.host.doc.borrow();
            if !interactive(&doc, hit)
                || (doc.label_click_target(hit).is_none()
                    && hit_control(&doc, hit).is_some_and(|node| is_disabled(&doc, node)))
            {
                return Some(Effect::None);
            }
        }
        let previously_open = crate::listbox_input::dismiss_outside_picker(engine, hit);
        let click = engine.dispatch_native_click(hit, input).ok().filter(|click| click.allowed)?;
        let node = {
            let doc = engine.host.doc.borrow();
            crate::page_runtime::click_control(&doc, hit, click.label_control)
                .filter(|&node| interactive(&doc, node))
        };
        let Some(node) = node else {
            return if click.label_control.is_some() || !interactive(&engine.host.doc.borrow(), hit) {
                Some(Effect::None)
            } else {
                Some(nested_fragment.map_or(Effect::Link(hit), Effect::NestedFragment))
            };
        };
        if crate::listbox_input::dropdown_click(engine, node, hit, previously_open, input) {
            return Some(Effect::Control(ControlAction::Refresh));
        }
        let coordinates = if click.label_control.is_some() { (0, 0) } else { coordinates };
        if self.cancel_reset_default(engine, node) {
            return Some(Effect::None);
        }
        let _ = engine.activate_button_command(node);
        self.sync_script_values(engine);
        let form = {
            let doc = engine.host.doc.borrow();
            (interactive(&doc, node) && is_submit_button(&doc, node))
                .then(|| form_owner(&doc, node)).flatten()
        };
        if let Some(form) = form {
            if engine.dispatch_submit_event(form, Some(node)).unwrap_or(true) {
                return Some(Effect::None);
            }
            let submitter = crate::forms::Submitter::from_document(&engine.host.doc.borrow(), node);
            if let Some(action) = crate::native_submission_action(engine, form, Some(submitter)) {
                self.sync_script_values(engine);
                let doc = engine.host.doc.borrow();
                if doc.focus_allowed(node) && is_submit_button(&doc, node) {
                    self.forms.focus_control(&doc, node);
                }
                let action = if matches!(action, ControlAction::None) { ControlAction::Refresh } else { action };
                return Some(Effect::Control(action));
            }
        }
        let mut doc = engine.host.doc.borrow().clone();
        if !interactive(&doc, node) {
            return Some(Effect::None);
        }
        if let Some(press) = range.filter(|_| hit == node) {
            self.range_drag = start_range_drag(&mut doc, &mut self.forms, node, press.position,
                press.position, press.thumb_radius).map(|drag| (press.id, drag));
        }
        let action = if doc.is_html_element(node, "select") && engine.is_base_select_listbox(node) {
            if click.label_control.is_none() {
                crate::listbox_input::focus_hit(engine, node, hit);
                doc = engine.host.doc.borrow().clone();
            }
            crate::activate_base_listbox(&mut doc, &mut self.forms, node, hit)
        } else {
            activate_control(&mut doc, &mut self.forms, node, coordinates, click.checkable_default)
        };
        Some(Effect::Control(action))
    }

    fn move_range(&mut self, engine: &JsEngine, id: u64, position: Option<f64>, released: bool) -> Effect {
        let Some((current, mut drag)) = self.range_drag.filter(|(current, _)| *current == id) else {
            return Effect::None;
        };
        let mut doc = engine.host.doc.borrow().clone();
        if !interactive(&doc, drag.node) || !doc.is_input_type(drag.node, "range")
            || is_disabled(&doc, drag.node)
        {
            self.range_drag = None;
            return Effect::None;
        }
        let changed = update_range_drag(&mut doc, &mut self.forms, &mut drag, position, released);
        self.range_drag = (!released).then_some((current, drag));
        if changed { Effect::Control(ControlAction::Refresh) } else { Effect::None }
    }

    fn cancel_reset_default(&self, engine: &mut JsEngine, node: NodeId) -> bool {
        let form = {
            let doc = engine.host.doc.borrow();
            if !interactive(&doc, node) || is_disabled(&doc, node) {
                return true;
            }
            (input_type(&doc, node) == "reset").then(|| form_owner(&doc, node)).flatten()
        };
        let Some(form) = form else { return false };
        if send(engine, form, "reset") {
            return true;
        }
        let doc = engine.host.doc.borrow();
        !interactive(&doc, node) || form_owner(&doc, node) != Some(form) || input_type(&doc, node) != "reset"
    }

    fn key_default(&mut self, engine: &mut JsEngine, node: NodeId, key: Key, range_start: PhysicalSide) -> (Effect, bool) {
        let doc = engine.host.doc.borrow().clone();
        if !interactive(&doc, node) || is_disabled(&doc, node) {
            return (Effect::None, false);
        }
        let enter = matches!(key, Key::Return | Key::KP_Enter);
        let text = text_like(&doc, node);
        if enter && text && (!doc.is_html_element(node, "textarea") || crate::forms::enter_submits(&doc, node)) {
            let Some((form, submitter)) = implicit_submitter(&doc, node) else {
                return (Effect::None, false);
            };
            let button = submitter.map(|submitter| submitter.node);
            if button.is_some_and(|button| {
                !engine.dispatch_native_click(button, PointerClick::default()).is_ok_and(|click| click.allowed)
            }) {
                return (Effect::None, false);
            }
            let doc = engine.host.doc.borrow().clone();
            let same_submission = |doc| {
                implicit_submitter(doc, node).is_some_and(|(after, submitter)| {
                    after == form && submitter.map(|submitter| submitter.node) == button
                })
            };
            if !same_submission(&doc)
                || engine.dispatch_submit_event(form, button).unwrap_or(true)
            {
                return (Effect::None, false);
            }
            let submitter = button.map(|node| crate::forms::Submitter::from_document(&engine.host.doc.borrow(), node));
            if let Some(action) = crate::native_submission_action(engine, form, submitter) {
                self.sync_script_values(engine);
                return (Effect::Control(action), false);
            }
        } else if enter && !text || key == Key::space && frames::form_control(&doc, node) && !text {
            let mapped_image = (doc.is_html_element(node, "area") || doc.is_html_element(node, "a"))
                .then(|| doc.get_elements_by_tag_name("*").into_iter().find(|&image| {
                    crate::image_map::allows_focus(&doc, image)
                        && crate::image_map::area_href(&doc, image, node).is_some()
                })).flatten();
            let effect = self.click(engine, node, (0, 0), None, None, PointerClick::default()).unwrap_or(Effect::None);
            if doc.is_html_element(node, "area") && mapped_image.is_none() {
                return (Effect::None, false);
            }
            if let Some(image) = mapped_image {
                let current = engine.host.doc.borrow();
                if !interactive(&current, image) || !crate::image_map::allows_focus(&current, image)
                    || crate::image_map::area_href(&current, image, node).is_none()
                {
                    return (Effect::None, false);
                }
            }
            return (effect, false);
        } else if text
            && (enter
                || key == Key::BackSpace
                || key.to_unicode().is_some_and(|ch| !ch.is_control()))
        {
            if send(engine, node, "beforeinput") {
                return (Effect::None, false);
            }
        }
        self.sync_script_values(engine);
        let mut doc = engine.host.doc.borrow().clone();
        if !interactive(&doc, node) {
            return (Effect::None, false);
        }
        let previous = text.then(|| self.forms.current_value(&doc, node));
        let action = frames::form_control(&doc, node)
            .then(|| child_key_default(&mut doc, &mut self.forms, node, key, range_start, false))
            .flatten();
        let changed = previous.is_some_and(|value| value != self.forms.current_value(&doc, node));
        let effect = action
            .map(Effect::Control)
            .or_else(|| crate::frame_scroll::Motion::from_key(key).map(Effect::Scroll))
            .unwrap_or(Effect::None);
        (effect, changed)
    }
}

fn interactive(doc: &Document, node: NodeId) -> bool {
    doc.is_live_node(node) && doc.is_connected(node)
        && crate::form_state::disclosure_visible(doc, node)
        && doc.dialog_allows_interaction(node)
}

fn send(engine: &mut JsEngine, node: NodeId, kind: &'static str) -> bool {
    engine
        .dispatch_ui_event(node, UiEvent::cancelable(kind))
        .unwrap_or(false)
}

pub(crate) fn key_value(key: Key) -> String {
    match key {
        Key::Return | Key::KP_Enter => "Enter".into(),
        Key::Left => "ArrowLeft".into(),
        Key::Right => "ArrowRight".into(),
        Key::Up | Key::KP_Up => "ArrowUp".into(),
        Key::Down | Key::KP_Down => "ArrowDown".into(),
        Key::Page_Up => "PageUp".into(),
        Key::Page_Down => "PageDown".into(),
        Key::BackSpace => "Backspace".into(),
        _ => key
            .to_unicode()
            .filter(|ch| !ch.is_control())
            .map(|ch| ch.to_string())
            .or_else(|| key.name().map(|name| name.to_string()))
            .unwrap_or_else(|| "Unidentified".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_select_listbox_activates_live_options_in_a_scripted_child() {
        let doc = donnatella_html::parse(r#"
            <style>select { appearance: base-select }</style>
            <select id="list" multiple>
              <option id="one"><span id="rich">One</span></option>
              <option id="two">Two</option>
              <optgroup label="Disabled" disabled><option id="disabled">Disabled</option></optgroup>
            </select>
        "#);
        let list = doc.get_element_by_id("list").unwrap();
        let rich = doc.get_element_by_id("rich").unwrap();
        let two = doc.get_element_by_id("two").unwrap();
        let disabled = doc.get_element_by_id("disabled").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        let click = |hit| Action::Click {
            hit, focus: Some(list), input: PointerClick::default(), coordinates: (0, 0),
            range: None, nested_fragment: None, caret: None,
        };
        engine.eval(r#"
            var list = document.getElementById('list'), one = list.options[0], two = list.options[1], edits = [];
            for (const type of ['input', 'change']) {
                list.addEventListener(type, e => edits.push(type + ':' + list.selectedOptions.length + ':' + e.isTrusted));
            }
            var cancel = e => e.preventDefault();
            two.addEventListener('click', cancel);
        "#).unwrap();
        let first = state.interact(&mut engine, click(rich));
        assert!(matches!(first.effect, Effect::Control(ControlAction::Refresh)));
        state.interact(&mut engine, click(two));
        assert!(engine.eval("one.selected && !two.selected && edits.length === 2").unwrap().to_boolean());
        engine.eval("two.removeEventListener('click', cancel)").unwrap();
        state.interact(&mut engine, click(two));
        state.interact(&mut engine, click(rich));
        state.interact(&mut engine, click(disabled));
        assert!(engine.eval(r#"
            !one.selected && two.selected && list.selectedOptions.length === 1 &&
            edits.join(',') === 'input:1:true,change:1:true,input:2:true,change:2:true,input:1:true,change:1:true'
        "#).unwrap().to_boolean());

        engine.eval("two.onclick = () => list.style.appearance = 'auto'").unwrap();
        let native = state.interact(&mut engine, click(two));
        assert!(matches!(native.effect, Effect::Control(ControlAction::Select { .. })));
        assert!(engine.eval("list.options[1] === two && two.selected && edits.length === 6").unwrap().to_boolean());
    }

    #[test]
    fn selected_files_validate_submit_and_clear_in_a_scripted_child() {
        let mut doc = donnatella_html::parse(
            "<form id=f method=post action='/upload' enctype='multipart/form-data'>\
             <input type=file id=file name=upload required value='markup.txt'></form>",
        );
        doc.set_url(Some("https://example.test/child".to_owned()));
        let file = doc.get_element_by_id("file").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        state.script_actions.attach(&engine, true, crate::page_runtime::LinkPolicy::Unrestricted);
        engine.eval(r#"
            var file = document.getElementById('file'), form = file.form, changes = [];
            var empty = file.files;
            if (empty.length !== 0 || empty.item(0) !== null) throw Error('expected empty file list');
            file.addEventListener('input', () => changes.push(file.value));
            file.addEventListener('change', () => changes.push(form.checkValidity()));
            form.requestSubmit();
            if (!file.validity.valueMissing || file.value !== '') throw Error('markup is not a selection');
        "#).unwrap();
        assert!(state.script_actions.take().is_none());

        for name in ["first.txt", "second.txt"] {
            let result = state.interact(&mut engine, Action::Files {
                node: file,
                files: Arc::from([UploadedFile {
                    name: name.to_owned(),
                    content_type: "text/plain".to_owned(),
                    bytes: Arc::from(b"fixture contents".as_slice()),
                    last_modified: 42,
                }]),
            });
            assert_eq!(result.document.selected_files(file)[0].name, name);
            engine.eval(r#"
                var list = file.files, selected = list[0];
                if (list === empty || list !== file.files || list.length !== 1 ||
                    list.item(0) !== selected || [...list][0] !== selected ||
                    !(selected instanceof File) || !(selected instanceof Blob) ||
                    selected.size !== 16 || selected.type !== 'text/plain' ||
                    selected.lastModified !== 42 || new File([selected], 'copy').size !== selected.size) {
                    throw Error('incorrect selected file snapshot');
                }
                var target = document.createElement('input');
                target.type = 'file';
                target.files = list;
                if (target.files !== list || target.value !== file.value) throw Error('incorrect assigned file list');
            "#).unwrap();
            engine.eval("form.requestSubmit()").unwrap();
            let Some(crate::ControlAction::Navigate { request: crate::forms::Submission::Post { body, .. }, .. }) =
                state.script_actions.take() else { panic!("selected file should permit submission"); };
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains(&format!("filename=\"{name}\"")) && body.contains("fixture contents"));
        }
        assert!(engine.eval(r#"
            changes.join('|') === 'C:\\fakepath\\first.txt|true|C:\\fakepath\\second.txt|true'
        "#).unwrap().to_boolean());
        engine.eval(r#"
            form.reset();
            try { file.value = 'forged.txt'; throw Error('assignment succeeded'); }
            catch (error) { if (error.name !== 'InvalidStateError') throw error; }
            form.requestSubmit();
            if (!file.validity.valueMissing || file.value !== '' ||
                file.files.length !== 0 || list.length !== 1) throw Error('reset did not clear selection');
        "#).unwrap();
        state.interact(&mut engine, Action::Focus(None));
        assert!(engine.host.doc.borrow().selected_files(file).is_empty());
        assert!(state.script_actions.take().is_none());
    }

    #[test]
    fn implicit_child_image_submit_keeps_the_point_and_fires_a_trusted_click() {
        let mut doc = donnatella_html::parse(
            "<form action=/target><input id=image type=image name=point><input id=field name=q value=search></form>",
        );
        doc.set_url(Some("https://example.test/frame".to_owned()));
        let image = doc.get_element_by_id("image").unwrap();
        let field = doc.get_element_by_id("field").unwrap();
        doc.set_image_submit_point(image, (17, 16));
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        engine.eval(r#"
            var image = document.getElementById('image'), seen = [];
            var cancel = event => event.preventDefault();
            image.addEventListener('click', event => {
                seen.push(event instanceof PointerEvent && event.isTrusted && event.pointerType === '');
            });
            image.addEventListener('click', cancel);
            image.form.addEventListener('submit', event => seen.push(event.submitter === image));
        "#).unwrap();
        let (blocked, _) = state.key_default(&mut engine, field, Key::Return, PhysicalSide::Left);
        assert!(matches!(blocked, Effect::None));
        assert!(engine.eval("seen.length === 1 && seen[0]").unwrap().to_boolean());

        engine.eval("image.removeEventListener('click', cancel)").unwrap();
        let (accepted, _) = state.key_default(&mut engine, field, Key::Return, PhysicalSide::Left);
        assert!(matches!(accepted,
            Effect::Control(ControlAction::Navigate { request: crate::Submission::Get { url, .. }, .. })
                if url == "https://example.test/target?point.x=17&point.y=16&q=search"));
        assert!(engine.eval("seen.length === 3 && seen.every(Boolean)").unwrap().to_boolean());
    }

    #[test]
    fn embedded_server_map_click_uses_image_target_and_live_attributes() {
        let doc = donnatella_html::parse("<a id=link href='/old'><img id=image ismap></a>");
        let image = doc.get_element_by_id("image").unwrap();
        let link = doc.get_element_by_id("link").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        let click = || Action::ServerMapClick { image, focus: Some(link), point: (52., 28.), rect: (10., 10., 100., 100.), input: PointerClick::default() };
        engine.eval("var target = ''; document.getElementById('image').onclick = e => { target = e.target.id; e.preventDefault() }").unwrap();
        assert!(matches!(state.interact(&mut engine, click()).effect, Effect::None));
        assert!(engine.eval("target === 'image'").unwrap().to_boolean());
        engine.eval("document.getElementById('image').onclick = () => document.getElementById('link').href = '/new'").unwrap();
        assert!(matches!(state.interact(&mut engine, click()).effect, Effect::ServerMap { image: node, ref suffix } if node == image && suffix == "?42,18"));
        assert_eq!(engine.host.doc.borrow().get_attribute(link, "href"), Some("/new"));
        engine.eval("document.getElementById('image').onclick = () => document.getElementById('image').removeAttribute('ismap')").unwrap();
        assert!(matches!(state.interact(&mut engine, click()).effect, Effect::Link(node) if node == image));
    }

    #[test]
    fn keyboard_focus_on_map_area_tracks_its_associated_image() {
        let doc = donnatella_html::parse("<map name=m><area id=a href='/next'></map><img id=i usemap='#m'>");
        let area = doc.get_element_by_id("a").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        engine.eval("var focused = 0; document.getElementById('a').addEventListener('focus', () => focused++)").unwrap();
        state.interact(&mut engine, Action::Focus(Some(area)));
        assert!(engine.eval("focused === 1").unwrap().to_boolean());
        assert_eq!(state.forms.focus_target(&engine.host.doc.borrow()), Some(area));
        engine.eval("document.getElementById('i').removeAttribute('usemap')").unwrap();
        assert_eq!(state.forms.focus_target(&engine.host.doc.borrow()), None);
    }

    #[test]
    fn embedded_map_click_targets_area_and_revalidates_after_listener() {
        let doc = donnatella_html::parse(
            "<map name=m><area id=a shape=rect coords='0,0,20,20' href='/first'></map><img id=i usemap='#m'>",
        );
        let image = doc.get_element_by_id("i").unwrap();
        let area = doc.get_element_by_id("a").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        engine.eval("var seen = ''; document.getElementById('a').onclick = e => { seen = e.target.id; }").unwrap();
        let click = || Action::MapClick { image, area, point: (10.,10.), rect: (0.,0.,40.,40.) };
        assert!(matches!(state.interact(&mut engine, click()).effect, Effect::Link(id) if id == area));
        assert!(engine.eval("seen === 'a'").unwrap().to_boolean());
        engine.eval("document.getElementById('a').onclick = e => e.preventDefault()").unwrap();
        assert!(matches!(state.interact(&mut engine, click()).effect, Effect::None));
        engine.eval("document.getElementById('a').onclick = () => document.getElementById('i').removeAttribute('usemap')").unwrap();
        assert!(matches!(state.interact(&mut engine, click()).effect, Effect::None));
        engine.eval("document.getElementById('i').setAttribute('usemap', '#m')").unwrap();
        let key = Action::Key { node: area, key: Key::Return, shift: false, control: false,
            range_start: PhysicalSide::Left, textarea: None };
        assert!(matches!(state.interact(&mut engine, key).effect, Effect::None),
            "keyboard activation must revalidate a removed map association");
    }

    #[test]
    fn a_dialog_reopened_by_its_close_handler_stays_visible_in_child_snapshots() {
        let doc = donnatella_html::parse(
            "<dialog id=d><form method=dialog><button id=ok value=accept>Accept</button></form></dialog>
             <script>var d = document.getElementById('d'), closeEvents = [], order = [];
                 d.addEventListener('submit', () => order.push('submit'));
                 d.addEventListener('formdata', e => { if (e.isTrusted && d.open) order.push('formdata'); });
                 d.onclose = () => { order.push('close'); closeEvents.push(d.returnValue); if (closeEvents.length === 1) d.showModal(); };
                 d.showModal();
             </script>",
        );
        let dialog = doc.get_element_by_id("d").unwrap();
        let button = doc.get_element_by_id("ok").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.run_document_scripts().unwrap();
        let mut state = State::default();
        for open in [true, false] {
            let result = state.interact(&mut engine, Action::Click {
                hit: button,
                focus: Some(button),
                input: PointerClick::default(),
                coordinates: (0, 0),
                range: None,
                nested_fragment: None,
                caret: None,
            });
            let mut snapshot = result.document;
            result.forms.apply(&mut snapshot);
            assert_eq!(snapshot.has_attribute(dialog, "open"), open);
        }
        assert!(engine.eval(r#"
            closeEvents.join() === 'accept,accept' &&
                order.join() === 'submit,formdata,close,submit,formdata,close'
        "#).unwrap().to_boolean());
    }

    #[test]
    fn child_handlers_cancel_default_actions_and_see_live_form_values() {
        let doc = donnatella_html::parse(
            r#"<form id=f><input id=i name=q><button id=reset type=reset>Reset</button>
               <button id=submit>Submit</button></form>
               <a id=link href='/link' onclick='return false'>Link</a>
               <script>
                 const el = id => document.getElementById(id);
                 let seen = [];
                 el('i').addEventListener('keydown', e => {
                     if (e.key === 'x') e.preventDefault();
                     else return false;
                 });
                 el('i').addEventListener('input', e => seen.push(e.target.value));
                 el('f').addEventListener('reset', e => { e.preventDefault(); seen.push('reset'); });
                 el('f').addEventListener('submit', e => { e.preventDefault(); seen.push('submit'); });
               </script>"#,
        );
        let mut engine = JsEngine::new(doc).unwrap();
        engine.run_document_scripts().unwrap();
        let node = |id| engine.host.doc.borrow().get_element_by_id(id).unwrap();
        let (field, link, reset) = (node("i"), node("link"), node("reset"));
        let mut state = State::default();
        state.interact(&mut engine, Action::Focus(Some(field)));
        state.interact(
            &mut engine,
            Action::Key {
                node: field,
                key: Key::x,
                range_start: PhysicalSide::Left,
                shift: false, control: false, textarea: None,
            },
        );
        state.interact(
            &mut engine,
            Action::Key {
                node: field,
                key: Key::a,
                range_start: PhysicalSide::Left,
                shift: false, control: false, textarea: None,
            },
        );
        assert!(matches!(
            state
                .interact(
                    &mut engine,
                    Action::Key {
                        node: field,
                        key: Key::Return,
                        range_start: PhysicalSide::Left,
                        shift: false, control: false, textarea: None,
                    }
                )
                .effect,
            Effect::None,
        ));
        let click = |hit| Action::Click {
            hit,
            focus: Some(hit),
            input: PointerClick::default(),
            coordinates: (0, 0),
            range: None,
            nested_fragment: None,
            caret: None,
        };
        assert!(matches!(
            state.interact(&mut engine, click(link)).effect,
            Effect::None
        ));
        let result = state.interact(&mut engine, click(reset));
        assert!(matches!(result.effect, Effect::None));
        assert_eq!(result.document.text_control_value(field).as_deref(), Some("a"));
        assert_eq!(result.document.get_attribute(field, "value"), None);
        assert!(
            engine
                .eval("seen.join() === 'a,submit,reset'")
                .unwrap()
                .to_boolean()
        );
    }

    #[test]
    fn live_child_checkbox_uses_native_pre_activation_and_cancel_rollback() {
        let doc = donnatella_html::parse("<input id=c type=checkbox>");
        let node = doc.get_element_by_id("c").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(r#"
            var c = document.getElementById('c'), seen = [];
            c.indeterminate = true;
            c.addEventListener('click', e => seen.push('click:' + c.checked + ':' + c.indeterminate + ':' + e.isTrusted));
            for (const type of ['input', 'change']) c.addEventListener(type, e => seen.push(type + ':' + c.checked + ':' + e.isTrusted));
        "#).unwrap();
        let mut state = State::default();
        let click = || Action::Click {
            hit: node,
            focus: Some(node),
            input: PointerClick::default(),
            coordinates: (0, 0),
            range: None,
            nested_fragment: None,
            caret: None,
        };
        let result = state.interact(&mut engine, click());
        assert!(matches!(result.effect, Effect::Control(ControlAction::Refresh)));
        assert!(result.document.input_checked(node));
        assert!(engine.eval("seen.join('|') === 'click:true:false:true|input:true:true|change:true:true'").unwrap().to_boolean());

        engine.eval("seen = []; c.checked = false; c.indeterminate = true; c.onclick = e => { seen.push('click:' + c.checked); e.preventDefault(); }").unwrap();
        let result = state.interact(&mut engine, click());
        assert!(matches!(result.effect, Effect::None));
        assert!(!result.document.input_checked(node));
        assert!(result.document.input_indeterminate(node));
        assert!(engine.eval("seen.join('|') === 'click:true:false:true|click:true'").unwrap().to_boolean());
    }

    #[test]
    fn scripted_child_click_can_cancel_a_nested_fragment_default() {
        let doc = donnatella_html::parse(
            r#"<iframe id=inner srcdoc="<a href='#target'>jump</a>"></iframe>
               <script>
                 let cancel = false, clicks = 0;
                 document.getElementById('inner').addEventListener('click', event => {
                   clicks++;
                   if (cancel) event.preventDefault();
                 });
               </script>"#,
        );
        let mut engine = JsEngine::new(doc).unwrap();
        engine.run_document_scripts().unwrap();
        let iframe = engine.host.doc.borrow().get_element_by_id("inner").unwrap();
        let fragment = frames::NestedFragment {
            path: vec![iframe],
            url: "https://example.test/child#target".into(),
            preview_ids: Vec::new(),
            activates_declaration: false,
            sources: vec![crate::embedded::NestedSource {
                src: None,
                srcdoc: Some("<a href='#target'>jump</a>".into()),
                base_url: "https://example.test/".into(),
                sandbox: None,
            }],
        };
        let mut state = State::default();
        let click = || Action::Click {
            hit: iframe,
            focus: None,
            input: PointerClick::default(),
            coordinates: (0, 0),
            range: None,
            nested_fragment: Some(fragment.clone()),
            caret: None,
        };
        let result = state.interact(&mut engine, click());
        assert!(matches!(result.effect, Effect::NestedFragment(_)));
        engine.eval("cancel = true").unwrap();
        let result = state.interact(&mut engine, click());
        assert!(matches!(result.effect, Effect::None));
        assert!(engine.eval("clicks === 2").unwrap().to_boolean());
    }

    #[test]
    fn child_label_and_control_are_active_only_while_held() {
        let doc = donnatella_html::parse("<label id=l for=c>Toggle</label><input id=c type=checkbox>");
        let label = doc.get_element_by_id("l").unwrap();
        let checkbox = doc.get_element_by_id("c").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        let click = || Action::Click {
            hit: label,
            focus: Some(checkbox),
            input: PointerClick::default(),
            coordinates: (0, 0),
            range: None,
            nested_fragment: None,
            caret: None,
        };
        for _ in 0..2 {
            let pressed = state.interact(&mut engine, click());
            assert!(pressed.dirty);
            assert!(pressed.document.is_pointer_active(label));
            assert!(pressed.document.is_pointer_active(checkbox));
            let released = state.interact(&mut engine, Action::PointerRelease(None));
            assert!(released.dirty);
            assert!(!released.document.is_pointer_active(label));
            assert!(!released.document.is_pointer_active(checkbox));
        }
    }

    #[test]
    fn child_hyperlinks_activate_only_when_released_on_the_pressed_link() {
        let doc = donnatella_html::parse("<a id=a href='#one'><span id=label>Link</span></a><a id=b href='#two'>Other</a>");
        let link = doc.get_element_by_id("a").unwrap();
        let label = doc.get_element_by_id("label").unwrap();
        let other = doc.get_element_by_id("b").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval("let clicks = 0; document.addEventListener('click', () => clicks++);").unwrap();
        let mut state = State::default();
        let press = || Action::PointerPress(1, Box::new(Action::Click {
            hit: label, input: PointerClick::default(), focus: Some(link), coordinates: (0, 0),
            range: None, nested_fragment: None, caret: None,
        }), None);
        let release = |node| Action::PointerRelease(Some(PointerHit {
            node, point: [0.0; 2], viewport_offset: [0.0; 2], image: None, input: PointerClick::default(),
        }));

        let down = state.interact(&mut engine, press());
        assert!(down.dirty && down.document.is_pointer_active(link));
        assert!(matches!(down.effect, Effect::None));
        assert!(engine.eval("clicks === 0").unwrap().to_boolean());
        let outside = state.interact(&mut engine, release(other));
        assert!(!outside.document.is_pointer_active(link));
        assert!(matches!(outside.effect, Effect::None));
        assert!(engine.eval("clicks === 0").unwrap().to_boolean());

        state.interact(&mut engine, press());
        let inside = state.interact(&mut engine, release(label));
        assert!(!inside.document.is_pointer_active(link));
        assert!(matches!(inside.effect, Effect::Link(node) if node == label));
        assert!(engine.eval("clicks === 1").unwrap().to_boolean());
    }

    #[test]
    fn child_form_button_mouse_edges_control_focus_and_defer_activation() {
        let doc = donnatella_html::parse(
            "<button id=first>One</button><button id=second>Two</button>",
        );
        let first = doc.get_element_by_id("first").unwrap();
        let second = doc.get_element_by_id("second").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const trace = [];
            for (const type of ['mousedown', 'mouseup', 'click']) {
                document.addEventListener(type, e => {
                    if (type === 'mousedown' && e.target.id === 'second') e.preventDefault();
                    if (type === 'mouseup') e.preventDefault();
                    trace.push(type + ':' + e.target.id + ':' + e.buttons + ':' + e.isTrusted);
                });
            }
        "#).unwrap();
        let mut state = State::default();
        let input = PointerClick { pointer_type: "mouse", detail: 1, ..Default::default() };
        let press = |id, node| Action::PointerPress(id, Box::new(Action::Click {
            hit: node, focus: Some(node), input, coordinates: (0, 0),
            range: None, nested_fragment: None, caret: None,
        }), None);
        let release = |node| Action::PointerRelease(Some(PointerHit {
            node, point: [0.0; 2], viewport_offset: [0.0; 2], image: None, input,
        }));
        state.interact(&mut engine, press(1, first));
        assert_eq!(engine.focused_node(), Some(first));
        assert!(engine.eval("trace.join() === 'mousedown:first:1:true'").unwrap().to_boolean());
        state.interact(&mut engine, release(second));
        assert!(engine.eval("trace.join() === 'mousedown:first:1:true,mouseup:second:0:true'").unwrap().to_boolean());
        state.interact(&mut engine, press(2, second));
        assert_eq!(engine.focused_node(), Some(first));
        state.interact(&mut engine, release(second));
        assert_eq!(engine.focused_node(), Some(first));
        assert!(engine.eval(r#"
            trace.slice(2).join() === 'mousedown:second:1:true,mouseup:second:0:true,click:second:0:true'
        "#).unwrap().to_boolean());
    }

    #[test]
    fn child_label_mouse_release_focuses_and_activates_the_current_control() {
        let doc = donnatella_html::parse(
            "<input id=seed><label id=first for=toggle><span id=one>A</span><span id=two>B</span></label>
             <label id=other for=toggle>Other</label><input id=toggle type=checkbox>",
        );
        let get = |name| doc.get_element_by_id(name).unwrap();
        let (seed, first, one, two, other, control) =
            (get("seed"), get("first"), get("one"), get("two"), get("other"), get("toggle"));
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const control = document.getElementById('toggle');
            const first = document.getElementById('first');
            const trace = [];
            for (const type of ['mousedown','mouseup','click','focus','input','change']) {
                document.addEventListener(type, e => {
                    trace.push(type + ':' + e.target.id + ':' + document.activeElement.id);
                }, true);
            }
        "#).unwrap();
        let mut state = State::default();
        state.interact(&mut engine, Action::Focus(Some(seed)));
        let input = PointerClick { pointer_type: "mouse", detail: 1, ..Default::default() };
        let press = |id, node| Action::PointerPress(id, Box::new(Action::Click {
            hit: node, focus: Some(control), input, coordinates: (0, 0),
            range: None, nested_fragment: None, caret: None,
        }), None);
        let release = |node| Action::PointerRelease(Some(PointerHit {
            node, point: [0.0; 2], viewport_offset: [0.0; 2], image: None, input,
        }));

        state.interact(&mut engine, press(1, one));
        assert_eq!(engine.focused_node(), None);
        state.interact(&mut engine, release(other));
        assert!(engine.eval("!control.checked && !trace.some(s => s.startsWith('click'))").unwrap().to_boolean());

        engine.eval("trace.length = 0").unwrap();
        state.interact(&mut engine, press(2, one));
        state.interact(&mut engine, release(two));
        assert_eq!(engine.focused_node(), Some(control));
        assert!(engine.eval(r#"
            control.checked && trace.join() ===
            'mousedown:one:,mouseup:two:,click:first:,focus:toggle:toggle,click:toggle:toggle,input:toggle:toggle,change:toggle:toggle'
        "#).unwrap().to_boolean());

        engine.eval("trace.length = 0; control.disabled = true").unwrap();
        state.interact(&mut engine, press(3, first));
        state.interact(&mut engine, release(first));
        assert!(engine.eval(r#"
            trace.some(s => s.startsWith('mouseup:first:')) &&
            trace.some(s => s.startsWith('click:first:')) &&
            !trace.some(s => s.startsWith('click:toggle:'))
        "#).unwrap().to_boolean());

        engine.eval("trace.length = 0; control.disabled = false; first.onclick = () => first.remove()").unwrap();
        state.interact(&mut engine, press(4, first));
        state.interact(&mut engine, release(first));
        assert!(engine.eval(r#"
            trace.some(s => s.startsWith('click:first:')) &&
            !trace.some(s => s.startsWith('click:toggle:'))
        "#).unwrap().to_boolean());
    }

    #[test]
    fn child_mouse_press_gates_text_drag_before_release_click() {
        let doc = donnatella_html::parse(
            "<div id=stage><textarea id=text>abcdef</textarea><span id=other>Other</span></div>",
        );
        let text = doc.get_element_by_id("text").unwrap();
        let other = doc.get_element_by_id("other").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const text = document.getElementById('text');
            const trace = [];
            let cancelDown = false;
            for (const type of ['mousedown', 'focus', 'mouseup', 'click']) {
                document.addEventListener(type, e => {
                    if (type === 'mousedown' && cancelDown) e.preventDefault();
                    trace.push(type + ':' + e.target.id + ':' + text.selectionStart + '/' + text.selectionEnd);
                }, true);
            }
            text.setSelectionRange(2, 4, 'backward');
        "#).unwrap();
        let mut state = State::default();
        let input = PointerClick { pointer_type: "mouse", detail: 1, ..Default::default() };
        let press = |id, focus| Action::PointerPress(id, Box::new(Action::Click {
            hit: text, focus: Some(text), input, coordinates: (0, 0),
            range: None, nested_fragment: None, caret: Some((text, 1)),
        }), Some(focus));
        let drag = |id| Action::TextDrag { id, offset: 5, scroll: None, viewport: None };
        let release = |node| Action::PointerRelease(Some(PointerHit {
            node, point: [0.0; 2], viewport_offset: [0.0; 2], image: None, input,
        }));

        let accepted_focus = NativeFocus::default();
        state.interact(&mut engine, press(1, accepted_focus.clone()));
        assert_eq!(accepted_focus.get(), Some(text));
        state.interact(&mut engine, drag(1));
        state.interact(&mut engine, release(other));
        assert_eq!(engine.focused_node(), Some(text));
        assert!(engine.eval(r#"
            trace.join() === 'mousedown:text:2/4,focus:text:2/4,mouseup:other:1/5,click:stage:1/5'
        "#).unwrap().to_boolean());

        engine.eval("trace.length = 0; text.setSelectionRange(2, 4, 'backward'); cancelDown = true").unwrap();
        let rejected_focus = NativeFocus::default();
        state.interact(&mut engine, press(2, rejected_focus.clone()));
        assert_eq!(rejected_focus.get(), None);
        state.interact(&mut engine, drag(2));
        state.interact(&mut engine, release(text));
        assert_eq!(engine.focused_node(), Some(text));
        assert!(engine.eval(r#"
            trace.join() === 'mousedown:text:2/4,mouseup:text:2/4,click:text:2/4'
                && text.selectionDirection === 'backward'
        "#).unwrap().to_boolean());

        let outside = |id| Action::PointerReleaseOutside { id, input: input.at([630.0, -80.0]) };
        engine.eval(r#"
            trace.length = 0;
            const outside = [];
            for (const type of ['mouseup', 'click']) {
                document.addEventListener(type, e => outside.push([
                    e.type, e.target.localName, e.clientX, e.clientY, e.buttons, e.isTrusted
                ].join(':')), true);
            }
        "#).unwrap();
        state.interact(&mut engine, press(3, NativeFocus::default()));
        state.interact(&mut engine, outside(2));
        state.interact(&mut engine, drag(3));
        state.interact(&mut engine, outside(3));
        assert!(engine.eval(r#"
            trace.join() === 'mousedown:text:2/4,mouseup::2/4,click::2/4'
                && outside.join() === 'mouseup:html:630:-80:0:true,click:html:630:-80:0:true'
                && text.selectionDirection === 'backward'
        "#).unwrap().to_boolean());

        engine.eval("trace.length = 0; cancelDown = false").unwrap();
        state.interact(&mut engine, press(4, NativeFocus::default()));
        state.interact(&mut engine, drag(4));
        state.interact(&mut engine, outside(4));
        assert!(engine.eval(r#"
            trace.join() === 'mousedown:text:2/4,mouseup::1/5,click::1/5'
        "#).unwrap().to_boolean());

        engine.eval("trace.length = 0").unwrap();
        state.interact(&mut engine, press(5, NativeFocus::default()));
        state.interact(&mut engine, Action::PointerRelease(None));
        state.interact(&mut engine, outside(5));
        assert!(engine.eval("trace.join() === 'mousedown:text:1/5'").unwrap().to_boolean());
    }

    #[test]
    fn child_overscroll_containment_stops_only_its_axis() {
        let doc = donnatella_html::parse(r#"
            <!doctype html><style>
            html {overscroll-behavior: contain auto}
            body {margin:0;height:650px}
            #outer {width:160px;height:180px;overflow:auto}
            #inner {width:80px;height:70px;overflow:auto;overscroll-behavior:auto contain}
            #hit {width:140px;height:100px}
            #zero {width:80px;height:40px;overflow:hidden;overscroll-behavior-y:none}
            #logical {writing-mode:vertical-rl;--policy:contain none;overscroll-behavior:var(--policy);
                overscroll-behavior-block:auto}
            </style>
            <div id=outer>
              <div id=inner><div id=hit></div></div><div id=zero></div>
              <div style="width:260px;height:220px"></div>
            </div><div id=logical></div>
        "#);
        let hit = doc.get_element_by_id("hit").unwrap();
        let zero = doc.get_element_by_id("zero").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.set_viewport(320.0, Some(240.0));
        assert!(engine.eval(r#"
            const inner = document.getElementById('inner'), outer = document.getElementById('outer');
            const logical = getComputedStyle(document.getElementById('logical'));
            inner.scrollTo(1000,1000);
            getComputedStyle(inner).overscrollBehavior === 'auto contain'
                && logical.overscrollBehaviorX === 'auto'
                && logical.overscrollBehaviorInline === 'none'
                && logical.overscrollBehavior === 'auto none'
        "#).unwrap().to_boolean());

        assert_eq!(engine.scroll_child_wheel(hit, [48.0, 48.0], None, false), None);
        assert!(engine.eval("inner.scrollTop === 30 && outer.scrollTop === 0 && outer.scrollLeft === 48")
            .unwrap().to_boolean());

        assert_eq!(engine.scroll_child_wheel(zero, [0.0, 40.0], None, false), None);
        assert!(engine.eval("outer.scrollTop === 0").unwrap().to_boolean());
        engine.eval("document.getElementById('zero').style.overflow = 'clip'").unwrap();
        assert_eq!(engine.scroll_child_wheel(zero, [0.0, 40.0], None, false), None);
        assert!(engine.eval("outer.scrollTop === 40").unwrap().to_boolean());

        let body = engine.host.doc.borrow().get_elements_by_tag_name("body")[0];
        assert_eq!(engine.scroll_child_wheel(body, [20.0, 15.0], Some(false), true), Some([0.0, 15.0]));
        assert_eq!(engine.scroll_child_wheel(body, [20.0, 15.0], None, true), Some([20.0, 15.0]));
    }

    #[test]
    fn child_css_wheel_visits_scrollports_before_the_viewport() {
        let doc = donnatella_html::parse(r#"
            <!doctype html><style>
            body {margin:0;height:650px}
            #outer {width:140px;height:140px;overflow:auto}
            #inner {width:80px;height:70px;overflow-x:hidden;overflow-y:auto}
            #hit {width:160px;height:100px}
            </style>
            <div id=outer><div id=inner><div id=hit></div></div><div style="height:220px"></div></div>
        "#);
        let hit = doc.get_element_by_id("hit").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.set_viewport(320.0, Some(240.0));
        let mut state = State::default();
        let wheel = |delta, viewport| Action::CssWheel {
            hit, wheel: crate::frame_scroll::WheelInput { delta, discrete: true }, viewport: Some(viewport),
        };
        let result = state.interact(&mut engine, wheel([16.0, 50.0], true));
        assert!(matches!(result.effect, Effect::CssWheel(Some(wheel)) if wheel.delta == [16.0, 0.0]));
        assert!(engine.eval(r#"
            let inner = document.getElementById('inner'), outer = document.getElementById('outer');
            inner.scrollTop === 30 && outer.scrollTop === 20 && inner.scrollLeft === 0 && scrollY === 0
        "#).unwrap().to_boolean());

        state.interact(&mut engine, wheel([0.0, 120.0], false));
        let result = state.interact(&mut engine, wheel([0.0, 40.0], false));
        assert!(matches!(result.effect, Effect::CssWheel(Some(wheel)) if wheel.delta == [0.0, 30.0]));
        assert!(engine.eval("outer.scrollTop === 150 && scrollY === 0").unwrap().to_boolean());

        let result = state.interact(&mut engine, wheel([0.0, 30.0], true));
        assert!(matches!(result.effect, Effect::CssWheel(None)));
        assert!(engine.eval("outer.scrollTop === 150 && scrollY === 30").unwrap().to_boolean());

        engine.eval("document.getElementById('hit').remove()").unwrap();
        let result = state.interact(&mut engine, wheel([0.0, 10.0], true));
        assert!(matches!(result.effect, Effect::CssWheel(None)));
        assert!(engine.eval("scrollY === 30").unwrap().to_boolean());
    }

    #[test]
    fn child_textarea_drag_stays_bound_to_the_accepted_pointer_press() {
        let doc = donnatella_html::parse("<textarea id=t readonly>a😀\nbc</textarea>");
        let node = doc.get_element_by_id("t").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        let press = |id, offset, focus| Action::PointerPress(id, Box::new(Action::Click {
            hit: node, focus: Some(node), input: PointerClick::default(), coordinates: (0, 0),
            range: None, nested_fragment: None, caret: Some((node, offset)),
        }), Some(focus));
        let drag = |id, offset| Action::TextDrag { id, offset, scroll: None, viewport: None };

        let accepted_focus = NativeFocus::default();
        state.interact(&mut engine, press(1, 6, accepted_focus.clone()));
        assert_eq!(accepted_focus.get(), Some(node));
        assert!(state.text_drag_is_current(&engine, 1));
        assert!(!state.text_drag_is_current(&engine, 2));
        let selected = state.interact(&mut engine, Action::TextDrag {
            id: 1, offset: 1, scroll: Some([0, 12]), viewport: None,
        });
        let selection = selected.document.text_selection(node).unwrap();
        assert_eq!((selection.start, selection.end), (1, 6));
        assert_eq!(selection.direction, donnatella_dom::SelectionDirection::Backward);
        assert_eq!(selected.document.text_control_view_offset(node), Some([0, 12]));
        assert_eq!(selected.document.text_control_edit_value(node).as_deref(), Some("a😀\nbc"));
        state.interact(&mut engine, Action::PointerRelease(None));
        assert!(!state.text_drag_is_current(&engine, 1));
        let released = state.interact(&mut engine, drag(1, 0));
        assert_eq!(released.document.text_selection(node), Some(selection));
        assert_eq!(released.document.text_control_view_offset(node), Some([0, 12]));

        engine.eval("document.getElementById('t').onclick = e => e.preventDefault()").unwrap();
        let canceled_focus = NativeFocus::default();
        state.interact(&mut engine, press(2, 0, canceled_focus.clone()));
        assert_eq!(canceled_focus.get(), None);
        let canceled = state.interact(&mut engine, drag(2, 3));
        assert_eq!(canceled.document.text_selection(node), Some(selection));
    }

    #[test]
    fn child_password_drag_selects_utf16_ranges_without_editing_the_value() {
        let doc = donnatella_html::parse("<input id=p type=password value='a😀b'>");
        let node = doc.get_element_by_id("p").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut state = State::default();
        let press = Action::PointerPress(1, Box::new(Action::Click {
            hit: node, focus: Some(node), input: PointerClick::default(), coordinates: (0, 0),
            range: None, nested_fragment: None, caret: Some((node, 3)),
        }), None);
        state.interact(&mut engine, press);
        let selected = state.interact(&mut engine, Action::TextDrag { id: 1, offset: 1, scroll: None, viewport: None });
        assert_eq!(selected.document.text_selection(node), Some(donnatella_dom::TextSelection {
            start: 1, end: 3, direction: donnatella_dom::SelectionDirection::Backward,
        }));
        assert_eq!(selected.document.text_control_edit_value(node).as_deref(), Some("a😀b"));
    }

    #[test]
    fn scripted_child_range_drags_and_keys_commit_only_when_allowed() {
        let doc = donnatella_html::parse("<input id=r type=range min=0 max=10 step=2 value=6>");
        let node = doc.get_element_by_id("r").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const r = document.getElementById('r');
            let cancel = true, seen = [];
            r.addEventListener('click', e => { if (cancel) e.preventDefault(); });
            r.addEventListener('keydown', e => { if (e.key === 'ArrowDown') e.preventDefault(); });
            for (const type of ['input', 'change']) r.addEventListener(type, () => seen.push(type + r.value));
        "#).unwrap();
        let click = |id| Action::Click {
            hit: node,
            focus: Some(node),
            input: PointerClick::default(),
            coordinates: (0, 0),
            range: Some(RangePress { id, position: 0.79, thumb_radius: 0.04 }),
            nested_fragment: None,
            caret: None,
        };
        let mut state = State::default();
        state.interact(&mut engine, click(1));
        let result = state.interact(&mut engine, Action::RangeMove {
            id: 1, position: Some(1.0), released: true,
        });
        assert_eq!(result.document.numeric_input_value(node).as_deref(), Some("6"));
        engine.eval("cancel = false").unwrap();
        let result = state.interact(&mut engine, click(2));
        assert_eq!(result.document.numeric_input_value(node).as_deref(), Some("8"));
        state.interact(&mut engine, Action::RangeMove { id: 2, position: Some(1.0), released: false });
        assert!(engine.eval("seen.join() === 'input8,input10'").unwrap().to_boolean());
        state.interact(&mut engine, Action::RangeMove { id: 2, position: None, released: true });
        for key in [Key::Down, Key::Right] {
            state.interact(&mut engine, Action::Key { node, key, range_start: PhysicalSide::Right, shift: false, control: false, textarea: None });
        }
        assert!(engine.eval("r.value === '8' && r.defaultValue === '6' && seen.join() === 'input8,input10,change10,input8,change8'")
            .unwrap().to_boolean());
    }
}
