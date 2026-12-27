//! Shadow trees and the slot assignment derived from their hosts' children.

use std::borrow::Cow;

use crate::{DOCUMENT_NODE, Document, Namespace, NodeId, NodeKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShadowMode {
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug)]
pub struct ShadowOptions {
    pub mode: ShadowMode,
    pub delegates_focus: bool,
    pub clonable: bool,
    pub serializable: bool,
    pub manual_slot_assignment: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ShadowRoot {
    pub node: NodeId,
    pub options: ShadowOptions,
    pub(crate) declarative: bool,
}

#[derive(Default)]
pub(crate) struct SlotAssignments {
    roots: Vec<NodeId>,
    slots: Vec<(NodeId, Vec<NodeId>)>,
}

impl Document {
    pub fn has_shadow_roots(&self) -> bool {
        !self.shadow_roots.is_empty()
    }

    /// Children used for CSS inheritance and box construction. Slots stay
    /// in the flat tree so their own style can affect assigned content.
    pub fn flat_children(&self, node: NodeId) -> Cow<'_, [NodeId]> {
        if let Some(root) = self.shadow_root(node) {
            return Cow::Borrowed(self.children(root.node));
        }
        if self.has_shadow_roots() && self.is_html_element(node, "slot") {
            let assigned = self.assigned_nodes(node, false);
            if !assigned.is_empty() {
                return Cow::Owned(assigned);
            }
        }
        Cow::Borrowed(self.children(node))
    }

    pub fn flat_parent(&self, node: NodeId) -> Option<NodeId> {
        let parent = self.parent(node)?;
        if let Some(host) = self.shadow_host(parent) {
            return Some(host);
        }
        if self.shadow_root(parent).is_some() {
            return self.assigned_slot(node);
        }
        if self.is_html_element(parent, "slot") && !self.assigned_nodes(parent, false).is_empty() {
            return None;
        }
        Some(parent)
    }

    /// Elements in the document and its shadow trees, excluding template contents.
    pub fn shadow_including_elements(&self) -> Vec<NodeId> {
        if !self.has_shadow_roots() {
            return self.get_elements_by_tag_name("*");
        }
        let mut result = Vec::new();
        let mut pending = vec![DOCUMENT_NODE];
        while let Some(node) = pending.pop() {
            if self.is_element(node) && !self.is_document_fragment(node) {
                result.push(node);
            }
            pending.extend(self.children(node).iter().rev().copied());
            if let Some(root) = self.shadow_root(node) {
                pending.push(root.node);
            }
        }
        result
    }

    /// Element traversal with flat-tree parents before their children.
    /// Unassigned light elements follow for CSSOM reads.
    pub fn style_order(&self) -> Vec<NodeId> {
        if !self.has_shadow_roots() {
            return self.get_elements_by_tag_name("*");
        }
        let mut result = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![DOCUMENT_NODE];
        while let Some(node) = pending.pop() {
            if self.is_element(node) && seen.insert(node) {
                result.push(node);
            }
            pending.extend(self.flat_children(node).iter().rev().copied());
        }
        result.extend(self.shadow_including_elements().into_iter().filter(|node| !seen.contains(node)));
        result
    }

    pub fn shadow_root(&self, host: NodeId) -> Option<ShadowRoot> {
        self.shadow_roots.get(&host).copied()
    }

    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        self.shadow_hosts.get(&root).copied()
    }

    pub fn shadow_depth(&self, mut root: NodeId) -> i32 {
        let mut depth = 0;
        while let Some(host) = self.shadow_host(root) {
            depth += 1;
            root = self.tree_root(host);
        }
        depth
    }

    pub fn shadow_including_root(&self, node: NodeId) -> NodeId {
        let mut root = self.tree_root(node);
        while let Some(host) = self.shadow_host(root) {
            root = self.tree_root(host);
        }
        root
    }

    pub fn is_connected(&self, node: NodeId) -> bool {
        self.shadow_including_root(node) == DOCUMENT_NODE
    }

    pub fn is_shadow_including_descendant(&self, mut node: NodeId, ancestor: NodeId) -> bool {
        loop {
            if self.is_in_subtree(node, ancestor) {
                return true;
            }
            let Some(host) = self.shadow_host(self.tree_root(node)) else { return false };
            node = host;
        }
    }

    /// Attach a fresh root. An imperative attachment can claim a declarative
    /// root in the same mode, clearing its children and retaining its flags.
    pub fn attach_shadow(&mut self, host: NodeId, options: ShadowOptions, declarative: bool) -> Option<NodeId> {
        if self.element_namespace(host) != Some(&Namespace::Html)
            || !self.element_name(host).is_some_and(valid_shadow_host)
        {
            return None;
        }
        if let Some(existing) = self.shadow_roots.get_mut(&host) {
            if declarative || !existing.declarative || existing.options.mode != options.mode {
                return None;
            }
            existing.declarative = false;
            let root = existing.node;
            self.remove_children(root);
            return Some(root);
        }
        let node = self.create_document_fragment();
        self.shadow_roots.insert(host, ShadowRoot { node, options, declarative });
        self.shadow_hosts.insert(node, host);
        Some(node)
    }

    pub fn is_slottable(&self, node: NodeId) -> bool {
        matches!(self.kind(node), NodeKind::Text { .. } | NodeKind::Cdata { .. })
            || (self.is_element(node) && !self.is_document_fragment(node))
    }

    fn slots_in_tree(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut pending = vec![root];
        std::iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                pending.extend(self.children(node).iter().rev().copied());
                if self.is_html_element(node, "slot") {
                    return Some(node);
                }
            }
            None
        })
    }

    fn named_slot(&self, root: NodeId, name: &str) -> Option<NodeId> {
        self.slots_in_tree(root).find(|&slot| self.get_attribute(slot, "name").unwrap_or("") == name)
    }

    pub fn assigned_slot(&self, node: NodeId) -> Option<NodeId> {
        if !self.is_slottable(node) {
            return None;
        }
        let root = self.shadow_root(self.parent(node)?)?;
        if root.options.manual_slot_assignment {
            self.manual_slot_nodes.iter()
                .find_map(|(&slot, nodes)| (nodes.contains(&node) && self.tree_root(slot) == root.node).then_some(slot))
        } else {
            self.named_slot(root.node, self.get_attribute(node, "slot").unwrap_or(""))
        }
    }

    pub fn assigned_nodes(&self, slot: NodeId, flatten: bool) -> Vec<NodeId> {
        let root = self.tree_root(slot);
        let Some(host) = self.shadow_host(root) else { return Vec::new() };
        let name = self.get_attribute(slot, "name").unwrap_or("");
        let manual = self.shadow_roots[&host].options.manual_slot_assignment;
        let nodes: Vec<_> = if manual {
            self.manual_slot_nodes.get(&slot).into_iter().flatten().copied()
                .filter(|&node| self.parent(node) == Some(host)).collect()
        } else if self.named_slot(root, name) == Some(slot) {
            self.children(host).iter().copied().filter(|&node| {
                self.is_slottable(node) && self.get_attribute(node, "slot").unwrap_or("") == name
            }).collect()
        } else {
            Vec::new()
        };
        if !flatten {
            return nodes;
        }
        let nodes = if nodes.is_empty() { self.children(slot) } else { &nodes };
        let mut result = Vec::new();
        for &node in nodes {
            if self.is_html_element(node, "slot") && self.shadow_host(self.tree_root(node)).is_some() {
                result.extend(self.assigned_nodes(node, true));
            } else if self.is_slottable(node) {
                result.push(node);
            }
        }
        result
    }

    pub(crate) fn snapshot_slot_tree_change(
        &self, child: NodeId, parents: impl IntoIterator<Item = NodeId>,
    ) -> SlotAssignments {
        if !self.has_shadow_roots() {
            return SlotAssignments::default();
        }
        let mut roots = Vec::new();
        for parent in parents {
            if self.is_slottable(child) {
                roots.extend(self.shadow_root(parent).map(|root| root.node));
            }
            let root = self.tree_root(parent);
            if self.shadow_host(root).is_some() && self.slots_in_tree(child).next().is_some() {
                roots.push(root);
            }
        }
        self.snapshot_slot_assignments(roots)
    }

    pub(crate) fn snapshot_slot_attribute_change(&self, node: NodeId, name: &str) -> SlotAssignments {
        let root = match name {
            "slot" => self.parent(node).and_then(|parent| self.shadow_root(parent))
                .filter(|root| !root.options.manual_slot_assignment).map(|root| root.node),
            "name" if self.has_shadow_roots() && self.is_html_element(node, "slot") => {
                Some(self.tree_root(node)).filter(|&root| self.shadow_host(root).is_some())
            }
            _ => None,
        };
        self.snapshot_slot_assignments(root)
    }

    fn snapshot_slot_assignments(&self, roots: impl IntoIterator<Item = NodeId>) -> SlotAssignments {
        let mut snapshot = SlotAssignments::default();
        for root in roots {
            if snapshot.roots.contains(&root) {
                continue;
            }
            snapshot.roots.push(root);
            let Some(host) = self.shadow_host(root) else { continue };
            if self.shadow_roots[&host].options.manual_slot_assignment {
                snapshot.slots.extend(self.slots_in_tree(root)
                    .map(|slot| (slot, self.assigned_nodes(slot, false))));
                continue;
            }
            let mut first_by_name = std::collections::BTreeMap::new();
            for slot in self.slots_in_tree(root) {
                first_by_name.entry(self.get_attribute(slot, "name").unwrap_or(""))
                    .or_insert(snapshot.slots.len());
                snapshot.slots.push((slot, Vec::new()));
            }
            if first_by_name.is_empty() {
                continue;
            }
            for &child in self.children(host).iter().filter(|&&node| self.is_slottable(node)) {
                if let Some(&index) = first_by_name.get(self.get_attribute(child, "slot").unwrap_or("")) {
                    snapshot.slots[index].1.push(child);
                }
            }
        }
        snapshot
    }

    pub(crate) fn finish_slot_tree_change(
        &mut self, before: SlotAssignments, parents: impl IntoIterator<Item = NodeId>,
    ) {
        if !self.has_shadow_roots() {
            return;
        }
        self.finish_slot_assignment_change(before);
        for parent in parents {
            if self.is_html_element(parent, "slot") && self.shadow_host(self.tree_root(parent)).is_some()
                && self.assigned_nodes(parent, false).is_empty()
            {
                self.signal_slot_change(parent);
            }
        }
    }

    pub(crate) fn finish_slot_assignment_change(&mut self, before: SlotAssignments) {
        if before.roots.is_empty() {
            return;
        }
        let after = self.snapshot_slot_assignments(before.roots);
        let mut previous: std::collections::BTreeMap<_, _> = before.slots.iter()
            .map(|(slot, nodes)| (*slot, nodes.as_slice())).collect();
        for (slot, nodes) in after.slots {
            if previous.remove(&slot).unwrap_or_default() != nodes {
                self.signal_slot_change(slot);
            }
        }
        for (slot, nodes) in &before.slots {
            if !nodes.is_empty() && previous.contains_key(slot) {
                self.signal_slot_change(*slot);
            }
        }
    }

    fn signal_slot_change(&mut self, slot: NodeId) {
        if !self.pending_slot_changes.contains(&slot) {
            self.pending_slot_changes.push(slot);
        }
    }

    pub fn has_pending_slot_changes(&self) -> bool {
        !self.pending_slot_changes.is_empty()
    }

    pub fn take_pending_slot_changes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.pending_slot_changes)
    }

    pub fn assign_slot(&mut self, slot: NodeId, mut nodes: Vec<NodeId>) {
        let mut seen = std::collections::BTreeSet::new();
        nodes.retain(|&node| seen.insert(node));
        let roots = std::iter::once(slot).chain(self.manual_slot_nodes.iter()
            .filter(|(_, nodes)| nodes.iter().any(|node| seen.contains(node)))
            .map(|(&slot, _)| slot))
            .map(|slot| self.tree_root(slot)).filter(|&root| self.shadow_host(root).is_some());
        let before = self.snapshot_slot_assignments(roots);
        for previous in self.manual_slot_nodes.values_mut() {
            previous.retain(|node| !seen.contains(node));
        }
        self.manual_slot_nodes.insert(slot, nodes);
        self.finish_slot_assignment_change(before);
    }
}

fn valid_shadow_host(name: &str) -> bool {
    if matches!(name, "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2"
        | "h3" | "h4" | "h5" | "h6" | "header" | "main" | "nav" | "p" | "section" | "span")
    {
        return true;
    }
    name.starts_with(|ch: char| ch.is_ascii_lowercase()) && name.contains('-')
        && !matches!(name, "annotation-xml" | "color-profile" | "font-face" | "font-face-src"
            | "font-face-uri" | "font-face-format" | "font-face-name" | "missing-glyph")
        && name.chars().all(|ch| matches!(ch,
            '-' | '.' | '0'..='9' | '_' | 'a'..='z' | '\u{00B7}' | '\u{00C0}'..='\u{00D6}'
            | '\u{00D8}'..='\u{00F6}' | '\u{00F8}'..='\u{037D}' | '\u{037F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}' | '\u{203F}'..='\u{2040}' | '\u{2070}'..='\u{218F}'
            | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}'
            | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}'
        ))
}
