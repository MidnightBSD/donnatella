//! Navigation state for the retained renderer's recursive iframe slots.

use std::{collections::{HashMap, HashSet}, sync::Arc, time::{Duration, Instant}};

use donnatella_dom::{Document, NodeId};
use donnatella_js::DeclarativeRefresh;

use crate::embedded::{EmbeddedResponse, NestedSource, PreviewPolicy, MAX_NESTED_RESPONSE_CACHE_BYTES};
use crate::refresh_referrer::RefreshReferrer;
use crate::marquee_animation::Animations;

type Slot = (Option<u64>, NodeId);

const MAX_PREVIEW_IMAGE_ENTRIES: usize = 128;
const MAX_PREVIEW_IMAGE_BYTES: usize = 16 * 1024 * 1024;


#[derive(Default)]
pub(crate) struct NestedIframes {
    slots: HashMap<Slot, Navigation>,
    seen: HashSet<Slot>,
    visible: HashSet<u64>,
    next_id: u64,
    completed: Vec<(NodeId, u64)>,
    started_image_preloads: HashSet<u64>,
    image_resources: HashMap<(u64, String, donnatella_render::ImageRequestOptions), Option<Arc<[u8]>>>,
    image_resource_bytes: usize,
    marquees: Option<Box<PreviewMarquees>>,
}

#[derive(Default)]
struct PreviewMarquees {
    clocks: HashMap<u64, Animations>,
    seen: HashSet<u64>,
}

#[derive(Clone)]
pub(crate) struct Request {
    pub(crate) id: u64,
    authored_id: u64,
    pub(crate) source: NestedSource,
    pub(crate) response: Option<Arc<EmbeddedResponse>>,
}

pub(crate) struct RefreshTarget {
    pub(crate) url: String,
    pub(crate) document_url: String,
    pub(crate) security_url: String,
    pub(crate) referrer: RefreshReferrer,
}

struct Refresh {
    directive: DeclarativeRefresh,
    document_url: String,
    security_url: String,
    referrer: RefreshReferrer,
}

struct Navigation {
    requested: Request,
    current: Option<Request>,
    reported: Option<u64>,
    fragments: Option<Fragments>,
    refresh: Option<Refresh>,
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
        if let Some(marquees) = &mut self.marquees {
            marquees.seen.clear();
        }
    }

    pub(crate) fn finish_paint(&mut self) {
        self.slots.retain(|slot, _| self.seen.contains(slot));
        if let Some(marquees) = &mut self.marquees {
            marquees.clocks.retain(|id, _| marquees.seen.contains(id));
        }
        if self.started_image_preloads.is_empty() && self.image_resources.is_empty() { return; }
        let active: HashSet<_> = self.slots.values().filter_map(|nav| Some(nav.current.as_ref()?.id)).collect();
        self.started_image_preloads.retain(|id| active.contains(id));
        self.image_resources.retain(|(id, _, _), bytes| {
            let retain = active.contains(id);
            if !retain {
                self.image_resource_bytes -= bytes.as_ref().map_or(0, |bytes| bytes.len());
            }
            retain
        });
    }

    pub(crate) fn prepare_marquees(
        &mut self, id: u64, doc: &Document, tree: &donnatella_layout::BoxTree, now: Instant,
    ) -> HashMap<NodeId, [f64; 2]> {
        if doc.get_elements_by_tag_name("marquee").is_empty() {
            return HashMap::new();
        }
        let marquees = self.marquees.get_or_insert_with(Default::default);
        marquees.seen.insert(id);
        let clock = marquees.clocks.entry(id).or_default();
        clock.prepare(doc, tree, now);
        clock.offsets().clone()
    }

    pub(crate) fn next_marquee_frame(&self) -> Option<Instant> {
        self.marquees.as_ref()?.clocks.values().filter_map(Animations::next_frame).min()
    }

    pub(crate) fn sample_marquees(&mut self, now: Instant) -> HashMap<u64, HashMap<NodeId, [f64; 2]>> {
        let Some(marquees) = &mut self.marquees else { return HashMap::new() };
        marquees.clocks.iter_mut().filter_map(|(&id, clock)| {
            let due = clock.next_frame().is_some_and(|deadline| now >= deadline);
            (due && clock.sample_preview(now)).then(|| (id, clock.offsets().clone()))
        }).collect()
    }

    pub(crate) fn delay_marquee_frames(&mut self, next: Instant) {
        if let Some(marquees) = &mut self.marquees {
            for clock in marquees.clocks.values_mut() {
                clock.delay_next_frame(next);
            }
        }
    }

    pub(crate) fn start_image_preloads(&mut self, id: u64) -> bool {
        self.started_image_preloads.insert(id)
    }

    pub(crate) fn image_resource(
        &mut self, id: u64, url: &str, options: donnatella_render::ImageRequestOptions, load: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Arc<[u8]>> {
        let key = (id, url.to_owned(), options);
        if let Some(resource) = self.image_resources.get(&key) {
            return resource.clone();
        }
        let resource: Option<Arc<[u8]>> = load().map(Arc::from);
        let bytes = resource.as_ref().map_or(0, |bytes| bytes.len());
        if self.image_resources.len() < MAX_PREVIEW_IMAGE_ENTRIES
            && self.image_resource_bytes.saturating_add(bytes) <= MAX_PREVIEW_IMAGE_BYTES
        {
            self.image_resource_bytes += bytes;
            self.image_resources.insert(key, resource.clone());
        }
        resource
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
                    authored_id: self.next_id,
                    source: source.clone(),
                    response: None,
                },
                current: None,
                reported: None,
                fragments: None,
                refresh: None,
            }
        });
        // Changing the base does not retarget a navigation that was already
        // selected. A source or sandbox change gets a fresh identity.
        if !navigation.requested.source.same_attributes(&source) {
            self.next_id += 1;
            navigation.requested = Request {
                id: self.next_id,
                authored_id: self.next_id,
                source,
                response: None,
            };
            navigation.refresh = None;
        }
        let requested = &navigation.requested;
        let already_current = navigation
            .current
            .as_ref()
            .is_some_and(|request| request.authored_id == requested.id);
        if lazy && !already_current && !self.visible.contains(&requested.id) {
            return Selection {
                render: navigation.current.clone(),
                deferred: Some(requested.id),
            };
        }
        if !already_current {
            navigation.fragments = None;
            navigation.refresh = None;
            navigation.current = Some(requested.clone());
        }
        Selection {
            render: navigation.current.clone(),
            deferred: None,
        }
    }

    pub(crate) fn next_refresh_delay(&self) -> Option<Duration> {
        self.slots.values().filter_map(|nav| nav.refresh.as_ref()?.directive.next_delay()).min()
    }

    pub(crate) fn observe_refresh(
        &mut self, owner: Option<u64>, node: NodeId, id: u64, doc: &Document,
        security_url: &str, header: Option<&str>, policy: PreviewPolicy, inline_base: Option<&str>,
    ) {
        let Some(navigation) = self.active_request(owner, node, id) else { return };
        if navigation.refresh.is_some() {
            return;
        }
        let referrer = RefreshReferrer::capture(doc, policy.opaque_origin);
        let inline_document = inline_base.map(|base| {
            let mut doc = doc.clone();
            doc.set_url(Some("about:srcdoc".to_owned()));
            doc.inherited_base_url = Some(base.to_owned());
            doc
        });
        let doc = inline_document.as_ref().unwrap_or(doc);
        let Some(document_url) = doc.url.clone() else { return };
        let mut directive = DeclarativeRefresh::default();
        if let Some(header) = header {
            directive.observe_header(doc, header);
        }
        if policy.allow_meta_refresh {
            directive.observe_document(doc);
        }
        directive.document_loaded();
        navigation.refresh = Some(Refresh { directive, document_url, security_url: security_url.to_owned(), referrer });
    }

    pub(crate) fn take_refresh(
        &mut self, owner: Option<u64>, node: NodeId, id: u64,
    ) -> Option<RefreshTarget> {
        let pending = self.active_request(owner, node, id)?.refresh.as_mut()?;
        Some(RefreshTarget {
            url: pending.directive.take_due()?,
            document_url: pending.document_url.clone(),
            security_url: pending.security_url.clone(),
            referrer: pending.referrer.clone(),
        })
    }

    /// Commit only while this is still the selected authored preview.
    pub(crate) fn commit_refresh(
        &mut self, owner: Option<u64>, node: NodeId, id: u64, response: Option<EmbeddedResponse>,
    ) -> Option<Request> {
        if let Some(response) = &response {
            let retained_bytes: usize = self.slots.iter()
                .filter(|(slot, _)| **slot != (owner, node))
                .filter_map(|(_, nav)| Some(nav.current.as_ref()?.response.as_ref()?.body.len()))
                .sum();
            if retained_bytes.saturating_add(response.body.len()) > MAX_NESTED_RESPONSE_CACHE_BYTES {
                return None;
            }
        }
        self.active_request(owner, node, id)?;
        self.next_id += 1;
        let next_id = self.next_id;
        let navigation = self.slots.get_mut(&(owner, node))?;
        let current = navigation.current.as_mut()?;
        current.id = next_id;
        current.response = response.map(Arc::new);
        navigation.fragments = None;
        navigation.refresh = None;
        Some(current.clone())
    }

    pub(crate) fn refresh_fragment(
        &mut self, owner: Option<u64>, node: NodeId, id: u64, url: String,
    ) {
        if let Some(navigation) = self.active_request(owner, node, id) {
            let fragments = navigation.fragments.get_or_insert_with(|| Fragments {
                declarations: HashSet::new(),
                latest: String::new(),
            });
            fragments.declarations.insert(url.clone());
            fragments.latest = url;
        }
    }

    fn active_request(&mut self, owner: Option<u64>, node: NodeId, id: u64) -> Option<&mut Navigation> {
        let navigation = self.slots.get_mut(&(owner, node))?;
        navigation.current.as_ref()
            .is_some_and(|current| current.id == id && current.authored_id == navigation.requested.id)
            .then_some(navigation)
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
    fn replacing_an_authored_preview_discards_its_refresh() {
        let source = |src: &str| NestedSource {
            src: Some(src.into()), srcdoc: None, base_url: "https://example.test/".into(), sandbox: None,
        };
        let mut doc = donnatella_html::parse("<meta http-equiv=refresh content='0; url=next'>");
        doc.set_url(Some("https://example.test/old".into()));
        let mut frames = NestedIframes::default();
        let old = frames.select(None, 1, source("old"), false).render.unwrap();
        frames.observe_refresh(None, 1, old.id, &doc, "https://example.test/", None, Default::default(), None);
        assert_eq!(frames.next_refresh_delay(), Some(Duration::ZERO));
        let changed = frames.select(None, 1, source("changed"), false).render.unwrap();
        assert_ne!(old.id, changed.id);
        assert!(frames.take_refresh(None, 1, old.id).is_none());
        assert_eq!(frames.next_refresh_delay(), None);

        frames.observe_refresh(None, 1, changed.id, &doc, "https://example.test/", Some("0; url=header"), PreviewPolicy { allow_meta_refresh: false, opaque_origin: true }, None);
        let due = frames.take_refresh(None, 1, changed.id).unwrap();
        assert_eq!(due.url, "https://example.test/header");
        let new = frames.commit_refresh(None, 1, changed.id, Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: due.url, content_type: "text/html".into(), body: b"<p>new</p>".to_vec(),
            refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
        })).unwrap();
        assert_ne!(changed.id, new.id);
        let repainted = frames.select(None, 1, source("changed"), false).render.unwrap();
        assert_eq!(repainted.id, new.id);
        assert_eq!(repainted.response.unwrap().body, b"<p>new</p>");
        assert!(frames.take_refresh(None, 1, changed.id).is_none());
    }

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
