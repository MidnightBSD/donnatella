//! Viewport eligibility for lazy HTML image requests.

use std::collections::{HashMap, HashSet};

use donnatella_dom::{Document, NodeId};
use donnatella_render::{ImageViewport, SelectedImage};

use crate::{ImageRequest, JsEngine};

pub(crate) struct LazyImages {
    // Images parsed as lazy stay out of the initial window load even if a
    // script switches their loading attribute to eager during that phase.
    initially_lazy: HashMap<NodeId, String>,
    document_loaded: bool,
    visible_requests: HashMap<NodeId, String>,
    waiting: HashMap<NodeId, String>,
    auto_selections: HashMap<NodeId, AutoSelection>,
}

// Relevant inputs for a previously selected request. Loading itself controls
// when the request may begin and does not change these inputs.
#[derive(PartialEq)]
struct ImageInputs {
    attributes: [Option<String>; 7],
    picture: Vec<(NodeId, [Option<String>; 4])>,
}

impl ImageInputs {
    fn read(doc: &Document, node: NodeId) -> Self {
        let attributes = [
            "src",
            "srcset",
            "sizes",
            "crossorigin",
            "referrerpolicy",
            "width",
            "height",
        ]
        .map(|name| doc.get_attribute(node, name).map(str::to_owned));
        let picture = doc
            .parent(node)
            .filter(|&parent| doc.is_html_element(parent, "picture"))
            .into_iter()
            .flat_map(|parent| doc.children(parent))
            .copied()
            .take_while(|&child| child != node)
            .filter(|&child| doc.is_html_element(child, "source"))
            .map(|child| {
                (
                    child,
                    ["srcset", "sizes", "media", "type"]
                        .map(|name| doc.get_attribute(child, name).map(str::to_owned)),
                )
            })
            .collect();
        Self {
            attributes,
            picture,
        }
    }
}

struct AutoSelection {
    inputs: ImageInputs,
    source: SelectedImage,
    base: Option<donnatella_net::Url>,
    viewport: ImageViewport,
    held: bool,
}

fn wants_lazy_load(doc: &Document, node: NodeId) -> bool {
    doc.scripting_enabled
        && doc.is_html_element(node, "img")
        && doc
            .get_attribute(node, "loading")
            .is_some_and(|attr| attr.eq_ignore_ascii_case("lazy"))
}

impl LazyImages {
    /// Hiding or disconnecting an image is not a request mutation.
    /// Switching an already selected lazy request to eager resumes it.
    pub(crate) fn preserve_auto_selections(
        &mut self,
        doc: &Document,
        viewport: ImageViewport,
        sources: &mut HashMap<NodeId, SelectedImage>,
        requests: &HashMap<NodeId, ImageRequest>,
    ) {
        if self.auto_selections.is_empty()
            && !sources
                .keys()
                .any(|&node| donnatella_css::allows_auto_sizes(doc, node))
        {
            return;
        }
        let page_url = doc
            .url
            .as_deref()
            .and_then(|url| donnatella_net::Url::parse(url).ok());
        let base = donnatella_render::resolve_document_base(doc, page_url.as_ref());
        self.auto_selections.retain(|&node, selection| {
            if !doc.is_live_node(node) {
                return false;
            }
            let connected = doc.is_connected(node);
            let auto = donnatella_css::allows_auto_sizes(doc, node);
            if connected && auto {
                return false;
            }
            let inputs = ImageInputs::read(doc, node);
            let unchanged = inputs.attributes == selection.inputs.attributes
                && base == selection.base
                && viewport == selection.viewport
                && (!connected || inputs.picture == selection.inputs.picture);
            let had_request = self.waiting.get(&node) == Some(&selection.source.url)
                || requests
                    .get(&node)
                    .is_some_and(|request| request.url == selection.source.url);
            if unchanged && had_request {
                sources.insert(node, selection.source.clone());
                selection.held = true;
                return true;
            }
            false
        });
        for (&node, source) in sources.iter() {
            if donnatella_css::allows_auto_sizes(doc, node) {
                self.auto_selections
                    .entry(node)
                    .or_insert_with(|| AutoSelection {
                        inputs: ImageInputs::read(doc, node),
                        source: source.clone(),
                        base: base.clone(),
                        viewport,
                        held: false,
                    });
            }
        }
    }

    pub(crate) fn apply_held_selections(
        &self,
        doc: &Document,
        sources: &mut HashMap<NodeId, SelectedImage>,
    ) {
        sources.extend(
            self.auto_selections
                .iter()
                .filter_map(|(&node, selection)| {
                    (selection.held && doc.is_connected(node))
                        .then(|| (node, selection.source.clone()))
                }),
        );
    }

    pub(crate) fn filter_requests(
        &mut self,
        doc: &Document,
        sources: &mut HashMap<NodeId, SelectedImage>,
        requests: &HashMap<NodeId, ImageRequest>,
    ) {
        self.record_initial_requests(doc, sources);
        self.waiting
            .retain(|node, url| sources.get(node).is_some_and(|source| source.url == *url));
        let available: HashSet<_> = requests
            .iter()
            .filter(|&(node, request)| {
                request.natural_size.is_some()
                    && doc.is_live_node(*node)
                    && !doc.has_attribute(*node, "crossorigin")
            })
            .map(|(_, request)| request.url.as_str())
            .collect();
        sources.retain(|&node, source| {
            let reuse = !self.waiting.contains_key(&node)
                && !doc.has_attribute(node, "crossorigin")
                && available.contains(source.url.as_str());
            if !reuse && self.defers(doc, node, &source.url, requests.get(&node)) {
                self.waiting
                    .entry(node)
                    .or_insert_with(|| source.url.clone());
                return false;
            }
            self.waiting.remove(&node);
            true
        });
    }

    fn record_initial_requests(
        &mut self,
        doc: &Document,
        sources: &HashMap<NodeId, SelectedImage>,
    ) {
        if !self.document_loaded {
            self.initially_lazy
                .extend(sources.iter().filter_map(|(&node, source)| {
                    wants_lazy_load(doc, node).then(|| (node, source.url.clone()))
                }));
        }
    }

    fn defers(
        &self,
        doc: &Document,
        node: NodeId,
        url: &str,
        current: Option<&ImageRequest>,
    ) -> bool {
        if current.is_some_and(|request| request.url == url) {
            return false;
        }
        let lazy = wants_lazy_load(doc, node);
        if !self.document_loaded {
            return lazy
                || self
                    .initially_lazy
                    .get(&node)
                    .is_some_and(|initial| initial == url);
        }
        lazy && !self
            .visible_requests
            .get(&node)
            .is_some_and(|ready| ready == url)
    }
}

impl JsEngine {
    /// Start respecting lazy loading in a front end that can observe scroll
    /// positions. Static front ends can continue to load all selected images.
    pub fn enable_lazy_image_loading(&mut self, viewport: ImageViewport) {
        let doc = self.host.doc.borrow();
        let mut lazy = LazyImages {
            initially_lazy: HashMap::new(),
            document_loaded: false,
            visible_requests: HashMap::new(),
            waiting: HashMap::new(),
            auto_selections: HashMap::new(),
        };
        if doc
            .shadow_including_elements()
            .into_iter()
            .any(|node| wants_lazy_load(&doc, node))
        {
            lazy.record_initial_requests(
                &doc,
                &donnatella_render::select_image_sources(&doc, viewport),
            );
        }
        self.lazy_images = Some(lazy);
    }

    pub fn finish_initial_image_loading(&mut self) {
        if let Some(lazy) = &mut self.lazy_images {
            lazy.document_loaded = true;
            lazy.initially_lazy.clear();
        }
    }

    pub fn set_visible_lazy_images(&mut self, visible_requests: HashMap<NodeId, String>) {
        if let Some(lazy) = &mut self.lazy_images {
            lazy.visible_requests = visible_requests;
        }
    }

    /// Selected requests that are waiting for the viewport. Keeping these out
    /// of the completed request map preserves complete and natural dimensions.
    pub fn deferred_images(
        &self,
        doc: &Document,
        sources: &HashMap<NodeId, SelectedImage>,
    ) -> HashMap<NodeId, String> {
        let Some(lazy) = &self.lazy_images else {
            return HashMap::new();
        };
        let requests = self.host.image_requests.borrow();
        sources
            .iter()
            .filter_map(|(&node, source)| {
                lazy.defers(doc, node, &source.url, requests.get(&node))
                    .then(|| (node, source.url.clone()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn deferred_image_waits_for_eligibility_for_its_current_url() {
        let mut doc = donnatella_html::parse_document(
            "<img id=near loading=lazy src=near.png>             <img id=far loading=lazy src=old.png><img id=eager src=eager.png>",
        );
        doc.set_url(Some("https://example.test/".into()));
        let far = doc.get_element_by_id("far").unwrap();
        let viewport = ImageViewport {
            width: 800.0,
            height: Some(600.0),
            device_pixel_ratio: 1.0,
        };
        let mut engine = JsEngine::new(doc).unwrap();
        engine.enable_lazy_image_loading(viewport);
        engine
            .eval("document.getElementById('near').loading = 'eager'; \
                   const detached = new Image(); detached.loading = 'LAZY'; detached.src = 'detached.png';")
            .unwrap();

        let fetched = RefCell::new(HashSet::new());
        let load = |url: &str| {
            fetched.borrow_mut().insert(url.to_owned());
            None
        };
        let loaded = |name: &str| {
            fetched
                .borrow()
                .contains(&format!("https://example.test/{name}"))
        };
        engine.pump_image_tasks(viewport, &load).unwrap();
        assert!(loaded("eager.png"));
        assert!(!loaded("near.png"));
        assert!(!loaded("old.png"));
        assert!(!loaded("detached.png"));

        engine.finish_initial_image_loading();
        engine
            .eval("document.getElementById('far').src = 'new.png'")
            .unwrap();
        engine.set_visible_lazy_images(HashMap::from([(
            far,
            "https://example.test/old.png".into(),
        )]));
        engine.pump_image_tasks(viewport, &load).unwrap();
        assert!(loaded("near.png"));
        assert!(!loaded("old.png") && !loaded("new.png"));
        assert_eq!(
            engine
                .eval("document.getElementById('far').complete")
                .unwrap()
                .as_boolean(),
            Some(false)
        );

        engine.set_visible_lazy_images(HashMap::from([(
            far,
            "https://example.test/new.png".into(),
        )]));
        engine.pump_image_tasks(viewport, &load).unwrap();
        engine.set_visible_lazy_images(HashMap::new());
        engine.pump_image_tasks(viewport, &load).unwrap();
        assert!(loaded("new.png") && !loaded("old.png"));
        assert_eq!(
            engine
                .eval("document.getElementById('far').complete")
                .unwrap()
                .as_boolean(),
            Some(true)
        );
    }

    #[test]
    fn a_new_lazy_request_can_reuse_pixels_without_resuming_an_existing_one() {
        let doc = donnatella_html::parse_document(
            "<img id=first loading=lazy src=sample.png><img id=second loading=lazy src=sample.png>             <img id=eager src=sample.png>",
        );
        let first = doc.get_element_by_id("first").unwrap();
        let second = doc.get_element_by_id("second").unwrap();
        let eager = doc.get_element_by_id("eager").unwrap();
        let mut lazy = LazyImages {
            initially_lazy: HashMap::new(),
            document_loaded: true,
            visible_requests: HashMap::new(),
            waiting: HashMap::new(),
            auto_selections: HashMap::new(),
        };
        let candidate = SelectedImage {
            url: "sample.png".into(),
            density: 1.0,
        };
        let mut original = HashMap::from([(first, candidate.clone())]);
        lazy.filter_requests(&doc, &mut original, &HashMap::new());
        assert!(original.is_empty());

        let available = HashMap::from([(
            eager,
            ImageRequest {
                url: candidate.url.clone(),
                natural_size: Some((10, 10)),
                bitmap: None,
                origin_clean: false,
            },
        )]);
        let mut candidates = HashMap::from([(first, candidate.clone()), (second, candidate)]);
        lazy.filter_requests(&doc, &mut candidates, &available);
        assert!(!candidates.contains_key(&first) && candidates.contains_key(&second));
    }

    #[test]
    fn auto_image_resumes_the_pending_width_but_reselects_after_a_source_change() {
        let doc = donnatella_html::parse_document(
            "<img id=photo loading=lazy sizes='auto, 800px' width=20 srcset='small.png 50w, large.png 800w'>",
        );
        let viewport = ImageViewport {
            width: 800.0,
            height: Some(600.0),
            device_pixel_ratio: 1.0,
        };
        let mut engine = JsEngine::new(doc).unwrap();
        engine.enable_lazy_image_loading(viewport);
        engine.finish_initial_image_loading();
        let fetched = RefCell::new(Vec::new());
        let load = |url: &str| {
            fetched.borrow_mut().push(url.to_owned());
            None
        };
        engine.pump_image_tasks(viewport, &load).unwrap();
        engine
            .eval(concat!(
                "const photo = document.getElementById('photo');",
                "photo.style.display = 'none';",
                "photo.srcset = 'hidden-small.png 50w, hidden-large.png 800w';"
            ))
            .unwrap();
        engine.pump_image_tasks(viewport, &load).unwrap();
        assert!(fetched.borrow().is_empty());

        engine.eval("photo.removeAttribute('loading')").unwrap();
        engine.pump_image_tasks(viewport, &load).unwrap();
        let resumed = fetched.take();
        assert!(!resumed.is_empty());
        assert!(
            resumed.iter().all(|url| url == "hidden-small.png"),
            "{resumed:?}"
        );

        engine
            .eval("photo.srcset = 'next-small.png 50w, next-large.png 800w'")
            .unwrap();
        engine.pump_image_tasks(viewport, &load).unwrap();
        let reselected = fetched.take();
        assert!(!reselected.is_empty());
        assert!(
            reselected.iter().all(|url| url == "next-large.png"),
            "{reselected:?}"
        );
    }
}
