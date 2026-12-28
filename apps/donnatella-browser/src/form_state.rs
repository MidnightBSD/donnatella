//! Form state that survives reparsing the current page for layout.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use donnatella_dom::{Document, NodeId, DOCUMENT_NODE};

use crate::forms::{form_owner, is_disabled, options, UploadedFile};

pub(crate) type NodePath = Vec<usize>;

// Child indices describe the DOM route. A shadow root is reached through its
// host rather than a light-tree child position.
const SHADOW_ROOT_STEP: usize = usize::MAX;

pub(crate) fn node_path(doc: &Document, mut node: NodeId) -> NodePath {
    let mut path = Vec::new();
    loop {
        if let Some(host) = doc.shadow_host(node) {
            path.push(SHADOW_ROOT_STEP);
            node = host;
        } else if let Some(parent) = doc.parent(node) {
            let Some(index) = doc.children(parent).iter().position(|&child| child == node) else {
                break;
            };
            path.push(index);
            node = parent;
        } else {
            break;
        }
    }
    path.reverse();
    path
}

pub(crate) fn path_to_node(doc: &Document, path: &[usize]) -> Option<NodeId> {
    let mut node = DOCUMENT_NODE;
    for &index in path {
        node = if index == SHADOW_ROOT_STEP {
            doc.shadow_root(node)?.node
        } else {
            *doc.children(node).get(index)?
        };
    }
    Some(node)
}

pub(crate) fn input_type(doc: &Document, node: NodeId) -> String {
    doc.get_attribute(node, "type").unwrap_or("text").to_ascii_lowercase()
}

pub(crate) fn text_like(doc: &Document, node: NodeId) -> bool {
    doc.is_legacy_xhtml_isindex(node)
        || doc.text_selection_applies(node)
        || doc.is_input_type(node, "email")
        || doc.is_input_type(node, "number")
}

pub(crate) fn labelable(doc: &Document, node: NodeId) -> bool {
    if doc.is_legacy_xhtml_isindex(node) { return true; }
    match doc.element_name(node) {
        Some("input") => input_type(doc, node) != "hidden",
        Some("button" | "textarea" | "select") => true,
        _ => false,
    }
}

/// The hit element, its form-control ancestor, or the control of an owning label.
pub(crate) fn hit_control(doc: &Document, hit: NodeId) -> Option<NodeId> {
    let mut node = hit;
    loop {
        if let Some(select) = doc.select_button_owner(node) {
            return Some(select);
        }
        if labelable(doc, node) {
            return Some(node);
        }
        // A link within a label retains its own activation.
        if doc.element_name(node) == Some("a") && doc.has_attribute(node, "href") {
            return None;
        }
        if doc.is_html_element(node, "label") {
            return doc.label_click_target(hit).and_then(|label| doc.labeled_control(label))
                .filter(|&control| labelable(doc, control));
        }
        node = doc.parent(node)?;
    }
}

/// Resolve a click on the first summary, or on a generated default summary.
pub(crate) fn hit_disclosure(doc: &Document, hit: NodeId) -> Option<(NodeId, NodeId)> {
    if doc.is_html_element(hit, "details") && doc.details_summary(hit).is_none() {
        return Some((hit, hit));
    }
    let mut node = hit;
    loop {
        if let Some(details) = doc.summary_details(node) {
            return Some((node, details));
        }
        if doc.is_html_element(node, "details") {
            return None;
        }
        node = doc.parent(node)?;
    }
}

pub(crate) fn disclosure_visible(doc: &Document, mut node: NodeId) -> bool {
    if !doc.dialog_allows_interaction(node) || doc.in_dormant_object_declaration(node) {
        return false;
    }
    while let Some(parent) = doc.flat_parent(node) {
        if doc.is_html_element(parent, "details") && !doc.has_attribute(parent, "open")
            && doc.details_summary(parent) != Some(node)
        {
            return false;
        }
        if doc.has_attribute(node, "hidden") || doc.has_attribute(parent, "hidden")
            || doc.is_html_element(parent, "dialog") && !doc.has_attribute(parent, "open")
        {
            return false;
        }
        node = parent;
    }
    node == DOCUMENT_NODE
}

pub(crate) fn keeps_live_value(doc: &Document, node: NodeId) -> bool {
    doc.text_selection_applies(node)
        || doc.is_input_type(node, "email")
        || doc.has_numeric_input_value(node)
        || doc.is_input_type(node, "color")
}

pub(crate) fn temporal_picker_allowed(doc: &Document, node: NodeId) -> bool {
    doc.is_live_node(node) && doc.is_connected(node)
        && doc.temporal_input_kind(node).is_some()
        && disclosure_visible(doc, node)
        && !is_disabled(doc, node)
        && !doc.has_attribute(node, "readonly")
}

pub(crate) fn initial_value(doc: &Document, node: NodeId) -> String {
    if let Some(value) = doc.text_control_edit_value(node) {
        value
    } else if let Some(value) = doc.numeric_input_edit_text(node) {
        value.into_owned()
    } else if let Some(value) = donnatella_css::color_input_value(doc, node) {
        value
    } else {
        doc.get_attribute(node, "value").unwrap_or("").to_owned()
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct DialogClose {
    pub sequence: u64,
    pub value: Option<String>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct SelectEdit {
    options: HashSet<NodePath>,
    revision: u64,
}

#[derive(Clone, Default)]
pub(crate) struct FormState {
    pub focus: Option<NodePath>,
    pub(crate) map_image: Option<NodePath>,
    pub(crate) values: HashMap<NodePath, String>,
    pub(crate) output_resets: HashMap<NodePath, String>,
    pub(crate) live_value_resets: HashMap<NodePath, u64>,
    pub(crate) live_value_edits: HashMap<NodePath, u64>,
    pub(crate) value_commits: HashMap<NodePath, u64>,
    live_value_sequence: u64,
    pub(crate) checked: HashMap<NodePath, bool>,
    pub(crate) disclosure_open: HashMap<NodePath, bool>,
    pub(crate) pending_disclosure_toggles: Vec<(NodePath, bool, bool, u64)>,
    pub(crate) disclosure_toggle_sequence: u64,
    pub(crate) closed_dialogs: HashMap<NodePath, DialogClose>,
    dialog_close_sequence: u64,
    pub(crate) selections: HashMap<NodePath, SelectEdit>,
    pub files: HashMap<NodeId, Arc<[UploadedFile]>>,
}

impl FormState {
    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty() && self.checked.is_empty() && self.selections.is_empty()
            && self.files.is_empty() && self.closed_dialogs.is_empty() && self.output_resets.is_empty()
            && self.live_value_resets.is_empty()
    }

    pub fn toggle_disclosure(&mut self, doc: &mut Document, control: NodeId, details: NodeId) {
        self.focus_control(doc, control);
        // A previous render may have reconstructed state; only this
        // activation's mutations belong to the next event task.
        doc.take_details_toggles();
        doc.toggle_details(details);
        for (node, old, new) in doc.take_details_toggles() {
            let path = node_path(doc, node);
            let original = self.pending_disclosure_toggles.iter().position(|event| event.0 == path)
                .map(|index| self.pending_disclosure_toggles.remove(index).1).unwrap_or(old);
            self.disclosure_toggle_sequence += 1;
            self.pending_disclosure_toggles.push((path, original, new, self.disclosure_toggle_sequence));
        }
        self.disclosure_open.insert(node_path(doc, details), doc.has_attribute(details, "open"));
        if let Some(name) = doc.get_attribute(details, "name").filter(|name| !name.is_empty()) {
            for peer in doc.get_elements_by_tag_name("details") {
                if doc.is_html_element(peer, "details") && doc.get_attribute(peer, "name") == Some(name) {
                    self.disclosure_open.insert(node_path(doc, peer), doc.has_attribute(peer, "open"));
                }
            }
        }
    }

    pub fn close_dialog(&mut self, doc: &mut Document, dialog: NodeId, result: Option<String>) -> bool {
        let map_image = self.focus.as_deref().and_then(|path| path_to_node(doc, path))
            .and_then(|area| self.map_area_image(doc, area));
        if !doc.close_dialog(dialog, result.clone()) {
            return false;
        }
        self.dialog_close_sequence += 1;
        self.closed_dialogs.insert(node_path(doc, dialog), DialogClose {
            sequence: self.dialog_close_sequence,
            value: result,
        });
        if self.focus.as_deref().and_then(|path| path_to_node(doc, path))
            .is_some_and(|node| {
                doc.is_shadow_including_descendant(node, dialog)
                    || map_image.is_some_and(|image| doc.is_shadow_including_descendant(image, dialog))
            })
        {
            self.focus = None;
        }
        true
    }

    /// Resolve the current keyboard target, defaulting to the active modal's
    /// autofocus control or its first visible enabled control.
    pub fn focus_target(&self, doc: &Document) -> Option<NodeId> {
        let current = self.focus.as_deref().and_then(|path| path_to_node(doc, path))
            .filter(|&node| {
                if doc.is_html_element(node, "area") {
                    self.map_area_image(doc, node).is_some()
                } else {
                    disclosure_visible(doc, node) && !is_disabled(doc, node)
                }
            });
        if current.is_some() {
            return current;
        }
        let modal = doc.active_modal_dialog()?;
        doc.style_order().into_iter().find(|&node| {
            doc.has_attribute(node, "focused") && disclosure_visible(doc, node) && !is_disabled(doc, node)
        }).or_else(|| doc.dialog_focus_target(modal, &|_| true).filter(|&node| node != modal))
    }

    pub fn map_area_image(&self, doc: &Document, area: NodeId) -> Option<NodeId> {
        let image = path_to_node(doc, self.map_image.as_deref()?)?;
        crate::image_map::area_href(doc, image, area)?;
        crate::image_map::allows_focus(doc, image).then_some(image)
    }

    pub fn focus_map_area(&mut self, doc: &Document, area: NodeId, image: NodeId) {
        self.focus = Some(node_path(doc, area));
        self.map_image = Some(node_path(doc, image));
    }

    pub fn focus_control(&mut self, doc: &Document, node: NodeId) {
        if is_disabled(doc, node) {
            return;
        }
        let path = node_path(doc, node);
        if text_like(doc, node) && !keeps_live_value(doc, node) {
            self.values.entry(path.clone()).or_insert_with(|| initial_value(doc, node));
        }
        self.focus = Some(path);
        self.map_image = None;
    }

    pub(crate) fn current_value(&self, doc: &Document, node: NodeId) -> String {
        self.values.get(&node_path(doc, node)).cloned().unwrap_or_else(|| initial_value(doc, node))
    }

    pub(crate) fn set_value(&mut self, doc: &Document, node: NodeId, value: String) -> bool {
        if !text_like(doc, node) || is_disabled(doc, node) || doc.has_attribute(node, "readonly") {
            return false;
        }
        let path = node_path(doc, node);
        if self.current_value(doc, node) == value {
            return false;
        }
        self.record_live_value_edit(doc, node, &path);
        self.values.insert(path, value);
        self.clear_output_resets_for_control(doc, node);
        true
    }

    pub(crate) fn record_value_edit(&mut self, doc: &Document, node: NodeId, value: String) {
        let path = node_path(doc, node);
        self.record_live_value_edit(doc, node, &path);
        self.values.insert(path, value);
        self.clear_output_resets_for_control(doc, node);
    }

    pub(crate) fn commit_value_edit(&mut self, doc: &Document, node: NodeId) {
        self.live_value_sequence += 1;
        self.value_commits.insert(node_path(doc, node), self.live_value_sequence);
    }

    /// A picker selection is a committed user edit of the live value.
    pub(crate) fn choose_temporal_value(&mut self, doc: &mut Document, node: NodeId, value: String) -> Option<bool> {
        if !temporal_picker_allowed(doc, node) {
            return None;
        }
        let value = doc.normalize_temporal_input_value(node, &value)?;
        if doc.numeric_input_value(node).as_deref() == Some(value.as_ref()) {
            return Some(false);
        }
        doc.set_numeric_input_value(node, &value);
        self.record_value_edit(doc, node, value.into_owned());
        self.commit_value_edit(doc, node);
        Some(true)
    }

    pub(crate) fn choose_color(&mut self, doc: &mut Document, node: NodeId, color: donnatella_css::Color) -> bool {
        if !doc.is_live_node(node) || !doc.is_connected(node)
            || !disclosure_visible(doc, node) || is_disabled(doc, node)
        {
            return false;
        }
        let Some(before) = donnatella_css::color_input_value(doc, node) else { return false };
        let value = donnatella_css::serialize_color_input(doc, node, color);
        if before == value {
            return false;
        }
        doc.set_color_input_value(node, &value);
        self.record_value_edit(doc, node, value);
        self.commit_value_edit(doc, node);
        true
    }

    pub fn edit(&mut self, doc: &Document, path: &[usize], edit: impl FnOnce(&mut String)) -> bool {
        let Some(node) = path_to_node(doc, path) else { return false };
        if !text_like(doc, node) || is_disabled(doc, node) || doc.has_attribute(node, "readonly") {
            return false;
        }
        let value = self.current_value(doc, node);
        let mut edited = value.clone();
        edit(&mut edited);
        if let Some(max) = doc.get_attribute(node, "maxlength").and_then(|n| n.trim().parse::<usize>().ok()) {
            let old_len = value.encode_utf16().count();
            let new_len = edited.encode_utf16().count();
            if new_len > max && new_len > old_len {
                return false;
            }
        }
        if edited == value {
            return false;
        }
        self.record_live_value_edit(doc, node, path);
        self.values.insert(path.to_vec(), edited);
        self.clear_output_resets_for_control(doc, node);
        true
    }

    fn record_live_value_edit(&mut self, doc: &Document, node: NodeId, path: &[usize]) {
        if keeps_live_value(doc, node) {
            self.live_value_sequence += 1;
            self.live_value_edits.insert(path.to_vec(), self.live_value_sequence);
        }
    }

    pub fn toggle(&mut self, doc: &mut Document, node: NodeId) {
        if is_disabled(doc, node) {
            return;
        }
        let path = node_path(doc, node);
        self.live_value_sequence += 1;
        self.live_value_edits.insert(path.clone(), self.live_value_sequence);
        let checked = if doc.is_input_type(node, "radio") {
            if let Some(name) = doc.get_attribute(node, "name").filter(|name| !name.is_empty()) {
                let owner = form_owner(doc, node);
                for sibling in doc.get_elements_by_tag_name("input") {
                    if sibling != node
                        && input_type(doc, sibling) == "radio"
                        && doc.get_attribute(sibling, "name") == Some(name)
                        && form_owner(doc, sibling) == owner
                    {
                        let path = node_path(doc, sibling);
                        self.live_value_edits.insert(path.clone(), self.live_value_sequence);
                        self.checked.insert(path, false);
                    }
                }
            }
            true
        } else {
            doc.set_input_indeterminate(node, false);
            !doc.input_checked(node)
        };
        self.checked.insert(path, checked);
        doc.set_input_checked(node, checked);
        self.clear_output_resets_for_control(doc, node);
    }

    /// Forget stale UI overrides after the page worker's native click
    /// algorithm has committed a checkbox/radio state. The worker document is
    /// authoritative, so the UI must not snapshot a possibly older value or
    /// replay an input/change notification.
    pub(crate) fn accept_native_checkable(&mut self, doc: &Document, node: NodeId) {
        if !doc.is_input_type(node, "checkbox") && !doc.is_input_type(node, "radio") {
            return;
        }
        let mut group = vec![node];
        if doc.is_input_type(node, "radio") {
            group.extend(doc.get_elements_by_tag_name("input").into_iter()
                .filter(|&peer| peer != node && doc.is_radio_peer(node, peer)));
        }
        for control in group {
            let path = node_path(doc, control);
            self.checked.remove(&path);
            self.live_value_edits.remove(&path);
            self.clear_output_resets_for_control(doc, control);
        }
    }

    pub fn select(&mut self, doc: &mut Document, select: NodeId, option: NodeId, active: bool) {
        if is_disabled(doc, select) {
            return;
        }
        let options = options(doc, select);
        if !options.iter().any(|choice| choice.node == option && !choice.disabled) {
            return;
        }
        let select_path = node_path(doc, select);
        let mut selection: HashSet<_> = if let Some(edit) = self.selections.get(&select_path).filter(|_| !doc.scripting_enabled) {
            edit.options.clone()
        } else {
            options.iter().filter(|choice| choice.selected)
                .map(|choice| node_path(doc, choice.node)).collect()
        };
        let path = node_path(doc, option);
        let multiple = doc.has_attribute(select, "multiple");
        if selection.contains(&path) == active && (multiple || !active || selection.len() == 1) {
            return;
        }
        if !multiple {
            selection.clear();
        }
        if active {
            selection.insert(path);
        } else {
            selection.remove(&path);
        }
        let selected = selection.iter().filter_map(|path| path_to_node(doc, path)).collect();
        doc.set_select_live_options(select, &selected);
        self.live_value_sequence += 1;
        self.selections.insert(select_path, SelectEdit { options: selection, revision: self.live_value_sequence });
        self.clear_output_resets_for_control(doc, select);
    }

    fn clear_output_resets_for_control(&mut self, doc: &Document, control: NodeId) {
        if let Some(owner) = form_owner(doc, control) {
            self.output_resets.retain(|path, _| {
                path_to_node(doc, path).is_some_and(|node| form_owner(doc, node) != Some(owner))
            });
        }
    }

    pub fn reset(&mut self, doc: &Document, form: NodeId) {
        let keep = |path: &NodePath| path_to_node(doc, path).is_some_and(|node| form_owner(doc, node) != Some(form));
        self.values.retain(|path, _| keep(path));
        self.checked.retain(|path, _| keep(path));
        self.selections.retain(|path, _| keep(path));
        self.files.retain(|&node, _| (node as usize) < doc.node_count()
            && form_owner(doc, node) != Some(form));
        self.output_resets.retain(|path, _| keep(path));
        self.live_value_resets.retain(|path, _| keep(path));
        self.live_value_edits.retain(|path, _| keep(path));
        self.value_commits.retain(|path, _| keep(path));
        self.live_value_sequence += 1;
        self.live_value_resets.extend(doc.form_controls(form)
            .filter(|&node| keeps_live_value(doc, node) || doc.is_html_element(node, "select")
                || doc.is_input_type(node, "checkbox") || doc.is_input_type(node, "radio"))
            .map(|node| (node_path(doc, node), self.live_value_sequence)));
        self.output_resets.extend(doc.form_controls(form)
            .filter(|&node| doc.is_html_element(node, "output"))
            .map(|node| (node_path(doc, node), doc.output_default_value(node))));
    }

    pub(crate) fn apply_output_resets(&self, doc: &mut Document) {
        for (path, value) in &self.output_resets {
            if let Some(node) = path_to_node(doc, path).filter(|&node| doc.is_html_element(node, "output")) {
                doc.restore_output_default(node, value);
            }
        }
    }

    pub fn apply(&self, doc: &mut Document) {
        self.apply_to_snapshot(doc, false);
    }

    /// A scripted snapshot already contains the worker's live control values.
    pub(crate) fn apply_to_snapshot(&self, doc: &mut Document, scripted: bool) {
        self.apply_disclosures(doc);
        self.apply_other_controls(doc, scripted);
    }

    pub(crate) fn apply_selected_files(&self, doc: &mut Document) {
        for (&node, files) in &self.files {
            if (node as usize) < doc.node_count() {
                doc.set_selected_files(node, files.clone());
            }
        }
    }

    pub(crate) fn apply_disclosures(&self, doc: &mut Document) {
        apply_disclosures_from(doc, &self.disclosure_open, 0);
    }

    pub(crate) fn disclosure_states(&self, doc: &Document) -> Vec<(NodePath, bool)> {
        self.disclosure_open.keys().filter_map(|path| {
            let node = path_to_node(doc, path).filter(|&node| doc.is_html_element(node, "details"))?;
            Some((path.clone(), doc.has_attribute(node, "open")))
        }).collect()
    }

    pub(crate) fn update_disclosure_states(&mut self, states: Vec<(NodePath, bool)>) {
        self.disclosure_open.extend(states);
    }

    fn apply_other_controls(&self, doc: &mut Document, preserve_live_values: bool) {
        if !preserve_live_values {
            for path in self.live_value_resets.keys() {
                if let Some(node) = path_to_node(doc, path) {
                    doc.reset_textarea_value(node);
                    doc.reset_live_input_value(node);
                    doc.reset_input_checked(node);
                    doc.reset_select_selection(node);
                }
            }
        }
        for (path, close) in &self.closed_dialogs {
            if let Some(node) = path_to_node(doc, path).filter(|&node| doc.is_html_element(node, "dialog")) {
                doc.close_dialog(node, close.value.clone());
            }
        }
        for (path, value) in &self.values {
            if let Some(node) = path_to_node(doc, path) {
                if !keeps_live_value(doc, node) {
                    doc.set_attribute(node, "value", value);
                } else if !preserve_live_values && !doc.edit_numeric_input_value(node, value)
                    && !doc.set_color_input_value(node, value)
                {
                    doc.set_user_text_control_value(node, value);
                }
            }
        }
        if !preserve_live_values {
            for (path, &checked) in &self.checked {
                if let Some(node) = path_to_node(doc, path) {
                    doc.set_input_checked(node, checked);
                    if doc.is_input_type(node, "checkbox") {
                        doc.set_input_indeterminate(node, false);
                    }
                }
            }
            for (path, edit) in &self.selections {
                if let Some(node) = path_to_node(doc, path) {
                    let selected = edit.options.iter().filter_map(|path| path_to_node(doc, path)).collect();
                    doc.set_select_live_options(node, &selected);
                }
            }
        }
        if let Some(node) = self.focus_target(doc) {
            doc.set_attribute(node, "focused", "");
        }
    }
}

pub(crate) fn apply_disclosures_from(doc: &mut Document, states: &HashMap<NodePath, bool>, first_node: NodeId) {
    for (path, &open) in states {
        if let Some(node) = path_to_node(doc, path).filter(|&node| node >= first_node && doc.is_html_element(node, "details")) {
            set_boolean(doc, node, "open", open);
        }
    }
}

fn set_boolean(doc: &mut Document, node: NodeId, name: &str, value: bool) {
    if value {
        doc.set_attribute(node, name, "");
    } else {
        doc.remove_attribute(node, name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_area_focus_follows_the_image_inside_a_modal() {
        let mut doc = donnatella_html::parse("\
            <map name='nav'><area id='area' shape='default' href='next'></map>\
            <img id='outside' usemap='#nav'>\
            <dialog id='modal'><img id='inside' usemap='#nav'></dialog>");
        let modal = doc.get_element_by_id("modal").unwrap();
        let area = doc.get_element_by_id("area").unwrap();
        let inside = doc.get_element_by_id("inside").unwrap();
        let outside = doc.get_element_by_id("outside").unwrap();
        let mut state = FormState::default();
        doc.show_dialog(modal, true).unwrap();
        state.focus_map_area(&doc, area, outside);
        assert_eq!(state.focus_target(&doc), None);
        state.focus_map_area(&doc, area, inside);
        assert_eq!(state.focus_target(&doc), Some(area));
        doc.set_attribute(inside, "inert", "");
        assert_eq!(state.focus_target(&doc), None);
        doc.remove_attribute(inside, "inert");
        assert!(state.close_dialog(&mut doc, modal, None));
        assert_eq!(state.focus, None);
    }

    #[test]
    fn labels_textarea_readonly_and_radio_reset() {
        let html = "<form id=f><label id=label for=comments>Comments</label><textarea id=comments>seed</textarea>
                    <input id=one name=choice type=radio checked><input id=two name=choice type=radio>
                    <input id=blocked disabled><input id=keep readonly value=original></form>";
        let mut doc = donnatella_html::parse(html);
        let id = |name| doc.get_element_by_id(name).unwrap();
        let (form, comments, one, two, blocked, keep) =
            (id("f"), id("comments"), id("one"), id("two"), id("blocked"), id("keep"));
        assert_eq!(hit_control(&doc, id("label")), Some(comments));
        let mut state = FormState::default();
        state.focus_control(&doc, blocked);
        assert!(state.focus.is_none());
        assert!(!state.edit(&doc, &node_path(&doc, keep), |s| s.push('!')));
        state.focus_control(&doc, comments);
        assert!(state.edit(&doc, &node_path(&doc, comments), |s| s.push_str("\nnew")));
        state.toggle(&mut doc, two);
        state.toggle(&mut doc, two);
        state.apply(&mut doc);
        assert_eq!(doc.text_content(comments), "seed");
        assert_eq!(doc.textarea_value(comments), "seed\nnew");
        assert!(!doc.input_checked(one));
        assert!(doc.input_checked(two));
        state.reset(&doc, form);
        let mut doc = donnatella_html::parse(html);
        state.apply(&mut doc);
        assert_eq!(doc.text_content(comments), "seed");
        assert!(doc.input_checked(one));
        assert!(!doc.input_checked(two));
    }
}

#[cfg(test)]
mod disclosure_tests {
    use super::*;

    #[test]
    fn replayed_native_text_values_keep_length_validity_without_overwriting_script_state() {
        let mut doc = donnatella_html::parse("<input id=i minlength=5><textarea id=t minlength=5></textarea><input id=e type=email minlength=9>");
        let input = doc.get_element_by_id("i").unwrap();
        let area = doc.get_element_by_id("t").unwrap();
        let email = doc.get_element_by_id("e").unwrap();
        let mut forms = FormState::default();
        forms.record_value_edit(&doc, input, "ab".into());
        forms.record_value_edit(&doc, area, "abc".into());
        forms.record_value_edit(&doc, email, "a@b.co".into());
        forms.apply_to_snapshot(&mut doc, false);
        assert!(doc.text_length_too_short(input));
        assert!(doc.text_length_too_short(area));
        assert!(doc.text_length_too_short(email));
        doc.set_text_control_value(input, "a");
        forms.apply_to_snapshot(&mut doc, true);
        assert_eq!(doc.text_control_value(input).as_deref(), Some("a"));
        assert!(!doc.text_length_too_short(input));
    }

    #[test]
    fn input_paths_and_visibility_cross_closed_shadow_roots() {
        let html = "<dialog id=d><div id=host><template shadowrootmode=closed>
            <input id=inside><slot name=shown></slot></template>
            <input id=slotted slot=shown><input id=unassigned></div></dialog>";
        let mut doc = donnatella_html::parse(html);
        doc.show_dialog(doc.get_element_by_id("d").unwrap(), true).unwrap();
        let host = doc.get_element_by_id("host").unwrap();
        let root = doc.shadow_root(host).unwrap().node;
        let inside = doc.get_element_by_id_in_tree(root, "inside").unwrap();
        let slotted = doc.get_element_by_id("slotted").unwrap();
        let unassigned = doc.get_element_by_id("unassigned").unwrap();

        assert!(disclosure_visible(&doc, inside));
        assert!(disclosure_visible(&doc, slotted));
        assert!(!disclosure_visible(&doc, unassigned));
        let path = node_path(&doc, inside);
        let rebuilt = donnatella_html::parse(html);
        assert_eq!(rebuilt.get_attribute(path_to_node(&rebuilt, &path).unwrap(), "id"), Some("inside"));
    }

    #[test]
    fn rapid_disclosure_activations_coalesce_until_acknowledged() {
        let mut doc = donnatella_html::parse("<details id=d><summary id=s>open</summary></details>");
        let details = doc.get_element_by_id("d").unwrap();
        let summary = doc.get_element_by_id("s").unwrap();
        let mut forms = FormState::default();
        forms.toggle_disclosure(&mut doc, summary, details);
        let prior = forms.pending_disclosure_toggles[0].clone();
        forms.toggle_disclosure(&mut doc, summary, details);
        let current = &forms.pending_disclosure_toggles[0];
        assert_eq!((current.1, current.2), (false, false));
        assert_ne!(current.3, prior.3);
        assert_eq!(forms.pending_disclosure_toggles.len(), 1);
    }

    #[test]
    fn disclosure_activation_survives_page_layout_and_hides_unreachable_controls() {
        let html = "<details id=a name=group open><summary>A</summary></details>
                    <details id=b name=group><summary id=s><b id=hit>B</b></summary>
                    <input id=inside></details>";
        let mut doc = donnatella_html::parse(html);
        let id = |name| doc.get_element_by_id(name).unwrap();
        let (control, details) = hit_disclosure(&doc, id("hit")).unwrap();
        let (a, b, inside) = (id("a"), id("b"), id("inside"));
        assert_eq!((control, details), (id("s"), b));
        assert!(!disclosure_visible(&doc, inside));
        let mut forms = FormState::default();
        forms.toggle_disclosure(&mut doc, control, details);
        assert!(disclosure_visible(&doc, inside));
        let mut rebuilt = donnatella_html::parse(html);
        forms.apply(&mut rebuilt);
        assert!(!rebuilt.has_attribute(a, "open"));
        assert!(rebuilt.has_attribute(b, "open"));
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;
    use crate::forms::{Submitter, dialog_submission};

    #[test]
    fn modal_submission_closes_and_survives_a_page_rerender() {
        let html = "<button id=outside>Outside</button><dialog id=dialog>
                    <form method=dialog><button id=ok value=accept>OK</button>
                    <input id=preferred autofocus></form></dialog>";
        let mut doc = donnatella_html::parse(html);
        let dialog = doc.get_element_by_id("dialog").unwrap();
        let button = doc.get_element_by_id("ok").unwrap();
        let outside = doc.get_element_by_id("outside").unwrap();
        let form = form_owner(&doc, button).unwrap();
        doc.show_dialog(dialog, true).unwrap();
        assert!(disclosure_visible(&doc, button));
        assert!(!disclosure_visible(&doc, outside));
        let (subject, value) = dialog_submission(
            &doc,
            form,
            Some(Submitter { node: button, image_coordinates: (0, 0) }),
        ).unwrap();
        let mut state = FormState::default();
        assert_eq!(state.focus_target(&doc), doc.get_element_by_id("preferred"));
        state.focus_control(&doc, button);
        assert_eq!(state.focus_target(&doc), Some(button));
        assert!(state.close_dialog(&mut doc, subject, value));
        assert!(state.focus.is_none());
        assert_eq!(doc.dialog_return_value(dialog), "accept");
        assert!(disclosure_visible(&doc, outside));
        assert!(!disclosure_visible(&doc, button));

        let mut rerender = donnatella_html::parse(html);
        let dialog = rerender.get_element_by_id("dialog").unwrap();
        rerender.show_dialog(dialog, true).unwrap();
        state.apply(&mut rerender);
        assert!(!rerender.has_attribute(dialog, "open"));
        assert_eq!(rerender.active_modal_dialog(), None);
        assert_eq!(rerender.dialog_return_value(dialog), "accept");
    }
}
