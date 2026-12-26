//! The `Document`: arena owner plus tree mutation and query API.

use crate::node::*;
use std::collections::BTreeMap;

/// A DOM document. Owns every node in a flat arena; all access goes through
/// `NodeId` handles.
#[derive(Debug, Clone)]
pub struct Document {
    arena: Vec<Node>,
    /// HTML template elements keep their contents in detached fragments.
    template_contents: BTreeMap<NodeId, NodeId>,
    pub(crate) pending_details_toggles: Vec<(NodeId, bool, bool)>,
    pub(crate) modal_dialogs: Vec<NodeId>,
    pub(crate) output_states: BTreeMap<NodeId, crate::forms::OutputState>,
    pub(crate) custom_form_errors: std::collections::BTreeSet<NodeId>,
    pub(crate) dialog_return_values: std::collections::HashMap<NodeId, String>,
    pub quirks_mode: QuirksMode,
    /// URL the document was loaded from, if any (used for relative links,
    /// CSS `url()` resolution and the JS `document.URL` property).
    pub url: Option<String>,
    pub(crate) fragment_target: Option<NodeId>,
    /// Inherited fallback base for an inline child document such as iframe srcdoc.
    pub inherited_base_url: Option<String>,
    /// Whether scripting is enabled (affects `<noscript>` parsing and the
    /// `document` object exposed to ECMAScript).
    pub scripting_enabled: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// Create a document with a single document node at index 0.
    pub fn new() -> Self {
        Document {
            arena: vec![Node {
                kind: NodeKind::Document,
                parent: None,
                children: Vec::new(),
            }],
            template_contents: BTreeMap::new(),
            pending_details_toggles: Vec::new(),
            modal_dialogs: Vec::new(),
            output_states: BTreeMap::new(),
            custom_form_errors: std::collections::BTreeSet::new(),
            dialog_return_values: std::collections::HashMap::new(),
            quirks_mode: QuirksMode::NoQuirks,
            url: None,
            fragment_target: None,
            inherited_base_url: None,
            scripting_enabled: true,
        }
    }

    // ---- arena access -----------------------------------------------------

    pub fn node(&self, id: NodeId) -> &Node {
        &self.arena[id as usize]
    }

    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.arena[id as usize]
    }

    pub fn kind(&self, id: NodeId) -> &NodeKind {
        &self.arena[id as usize].kind
    }

    pub fn node_count(&self) -> usize {
        self.arena.len()
    }

    // ---- node creation (detached until inserted) ---------------------------

    fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let id = self.arena.len() as NodeId;
        self.arena.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
        });
        id
    }

    pub fn create_element(&mut self, name: &str, namespace: Namespace) -> NodeId {
        let id = self.alloc(NodeKind::Element {
            name: name.to_string(),
            namespace: namespace.clone(),
            attributes: Vec::new(),
            self_closing: false,
        });
        if namespace == Namespace::Html && name.eq_ignore_ascii_case("template") {
            let content = self.create_document_fragment();
            self.template_contents.insert(id, content);
        }
        id
    }

    /// Create a detached `DocumentFragment` node.
    pub fn create_document_fragment(&mut self) -> NodeId {
        self.alloc(NodeKind::Element {
            name: "#document-fragment".to_string(),
            namespace: Namespace::Html,
            attributes: Vec::new(),
            self_closing: false,
        })
    }

    /// The detached content fragment belonging to an HTML `<template>`.
    pub fn template_content(&self, id: NodeId) -> Option<NodeId> {
        self.template_contents.get(&id).copied()
    }

    /// Return whether `id` is the engine's DocumentFragment node.
    pub fn is_document_fragment(&self, id: NodeId) -> bool {
        matches!(self.kind(id), NodeKind::Element { name, .. } if name == "#document-fragment")
    }

    /// The insertion target for children authored on an HTML template.
    pub fn child_container(&self, id: NodeId) -> NodeId {
        self.template_content(id).unwrap_or(id)
    }

    pub fn create_text(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Text {
            data: data.to_string(),
        })
    }

    pub fn create_comment(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Comment {
            data: data.to_string(),
        })
    }

    pub fn create_doctype(
        &mut self,
        name: &str,
        public_id: Option<String>,
        system_id: Option<String>,
        force_quirks: bool,
    ) -> NodeId {
        self.alloc(NodeKind::Doctype {
            name: name.to_string(),
            public_id,
            system_id,
            force_quirks,
        })
    }

    pub fn create_processing_instruction(&mut self, target: &str, data: &str) -> NodeId {
        self.alloc(NodeKind::ProcessingInstruction {
            target: target.to_string(),
            data: data.to_string(),
        })
    }

    // ---- tree mutation ------------------------------------------------------

    /// Detach `child` from its current parent, if any.
    pub fn detach(&mut self, child: NodeId) {
        if let Some(p) = self.arena[child as usize].parent {
            if let Some(pos) = self.arena[p as usize].children.iter().position(|&c| c == child) {
                self.arena[p as usize].children.remove(pos);
            }
        }
        self.arena[child as usize].parent = None;
        self.remove_detached_modals();
    }

    /// Append `child` to `parent`. Returns `child`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> NodeId {
        let parent = self.child_container(parent);
        if self.is_document_fragment(child) {
            let children = self.children(child).to_vec();
            for node in children {
                self.append_child(parent, node);
            }
            return child;
        }
        self.detach(child);
        self.arena[child as usize].parent = Some(parent);
        self.arena[parent as usize].children.push(child);
        self.enforce_inserted_details(child);
        child
    }

    /// Insert `child` into `parent` before `ref_node` (or append if `ref_node`
    /// is None or not a child of `parent`).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, ref_node: Option<NodeId>) {
        let parent = self.child_container(parent);
        if self.is_document_fragment(child) {
            let children = self.children(child).to_vec();
            for node in children {
                self.insert_before(parent, node, ref_node);
            }
            return;
        }
        self.detach(child);
        self.arena[child as usize].parent = Some(parent);
        let children = &mut self.arena[parent as usize].children;
        match ref_node.and_then(|r| children.iter().position(|&c| c == r)) {
            Some(pos) => children.insert(pos, child),
            None => children.push(child),
        }
        self.enforce_inserted_details(child);
    }

    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Option<NodeId> {
        let parent = self.child_container(parent);
        let children = &mut self.arena[parent as usize].children;
        let pos = children.iter().position(|&c| c == child)?;
        children.remove(pos);
        self.arena[child as usize].parent = None;
        self.remove_detached_modals();
        Some(child)
    }

    /// Deep-clone `id` (detached). With `deep`, recursively clones children.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let kind = self.arena[id as usize].kind.clone();
        let nid = self.alloc(kind.clone());
        if matches!(kind, NodeKind::Element { name, namespace: Namespace::Html, .. } if name.eq_ignore_ascii_case("template")) {
            let content = self.create_document_fragment();
            self.template_contents.insert(nid, content);
        }
        if deep {
            let kids = self.arena[id as usize].children.clone();
            for c in kids {
                let cc = self.clone_node(c, true);
                self.append_child(nid, cc);
            }
            if let Some(source_content) = self.template_content(id) {
                if let Some(clone_content) = self.template_content(nid) {
                    let content_children = self.children(source_content).to_vec();
                    for c in content_children {
                        let cc = self.clone_node(c, true);
                        self.append_child(clone_content, cc);
                    }
                }
            }
        }
        nid
    }

    /// Depth-first document order of all nodes reachable from the document
    /// node, as (node, index) pairs. Used for `compareDocumentPosition`.
    pub fn document_order(&self) -> Vec<NodeId> {
        let mut out = Vec::with_capacity(self.arena.len());
        let mut stack = vec![DOCUMENT_NODE];
        while let Some(n) = stack.pop() {
            out.push(n);
            let kids = &self.arena[n as usize].children;
            for &c in kids.iter().rev() {
                stack.push(c);
            }
        }
        out
    }

    // ---- tree navigation ------------------------------------------------------

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.arena[id as usize].parent
    }

    /// Root of the node's current tree, including detached element trees.
    pub fn tree_root(&self, node: NodeId) -> NodeId {
        std::iter::successors(Some(node), |&current| self.parent(current))
            .last()
            .unwrap_or(node)
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.arena[id as usize].children
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.arena[id as usize].children.first().copied()
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.arena[id as usize].children.last().copied()
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.arena[id as usize].parent?;
        let sibs = &self.arena[p as usize].children;
        let pos = sibs.iter().position(|&c| c == id)?;
        sibs.get(pos + 1).copied()
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.arena[id as usize].parent?;
        let sibs = &self.arena[p as usize].children;
        let pos = sibs.iter().position(|&c| c == id)?;
        pos.checked_sub(1).map(|i| sibs[i])
    }

    // ---- element helpers ------------------------------------------------------

    pub fn is_element(&self, id: NodeId) -> bool {
        self.kind(id).is_element()
    }

    /// Tag name of an element node, or None for other kinds.
    pub fn element_name(&self, id: NodeId) -> Option<&str> {
        match self.kind(id) {
            NodeKind::Element { name, .. } => Some(name),
            _ => None,
        }
    }

    pub fn element_namespace(&self, id: NodeId) -> Option<&Namespace> {
        match self.kind(id) {
            NodeKind::Element { namespace, .. } => Some(namespace),
            _ => None,
        }
    }

    pub fn attributes(&self, id: NodeId) -> Option<&[Attribute]> {
        match self.kind(id) {
            NodeKind::Element { attributes, .. } => Some(attributes),
            _ => None,
        }
    }

    /// Get an attribute value by local name (HTML: case-insensitive name).
    pub fn get_attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        let attrs = self.attributes(id)?;
        let name_lc = name.to_ascii_lowercase();
        attrs
            .iter()
            .find(|a| a.name == name_lc || a.name == name)
            .map(|a| a.value.as_str())
    }

    pub fn has_attribute(&self, id: NodeId, name: &str) -> bool {
        self.get_attribute(id, name).is_some()
    }

    /// Set (or add) an attribute on an element. Returns true if replaced.
    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) -> bool {
        let NodeKind::Element { attributes, .. } = &mut self.arena[id as usize].kind else {
            return false;
        };
        let name_lc = name.to_ascii_lowercase();
        let replaced = if let Some(attribute) = attributes.iter_mut().find(|a| a.name == name_lc || a.name == name) {
            attribute.value = value.to_owned();
            true
        } else {
            attributes.push(Attribute {
                name: name_lc.clone(),
                prefix: None,
                namespace: None,
                value: value.to_owned(),
            });
            false
        };
        if name_lc == "open" && !replaced && self.is_html_element(id, "details") {
            self.queue_details_toggle(id, false, true);
        }
        if name_lc == "open" && !replaced {
            self.enforce_details_group(id, true);
        } else if name_lc == "name" {
            self.enforce_details_group(id, false);
        }
        replaced
    }

    pub fn remove_attribute(&mut self, id: NodeId, name: &str) -> bool {
        if let NodeKind::Element { attributes, .. } = &mut self.arena[id as usize].kind {
            let name_lc = name.to_ascii_lowercase();
            if let Some(pos) = attributes.iter().position(|a| a.name == name_lc || a.name == name) {
                attributes.remove(pos);
                if name_lc == "open" && self.is_html_element(id, "details") {
                    self.queue_details_toggle(id, true, false);
                }
                return true;
            }
        }
        false
    }

    // ---- queries -----------------------------------------------------------

    /// Concatenated text of all descendant text nodes.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        if let NodeKind::Text { data } = self.kind(id) {
            out.push_str(data);
        }
        for &c in &self.arena[id as usize].children {
            self.collect_text(c, out);
        }
    }

    /// First element with the given `id` attribute (depth-first).
    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        self.get_element_by_id_in_tree(DOCUMENT_NODE, id)
    }

    /// First element with the given `id` in the root's tree, including the
    /// root when it is itself an element. This also works for detached trees.
    pub fn get_element_by_id_in_tree(&self, root: NodeId, id: &str) -> Option<NodeId> {
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if self.is_element(node) && self.get_attribute(node, "id") == Some(id) {
                return Some(node);
            }
            pending.extend(self.children(node).iter().rev().copied());
        }
        None
    }

    /// All descendant elements with the given tag name (`*` matches all).
    /// HTML tag names are compared case-insensitively.
    pub fn get_elements_by_tag_name(&self, name: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        let name_lc = name.to_ascii_lowercase();
        self.collect_elements(DOCUMENT_NODE, &name_lc, &mut out);
        out
    }

    fn collect_elements(&self, id: NodeId, name_lc: &str, out: &mut Vec<NodeId>) {
        if let NodeKind::Element { name, .. } = self.kind(id) {
            if name_lc == "*" || name.to_ascii_lowercase() == *name_lc {
                out.push(id);
            }
        }
        for &c in &self.arena[id as usize].children {
            self.collect_elements(c, name_lc, out);
        }
    }

    /// All descendant elements whose `class` attribute contains `class`.
    pub fn get_elements_by_class_name(&self, class: &str) -> Vec<NodeId> {
        self.get_elements_by_tag_name("*")
            .into_iter()
            .filter(|&n| {
                self.get_attribute(n, "class")
                    .map(|c| c.split_whitespace().any(|c| c == class))
                    .unwrap_or(false)
            })
            .collect()
    }

    /// Replace all children of `id` with a single text node containing `text`.
    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        let target = self.child_container(id);
        let children = self.children(target).to_vec();
        for c in children {
            self.remove_child(target, c);
        }
        if !text.is_empty() {
            let t = self.create_text(text);
            self.append_child(id, t);
        }
    }

    /// The root element (`<html>`), i.e. first element child of the document.
    pub fn document_element(&self) -> Option<NodeId> {
        self.children(DOCUMENT_NODE)
            .iter()
            .copied()
            .find(|&c| self.is_element(c))
    }

    /// `<head>` element, if present.
    pub fn head(&self) -> Option<NodeId> {
        self.get_elements_by_tag_name("head").into_iter().next()
    }

    /// `<body>` element, if present.
    pub fn body(&self) -> Option<NodeId> {
        self.get_elements_by_tag_name("body").into_iter().next()
    }
}
