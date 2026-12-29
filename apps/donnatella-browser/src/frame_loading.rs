//! Pending attribute navigations in the parent document's frame and iframe slots.

use std::collections::HashMap;

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, NavigationInitiator, NavigationRequest};

use crate::{child_runtime::ChildLoadError, frames::InlineSource};

#[derive(Default)]
pub(crate) struct FrameLoads {
    requests: HashMap<NodeId, Navigation>,
    initial_navigations: HashMap<NodeId, InitialNavigation>,
    visible: HashMap<NodeId, u64>,
    deferred: HashMap<NodeId, u64>,
    completed: Vec<(NodeId, u64)>,
    next_request: u64,
    pub(crate) child_load_pending: bool,
    pub(crate) window_loaded: bool,
}

struct InitialNavigation {
    source: InlineSource,
    url: String,
    initiator: Option<NavigationInitiator>,
}

struct Navigation {
    source: InlineSource,
    override_url: Option<String>,
    sandbox: Option<String>,
    posted: bool,
    epoch: u64,
    parent_url: String,
    base: String,
    url: Option<String>,
    id: u64,
    delays_parent_load: bool,
    started: bool,
    completed: bool,
    failed: bool,
}

pub(crate) enum Load {
    Deferred,
    Failed,
    Start {
        navigation: u64,
        parent_url: String,
        base: String,
        url: Option<String>,
        sandbox: Option<String>,
        initiator: Option<NavigationInitiator>,
    },
}

enum Outcome {
    Pending,
    Loaded,
    Failed,
    Canceled,
}

impl FrameLoads {
    pub(crate) fn begin_pass(&mut self, parent: &Document, visible: HashMap<NodeId, u64>) {
        self.visible = visible;
        self.child_load_pending = false;
        self.deferred.clear();
        self.initial_navigations.retain(|&node, navigation| navigation.source.matches(parent, node));
        self.requests
            .retain(|&node, _| parent.is_connected(node)
                && (parent.is_html_element(node, "frame") || parent.is_html_element(node, "iframe")));
    }

    pub(crate) fn collect_initial_navigation(
        &mut self, parent: &Document, node: NodeId, agent: Option<&mut JsEngine>,
    ) {
        let Some(agent) = agent else { return };
        let Some(NavigationRequest::Load { url, initiator, .. }) =
            agent.take_initial_frame_navigation(node, parent.frame_connection_epoch(node))
        else { return };
        let Some(source) = InlineSource::read(parent, node) else { return };
        self.initial_navigations.insert(node, InitialNavigation { source, url, initiator });
    }

    pub(crate) fn select(
        &mut self,
        parent: &Document,
        node: NodeId,
        parent_url: &str,
        base: &str,
        override_url: Option<&str>,
        posted: bool,
        epoch: u64,
        restored: bool,
    ) -> Load {
        let source = InlineSource::read(parent, node).expect("HTML frame or iframe");
        if posted || override_url.is_some() {
            self.initial_navigations.remove(&node);
        }
        let initial = self.initial_navigations.get(&node);
        let override_url = override_url.or_else(|| initial.map(|initial| initial.url.as_str()));
        let iframe = parent.is_html_element(node, "iframe");
        let sandbox = iframe.then(|| parent.get_attribute(node, "sandbox")).flatten();
        let slot = self.requests.entry(node).or_insert_with(|| {
            self.next_request += 1;
            Navigation::new(
                source.clone(),
                override_url,
                sandbox,
                posted,
                epoch,
                parent_url,
                base,
                parent.character_encoding,
                self.next_request,
            )
        });
        if slot.source != source
            || slot.override_url.as_deref() != override_url
            || slot.posted != posted
            || slot.epoch != epoch
        {
            self.next_request += 1;
            *slot = Navigation::new(
                source,
                override_url,
                sandbox,
                posted,
                epoch,
                parent_url,
                base,
                parent.character_encoding,
                self.next_request,
            );
        }
        let lazy = iframe && parent.scripting_enabled
            && !posted
            && !restored
            && override_url.is_none()
            && (slot.url.as_deref().is_some_and(|url| !crate::embedded::is_about_blank(url))
                || matches!(slot.source, InlineSource::IframeSrcdoc(..)))
            && loads_lazily(parent, node);
        if !slot.started
            && lazy
            && (!self.window_loaded || self.visible.get(&node) != Some(&slot.id))
        {
            self.deferred.insert(node, slot.id);
            return Load::Deferred;
        }
        if slot.failed {
            return Load::Failed;
        }
        if !slot.started {
            slot.sandbox = sandbox.map(str::to_owned);
            slot.delays_parent_load = !lazy;
        }
        Load::Start {
            navigation: slot.id,
            parent_url: slot.parent_url.clone(),
            base: slot.base.clone(),
            url: slot.url.clone(),
            sandbox: slot.sandbox.clone(),
            initiator: initial.and_then(|initial| initial.initiator.clone()),
        }
    }

    pub(crate) fn observe_child(
        &mut self, node: NodeId, id: u64, child: Result<&crate::embedded::EmbeddedDocument, &ChildLoadError>,
    ) {
        let outcome = match child {
            Ok(child) if child.load_pending => Outcome::Pending,
            Ok(_) => Outcome::Loaded,
            Err(ChildLoadError::Failed) => Outcome::Failed,
            Err(ChildLoadError::Canceled) => Outcome::Canceled,
        };
        self.note_result(node, id, outcome);
    }

    // A paintable child can still be loading. Capture start-time settings
    // immediately, but queue its element's event only when the same request settles.
    fn note_result(&mut self, node: NodeId, id: u64, outcome: Outcome) {
        if let Some(slot) = self.requests.get_mut(&node).filter(|slot| slot.id == id && !slot.completed) {
            slot.started = true;
            if matches!(outcome, Outcome::Pending) {
                self.child_load_pending |= slot.delays_parent_load;
            } else {
                slot.completed = true;
                slot.failed = !matches!(outcome, Outcome::Loaded);
                if !matches!(outcome, Outcome::Canceled) {
                    self.completed.push((node, id));
                }
            }
        }
    }

    pub(crate) fn take_completed(&mut self) -> Vec<(NodeId, u64)> {
        std::mem::take(&mut self.completed)
    }

    pub(crate) fn is_current(&self, doc: &Document, node: NodeId, id: u64) -> bool {
        self.requests.get(&node).is_some_and(|slot| {
            slot.id == id
                && slot.source.matches(doc, node)

        })
    }

    pub(crate) fn deferred(&mut self) -> &mut HashMap<NodeId, u64> {
        &mut self.deferred
    }

    /// Does the live document have an eager iframe navigation that the last
    /// render did not start? This includes source changes and reconnections.
    pub(crate) fn has_unstarted_eager_iframe(&self, doc: &Document) -> bool {
        doc.document_tree_navigable_containers().any(|node| {
            doc.is_html_element(node, "iframe")
                && !doc.in_dormant_object_declaration(node)
                && (!doc.scripting_enabled || !loads_lazily(doc, node))
                && self.requests.get(&node).is_none_or(|slot| {
                    !slot.started || !slot.source.matches(doc, node)
                })
        })
    }

    pub(crate) fn is_deferred(&self, node: NodeId) -> bool {
        self.deferred.contains_key(&node)
    }
}

fn loads_lazily(doc: &Document, node: NodeId) -> bool {
    doc.is_html_element(node, "iframe")
        && doc.get_attribute(node, "loading").is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
}

impl Navigation {
    fn new(
        source: InlineSource,
        override_url: Option<&str>,
        sandbox: Option<&str>,
        posted: bool,
        epoch: u64,
        parent_url: &str,
        base: &str,
        character_encoding: &str,
        id: u64,
    ) -> Self {
        let url = override_url.map(str::to_owned).or_else(|| match &source {
            InlineSource::FrameUrl(Some(src), _) | InlineSource::IframeUrl(Some(src), _)
                if !src.trim().is_empty() => Some(
                donnatella_net::Url::parse(base)
                    .and_then(|base| donnatella_net::Url::parse_with_base_and_encoding(src, Some(&base), character_encoding))
                    .map(|url| url.to_string())
                    .unwrap_or_else(|_| src.clone()),
            ),
            _ => None,
        });
        Self {
            source,
            override_url: override_url.map(str::to_owned),
            sandbox: sandbox.map(str::to_owned),
            posted,
            epoch,
            parent_url: parent_url.to_owned(),
            base: base.to_owned(),
            url,
            id,
            delays_parent_load: true,
            started: false,
            completed: false,
            failed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unstarted_eager_iframe_requests_get_repaint_priority() {
        let mut doc = donnatella_html::parse(
            "<iframe id=first src=first.html></iframe><iframe loading=lazy src=lazy.html></iframe>",
        );
        doc.scripting_enabled = true;
        let first = doc.get_element_by_id("first").unwrap();
        let base = "https://example.test/";
        let mut loads = FrameLoads::default();
        let start = |loads: &mut FrameLoads, doc: &Document| {
            let Load::Start { navigation, .. } = loads.select(doc, first, base, base, None, false, 0, false) else {
                panic!("eager iframe should start");
            };
            loads.note_result(first, navigation, Outcome::Loaded);
        };

        assert!(loads.has_unstarted_eager_iframe(&doc));
        start(&mut loads, &doc);
        assert!(!loads.has_unstarted_eager_iframe(&doc));

        doc.set_attribute(first, "src", "replacement.html");
        assert!(loads.has_unstarted_eager_iframe(&doc));
        start(&mut loads, &doc);
        assert!(!loads.has_unstarted_eager_iframe(&doc));

        let body = doc.parent(first).unwrap();
        assert_eq!(doc.remove_child(body, first), Some(first));
        assert!(!loads.has_unstarted_eager_iframe(&doc));
        doc.append_child(body, first);
        assert!(loads.has_unstarted_eager_iframe(&doc));
    }

    #[test]
    fn canceled_navigation_releases_parent_without_a_frame_load_event() {
        let mut doc = donnatella_html::parse("<iframe src='empty'></iframe>");
        let node = doc.get_elements_by_tag_name("iframe")[0];
        let base = "https://example.test/";
        let mut loads = FrameLoads::default();
        let Load::Start { navigation, .. } = loads.select(&doc, node, base, base, None, false, 0, false) else {
            panic!("eager iframe should start");
        };
        loads.note_result(node, navigation, Outcome::Pending);
        assert!(loads.child_load_pending);
        loads.begin_pass(&doc, HashMap::new());
        loads.observe_child(node, navigation, Err(&ChildLoadError::Canceled));
        assert!(!loads.child_load_pending);
        assert!(loads.take_completed().is_empty());
        assert!(matches!(loads.select(&doc, node, base, base, None, false, 0, false), Load::Failed));

        doc.set_attribute(node, "src", "next");
        let Load::Start { navigation: next, .. } = loads.select(&doc, node, base, base, None, false, 0, false) else {
            panic!("replacement should start");
        };
        assert_ne!(navigation, next);
        loads.note_result(node, next, Outcome::Loaded);
        assert_eq!(loads.take_completed(), vec![(node, next)]);
    }

    #[test]
    fn a_painted_child_delays_load_and_only_the_current_navigation_completes() {
        let mut doc = donnatella_html::parse("<iframe src='slow.html' sandbox='allow-scripts'></iframe>");
        let node = doc.get_elements_by_tag_name("iframe")[0];
        let parent = "https://example.test/";
        let mut loads = FrameLoads::default();
        let navigation = |loads: &mut FrameLoads, doc: &Document| {
            let Load::Start { navigation, sandbox, .. } = loads.select(doc, node, parent, parent, None, false, 0, false) else {
                panic!("eager frame should render");
            };
            (navigation, sandbox)
        };
        let (old, _) = navigation(&mut loads, &doc);
        loads.note_result(node, old, Outcome::Pending);
        assert!(loads.child_load_pending);
        assert!(loads.take_completed().is_empty());

        doc.set_attribute(node, "sandbox", "allow-same-origin");
        loads.begin_pass(&doc, HashMap::new());
        assert_eq!(navigation(&mut loads, &doc), (old, Some("allow-scripts".into())));
        loads.note_result(node, old, Outcome::Pending);
        assert!(loads.child_load_pending);

        doc.set_attribute(node, "src", "replacement.html");
        loads.begin_pass(&doc, HashMap::new());
        let (replacement, _) = navigation(&mut loads, &doc);
        assert_ne!(old, replacement);
        loads.note_result(node, old, Outcome::Loaded);
        loads.note_result(node, replacement, Outcome::Loaded);
        assert!(!loads.child_load_pending);
        assert_eq!(loads.take_completed(), [(node, replacement)]);
        loads.note_result(node, replacement, Outcome::Loaded);
        assert!(loads.take_completed().is_empty());
    }

    #[test]
    fn a_started_lazy_request_does_not_delay_the_parent_load() {
        let doc = donnatella_html::parse("<iframe src=lazy.html loading=lazy></iframe>");
        let node = doc.get_elements_by_tag_name("iframe")[0];
        let parent = "https://example.test/";
        let mut loads = FrameLoads { window_loaded: true, ..Default::default() };
        assert!(matches!(loads.select(&doc, node, parent, parent, None, false, 0, false), Load::Deferred));
        let lazy = loads.deferred()[&node];
        loads.begin_pass(&doc, HashMap::from([(node, lazy)]));
        assert!(matches!(loads.select(&doc, node, parent, parent, None, false, 0, false),
            Load::Start { navigation, .. } if navigation == lazy));
        loads.note_result(node, lazy, Outcome::Pending);
        assert!(!loads.child_load_pending);
        assert!(loads.take_completed().is_empty());

        loads.begin_pass(&doc, HashMap::new());
        assert!(matches!(loads.select(&doc, node, parent, parent, None, false, 0, false),
            Load::Start { navigation, .. } if navigation == lazy));
        loads.note_result(node, lazy, Outcome::Loaded);
        assert_eq!(loads.take_completed(), [(node, lazy)]);
    }

    #[test]
    fn restored_srcdoc_starts_without_another_lazy_visibility_update() {
        let doc = donnatella_html::parse("<iframe id=target srcdoc='retained' loading=lazy></iframe>");
        let node = doc.get_element_by_id("target").unwrap();
        let mut loads = FrameLoads::default();
        let parent = "https://example.test/parent";
        assert!(matches!(loads.select(&doc, node, parent, parent, None, false, 0, false), Load::Deferred));
        let first = loads.deferred()[&node];
        loads.window_loaded = true;
        loads.begin_pass(&doc, HashMap::from([(node, first)]));
        assert!(matches!(loads.select(&doc, node, parent, parent, None, false, 0, false),
            Load::Start { navigation, .. } if navigation == first));
        loads.note_result(node, first, Outcome::Loaded);
        assert_eq!(loads.take_completed(), [(node, first)]);
        loads.begin_pass(&doc, HashMap::new());
        let Load::Start { navigation: reload, .. } =
            loads.select(&doc, node, parent, parent, None, false, 1, true)
        else {
            panic!("the retained response should start as an explicit navigation");
        };
        assert_ne!(reload, first);
        assert!(!loads.is_current(&doc, node, first));
        loads.note_result(node, reload, Outcome::Loaded);
        assert_eq!(loads.take_completed(), [(node, reload)]);
    }

    #[test]
    fn a_stale_visibility_update_cannot_release_a_replacement_navigation() {
        let mut doc =
            donnatella_html::parse("<iframe id=target src=first.html loading=lazy></iframe>");
        doc.character_encoding = "windows-1252";
        let node = doc.get_element_by_id("target").unwrap();
        let original = "https://example.test/original/";
        let updated = "https://example.test/updated/";
        let mut loads = FrameLoads {
            window_loaded: true,
            ..Default::default()
        };
        assert!(matches!(
            loads.select(&doc, node, original, original, None, false, 0, false),
            Load::Deferred
        ));
        let old = loads.deferred()[&node];

        doc.set_attribute(node, "src", "second.html?ß#ß");
        loads.begin_pass(&doc, HashMap::from([(node, old)]));
        assert!(matches!(
            loads.select(&doc, node, updated, updated, None, false, 0, false),
            Load::Deferred
        ));
        let new = loads.deferred()[&node];
        assert_ne!(old, new);
        assert!(!loads.is_current(&doc, node, old));

        loads.begin_pass(&doc, HashMap::from([(node, new)]));
        let Load::Start {
            navigation, url, ..
        } = loads.select(&doc, node, original, original, None, false, 0, false)
        else {
            panic!("the matching visibility update should release the navigation");
        };
        assert_eq!(navigation, new);
        assert_eq!(
            url.as_deref(),
            Some("https://example.test/updated/second.html?%DF#%C3%9F")
        );
        loads.note_result(node, navigation, Outcome::Loaded);
        assert_eq!(loads.take_completed(), vec![(node, new)]);
        loads.begin_pass(&doc, HashMap::new());
        assert!(matches!(
            loads.select(&doc, node, updated, updated, None, false, 0, false),
            Load::Start { .. }
        ));
        loads.note_result(node, new, Outcome::Loaded);
        assert!(loads.take_completed().is_empty());
    }

    #[test]
    fn legacy_frame_query_encoding_does_not_change_navigation_overrides() {
        let mut doc = donnatella_html::parse_with_mode(
            "<frameset><frame id=target src='child.html?ß'></frameset>",
            donnatella_html::ParserMode::Html4,
        );
        doc.character_encoding = "windows-1252";
        let node = doc.get_element_by_id("target").unwrap();
        let parent = "https://example.test/";
        let mut loads = FrameLoads::default();
        assert!(matches!(
            loads.select(&doc, node, parent, parent, None, false, 0, false),
            Load::Start { url: Some(url), .. } if url == "https://example.test/child.html?%DF"
        ));
        let resolved = "https://example.test/replacement?%C3%9F";
        assert!(matches!(
            loads.select(&doc, node, parent, parent, Some(resolved), false, 1, false),
            Load::Start { url: Some(url), .. } if url == resolved
        ));
    }

}
