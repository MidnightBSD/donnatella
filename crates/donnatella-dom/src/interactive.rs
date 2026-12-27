use crate::{Document, Namespace, NodeId};

impl Document {
    pub fn queue_details_toggle(&mut self, node: NodeId, old: bool, new: bool) {
        let old = self.pending_details_toggles.iter().position(|event| event.0 == node)
            .map(|index| self.pending_details_toggles.remove(index).1).unwrap_or(old);
        self.pending_details_toggles.push((node, old, new));
    }

    /// Take one task queue snapshot. A later mutation schedules a new task.
    pub fn take_details_toggles(&mut self) -> Vec<(NodeId, bool, bool)> {
        std::mem::take(&mut self.pending_details_toggles)
    }
    /// Match a native HTML element, including one in an XHTML document.
    pub fn is_html_element(&self, node: NodeId, name: &str) -> bool {
        self.element_namespace(node) == Some(&Namespace::Html)
            && self.element_name(node) == Some(name)
    }

    /// The HTML user-agent rule suppresses noscript content when scripting is enabled.
    pub fn hides_noscript(&self, node: NodeId) -> bool {
        self.scripting_enabled && self.is_html_element(node, "noscript")
    }

    /// The first summary child is the disclosure control.
    pub fn details_summary(&self, details: NodeId) -> Option<NodeId> {
        self.is_html_element(details, "details").then_some(())?;
        self.children(details).iter().copied().find(|&node| self.is_html_element(node, "summary"))
    }

    pub fn summary_details(&self, summary: NodeId) -> Option<NodeId> {
        let parent = self.parent(summary)?;
        (self.details_summary(parent) == Some(summary)).then_some(parent)
    }

    pub fn toggle_details(&mut self, details: NodeId) {
        if self.is_html_element(details, "details") {
            if !self.remove_attribute(details, "open") {
                self.set_attribute(details, "open", "");
            }
        }
    }

    fn open_details_group(&self, details: NodeId) -> Option<&str> {
        if self.is_html_element(details, "details") && self.has_attribute(details, "open") {
            self.get_attribute(details, "name").filter(|name| !name.is_empty())
        } else {
            None
        }
    }

    pub(crate) fn enforce_details_group(&mut self, details: NodeId, prefer_open: bool) {
        let Some(name) = self.open_details_group(details) else { return };
        let mut root = details;
        while let Some(parent) = self.parent(root) {
            root = parent;
        }
        let mut pending = vec![root];
        let mut peers = Vec::new();
        while let Some(node) = pending.pop() {
            if node != details && self.open_details_group(node) == Some(name) {
                if !prefer_open {
                    self.remove_attribute(details, "open");
                    return;
                }
                peers.push(node);
            }
            pending.extend(self.children(node));
        }
        for peer in peers {
            self.remove_attribute(peer, "open");
        }
    }

    pub(crate) fn inserted_subtree_steps(&mut self, root: NodeId) {
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            self.enforce_details_group(node, false);
            self.track_open_dialog(node);
            pending.extend(self.children(node).iter().rev());
        }
    }
}
