//! Navigation state for the retained renderer's recursive iframe slots.

use std::collections::{HashMap, HashSet};

use donnatella_dom::NodeId;

use crate::embedded::NestedSource;

type Slot = (Option<u64>, NodeId);

#[derive(Default)]
pub(crate) struct NestedIframes {
    slots: HashMap<Slot, Navigation>,
    seen: HashSet<Slot>,
    visible: HashSet<u64>,
    next_id: u64,
    completed: Vec<(NodeId, u64)>,
}

#[derive(Clone)]
pub(crate) struct Request {
    pub(crate) id: u64,
    pub(crate) source: NestedSource,
}

struct Navigation {
    requested: Request,
    current: Option<Request>,
    reported: Option<u64>,
    fragments: Option<Fragments>,
}

pub(crate) struct Fragments {
    pub(crate) declarations: HashSet<String>,
    pub(crate) latest: String,
}

pub(crate) struct Selection {
    pub(crate) render: Option<Request>,
    pub(crate) deferred: Option<u64>,
}

impl NestedIframes {
    pub(crate) fn begin_paint(&mut self, visible: HashSet<u64>) {
        self.visible = visible;
        self.seen.clear();
    }

    pub(crate) fn finish_paint(&mut self) {
        self.slots.retain(|slot, _| self.seen.contains(slot));
    }

    pub(crate) fn select(
        &mut self,
        owner: Option<u64>,
        node: NodeId,
        source: NestedSource,
        lazy: bool,
    ) -> Selection {
        let slot = (owner, node);
        self.seen.insert(slot);
        let navigation = self.slots.entry(slot).or_insert_with(|| {
            self.next_id += 1;
            Navigation {
                requested: Request {
                    id: self.next_id,
                    source: source.clone(),
                },
                current: None,
                reported: None,
                fragments: None,
            }
        });
        // Changing the base does not retarget a navigation that was already
        // selected. A source or sandbox change gets a fresh identity.
        if !navigation.requested.source.same_attributes(&source) {
            self.next_id += 1;
            navigation.requested = Request {
                id: self.next_id,
                source,
            };
        }
        let requested = &navigation.requested;
        let already_current = navigation
            .current
            .as_ref()
            .is_some_and(|request| request.id == requested.id);
        if lazy && !already_current && !self.visible.contains(&requested.id) {
            return Selection {
                render: navigation.current.clone(),
                deferred: Some(requested.id),
            };
        }
        if !already_current {
            navigation.fragments = None;
        }
        navigation.current = Some(requested.clone());
        Selection {
            render: navigation.current.clone(),
            deferred: None,
        }
    }

    pub(crate) fn navigate_fragment(&mut self, fragment: &crate::frames::NestedFragment) -> bool {
        let nodes = &fragment.path;
        let ids = &fragment.preview_ids;
        let sources = &fragment.sources;
        if nodes.is_empty() || nodes.len() != ids.len() || nodes.len() != sources.len() {
            return false;
        }
        let mut owner = None;
        let mut selected = None;
        for ((&node, &id), source) in nodes.iter().zip(ids).zip(sources) {
            let slot = (owner, node);
            let current = self.slots.get(&slot).and_then(|nav| nav.current.as_ref());
            if !current.is_some_and(|request| request.id == id && &request.source == source) {
                return false;
            }
            owner = Some(id);
            selected = Some(slot);
        }
        let Some(navigation) = selected.and_then(|slot| self.slots.get_mut(&slot)) else {
            return false;
        };
        let fragments = navigation.fragments.get_or_insert_with(|| Fragments {
            declarations: HashSet::new(),
            latest: String::new(),
        });
        if fragment.activates_declaration {
            fragments.declarations.insert(fragment.url.clone());
        }
        fragments.latest.clone_from(&fragment.url);
        true
    }

    pub(crate) fn fragments(
        &self,
        owner: Option<u64>,
        node: NodeId,
        id: u64,
    ) -> Option<&Fragments> {
        let navigation = self.slots.get(&(owner, node))?;
        (navigation.current.as_ref()?.id == id).then_some(navigation.fragments.as_ref()?)
    }

    pub(crate) fn complete(&mut self, owner: Option<u64>, node: NodeId, id: u64) {
        if owner.is_some() {
            return;
        }
        if let Some(navigation) = self.slots.get_mut(&(owner, node)) {
            if navigation.reported != Some(id) {
                navigation.reported = Some(id);
                self.completed.push((node, id));
            }
        }
    }

    pub(crate) fn take_completed(&mut self) -> Vec<(NodeId, u64)> {
        std::mem::take(&mut self.completed)
    }

    pub(crate) fn is_current(&self, node: NodeId, id: u64, source: &NestedSource) -> bool {
        self.slots
            .get(&(None, node))
            .and_then(|nav| nav.current.as_ref())
            .is_some_and(|request| request.id == id && request.source.same_attributes(source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_visibility_is_bound_to_both_the_ancestor_and_the_request() {
        let source = |src: &str, base: &str| NestedSource {
            src: Some(src.into()),
            srcdoc: None,
            base_url: base.into(),
            sandbox: None,
        };
        let mut frames = NestedIframes::default();
        let old = frames
            .select(Some(1), 2, source("old.html", "/first/"), true)
            .deferred
            .unwrap();
        let same = frames
            .select(Some(1), 2, source("old.html", "/changed/"), true)
            .deferred
            .unwrap();
        assert_eq!(old, same);
        frames.begin_paint(HashSet::from([old]));
        let replaced = frames.select(Some(1), 2, source("new.html", "/second/"), true);
        assert!(replaced.render.is_none());
        let valid = replaced.deferred.unwrap();
        assert_ne!(valid, old);
        frames.begin_paint(HashSet::from([valid]));
        assert!(frames
            .select(Some(3), 2, source("new.html", "/second/"), true)
            .render
            .is_none());
        let opened = frames
            .select(Some(1), 2, source("new.html", "/changed/"), true)
            .render
            .unwrap();
        assert_eq!(opened.source.base_url, "/second/");
        frames.begin_paint(HashSet::new());
        let replacement = frames.select(Some(1), 2, source("later.html", "/third/"), true);
        assert_eq!(replacement.render.unwrap().id, valid);
        assert!(replacement.deferred.is_some());
    }
}
