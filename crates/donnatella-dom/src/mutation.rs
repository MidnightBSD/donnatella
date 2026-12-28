//! A log of tree changes for `MutationObserver`, kept only while asked for.

use crate::{Document, Namespace, NodeId};

/// The log is dropped beyond this length, in case nobody collects it.
const MAX_LOG: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutationKind {
    /// One child was added or removed, between these siblings.
    ChildList { child: NodeId, added: bool, previous: Option<NodeId>, next: Option<NodeId> },
    /// A replace-all operation removed the target's children in tree order.
    ChildrenRemoved { children: Vec<NodeId> },
    Attribute { name: String, namespace: Option<Namespace>, old: Option<String> },
    CharacterData { old: String },
}

/// A child added at, or about to be removed from, `index` of `parent`: what
/// moving live ranges needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildChange {
    pub parent: NodeId,
    pub child: NodeId,
    pub index: usize,
    pub added: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutation {
    pub target: NodeId,
    /// The target's ancestors at the time of the change, nearest first.
    pub ancestors: Vec<NodeId>,
    pub kind: MutationKind,
}

impl Document {
    /// Start or stop recording. Either way the log starts out empty.
    pub fn record_mutations(&mut self, on: bool) {
        self.mutations = on.then(Vec::new);
    }

    pub fn has_mutations(&self) -> bool {
        self.mutations.as_ref().is_some_and(|log| !log.is_empty())
    }

    pub fn take_mutations(&mut self) -> Vec<Mutation> {
        self.mutations.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// The child changes since the last call. The first call starts the log.
    pub fn take_child_changes(&mut self) -> Vec<ChildChange> {
        std::mem::take(self.child_changes.get_or_insert_with(Vec::new))
    }

    /// `kind` runs only while recording, before or after the change as its
    /// caller needs.
    pub(crate) fn log_mutation(&mut self, target: NodeId, kind: impl FnOnce(&Document) -> MutationKind) {
        if self.mutations.is_none() {
            return;
        }
        let kind = kind(self);
        let ancestors = std::iter::successors(self.parent(target), |&node| self.parent(node)).collect();
        let log = self.mutations.as_mut().unwrap();
        if log.len() >= MAX_LOG {
            log.clear();
        }
        log.push(Mutation { target, ancestors, kind });
    }

    /// Log a child that is in the tree: just added, or about to be removed.
    pub(crate) fn log_child(&mut self, parent: NodeId, child: NodeId, added: bool) {
        if self.child_changes.is_some() {
            if let Some(index) = self.children(parent).iter().rposition(|&node| node == child) {
                let log = self.child_changes.as_mut().unwrap();
                if log.len() >= MAX_LOG {
                    log.clear();
                }
                log.push(ChildChange { parent, child, index, added });
            }
        }
        self.log_mutation(parent, |doc| {
            let children = doc.children(parent);
            let index = children.iter().rposition(|&node| node == child);
            MutationKind::ChildList {
                child,
                added,
                previous: index.and_then(|index| children.get(index.checked_sub(1)?).copied()),
                next: index.and_then(|index| children.get(index + 1).copied()),
            }
        });
    }

    pub(crate) fn log_attribute(&mut self, node: NodeId, name: &str, namespace: Option<Namespace>) {
        self.log_mutation(node, |doc| MutationKind::Attribute {
            name: name.to_owned(),
            old: doc.get_attribute(node, name).map(str::to_owned),
            namespace,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DOCUMENT_NODE;

    #[test]
    fn changes_are_logged_only_while_recording() {
        let mut doc = Document::new();
        let root = doc.create_element("div", Namespace::Html);
        doc.append_child(DOCUMENT_NODE, root);
        assert!(!doc.has_mutations());
        doc.record_mutations(true);
        let a = doc.create_text("a");
        let b = doc.create_text("b");
        doc.append_child(root, a);
        doc.append_child(root, b);
        doc.set_attribute(root, "ID", "x");
        doc.set_attribute(root, "id", "y");
        doc.set_text_content(b, "c");
        doc.remove_child(root, a);
        let child = |child, added, previous, next| MutationKind::ChildList { child, added, previous, next };
        let id = |old: Option<&str>| MutationKind::Attribute { name: "id".into(), namespace: None, old: old.map(str::to_owned) };
        let expected = [
            (root, child(a, true, None, None)),
            (root, child(b, true, Some(a), None)),
            (root, id(None)),
            (root, id(Some("x"))),
            (b, MutationKind::CharacterData { old: "b".into() }),
            (root, child(a, false, None, Some(b))),
        ];
        let log = doc.take_mutations();
        assert_eq!(log[4].ancestors, [root, DOCUMENT_NODE]);
        assert_eq!(log.into_iter().map(|change| (change.target, change.kind)).collect::<Vec<_>>(), expected);
        doc.record_mutations(false);
        doc.set_attribute(root, "id", "z");
        assert!(!doc.has_mutations());
    }
}
