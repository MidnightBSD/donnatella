//! Live option selectedness, separate from the default selected attribute.

use std::collections::HashSet;

use crate::{Document, NodeId};

#[derive(Clone, Copy, Debug)]
pub(crate) struct OptionState {
    selected: bool,
    dirty: bool,
}

impl Document {
    /// The first child element opens a customizable dropdown when it is a button.
    pub fn select_button(&self, select: NodeId) -> Option<NodeId> {
        if !self.is_html_element(select, "select") { return None; }
        self.children(select).iter().copied().find(|&node| self.is_element(node))
            .filter(|&node| self.is_html_element(node, "button"))
    }

    pub fn select_button_owner(&self, button: NodeId) -> Option<NodeId> {
        self.parent(button).filter(|&select| self.select_button(select) == Some(button))
    }

    /// The select whose CSS picker occupies the top layer.
    pub fn open_select_picker(&self) -> Option<NodeId> {
        self.open_select_picker.filter(|&node| self.is_connected(node)
            && self.is_html_element(node, "select") && !self.has_attribute(node, "multiple")
            && self.select_display_size(node) == 1 && !self.form_control_disabled(node))
    }

    pub fn show_select_picker(&mut self, select: NodeId) -> bool {
        if !self.is_html_element(select, "select") || !self.focus_allowed(select)
            || self.form_control_disabled(select) || self.has_attribute(select, "multiple")
            || self.select_display_size(select) != 1 || self.open_select_picker == Some(select)
        {
            return false;
        }
        self.hide_select_picker();
        self.open_select_picker = Some(select);
        self.top_layer.push(select);
        true
    }

    pub fn hide_select_picker(&mut self) -> Option<NodeId> {
        let select = self.open_select_picker.take()?;
        self.top_layer.retain(|&node| node != select);
        Some(select)
    }

    pub(crate) fn close_descendant_select_picker(&mut self, ancestor: NodeId) {
        if self.open_select_picker.is_some_and(|select| self.contains_flat(ancestor, select)) {
            self.hide_select_picker();
        }
    }

    pub fn select_option_nodes(&self, select: NodeId) -> Vec<NodeId> {
        if !self.is_html_element(select, "select") {
            return Vec::new();
        }
        options_in_children(self, select)
    }

    /// The first matching datalist in the input's own tree.
    pub fn input_datalist(&self, input: NodeId) -> Option<NodeId> {
        if !self.is_html_element(input, "input") {
            return None;
        }
        self.get_attribute(input, "list")
            .filter(|id| !id.is_empty())
            .and_then(|id| self.get_element_by_id_in_tree(self.tree_root(input), id))
            .filter(|&node| self.is_html_element(node, "datalist"))
    }

    /// HTML option descendants in tree order, including disabled options.
    pub fn datalist_options(&self, list: NodeId) -> Vec<NodeId> {
        if !self.is_html_element(list, "datalist") {
            return Vec::new();
        }
        let mut options = Vec::new();
        let mut pending: Vec<_> = self.children(list).iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            if self.is_html_element(node, "option") {
                options.push(node);
            }
            pending.extend(self.children(node).iter().rev().copied());
        }
        options
    }

    pub(crate) fn selectedness(&self, option: NodeId) -> bool {
        self.option_states.get(&option).map_or_else(
            || self.has_attribute(option, "selected"),
            |state| state.selected,
        )
    }

    fn set_selectedness(&mut self, option: NodeId, selected: bool, dirty: bool) {
        let dirty = dirty || self.option_states.get(&option).is_some_and(|state| state.dirty);
        if dirty || selected != self.has_attribute(option, "selected") {
            self.option_states.insert(option, OptionState { selected, dirty });
        } else {
            self.option_states.remove(&option);
        }
    }

    /// The select whose option list owns this option, if it has one.
    pub fn option_select(&self, mut node: NodeId) -> Option<NodeId> {
        let mut grouped = false;
        while let Some(parent) = self.parent(node) {
            match self.html_form_tag(parent) {
                Some("select") => return Some(parent),
                Some("option" | "hr" | "datalist" | "selectedcontent") => return None,
                Some("optgroup") if grouped => return None,
                Some("optgroup") => grouped = true,
                _ => {}
            }
            node = parent;
        }
        None
    }

    /// An option is associated through its owning select, never through a datalist.
    pub fn option_form(&self, option: NodeId) -> Option<NodeId> {
        let select = self.option_select(option)?;
        self.form_owner(select)
    }

    pub(crate) fn select_affected_by_option_subtree(&self, node: NodeId) -> Option<NodeId> {
        match self.html_form_tag(node) {
            Some("option") => self.option_select(node),
            Some("select" | "hr" | "datalist" | "selectedcontent") => None,
            _ if !self.children(node).is_empty() => {
                let select = self.option_select(node)?;
                options_in_children(self, node).into_iter()
                    .any(|option| self.option_select(option) == Some(select)).then_some(select)
            }
            _ => None,
        }
    }

    pub(crate) fn normalize_select(&mut self, select: NodeId) {
        self.empty_selects.remove(&select);
        if self.has_attribute(select, "multiple") {
            return;
        }
        let options = self.select_option_nodes(select);
        let selected = self.single_selected_option(select, &options);
        for node in options {
            self.set_selectedness(node, selected == Some(node), false);
        }
    }

    pub(crate) fn single_selected_option(&self, select: NodeId, options: &[NodeId]) -> Option<NodeId> {
        options.iter().rev().copied().find(|&option| self.selectedness(option))
            .or_else(|| {
                if self.select_display_size(select) == 1 && !self.empty_selects.contains(&select) {
                    options.iter().copied().find(|&option| !self.form_control_disabled(option))
                } else {
                    None
                }
            })
    }

    pub fn option_selected(&self, option: NodeId) -> bool {
        if let Some(select) = self.option_select(option).filter(|&select| !self.has_attribute(select, "multiple")) {
            return self.single_selected_option(select, &self.select_option_nodes(select)) == Some(option);
        }
        self.selectedness(option)
    }

    pub fn set_option_selected(&mut self, option: NodeId, selected: bool) {
        self.set_selectedness(option, selected, true);
        let Some(select) = self.option_select(option) else { return };
        if selected && !self.has_attribute(select, "multiple") {
            self.empty_selects.remove(&select);
            for other in self.select_option_nodes(select).into_iter().filter(|&other| other != option) {
                self.set_selectedness(other, false, false);
            }
        } else {
            self.normalize_select(select);
        }
        self.selectedcontent_selection_changed(select, true);
    }

    pub fn initialize_option_selectedness(&mut self, option: NodeId, selected: bool) {
        self.set_selectedness(option, selected, false);
    }

    pub fn option_index(&self, option: NodeId) -> usize {
        self.option_select(option)
            .and_then(|select| self.select_option_nodes(select).iter().position(|&node| node == option))
            .unwrap_or(0)
    }

    pub fn select_index(&self, select: NodeId) -> i32 {
        self.select_options(select).iter().position(|option| option.selected)
            .and_then(|index| i32::try_from(index).ok()).unwrap_or(-1)
    }

    pub fn set_select_index(&mut self, select: NodeId, index: i32) {
        let options = self.select_option_nodes(select);
        let selected = usize::try_from(index).ok().and_then(|index| options.get(index)).copied();
        self.select_one(select, options, selected);
    }

    pub fn set_select_value(&mut self, select: NodeId, value: &str) {
        let options = self.select_options(select);
        let selected = options.iter().find(|option| option.value == value).map(|option| option.node);
        self.select_one(select, options.into_iter().map(|option| option.node), selected);
    }

    fn select_one(&mut self, select: NodeId, options: impl IntoIterator<Item = NodeId>, selected: Option<NodeId>) {
        self.empty_selects.remove(&select);
        if selected.is_none() {
            self.empty_selects.insert(select);
        }
        for option in options {
            let chosen = selected == Some(option);
            self.set_selectedness(option, chosen, chosen);
        }
        self.selectedcontent_selection_changed(select, true);
    }

    pub fn set_select_live_options(&mut self, select: NodeId, selected: &HashSet<NodeId>) {
        let options = self.select_options(select);
        self.empty_selects.remove(&select);
        if !options.iter().any(|option| selected.contains(&option.node)) {
            self.empty_selects.insert(select);
        }
        for option in options {
            let chosen = selected.contains(&option.node);
            self.set_selectedness(option.node, chosen, chosen != option.selected);
        }
        self.selectedcontent_selection_changed(select, true);
    }

    pub fn reset_select_selection(&mut self, select: NodeId) {
        if !self.is_html_element(select, "select") {
            return;
        }
        for option in self.select_option_nodes(select) {
            self.option_states.remove(&option);
        }
        self.normalize_select(select);
        self.selectedcontent_selection_changed(select, true);
    }

    pub fn reset_form_selects(&mut self, form: NodeId) {
        let selects: Vec<_> = self.form_controls(form)
            .filter(|&node| self.is_html_element(node, "select")).collect();
        for select in selects {
            self.reset_select_selection(select);
        }
    }

    pub(crate) fn selection_attribute_changed(&mut self, node: NodeId, name: &str, presence_changed: bool, removed: bool) {
        if self.open_select_picker.is_some() && matches!(name, "size" | "multiple" | "disabled")
            && self.open_select_picker().is_none()
        {
            self.hide_select_picker();
        }
        match (self.html_form_tag(node), name) {
            (Some("option"), "selected") if presence_changed => {
                if !self.option_states.get(&node).is_some_and(|state| state.dirty) {
                    self.option_states.remove(&node);
                }
                if let Some(select) = self.option_select(node) {
                    self.normalize_select(select);
                    self.selectedcontent_selection_changed(select, false);
                }
            }
            (Some("option" | "optgroup"), "disabled") if presence_changed => {
                if let Some(select) = self.option_select(node) {
                    self.normalize_select(select);
                    self.selectedcontent_selection_changed(select, false);
                }
            }
            (Some("select"), "size") => {
                self.normalize_select(node);
                self.selectedcontent_selection_changed(node, false);
            }
            (Some("select"), "multiple") if presence_changed && removed => {
                let options = self.select_option_nodes(node);
                for option in options.into_iter().filter(|&option| self.selectedness(option)).skip(1).collect::<Vec<_>>() {
                    self.set_selectedness(option, false, false);
                }
                self.normalize_select(node);
                self.selectedcontent_mode_changed(node);
            }
            (Some("select"), "multiple") if presence_changed => self.selectedcontent_mode_changed(node),
            _ => {}
        }
    }
}

fn options_in_children(doc: &Document, root: NodeId) -> Vec<NodeId> {
    let mut result = Vec::new();
    let mut pending: Vec<_> = doc.children(root).iter().rev().map(|&node| (node, false)).collect();
    while let Some((node, in_optgroup)) = pending.pop() {
        let tag = doc.html_form_tag(node);
        match tag {
            Some("option") => result.push(node),
            Some("select" | "hr" | "datalist" | "selectedcontent") => {}
            Some("optgroup") if in_optgroup => {}
            _ => {
                let grouped = in_optgroup || tag == Some("optgroup");
                pending.extend(doc.children(node).iter().rev().map(|&child| (child, grouped)));
            }
        }
    }
    result
}
