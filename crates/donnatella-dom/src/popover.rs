use crate::{Document, Namespace, NodeId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopoverMode {
    Auto,
    Hint,
    Manual,
}

impl PopoverMode {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hint => "hint",
            Self::Manual => "manual",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OpenPopover {
    pub node: NodeId,
    pub source: Option<NodeId>,
    pub mode: PopoverMode,
    pub attribute_mode: PopoverMode,
}

impl Document {
    pub fn popover_mode(&self, node: NodeId) -> Option<PopoverMode> {
        if self.element_namespace(node) != Some(&Namespace::Html) {
            return None;
        }
        let value = self.content_attribute(node, "popover")?;
        Some(if value.is_empty() || value.eq_ignore_ascii_case("auto") {
            PopoverMode::Auto
        } else if value.eq_ignore_ascii_case("hint") {
            PopoverMode::Hint
        } else {
            PopoverMode::Manual
        })
    }

    pub fn is_popover_open(&self, node: NodeId) -> bool {
        self.open_popovers
            .iter()
            .any(|popover| popover.node == node)
    }

    pub fn top_layer(&self) -> &[NodeId] {
        &self.top_layer
    }

    pub fn popover_invoker_is_eligible(&self, node: NodeId) -> bool {
        (self.is_html_element(node, "button")
            || self.is_input_type(node, "button")
            || self.is_input_type(node, "reset")
            || self.is_input_type(node, "image")
            || self.is_input_type(node, "submit"))
            && !self.form_control_disabled(node)
            && !(self.form_owner(node).is_some() && self.is_submit_button(node))
    }

    pub(crate) fn contains_flat(&self, ancestor: NodeId, node: NodeId) -> bool {
        std::iter::successors(Some(node), |&node| self.flat_parent(node))
            .any(|node| node == ancestor)
    }

    /// Find the closest open non-manual ancestor through either the element
    /// itself or its invoker, then apply the auto/hint closing rules.
    pub fn popovers_before_open(
        &self,
        node: NodeId,
        source: Option<NodeId>,
        mode: PopoverMode,
    ) -> (PopoverMode, Vec<NodeId>) {
        if mode == PopoverMode::Manual {
            return (mode, Vec::new());
        }
        let ancestor = self.open_popovers.iter().rposition(|popover| {
            popover.mode != PopoverMode::Manual
                && (self.contains_flat(popover.node, node)
                    || source.is_some_and(|source| self.contains_flat(popover.node, source)))
        });
        let effective_mode =
            if ancestor.is_some_and(|index| self.open_popovers[index].mode == PopoverMode::Hint) {
                PopoverMode::Hint
            } else {
                mode
            };
        let to_close = self
            .open_popovers
            .iter()
            .enumerate()
            .rev()
            .filter(|&(index, popover)| {
                ancestor.is_none_or(|ancestor| index > ancestor)
                    && (popover.mode == PopoverMode::Hint
                        || effective_mode == PopoverMode::Auto && popover.mode == PopoverMode::Auto)
            })
            .map(|(_, popover)| popover.node)
            .collect();
        (effective_mode, to_close)
    }

    /// An unrelated automatic popover supersedes the select picker.
    pub fn popover_closes_select_picker(
        &self, node: NodeId, source: Option<NodeId>, mode: PopoverMode,
    ) -> bool {
        mode != PopoverMode::Manual && self.open_select_picker().is_some_and(|select| {
            !self.contains_flat(select, source.unwrap_or(node))
        })
    }

    pub fn show_popover(&mut self, node: NodeId, source: Option<NodeId>, mode: PopoverMode) {
        let Some(attribute_mode) = self.popover_mode(node) else {
            return;
        };
        if self.is_popover_open(node) || !self.is_connected(node) {
            return;
        }
        if self.popover_closes_select_picker(node, source, mode) {
            self.hide_select_picker();
        }
        self.open_popovers.push(OpenPopover {
            node,
            source,
            mode,
            attribute_mode,
        });
        self.top_layer.push(node);
        self.queue_toggle_task(node, false, true);
    }

    pub fn hide_popover(&mut self, node: NodeId) -> bool {
        if !self.is_popover_open(node) {
            return false;
        }
        self.close_descendant_select_picker(node);
        self.open_popovers.retain(|popover| popover.node != node);
        self.top_layer.retain(|&entry| entry != node);
        self.queue_toggle_task(node, true, false);
        true
    }

    pub fn top_dismissible_popover(&self) -> Option<NodeId> {
        self.open_popovers
            .iter()
            .rev()
            .find(|popover| popover.mode != PopoverMode::Manual)
            .map(|popover| popover.node)
    }

    pub fn popover_ancestor_for_target(&self, target: NodeId) -> Option<NodeId> {
        self.open_popovers
            .iter()
            .rev()
            .find(|popover| {
                popover.mode != PopoverMode::Manual
                    && (self.contains_flat(popover.node, target)
                        || popover
                            .source
                            .is_some_and(|source| self.contains_flat(source, target)))
            })
            .map(|popover| popover.node)
    }

    /// An opening dialog preserves its flat-tree popover ancestors. A
    /// popover associated with a dialog's command invoker is not an ancestor.
    pub fn dialog_popover_ancestor(&self, dialog: NodeId) -> Option<NodeId> {
        self.open_popovers.iter().rev().find(|popover| {
            popover.node != dialog && popover.mode != PopoverMode::Manual
                && self.contains_flat(popover.node, dialog)
        }).map(|popover| popover.node)
    }

    pub fn dismissible_popovers_above(&self, boundary: Option<NodeId>) -> Vec<NodeId> {
        self.open_popovers
            .iter()
            .rev()
            .take_while(|popover| Some(popover.node) != boundary)
            .filter(|popover| popover.mode != PopoverMode::Manual)
            .map(|popover| popover.node)
            .collect()
    }

    pub(crate) fn popover_attribute_changed(&mut self, node: NodeId) {
        if self.open_popovers.iter().any(|popover| {
            popover.node == node && self.popover_mode(node) != Some(popover.attribute_mode)
        }) {
            self.hide_popover(node);
        }
    }

    pub(crate) fn remove_detached_popovers(&mut self) {
        if self.open_select_picker.is_some_and(|node| !self.is_connected(node)) {
            self.hide_select_picker();
        }
        if self.open_popovers.is_empty() {
            return;
        }
        let mut popovers = std::mem::take(&mut self.open_popovers);
        popovers.retain(|popover| {
            if self.is_connected(popover.node) {
                true
            } else {
                self.top_layer.retain(|&node| node != popover.node);
                false
            }
        });
        self.open_popovers = popovers;
    }
}
