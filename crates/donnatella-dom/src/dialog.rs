use crate::{Document, NodeId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialogCloseMode {
    Any,
    CloseRequest,
    None,
}

impl DialogCloseMode {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::CloseRequest => "closerequest",
            Self::None => "none",
        }
    }
}

impl Document {
    /// Connected ancestry, including the node itself.
    pub fn is_in_subtree(&self, mut node: NodeId, root: NodeId) -> bool {
        loop {
            if node == root {
                return true;
            }
            let Some(parent) = self.parent(node) else {
                return false;
            };
            node = parent;
        }
    }

    pub fn is_modal_dialog(&self, node: NodeId) -> bool {
        self.modal_dialogs.contains(&node)
    }

    /// Modal dialogs in top-layer paint order, oldest first.
    pub fn modal_dialogs(&self) -> &[NodeId] {
        &self.modal_dialogs
    }

    pub fn active_modal_dialog(&self) -> Option<NodeId> {
        self.modal_dialogs.last().copied()
    }

    pub fn top_open_dialog(&self) -> Option<NodeId> {
        self.open_dialogs.last().copied()
    }

    pub fn dialog_close_mode(&self, node: NodeId) -> DialogCloseMode {
        match self.get_attribute(node, "closedby") {
            Some(value) if value.eq_ignore_ascii_case("any") => DialogCloseMode::Any,
            Some(value) if value.eq_ignore_ascii_case("none") => DialogCloseMode::None,
            Some(value) if value.eq_ignore_ascii_case("closerequest") => DialogCloseMode::CloseRequest,
            _ if self.is_modal_dialog(node) => DialogCloseMode::CloseRequest,
            _ => DialogCloseMode::None,
        }
    }

    pub(crate) fn track_open_dialog(&mut self, node: NodeId) {
        if self.is_html_element(node, "dialog") && self.has_attribute(node, "open")
            && self.is_connected(node) && !self.open_dialogs.contains(&node)
        {
            self.open_dialogs.push(node);
        }
    }

    pub(crate) fn forget_open_dialog(&mut self, node: NodeId) {
        self.open_dialogs.retain(|&dialog| dialog != node);
        self.modal_dialogs.retain(|&dialog| dialog != node);
        if self.open_popovers.iter().any(|&(popover, _)| popover == node) {
            self.open_popovers.retain(|&(popover, _)| popover != node);
            self.touch_tree();
        }
    }

    /// The state of an HTML element's `popover` attribute.
    pub fn popover_kind(&self, node: NodeId) -> Option<&'static str> {
        if self.element_namespace(node) != Some(&crate::Namespace::Html) {
            return None;
        }
        let value = self.get_attribute(node, "popover")?;
        Some(if value.is_empty() || value.eq_ignore_ascii_case("auto") {
            "auto"
        } else if value.eq_ignore_ascii_case("hint") {
            "hint"
        } else {
            "manual"
        })
    }

    pub fn is_popover_open(&self, node: NodeId) -> bool {
        self.open_popovers.iter().any(|&(popover, kind)| popover == node && self.popover_kind(node) == Some(kind))
    }

    /// Showing popovers, oldest first.
    pub fn open_popovers(&self) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.open_popovers.iter().map(|&(node, _)| node)
    }

    /// Close popovers that left the document or changed what kind they are.
    pub(crate) fn close_stale_popovers(&mut self) {
        if !self.open_popovers.is_empty() {
            let mut popovers = std::mem::take(&mut self.open_popovers);
            popovers.retain(|&(node, kind)| self.is_connected(node) && self.popover_kind(node) == Some(kind));
            self.open_popovers = popovers;
        }
    }

    pub fn set_popover_open(&mut self, node: NodeId, open: bool) {
        self.open_popovers.retain(|&(popover, _)| popover != node);
        if let Some(kind) = self.popover_kind(node).filter(|_| open) {
            self.open_popovers.push((node, kind));
        }
        self.touch_tree();
    }

    /// The top modal makes the rest of the document inert.
    pub fn dialog_allows_interaction(&self, node: NodeId) -> bool {
        self.active_modal_dialog().is_none_or(|dialog| {
            self.is_live_node(node) && std::iter::successors(Some(node), |&node| self.flat_parent(node))
                .any(|ancestor| ancestor == dialog)
        })
    }

    pub fn can_show_dialog(&self, node: NodeId, modal: bool) -> Result<bool, &'static str> {
        if !self.is_html_element(node, "dialog") {
            return Err("The element is not a dialog.");
        }
        if self.has_attribute(node, "open") {
            return if self.is_modal_dialog(node) == modal {
                Ok(false)
            } else {
                Err("The dialog is already open in the other mode.")
            };
        }
        if modal && !self.is_connected(node) {
            return Err("A modal dialog must be connected to the document.");
        }
        Ok(true)
    }

    pub fn show_dialog(&mut self, node: NodeId, modal: bool) -> Result<(), &'static str> {
        if !self.can_show_dialog(node, modal)? {
            return Ok(());
        }
        self.set_attribute(node, "open", "");
        if modal {
            self.modal_dialogs.retain(|&dialog| dialog != node);
            self.modal_dialogs.push(node);
        }
        self.queue_toggle_task(node, false, true);
        Ok(())
    }

    /// Close an open dialog, updating its return value only if supplied.
    pub fn close_dialog(&mut self, node: NodeId, result: Option<String>) -> bool {
        if !self.is_html_element(node, "dialog") || !self.remove_attribute(node, "open") {
            return false;
        }
        if let Some(result) = result {
            self.set_dialog_return_value(node, result);
        }
        self.queue_toggle_task(node, true, false);
        true
    }

    pub fn dialog_return_value(&self, node: NodeId) -> &str {
        self.dialog_return_values
            .get(&node)
            .map_or("", String::as_str)
    }

    pub fn set_dialog_return_value(&mut self, node: NodeId, value: String) {
        if self.is_html_element(node, "dialog") {
            self.dialog_return_values.insert(node, value);
        }
    }

    pub(crate) fn remove_detached_dialogs(&mut self) {
        self.close_stale_popovers();
        if !self.open_dialogs.is_empty() {
            let mut dialogs = std::mem::take(&mut self.open_dialogs);
            dialogs.retain(|&node| self.is_connected(node));
            self.open_dialogs = dialogs;
        }
        if !self.modal_dialogs.is_empty() {
            let mut dialogs = std::mem::take(&mut self.modal_dialogs);
            dialogs.retain(|&node| self.is_connected(node));
            self.modal_dialogs = dialogs;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DOCUMENT_NODE, Namespace};

    #[test]
    fn open_order_and_close_mode_follow_connection_and_attribute_changes() {
        let mut doc = Document::new();
        let first = doc.create_element("dialog", Namespace::Html);
        let second = doc.create_element("dialog", Namespace::Html);
        doc.set_attribute(first, "open", "");
        doc.set_attribute(first, "closedby", "ANY");
        assert_eq!(doc.top_open_dialog(), None);
        doc.append_child(DOCUMENT_NODE, first);
        doc.append_child(DOCUMENT_NODE, second);
        doc.show_dialog(second, true).unwrap();
        assert_eq!(doc.top_open_dialog(), Some(second));
        assert_eq!(doc.dialog_close_mode(first), DialogCloseMode::Any);
        assert_eq!(doc.dialog_close_mode(second), DialogCloseMode::CloseRequest);
        doc.remove_attribute(second, "open");
        assert_eq!(doc.active_modal_dialog(), None);
        assert_eq!(doc.top_open_dialog(), Some(first));
        doc.show_dialog(second, false).unwrap();
        assert_eq!(doc.dialog_close_mode(second), DialogCloseMode::None);
        doc.detach(second);
        assert_eq!(doc.top_open_dialog(), Some(first));
    }

    #[test]
    fn modal_mode_connectivity_and_inertness() {
        let mut doc = Document::new();
        let page = doc.create_element("main", Namespace::Html);
        let first = doc.create_element("dialog", Namespace::Html);
        let next = doc.create_element("dialog", Namespace::Html);
        let child = doc.create_element("button", Namespace::Html);
        doc.append_child(DOCUMENT_NODE, page);
        assert!(doc.show_dialog(first, true).is_err());
        doc.show_dialog(first, false).unwrap();
        assert!(doc.show_dialog(first, true).is_err());
        assert!(doc.close_dialog(first, None));
        doc.append_child(page, first);
        doc.append_child(page, next);
        doc.append_child(next, child);
        doc.show_dialog(first, true).unwrap();
        doc.show_dialog(next, true).unwrap();
        doc.show_dialog(next, true).unwrap();
        assert!(doc.show_dialog(next, false).is_err());
        assert_eq!(doc.modal_dialogs(), &[first, next]);
        assert!(doc.dialog_allows_interaction(child));
        assert!(!doc.dialog_allows_interaction(first));
        assert!(doc.close_dialog(next, Some("confirm".into())));
        assert!(!doc.close_dialog(next, Some("unused".into())));
        assert_eq!(doc.dialog_return_value(next), "confirm");
        assert_eq!(doc.active_modal_dialog(), Some(first));
        doc.remove_child(page, first);
        assert_eq!(doc.active_modal_dialog(), None);
        assert!(!doc.is_modal_dialog(first));
    }
}
