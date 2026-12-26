use crate::{Document, Namespace, NodeId};

impl Document {
    /// Match a native HTML element, including one in an XHTML document.
    pub fn is_html_element(&self, node: NodeId, name: &str) -> bool {
        self.element_namespace(node) == Some(&Namespace::Html)
            && self.element_name(node) == Some(name)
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

    pub(crate) fn enforce_inserted_details(&mut self, root: NodeId) {
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            self.enforce_details_group(node, false);
            pending.extend(self.children(node).iter().rev());
        }
    }
}
