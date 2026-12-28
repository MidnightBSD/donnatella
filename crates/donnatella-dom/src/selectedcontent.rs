//! DOM snapshots of the options represented by an HTML selectedcontent element.

use std::collections::BTreeSet;

use crate::{Document, Namespace, NodeId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Snapshot {
    Single(Option<NodeId>),
    Multiple(Vec<NodeId>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Update {
    Changed,
    Selection,
    SelectionIfChanged,
    Rebuild,
}

impl Document {
    /// Defer cloning until the parser has populated the authored option subtrees.
    pub fn begin_selectedcontent_parsing(&mut self) -> bool {
        std::mem::replace(&mut self.parsing_selectedcontent, true)
    }

    pub fn finish_selectedcontent_parsing(&mut self, root: NodeId, first_parsed_node: usize, was_parsing: bool) {
        self.finish_selectedcontent_parser_segment(root, first_parsed_node, was_parsing, None);
    }

    /// Finish a parse segment, including any select whose open subtree
    /// received more markup after an earlier parser pause.
    pub fn finish_selectedcontent_parser_segment(
        &mut self, root: NodeId, first_parsed_node: usize, was_parsing: bool, open_select: Option<NodeId>,
    ) {
        self.parsing_selectedcontent = was_parsing;
        if was_parsing {
            return;
        }
        let mut owners: BTreeSet<_> = self.selectedcontent_nodes.iter().copied()
            .filter(|&target| target as usize >= first_parsed_node)
            .filter_map(|target| self.selectedcontent_owner(target))
            .filter(|&owner| owner as usize >= first_parsed_node || self.is_connected(owner))
            .collect();
        owners.extend(open_select);
        if self.is_html_element(root, "select") && !owners.contains(&root) {
            self.selectedcontent_options_inserted(root);
        }
        for owner in owners {
            self.update_selectedcontent(owner, Update::Rebuild);
        }
    }

    fn selectedcontent_owner(&self, target: NodeId) -> Option<NodeId> {
        let mut owner = None;
        for ancestor in std::iter::successors(self.parent(target), |&node| self.parent(node)) {
            match self.html_form_tag(ancestor) {
                Some("option" | "selectedcontent") => return None,
                Some("select") if owner.is_some() => return None,
                Some("select") => owner = Some(ancestor),
                _ => {}
            }
        }
        owner
    }

    fn selectedcontent_targets(&self, select: NodeId) -> Vec<NodeId> {
        if std::iter::successors(self.parent(select), |&node| self.parent(node))
            .any(|ancestor| matches!(self.html_form_tag(ancestor), Some("select" | "option" | "selectedcontent")))
        {
            return Vec::new();
        }
        let mut targets = Vec::new();
        let mut pending: Vec<_> = self.children(select).iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            match self.html_form_tag(node) {
                Some("selectedcontent") => targets.push(node),
                Some("select" | "option") => {}
                _ => pending.extend(self.children(node).iter().rev().copied()),
            }
        }
        targets
    }

    pub(crate) fn selectedcontent_subtrees_inserted(&mut self, roots: &[NodeId], option_owner: Option<NodeId>) {
        if self.parsing_selectedcontent || self.selectedcontent_nodes.is_empty()
            || !roots.first().is_some_and(|&root| self.is_connected(root))
        {
            return;
        }
        let owners: BTreeSet<_> = self.selectedcontent_nodes.iter().copied()
            .filter(|&target| roots.iter().any(|&root| self.is_in_subtree(target, root)))
            .filter_map(|target| self.selectedcontent_owner(target)).collect();
        if let Some(owner) = option_owner.filter(|owner| !owners.contains(owner)) {
            self.selectedcontent_options_inserted(owner);
        }
        for owner in owners {
            self.update_selectedcontent(owner, Update::Rebuild);
        }
    }

    pub(crate) fn selectedcontent_options_inserted(&mut self, select: NodeId) {
        if self.is_connected(select) {
            if self.has_attribute(select, "multiple") {
                self.queue_selectedcontent_update(select);
            } else {
                self.update_selectedcontent(select, Update::Changed);
            }
        }
    }

    pub(crate) fn selectedcontent_selection_changed(&mut self, select: NodeId, force: bool) {
        self.update_selectedcontent(select, if force { Update::Selection } else { Update::SelectionIfChanged });
    }

    pub(crate) fn selectedcontent_move_owners(&self, root: NodeId) -> Vec<(NodeId, Option<NodeId>)> {
        self.selectedcontent_nodes.iter().copied()
            .filter(|&target| self.is_in_subtree(target, root))
            .map(|target| (target, self.selectedcontent_owner(target)))
            .collect()
    }

    pub(crate) fn selectedcontent_subtree_moved(&mut self, old_owners: Vec<(NodeId, Option<NodeId>)>) {
        for (target, old_owner) in old_owners {
            let Some(owner) = self.selectedcontent_owner(target).filter(|&owner| Some(owner) != old_owner) else {
                continue;
            };
            self.selectedcontent_snapshots.remove(&target);
            self.queue_selectedcontent_update(owner);
        }
    }

    pub(crate) fn selectedcontent_mode_changed(&mut self, select: NodeId) {
        self.update_selectedcontent(select, Update::Rebuild);
    }

    pub(crate) fn queue_selectedcontent_update(&mut self, select: NodeId) {
        if !self.parsing_selectedcontent && !self.selectedcontent_nodes.is_empty()
            && !self.selectedcontent_updates.contains(&select)
            && self.is_connected(select)
            && !self.selectedcontent_targets(select).is_empty()
        {
            self.selectedcontent_updates.insert(select);
        }
    }

    pub fn has_queued_selectedcontent_updates(&self) -> bool {
        !self.selectedcontent_updates.is_empty()
    }

    pub fn flush_selectedcontent_updates(&mut self) {
        for select in std::mem::take(&mut self.selectedcontent_updates) {
            self.update_selectedcontent(select, Update::Changed);
        }
    }

    fn update_selectedcontent(&mut self, select: NodeId, update: Update) {
        if self.parsing_selectedcontent || self.selectedcontent_nodes.is_empty() {
            return;
        }
        let targets = self.selectedcontent_targets(select);
        if targets.is_empty() {
            return;
        }
        let options = self.select_option_nodes(select);
        let snapshot = if self.has_attribute(select, "multiple") {
            Snapshot::Multiple(options)
        } else {
            Snapshot::Single(self.single_selected_option(select, &options))
        };
        let selection_only = matches!(update, Update::Selection | Update::SelectionIfChanged)
            && matches!(snapshot, Snapshot::Multiple(_));
        if !selection_only {
            self.selectedcontent_updates.remove(&select);
        }
        for target in targets {
            let previous = self.selectedcontent_snapshots.get(&target);
            match &snapshot {
                Snapshot::Multiple(_) if selection_only || (update == Update::Changed && previous == Some(&snapshot)) => {
                    self.update_cloned_selectedness(target);
                }
                Snapshot::Single(_) if matches!(update, Update::Changed | Update::SelectionIfChanged)
                    && previous == Some(&snapshot) => {}
                _ => self.rebuild_selectedcontent(target, &snapshot),
            }
        }
    }

    fn rebuild_selectedcontent(&mut self, target: NodeId, snapshot: &Snapshot) {
        let was_parsing = self.begin_selectedcontent_parsing();
        self.remove_children(target);
        match snapshot {
            Snapshot::Single(Some(option)) => {
                for child in self.children(*option).to_vec() {
                    if include_in_selectedcontent(self, child) {
                        let cloned = self.clone_node_filtering(child, true, include_in_selectedcontent);
                        self.append_child(target, cloned);
                    }
                }
            }
            Snapshot::Single(None) => {}
            Snapshot::Multiple(options) => {
                for &option in options {
                    let cloned = self.clone_node_filtering(option, true, include_in_selectedcontent);
                    self.selectedcontent_clone_sources.insert(cloned, option);
                    self.append_child(target, cloned);
                }
                self.update_cloned_selectedness(target);
            }
        }
        self.selectedcontent_snapshots.insert(target, snapshot.clone());
        self.parsing_selectedcontent = was_parsing;
    }

    fn update_cloned_selectedness(&mut self, target: NodeId) {
        for child in self.children(target).to_vec() {
            if let Some(&source) = self.selectedcontent_clone_sources.get(&child) {
                self.initialize_option_selectedness(child, self.selectedness(source));
            }
        }
    }
}

fn include_in_selectedcontent(doc: &Document, node: NodeId) -> bool {
    match doc.element_namespace(node) {
        Some(Namespace::Html) => !matches!(doc.html_form_tag(node), Some("script" | "frame" | "iframe" | "embed" | "object")),
        Some(Namespace::Svg) => doc.element_name(node) != Some("script"),
        _ => true,
    }
}
