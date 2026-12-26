//! Form association and HTML output state shared by DOM bindings and the browser.

use crate::{DOCUMENT_NODE, Document, Namespace, NodeId};

#[derive(Debug, Default)]
pub(crate) struct OutputState {
    default_value: Option<String>,
    custom_error: bool,
}

impl Document {
    fn form_associated_name(&self, node: NodeId) -> Option<&str> {
        (self.element_namespace(node) == Some(&Namespace::Html))
            .then(|| self.element_name(node))
            .flatten()
            .filter(|name| {
                matches!(
                    *name,
                    "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea"
                )
            })
    }

    fn tree_root(&self, node: NodeId) -> NodeId {
        std::iter::successors(Some(node), |&node| self.parent(node))
            .last()
            .unwrap_or(node)
    }

    fn form_by_id(&self, id: &str) -> Option<NodeId> {
        if id.is_empty() {
            return None;
        }
        self.get_element_by_id(id)
            .filter(|&node| self.is_html_element(node, "form"))
    }

    fn form_owner_with(
        &self,
        control: NodeId,
        connected: bool,
        lookup: impl FnOnce(&str) -> Option<NodeId>,
    ) -> Option<NodeId> {
        self.form_associated_name(control)?;
        if connected {
            if let Some(id) = self.get_attribute(control, "form") {
                return lookup(id);
            }
        }
        std::iter::successors(self.parent(control), |&node| self.parent(node))
            .find(|&node| self.is_html_element(node, "form"))
    }

    /// The nearest ancestor form, or the form selected by an explicit attribute
    /// on a connected control. The first matching ID determines association.
    pub fn form_owner(&self, control: NodeId) -> Option<NodeId> {
        if self.form_associated_name(control).is_none() {
            return None;
        }
        let connected =
            self.has_attribute(control, "form") && self.tree_root(control) == DOCUMENT_NODE;
        self.form_owner_with(control, connected, |id| self.form_by_id(id))
    }

    /// Associated controls in tree order, including explicit external owners.
    pub fn form_controls(&self, form: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let root = self.tree_root(form);
        let connected = root == DOCUMENT_NODE;
        let id = self
            .get_attribute(form, "id")
            .filter(|id| connected && self.form_by_id(id) == Some(form));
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

    pub fn output_custom_error(&self, node: NodeId) -> bool {
        self.output_states
            .get(&node)
            .is_some_and(|state| state.custom_error)
    }

    pub fn set_output_custom_error(&mut self, node: NodeId, error: bool) {
        self.output_states.entry(node).or_default().custom_error = error;
    }
}

impl Document {
    /// Snapshot of associated labels in tree order.
    pub fn labels_for(&self, node: NodeId) -> Vec<NodeId> {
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
            let mut descendants: Vec<_> = self.children(label).iter().rev().copied().collect();
            while let Some(child) = descendants.pop() {
                if [
                    "button", "meter", "output", "progress", "select", "textarea",
                ]
                .iter()
                .any(|name| self.is_html_element(child, name))
                    || (self.is_html_element(child, "input")
                        && !self
                            .get_attribute(child, "type")
                            .is_some_and(|value| value.eq_ignore_ascii_case("hidden")))
                {
                    return child == node;
                }
                descendants.extend(self.children(child).iter().rev());
            }
            false
        });
        labels
    }
}
