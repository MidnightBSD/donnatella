//! Form association and HTML output state shared by DOM bindings and the browser.

use crate::{Document, Namespace, NodeId};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormFile {
    pub name: String,
    pub content_type: String,
    pub bytes: Arc<[u8]>,
    pub last_modified: i64,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct OutputState {
    default_value: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct TextareaValue {
    raw: String,
    dirty: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InputCheckState {
    checked: bool,
    dirty: bool,
    indeterminate: bool,
}

/// The grouping inputs that can change as a consequence of one tree mutation.
pub(crate) struct RadioGroupBefore {
    node: NodeId,
    root: NodeId,
    owner: Option<NodeId>,
    connected: bool,
}

impl Document {
    /// The last explicitly selected coordinate of an image submit button.
    pub fn image_submit_point(&self, node: NodeId) -> (i32, i32) {
        self.image_submit_points.get(&node).copied().unwrap_or_default()
    }

    pub fn set_image_submit_point(&mut self, node: NodeId, point: (i32, i32)) {
        if self.is_input_type(node, "image")
            && !self.form_control_disabled(node) && self.form_owner(node).is_some()
        {
            self.image_submit_points.insert(node, point);
        }
    }

    /// The default value is the character data of direct text children.
    pub fn textarea_default_value(&self, node: NodeId) -> String {
        self.child_text_content(node)
    }

    /// The current form value with CRLF and CR normalized to LF.
    pub fn textarea_value(&self, node: NodeId) -> String {
        let raw = self.textarea_values.get(&node).map_or_else(
            || self.textarea_default_value(node), |value| value.raw.clone(),
        );
        if raw.contains('\r') { raw.replace("\r\n", "\n").replace('\r', "\n") } else { raw }
    }

    /// The submitted value applies hard wrapping to the LF-normalized live value.
    pub fn textarea_submission_value(&self, node: NodeId) -> String {
        let value = self.textarea_value(node);
        if !self.get_attribute(node, "wrap").is_some_and(|wrap| wrap.eq_ignore_ascii_case("hard")) {
            return value;
        }
        let cols = self.textarea_dimension(node, "cols", 20);
        let mut wrapped = String::with_capacity(value.len());
        let mut column = 0;
        for ch in value.chars() {
            if ch == '\n' {
                column = 0;
            } else {
                if column == cols {
                    wrapped.push('\n');
                    column = 0;
                }
                column += 1;
            }
            wrapped.push(ch);
        }
        wrapped
    }

    /// Setting the live value leaves the element's children intact, even when
    /// the new value is identical to the default.
    pub fn set_textarea_value(&mut self, node: NodeId, raw: &str) {
        if self.is_html_element(node, "textarea") {
            self.user_edited_text_controls.remove(&node);
            let before = self.textarea_value(node);
            self.textarea_values.insert(node, TextareaValue { raw: raw.to_owned(), dirty: true });
            if self.textarea_value(node) != before { self.collapse_text_selection_to_end(node); }
        }
    }

    pub fn reset_textarea_value(&mut self, node: NodeId) {
        self.user_edited_text_controls.remove(&node);
        if self.textarea_values.remove(&node).is_some() {
            self.clamp_text_selection(node);
        }
    }

    pub fn reset_form_textareas(&mut self, form: NodeId) {
        let controls: Vec<_> = self.textarea_values.keys().copied()
            .filter(|&textarea| self.form_owner(textarea) == Some(form)).collect();
        for textarea in controls {
            self.reset_textarea_value(textarea);
        }
    }

    pub fn textarea_dimension(&self, node: NodeId, attribute: &str, default: u32) -> u32 {
        self.get_attribute(node, attribute).and_then(crate::parse_html_integer)
            .filter(|&n| n > 0).map_or(default, |n| n as u32)
    }

    pub(crate) fn clone_textarea_value(&self, node: NodeId, deep: bool) -> Option<TextareaValue> {
        if let Some(value) = self.textarea_values.get(&node) {
            return Some(value.clone());
        }
        // A shallow copy inherits the current raw value without its text
        // children. A subsequent child mutation will restore clean tracking.
        if !deep && self.is_html_element(node, "textarea") {
            let raw = self.textarea_default_value(node);
            if !raw.is_empty() {
                return Some(TextareaValue { raw, dirty: false });
            }
        }
        None
    }

    pub(crate) fn textarea_children_changed(&mut self, parent: NodeId) {
        if self.textarea_values.get(&parent).is_some_and(|value| !value.dirty) {
            self.textarea_values.remove(&parent);
        }
        self.clamp_text_selection(parent);
    }
}

impl Document {
    /// Files selected through the browser picker or assigned by script.
    pub fn selected_files(&self, input: NodeId) -> &[FormFile] {
        self.selected_files.get(&input).map_or(&[], |files| files.as_ref())
    }

    pub fn file_selection(&self, input: NodeId) -> Option<Arc<[FormFile]>> {
        self.selected_files.get(&input).cloned()
    }

    pub fn set_selected_files(&mut self, input: NodeId, files: Arc<[FormFile]>) {
        if self.is_input_type(input, "file") {
            self.selected_files.insert(input, files);
        } else {
            self.clear_selected_files(input);
        }
    }

    pub fn clear_selected_files(&mut self, input: NodeId) {
        self.selected_files.remove(&input);
    }

    pub fn reset_form_files(&mut self, form: NodeId) {
        let controls: Vec<_> = self.selected_files.keys().copied()
            .filter(|&input| self.form_owner(input) == Some(form)).collect();
        for input in controls {
            self.clear_selected_files(input);
        }
    }

    /// Whether this HTML element can be associated with a label.
    pub fn is_labelable(&self, node: NodeId) -> bool {
        if self.element_namespace(node) != Some(&Namespace::Html) {
            return false;
        }
        match self.element_name(node) {
            Some("input") => !self.get_attribute(node, "type").is_some_and(|value| value.eq_ignore_ascii_case("hidden")),
            Some("button" | "meter" | "output" | "progress" | "select" | "textarea") => true,
            _ => self.is_legacy_xhtml_isindex(node),
        }
    }

    /// First labelable descendant, or the first matching ID in the label's tree.
    pub fn labeled_control(&self, label: NodeId) -> Option<NodeId> {
        if !self.is_html_element(label, "label") {
            return None;
        }
        if let Some(id) = self.get_attribute(label, "for") {
            if id.is_empty() {
                return None;
            }
            return self.get_element_by_id_in_tree(self.tree_root(label), id).filter(|&node| self.is_labelable(node));
        }
        self.first_labelable_descendant(label)
    }

    /// The label whose click default can run for this target. Interactive
    /// descendants handle their own activation instead of forwarding it.
    pub fn label_click_target(&self, target: NodeId) -> Option<NodeId> {
        for node in std::iter::successors(Some(target), |&node| self.parent(node)) {
            if self.element_namespace(node) != Some(&Namespace::Html) {
                continue;
            }
            let interactive = match self.element_name(node) {
                Some("label") => return Some(node),
                Some("button" | "details" | "embed" | "iframe" | "select" | "summary" | "textarea") => true,
                Some("a") => self.content_attribute(node, "href").is_some(),
                Some("audio" | "video") => self.content_attribute(node, "controls").is_some(),
                Some("img") => self.content_attribute(node, "usemap").is_some()
                    || self.content_attribute(node, "controls").is_some(),
                Some("input") => !self.is_input_type(node, "hidden"),
                _ => false,
            };
            if interactive {
                return None;
            }
        }
        None
    }

    fn first_labelable_descendant(&self, label: NodeId) -> Option<NodeId> {
        let mut descendants: Vec<_> = self.children(label).iter().rev().copied().collect();
        while let Some(node) = descendants.pop() {
            if self.is_labelable(node) {
                return Some(node);
            }
            descendants.extend(self.children(node).iter().rev().copied());
        }
        None
    }

    pub fn is_submit_button(&self, node: NodeId) -> bool {
        let kind = self.get_attribute(node, "type").unwrap_or("");
        if self.is_html_element(node, "input") {
            return kind.eq_ignore_ascii_case("submit") || kind.eq_ignore_ascii_case("image");
        }
        self.is_html_element(node, "button") && self.select_button_owner(node).is_none()
            && (kind.eq_ignore_ascii_case("submit")
            || (!kind.eq_ignore_ascii_case("reset") && !kind.eq_ignore_ascii_case("button")
                && !self.has_attribute(node, "command") && !self.has_attribute(node, "commandfor")
                && !self.parent(node).is_some_and(|parent| self.is_html_element(parent, "select"))))
    }

    fn form_associated_name(&self, node: NodeId) -> Option<&str> {
        (self.element_namespace(node) == Some(&Namespace::Html))
            .then(|| self.element_name(node))
            .flatten()
            .filter(|name| {
                matches!(
                    *name,
                    "button" | "fieldset" | "img" | "input" | "object" | "output" | "select" | "textarea"
                )
            })
    }

    pub fn is_listed_form_control(&self, node: NodeId) -> bool {
        self.form_associated_name(node).is_some_and(|name| name != "img")
    }

    pub fn is_input_type(&self, node: NodeId, kind: &str) -> bool {
        self.is_html_element(node, "input")
            && self.get_attribute(node, "type").is_some_and(|value| value.eq_ignore_ascii_case(kind))
    }

    pub(crate) fn radio_group(&self, input: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let name = self.get_attribute(input, "name").filter(|name| !name.is_empty());
        let owner = self.form_owner(input);
        let mut pending = if name.is_some() { vec![self.tree_root(input)] } else { Vec::new() };
        std::iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                pending.extend(self.children(node).iter().rev().copied());
                if self.is_input_type(node, "radio") && self.get_attribute(node, "name") == name
                    && self.form_owner(node) == owner {
                    return Some(node);
                }
            }
            None
        })
    }

    /// Current checkedness, independent of the default in the content attribute.
    pub fn input_checked(&self, input: NodeId) -> bool {
        self.input_check_states.get(&input).map_or_else(
            || self.content_attribute(input, "checked").is_some(), |state| state.checked,
        )
    }

    fn check_state(&self, input: NodeId) -> InputCheckState {
        self.input_check_states.get(&input).copied().unwrap_or_else(|| InputCheckState {
            checked: self.content_attribute(input, "checked").is_some(),
            ..InputCheckState::default()
        })
    }

    /// Set current checkedness and preserve the default for the next form reset.
    pub fn set_input_checked(&mut self, input: NodeId, checked: bool) {
        let mut state = self.check_state(input);
        state.checked = checked;
        state.dirty = true;
        self.input_check_states.insert(input, state);
        self.enforce_radio_group(input);
    }

    pub fn input_indeterminate(&self, input: NodeId) -> bool {
        self.input_check_states.get(&input).is_some_and(|state| state.indeterminate)
    }

    pub fn set_input_indeterminate(&mut self, input: NodeId, indeterminate: bool) {
        let mut state = self.check_state(input);
        state.indeterminate = indeterminate;
        self.input_check_states.insert(input, state);
    }

    pub fn checked_radio_peer(&self, input: NodeId) -> Option<NodeId> {
        self.radio_group(input).find(|&node| node != input && self.input_checked(node))
    }

    pub fn is_radio_peer(&self, input: NodeId, peer: NodeId) -> bool {
        self.radio_group(input).any(|node| node == peer)
    }

    pub(crate) fn enforce_radio_group(&mut self, input: NodeId) {
        if !self.is_input_type(input, "radio") || !self.input_checked(input) {
            return;
        }
        let peers: Vec<_> = self.radio_group(input)
            .filter(|&node| node != input && self.input_checked(node)).collect();
        for peer in peers {
            let mut state = self.check_state(peer);
            state.checked = false;
            self.input_check_states.insert(peer, state);
        }
    }

    pub(crate) fn track_radio_input(&mut self, input: NodeId) {
        if self.is_input_type(input, "radio") {
            self.radio_inputs.insert(input);
        } else {
            self.radio_inputs.remove(&input);
        }
    }

    fn radio_group_before(&self, node: NodeId) -> Option<RadioGroupBefore> {
        if !self.input_checked(node)
            || self.content_attribute(node, "name").is_none_or(str::is_empty)
        {
            return None;
        }
        Some(RadioGroupBefore {
            node,
            root: self.tree_root(node),
            owner: self.form_owner(node),
            connected: self.is_connected(node),
        })
    }

    fn snapshot_radio_groups(
        &self,
        relevant: impl Fn(NodeId) -> bool,
    ) -> Vec<RadioGroupBefore> {
        self.radio_inputs.iter().copied()
            .filter(|&node| relevant(node))
            .filter_map(|node| self.radio_group_before(node))
            .collect()
    }

    pub(crate) fn radio_groups_before_tree_change(&self, subtree: NodeId) -> Vec<RadioGroupBefore> {
        if !self.children(subtree).is_empty() || self.shadow_root(subtree).is_some() {
            return self.snapshot_radio_groups(|_| true);
        }
        // The parser usually inserts one leaf at a time. Only other controls
        // referencing this leaf's ID can acquire or lose a form owner.
        if let Some(id) = self.content_attribute(subtree, "id").filter(|id| !id.is_empty()) {
            return self.snapshot_radio_groups(|node| {
                node == subtree || self.content_attribute(node, "form") == Some(id)
            });
        }
        if self.radio_inputs.contains(&subtree) {
            self.radio_group_before(subtree).into_iter().collect()
        } else {
            Vec::new()
        }
    }

    pub(crate) fn radio_groups_before_id_change(
        &self, node: NodeId, name: &str, value: Option<&str>,
    ) -> Vec<RadioGroupBefore> {
        if name != "id" || self.radio_inputs.is_empty() || !self.is_connected(node) {
            return Vec::new();
        }
        let previous = self.content_attribute(node, "id");
        if previous == value {
            return Vec::new();
        }
        let root = self.tree_root(node);
        self.snapshot_radio_groups(|radio| {
            self.content_attribute(radio, "form").is_some_and(|id| {
                !id.is_empty() && [previous, value].contains(&Some(id))
                    && self.tree_root(radio) == root
            })
        })
    }

    pub(crate) fn reconcile_radio_groups(&mut self, before: Vec<RadioGroupBefore>) {
        let mut changed: Vec<_> = before.into_iter().filter_map(|old| {
            let connected = self.is_connected(old.node);
            (old.owner != self.form_owner(old.node)
                || connected && (!old.connected || old.root != self.tree_root(old.node)))
                .then_some(old.node)
        }).collect();
        if changed.len() > 1 {
            changed.sort_by_cached_key(|&node| {
                let mut path = Vec::new();
                let mut current = node;
                while let Some(parent) = self.parent(current) {
                    let index = self.children(parent).iter().position(|&child| child == current)
                        .expect("radio ancestor contains its child");
                    path.push(index);
                    current = parent;
                }
                path.reverse();
                (current, path)
            });
        }
        for node in changed {
            self.enforce_radio_group(node);
        }
    }

    pub(crate) fn input_check_attribute_changed(&mut self, input: NodeId, name: &str) {
        if name == "type" {
            self.track_radio_input(input);
        }
        if name == "checked" {
            let default_checked = self.content_attribute(input, "checked").is_some();
            if let Some(state) = self.input_check_states.get_mut(&input) {
                if state.dirty {
                    return;
                }
                state.checked = default_checked;
            }
        }
        if matches!(name, "checked" | "name" | "type" | "form") {
            self.enforce_radio_group(input);
        }
    }

    pub fn reset_input_checked(&mut self, input: NodeId) {
        if let Some(state) = self.input_check_states.remove(&input) {
            if state.indeterminate {
                self.set_input_indeterminate(input, true);
            }
        }
        self.enforce_radio_group(input);
    }

    pub fn reset_form_checked(&mut self, form: NodeId) {
        let inputs: Vec<_> = self.form_controls(form).filter(|&node| self.is_html_element(node, "input")).collect();
        for input in inputs {
            self.reset_input_checked(input);
        }
    }

    fn form_by_id(&self, root: NodeId, id: &str) -> Option<NodeId> {
        if id.is_empty() {
            return None;
        }
        self.get_element_by_id_in_tree(root, id)
            .filter(|&node| self.is_html_element(node, "form"))
    }

    fn form_owner_with(
        &self,
        control: NodeId,
        connected: bool,
        lookup: impl FnOnce(&str) -> Option<NodeId>,
    ) -> Option<NodeId> {
        self.form_associated_name(control)?;
        if connected && self.is_listed_form_control(control) {
            if let Some(id) = self.get_attribute(control, "form") {
                return lookup(id);
            }
        }
        self.parser_form_owners.get(&control).copied().or_else(|| self.ancestor_form(control))
    }

    fn ancestor_form(&self, control: NodeId) -> Option<NodeId> {
        std::iter::successors(self.parent(control), |&node| self.parent(node))
            .find(|&node| self.is_html_element(node, "form"))
    }

    /// Record an association made by the HTML parser that cannot be inferred from the tree.
    pub fn associate_parser_form(&mut self, control: NodeId, form: NodeId) {
        if self.form_associated_name(control).is_some()
            && !(self.is_listed_form_control(control) && self.has_attribute(control, "form"))
            && self.ancestor_form(control) != Some(form)
            && self.tree_root(control) == self.tree_root(form)
        {
            self.parser_form_owners.insert(control, form);
            self.enforce_radio_group(control);
        }
    }

    pub(crate) fn reset_split_parser_form_owners(&mut self, subtree: NodeId) {
        if self.parser_form_owners.is_empty() {
            return;
        }
        let mut owners = std::mem::take(&mut self.parser_form_owners);
        owners.retain(|&control, form| {
            self.is_shadow_including_descendant(control, subtree) == self.is_shadow_including_descendant(*form, subtree)
        });
        self.parser_form_owners = owners;
    }

    /// The form selected by an explicit attribute, the HTML parser, or ancestry.
    /// An explicit attribute uses the first matching ID in the connected tree.
    pub fn form_owner(&self, control: NodeId) -> Option<NodeId> {
        if self.form_associated_name(control).is_none() {
            return None;
        }
        let connected = self.has_attribute(control, "form") && self.is_connected(control);
        self.form_owner_with(control, connected, |id| self.form_by_id(self.tree_root(control), id))
    }

    /// Listed controls in tree order, including controls outside the form subtree.
    pub fn form_controls(&self, form: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.associated_form_elements(form).filter(|&node| self.is_listed_form_control(node))
    }

    /// The first submit button with this form owner, even when it is disabled.
    pub fn default_form_submitter(&self, form: NodeId) -> Option<NodeId> {
        self.form_controls(form).find(|&control| self.is_submit_button(control))
    }

    pub fn form_images(&self, form: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.associated_form_elements(form).filter(|&node| self.is_html_element(node, "img"))
    }

    pub fn associated_form_elements(&self, form: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let root = self.tree_root(form);
        let connected = self.is_connected(form);
        let id = self
            .get_attribute(form, "id")
            .filter(|id| connected && self.form_by_id(root, id) == Some(form));
        let mut pending = vec![root];
        std::iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                pending.extend(self.children(node).iter().rev());
                if self
                    .form_owner_with(node, connected, |value| (id == Some(value)).then_some(form))
                    == Some(form)
                {
                    return Some(node);
                }
            }
            None
        })
    }

    pub fn past_form_names(&self, form: NodeId) -> &[(String, NodeId)] {
        self.past_form_names.get(&form).map_or(&[], Vec::as_slice)
    }

    pub fn remember_form_name(&mut self, form: NodeId, name: &str, node: NodeId) {
        let names = self.past_form_names.entry(form).or_default();
        names.retain(|(previous, _)| previous != name);
        names.push((name.to_owned(), node));
    }

    pub(crate) fn prune_past_form_names(&mut self) {
        if self.past_form_names.is_empty() {
            return;
        }
        let mut forms = std::mem::take(&mut self.past_form_names);
        forms.retain(|&form, names| {
            names.retain(|&(_, element)| self.form_owner(element) == Some(form));
            !names.is_empty()
        });
        self.past_form_names = forms;
    }

    pub fn output_default_value(&self, node: NodeId) -> String {
        self.output_states
            .get(&node)
            .and_then(|state| state.default_value.clone())
            .unwrap_or_else(|| self.text_content(node))
    }

    pub fn set_output_value(&mut self, node: NodeId, value: &str) {
        let default = self.output_default_value(node);
        self.output_states.entry(node).or_default().default_value = Some(default);
        self.set_text_content(node, value);
    }

    pub fn set_output_default_value(&mut self, node: NodeId, value: &str) {
        if let Some(overridden) = self
            .output_states
            .get_mut(&node)
            .and_then(|state| state.default_value.as_mut())
        {
            *overridden = value.to_owned();
        } else {
            self.set_text_content(node, value);
        }
    }

    pub fn restore_output_default(&mut self, node: NodeId, value: &str) {
        if let Some(state) = self.output_states.get_mut(&node) {
            state.default_value = None;
        }
        self.set_text_content(node, value);
    }

    pub fn reset_form_outputs(&mut self, form: NodeId) {
        let outputs: Vec<_> = self
            .form_controls(form)
            .filter(|&node| self.is_html_element(node, "output"))
            .collect();
        for node in outputs {
            self.restore_output_default(node, &self.output_default_value(node));
        }
    }

    pub fn custom_form_error(&self, node: NodeId) -> Option<&str> {
        self.custom_form_errors.get(&node).map(String::as_str)
    }

    pub fn set_custom_form_error(&mut self, node: NodeId, message: String) {
        if message.is_empty() {
            self.custom_form_errors.remove(&node);
        } else {
            self.custom_form_errors.insert(node, message);
        }
    }
}

impl Document {
    /// Snapshot of associated labels in tree order.
    pub fn labels_for(&self, node: NodeId) -> Vec<NodeId> {
        if !self.is_labelable(node) {
            return Vec::new();
        }
        let root = self.tree_root(node);
        let mut nodes = vec![root];
        let mut labels = Vec::new();
        let first_id_match = self
            .get_attribute(node, "id")
            .and_then(|id| (!id.is_empty()).then_some(id));
        let mut first_match = None;
        while let Some(current) = nodes.pop() {
            if first_match.is_none()
                && first_id_match.is_some_and(|id| self.get_attribute(current, "id") == Some(id))
            {
                first_match = Some(current);
            }
            if self.is_html_element(current, "label") {
                labels.push(current);
            }
            nodes.extend(self.children(current).iter().rev());
        }
        labels.retain(|&label| {
            if let Some(target) = self.get_attribute(label, "for") {
                return first_match == Some(node) && first_id_match == Some(target);
            }
            self.first_labelable_descendant(label) == Some(node)
        });
        labels
    }
}
