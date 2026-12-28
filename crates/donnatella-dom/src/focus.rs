//! Focusable elements and autofocus selection shared by script and browser input.

use crate::{Document, NodeId, Namespace, DOCUMENT_NODE};

impl Document {
    /// Get the first usable key token in the element's preference order.
    pub fn access_key(&self, node: NodeId) -> Option<char> {
        self.is_live_node(node).then_some(())?;
        if self.element_namespace(node) != Some(&Namespace::Html) {
            return None;
        }
        self.content_attribute(node, "accesskey")?.split_ascii_whitespace().find_map(|token| {
            let mut chars = token.chars();
            let key = chars.next()?;
            (!key.is_control() && chars.next().is_none()).then_some(key)
        })
    }

    /// Find an enabled command in tree order for the current keyboard input.
    pub fn access_key_target(&self, key: char) -> Option<NodeId> {
        self.shadow_including_elements().into_iter().find(|&node| {
            self.access_key(node).is_some_and(|assigned| assigned.to_lowercase().eq(key.to_lowercase()))
                && self.focus_allowed(node)
                && !self.is_input_type(node, "hidden")
                && !self.form_control_disabled(node)
                && (!self.is_html_element(node, "option")
                    || !self.option_select(node).is_some_and(|select| self.form_control_disabled(select)))
        })
    }

    /// Retarget a node for an observer in a different DOM tree.
    pub fn retarget_node(&self, mut node: NodeId, against: Option<NodeId>) -> NodeId {
        loop {
            let root = self.tree_root(node);
            let Some(host) = self.shadow_host(root) else { return node };
            if against.is_some_and(|observer| self.is_shadow_including_descendant(observer, root)) {
                return node;
            }
            node = host;
        }
    }

    /// Check that the node occurs in the active flat tree and can receive focus.
    /// The caller supplies CSS visibility separately if it has the used styles.
    pub fn focus_allowed(&self, mut node: NodeId) -> bool {
        if !self.is_live_node(node) || !self.dialog_allows_interaction(node)
            || self.in_dormant_object_declaration(node)
        {
            return false;
        }
        let modal = self.active_modal_dialog();
        loop {
            if self.has_attribute(node, "hidden") || self.has_attribute(node, "inert")
                || self.is_html_element(node, "dialog") && !self.has_attribute(node, "open")
            {
                return false;
            }
            if Some(node) == modal {
                return self.is_connected(node);
            }
            let Some(parent) = self.flat_parent(node) else { return node == DOCUMENT_NODE };
            if self.is_html_element(parent, "details") && !self.has_attribute(parent, "open")
                && self.details_summary(parent) != Some(node)
            {
                return false;
            }
            node = parent;
        }
    }

    pub fn is_focusable(&self, node: NodeId) -> bool {
        if !self.is_element(node) || self.is_document_fragment(node)
            || self.form_control_disabled(node) || self.is_input_type(node, "hidden")
        {
            return false;
        }
        if self.tab_index(node).is_some() {
            return true;
        }
        if matches!(self.element_namespace(node), Some(Namespace::Html | Namespace::Svg))
            && self.element_name(node) == Some("a") && self.has_attribute(node, "href")
        {
            return true;
        }
        self.is_legacy_xhtml_isindex(node)
            || self.element_namespace(node) == Some(&Namespace::Html) && match self.element_name(node) {
                Some("button") => self.select_button_owner(node).is_none(),
                Some("input" | "select" | "textarea" | "iframe" | "dialog") => true,
                Some("summary") => self.summary_details(node).is_some(),
                Some("audio" | "video") => self.has_attribute(node, "controls"),
                _ => self.get_attribute(node, "contenteditable").is_some_and(|value| {
                    value.is_empty() || value.eq_ignore_ascii_case("true")
                        || value.eq_ignore_ascii_case("plaintext-only")
                }),
            }
    }

    fn tab_index(&self, node: NodeId) -> Option<i32> {
        self.get_attribute(node, "tabindex").and_then(crate::parse_html_integer)
    }

    pub fn dialog_focus_target(&self, dialog: NodeId, visible: &impl Fn(NodeId) -> bool) -> Option<NodeId> {
        if !self.focus_allowed(dialog) || !visible(dialog) {
            return None;
        }
        if self.has_attribute(dialog, "autofocus") {
            Some(dialog)
        } else {
            self.focus_delegate(dialog, visible).or(Some(dialog))
        }
    }

    pub fn focus_delegate(&self, target: NodeId, visible: &impl Fn(NodeId) -> bool) -> Option<NodeId> {
        let scope = match self.shadow_root(target) {
            Some(root) if root.options.delegates_focus => root.node,
            Some(_) => return None,
            None => target,
        };
        let dialog = self.is_html_element(target, "dialog");
        // Traverse only this DOM tree. Another shadow tree is considered when
        // its host is reached, so its autofocus cannot outrank an earlier host.
        for autofocus in [true, false] {
            let mut pending: Vec<_> = self.children(scope).iter().rev().copied().collect();
            while let Some(node) = pending.pop() {
                pending.extend(self.children(node).iter().rev().copied());
                if autofocus && !self.has_attribute(node, "autofocus") || !self.focus_allowed(node) {
                    continue;
                }
                if self.is_focusable(node) && visible(node)
                    && (autofocus || !dialog || self.tab_index(node).is_none_or(|index| index >= 0))
                {
                    return Some(node);
                }
                if self.shadow_root(node).is_some_and(|root| root.options.delegates_focus) {
                    if let Some(delegate) = self.focus_delegate(node, visible) {
                        return Some(delegate);
                    }
                }
            }
        }
        None
    }
}
