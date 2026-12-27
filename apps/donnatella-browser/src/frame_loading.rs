//! Pending attribute navigations in the parent document's frame and iframe slots.

use std::collections::HashMap;

use donnatella_dom::{Document, NodeId};
use donnatella_js::{JsEngine, NavigationInitiator, NavigationRequest};

use crate::frames::InlineSource;

#[derive(Default)]
pub(crate) struct FrameLoads {
    requests: HashMap<NodeId, Navigation>,
    initial_navigations: HashMap<NodeId, InitialNavigation>,
    visible: HashMap<NodeId, u64>,
    deferred: HashMap<NodeId, u64>,
    completed: Vec<(NodeId, u64)>,
    next_request: u64,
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
    started: bool,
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

impl FrameLoads {
    pub(crate) fn begin_pass(&mut self, parent: &Document, visible: HashMap<NodeId, u64>) {
        self.visible = visible;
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
                self.next_request,
            );
        }
        let lazy = iframe && parent.scripting_enabled
            && !posted
            && override_url.is_none()
            && (slot.url.as_deref().is_some_and(|url| !crate::embedded::is_about_blank(url))
                || matches!(slot.source, InlineSource::IframeSrcdoc(..)))
            && parent
                .get_attribute(node, "loading")
                .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"));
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

    pub(crate) fn complete(&mut self, node: NodeId, id: u64, success: bool) {
        if let Some(slot) = self
            .requests
            .get_mut(&node)
            .filter(|slot| slot.id == id && !slot.started)
        {
            slot.started = true;
            slot.failed = !success;
            self.completed.push((node, id));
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

    pub(crate) fn is_deferred(&self, node: NodeId) -> bool {
        self.deferred.contains_key(&node)
    }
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
        id: u64,
    ) -> Self {
        let url = override_url.map(str::to_owned).or_else(|| match &source {
            InlineSource::FrameUrl(Some(src), _) | InlineSource::IframeUrl(Some(src), _)
                if !src.trim().is_empty() => Some(
                donnatella_net::Url::parse(base)
                    .and_then(|base| base.join(src))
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
            started: false,
            failed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_visibility_update_cannot_release_a_replacement_navigation() {
        let mut doc =
            donnatella_html::parse("<iframe id=target src=first.html loading=lazy></iframe>");
        let node = doc.get_element_by_id("target").unwrap();
        let original = "https://example.test/original/";
        let updated = "https://example.test/updated/";
        let mut loads = FrameLoads {
            window_loaded: true,
            ..Default::default()
        };
        assert!(matches!(
            loads.select(&doc, node, original, original, None, false, 0),
            Load::Deferred
        ));
        let old = loads.deferred()[&node];

        doc.set_attribute(node, "src", "second.html");
        loads.begin_pass(&doc, HashMap::from([(node, old)]));
        assert!(matches!(
            loads.select(&doc, node, updated, updated, None, false, 0),
            Load::Deferred
        ));
        let new = loads.deferred()[&node];
        assert_ne!(old, new);
        assert!(!loads.is_current(&doc, node, old));

        loads.begin_pass(&doc, HashMap::from([(node, new)]));
        let Load::Start {
            navigation, url, ..
        } = loads.select(&doc, node, original, original, None, false, 0)
        else {
            panic!("the matching visibility update should release the navigation");
        };
        assert_eq!(navigation, new);
        assert_eq!(
            url.as_deref(),
            Some("https://example.test/updated/second.html")
        );
        loads.complete(node, navigation, true);
        assert_eq!(loads.take_completed(), vec![(node, new)]);
        loads.begin_pass(&doc, HashMap::new());
        assert!(matches!(
            loads.select(&doc, node, updated, updated, None, false, 0),
            Load::Start { .. }
        ));
        loads.complete(node, new, true);
        assert!(loads.take_completed().is_empty());
    }
}
