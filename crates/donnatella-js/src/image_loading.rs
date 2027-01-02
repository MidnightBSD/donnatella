//! HTML image requests, including lazy eligibility and preload links.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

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
    fn has_source(&self) -> bool {
        let nonempty = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.trim().is_empty());
        self.attributes[..2].iter().any(nonempty)
            || self.picture.iter().any(|(_, attributes)| nonempty(&attributes[0]))
    }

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

/// An authored image source can fail selection before it has a fetchable
/// URL. Include those completions in the image task queue without passing
/// them to a frontend loader or treating unconfigured images as failures.
pub(crate) fn broken_image_requests(
    doc: &Document,
    viewport: ImageViewport,
    script_images: &[NodeId],
    auto_sizes: &HashMap<NodeId, donnatella_render::ImageSourceSize>,
    selected: &HashMap<NodeId, SelectedImage>,
) -> HashMap<NodeId, ImageRequest> {
    doc.shadow_including_elements().into_iter()
        .chain(script_images.iter().copied())
        .filter(|&node| {
            doc.is_html_element(node, "img") && !doc.in_dormant_object_declaration(node)
                && !selected.contains_key(&node) && (doc.is_connected(node) || !wants_lazy_load(doc, node))
        })
        .filter_map(|node| {
            let source = donnatella_css::select_image_candidate_with_size(
                doc, node, viewport, auto_sizes.get(&node).copied(),
            ).map(|(url, _)| url).or_else(|| {
                (doc.has_attribute(node, "src") || doc.get_attribute(node, "srcset")
                    .is_some_and(|srcset| !srcset.trim().is_empty())).then_some("")
            })?;
            Some((node, ImageRequest {
                options: Default::default(),
                url: source.to_owned(), natural_size: None, bitmap: None, origin_clean: false,
            }))
        })
        .collect()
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
            })
            .map(|(_, request)| (request.url.as_str(), request.options))
            .collect();
        sources.retain(|&node, source| {
            let reuse = !self.waiting.contains_key(&node)
                && available.contains(&(source.url.as_str(), source.options));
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
        if self
            .visible_requests
            .get(&node)
            .is_some_and(|ready| ready == url)
        {
            return false;
        }
        wants_lazy_load(doc, node)
            || !self.document_loaded
                && self
                    .initially_lazy
                    .get(&node)
                    .is_some_and(|initial| initial == url)
    }
}

impl JsEngine {
    pub(crate) fn pump_image_preloads(
        &mut self,
        viewport: ImageViewport,
        load: &dyn Fn(&str, donnatella_render::ImageRequestOptions) -> Option<donnatella_render::DecodedImageResource>,
    ) -> crate::JsResult<usize> {
        if !self.host.has_browsing_context.get() || self.host.retired.get() {
            return Ok(0);
        }
        let candidates = donnatella_render::image_preloads(&self.host.doc.borrow(), viewport);
        let allow_file = self.host.allow_local_files.get();
        let active: HashSet<_> = candidates.iter().map(|&(node, _)| node).collect();
        self.host.completed_image_preloads.borrow_mut().retain(|node, _| active.contains(node));

        let mut completed = 0;
        for (node, request) in candidates {
            if !allow_file && crate::is_file_url(&request.0) {
                continue;
            }
            if self.host.completed_image_preloads.borrow().get(&node) == Some(&request)
                || donnatella_render::image_preload_request(&self.host.doc.borrow(), node, viewport).as_ref() != Some(&request)
            {
                continue;
            }
            let success = load(&request.0, request.1).is_some();
            self.host.completed_image_preloads.borrow_mut().insert(node, request);
            self.dispatch_ui_event(node, crate::UiEvent {
                kind: if success { "load" } else { "error" },
                bubbles: false,
                cancelable: false,
            })?;
            completed += 1;
        }
        Ok(completed)
    }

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
            options: Default::default(),
            url: "sample.png".into(),
            density: 1.0,
        };
        let mut original = HashMap::from([(first, candidate.clone())]);
        lazy.filter_requests(&doc, &mut original, &HashMap::new());
        assert!(original.is_empty());

        let available = HashMap::from([(
            eager,
            ImageRequest {
                options: Default::default(),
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

#[derive(PartialEq, Eq)]
enum DecodeSelection {
    Pending,
    Selected(String),
    Missing,
    Changed,
}

/// A queued decode retains configured image inputs even before its
/// microtask runs, since the loader selects from the latest DOM snapshot.
#[derive(boa_engine::gc::Trace, boa_engine::gc::Finalize)]
pub(crate) struct DecodeTask {
    #[unsafe_ignore_trace]
    node: NodeId,
    #[unsafe_ignore_trace]
    request: Option<(ImageInputs, String)>,
    #[unsafe_ignore_trace]
    checkpoint: Option<Rc<()>>,
    #[unsafe_ignore_trace]
    selection: DecodeSelection,
    resolver: boa_engine::builtins::promise::ResolvingFunctions,
}

impl DecodeTask {
    fn matches_request(&self, doc: &Document, base: &str) -> bool {
        doc.is_live_node(self.node) && self.request.as_ref().is_none_or(|(inputs, captured_base)| {
            captured_base == base && *inputs == ImageInputs::read(doc, self.node)
        })
    }
}

/// Track superseded inputs even when script changes them back before the
/// next image task. Reassigning the same input leaves the decode intact.
pub(crate) fn invalidate_decodes(host: &crate::DomHost, doc: &Document, node: NodeId) {
    let mut decodes = host.image_decodes.borrow_mut();
    if decodes.is_empty() {
        return;
    }
    let picture = doc.is_html_element(node, "source").then(|| doc.parent(node)).flatten()
        .filter(|&parent| doc.is_html_element(parent, "picture"));
    let base = decode_base(doc);
    for task in decodes.iter_mut().filter(|task| {
        task.node == node || picture.is_some_and(|picture| {
            doc.is_live_node(task.node) && doc.parent(task.node) == Some(picture)
        })
    }) {
        if !task.matches_request(doc, &base) {
            task.selection = DecodeSelection::Changed;
        }
    }
}

pub(crate) fn decode(
    _: &boa_engine::JsValue,
    _: &[boa_engine::JsValue],
    cap: &crate::bindings::ElCap,
    ctx: &mut boa_engine::Context,
) -> boa_engine::JsResult<boa_engine::JsValue> {
    let cap = cap.current();
    let image = cap.capture();
    let host = cap.host.clone();
    let node = cap.node;
    let checkpoint = Rc::new(());
    let request = {
        let doc = host.doc.borrow();
        let inputs = ImageInputs::read(&doc, node);
        inputs.has_source().then(|| (inputs, decode_base(&doc)))
    };
    let (promise, resolver) = boa_engine::object::builtins::JsPromise::new_pending(ctx);
    host.image_decodes.borrow_mut().push(DecodeTask {
        node, request, checkpoint: Some(checkpoint.clone()), selection: DecodeSelection::Pending, resolver,
    });
    ctx.enqueue_job(boa_engine::job::PromiseJob::with_realm(move |ctx| {
        let cap = image.resolved();
        let resolver = {
            let mut decodes = host.image_decodes.borrow_mut();
            let Some(index) = decodes.iter().position(|task| {
                task.checkpoint.as_ref().is_some_and(|waiting| Rc::ptr_eq(waiting, &checkpoint))
            }) else { return Ok(boa_engine::JsValue::undefined()) };
            let doc = host.doc.borrow();
            let active = Rc::ptr_eq(&cap.host, &host) && cap.node == node
                && crate::bindings::document_global(&host).is_some() && doc.is_live_node(node);
            let task = &mut decodes[index];
            if active {
                let base = decode_base(&doc);
                if !task.matches_request(&doc, &base) {
                    task.selection = DecodeSelection::Changed;
                }
                let broken = task.selection != DecodeSelection::Changed && host.image_requests.borrow()
                    .get(&node).is_some_and(|request| request.bitmap.is_none());
                if !broken {
                    task.request.get_or_insert_with(|| (ImageInputs::read(&doc, node), base));
                    task.checkpoint = None;
                    host.script_images.borrow_mut().insert(node);
                    host.mark_dirty();
                    return Ok(boa_engine::JsValue::undefined());
                }
            }
            let resolver = decodes[index].resolver.clone();
            decodes.remove(index);
            resolver
        };
        reject_decode(&resolver, ctx)?;
        Ok(boa_engine::JsValue::undefined())
    }, ctx.realm().clone()).into());
    Ok(promise.into())
}

fn reject_decode(
    resolver: &boa_engine::builtins::promise::ResolvingFunctions,
    ctx: &mut boa_engine::Context,
) -> boa_engine::JsResult<()> {
    let error = crate::dom_exception::new_error("EncodingError", "The image could not be decoded", ctx).into_opaque(ctx)?;
    resolver.reject.call(&boa_engine::JsValue::undefined(), &[error], ctx)?;
    Ok(())
}

pub(crate) fn prepare_decodes(
    host: &crate::DomHost,
    selected: &HashMap<NodeId, SelectedImage>,
) {
    for task in host.image_decodes.borrow_mut().iter_mut().filter(|task| task.checkpoint.is_none()) {
        let url = selected.get(&task.node).map(|source| &source.url);
        match &task.selection {
            DecodeSelection::Pending => {
                task.selection = url.cloned().map_or(DecodeSelection::Missing, DecodeSelection::Selected);
            }
            DecodeSelection::Selected(initial) if Some(initial) != url => {
                task.selection = DecodeSelection::Changed;
            }
            _ => {}
        }
    }
}

pub(crate) fn settle_decodes(host: &crate::DomHost, ctx: &mut boa_engine::Context) -> boa_engine::JsResult<usize> {
    let mut done = Vec::new();
    {
        let doc = host.doc.borrow();
        let requests = host.image_requests.borrow();
        let mut decodes = host.image_decodes.borrow_mut();
        let base = (!decodes.is_empty()).then(|| decode_base(&doc));
        let active = !decodes.is_empty() && crate::bindings::document_global(host).is_some();
        decodes.retain(|task| {
            if task.checkpoint.is_some() {
                return true;
            }
            let result = match &task.selection {
                _ if !active => Some(false),
                DecodeSelection::Pending => return true,
                DecodeSelection::Selected(url)
                    if base.as_deref().is_some_and(|base| task.matches_request(&doc, base)) =>
                {
                    requests.get(&task.node).and_then(|request| {
                        (request.url == *url).then_some(request.bitmap.is_some())
                    })
                }
                _ => Some(false),
            };
            if let Some(success) = result {
                done.push((task.resolver.clone(), success));
                false
            } else {
                true
            }
        });
    }
    let count = done.len();
    for (resolver, success) in done {
        if success {
            resolver.resolve.call(&boa_engine::JsValue::undefined(), &[], ctx)?;
        } else {
            reject_decode(&resolver, ctx)?;
        }
    }
    Ok(count)
}

fn decode_base(doc: &Document) -> String {
    let url = doc.url.as_deref().and_then(|value| donnatella_net::Url::parse(value).ok());
    donnatella_render::resolve_document_base(doc, url.as_ref()).map_or_else(String::new, |value| value.to_string())
}

#[cfg(test)]
mod decode_tests {
    use super::*;
    use boa_engine::builtins::promise::PromiseState;
    use boa_engine::object::builtins::JsPromise;

    #[test]
    fn decode_waits_for_selection_and_rejects_broken_or_replaced_requests() {
        let doc = donnatella_html::parse_document("<img id=a><img id=b src='data:image/png,broken'>");
        let a = doc.get_element_by_id("a").unwrap();
        let b = doc.get_element_by_id("b").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let queue = |engine: &mut JsEngine, node| {
            let cap = crate::bindings::ElCap::new(engine.host.clone(), node);
            let value = decode(&boa_engine::JsValue::undefined(), &[], &cap, &mut engine.ctx).unwrap();
            JsPromise::from_object(value.as_object().unwrap().clone()).unwrap()
        };
        let success = queue(&mut engine, a);
        let broken = queue(&mut engine, b);
        let image = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        engine.host.doc.borrow_mut().set_attribute(a, "src", image);
        let viewport = ImageViewport { width: 800.0, height: Some(600.0), device_pixel_ratio: 1.0 };
        let client = donnatella_net::Client::default();
        engine.pump_image_tasks(viewport, &|url| donnatella_render::fetch_decoded_image(&client, url, false)).unwrap();
        assert!(matches!(success.state(), PromiseState::Fulfilled(_)));
        assert!(matches!(broken.state(), PromiseState::Rejected(_)));

        let changed = queue(&mut engine, a);
        engine.ctx.run_jobs().unwrap();
        let sources = donnatella_render::select_image_sources(&engine.host.doc.borrow(), viewport);
        prepare_decodes(&engine.host, &sources);
        engine.host.doc.borrow_mut().set_attribute(a, "src", "other.png");
        settle_decodes(&engine.host, &mut engine.ctx).unwrap();
        assert!(matches!(changed.state(), PromiseState::Rejected(_)));
    }

    #[test]
    fn decode_rejects_superseded_src_srcset_and_picture_requests() {
        let mut engine = JsEngine::new(donnatella_html::parse_document("<body>")).unwrap();
        let image = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let viewport = ImageViewport { width: 800.0, height: Some(600.0), device_pixel_ratio: 1.0 };
        let client = donnatella_net::Client::default();
        // The image request being decoded can be replaced and restored
        // without the loader observing the intervening URL.
        for (element, attribute) in [
            ("var img = new Image(), owner = img;", "src"),
            ("var img = new Image(), owner = img;", "srcset"),
            (concat!(
                "var img = new Image(), owner = document.createElement('source');",
                "var picture = document.createElement('picture');",
                "picture.appendChild(owner); picture.appendChild(img);",
            ), "srcset"),
        ] {
            let promises = engine.eval(&format!(r#"
                (() => {{
                    {element}
                    owner.{attribute} = {image:?};
                    var first = img.decode();
                    owner.{attribute} = 'replacement.png';
                    owner.{attribute} = {image:?};
                    return [first, img.decode()];
                }})()
            "#)).unwrap().as_object().unwrap();
            let promise = |index: u32, engine: &mut JsEngine| {
                let object = promises.get(index, &mut engine.ctx).unwrap().as_object().unwrap();
                JsPromise::from_object(object).unwrap()
            };
            let first = promise(0, &mut engine);
            let second = promise(1, &mut engine);
            assert!(matches!(first.state(), PromiseState::Pending));
            assert!(matches!(second.state(), PromiseState::Pending));
            engine.pump_image_tasks(viewport, &|url| {
                donnatella_render::fetch_decoded_image(&client, url, false)
            }).unwrap();
            assert!(matches!(first.state(), PromiseState::Rejected(_)), "{attribute}");
            assert!(matches!(second.state(), PromiseState::Fulfilled(_)), "{attribute}");
        }
    }

    #[test]
    fn decode_observes_frame_removal_before_the_browser_retires_its_realm() {
        let mut doc = donnatella_html::parse_document("<iframe id=child></iframe>");
        doc.url = Some("https://example.test/parent".into());
        let node = doc.get_element_by_id("child").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        // Keep the committed realm alive to emulate a browser snapshot that
        // still owns it between a DOM mutation and the next render.
        let mut child = engine.take_initial_frame(node, 0).unwrap().unwrap().document;
        engine.set_iframe_document(node, Some(&child));

        let promise = |engine: &mut JsEngine, script| {
            let value = engine.eval(script).unwrap();
            JsPromise::from_object(value.as_object().unwrap()).unwrap()
        };
        let waiting = promise(&mut engine, r#"
            const frame = document.getElementById('child');
            const img = frame.contentDocument.createElement('img');
            img.src = 'data:image/png,broken';
            img.decode();
        "#);
        engine.pump_jobs().unwrap();
        assert!(matches!(waiting.state(), PromiseState::Pending));
        let removed_before_checkpoint = promise(&mut engine, "const pending = img.decode(); frame.remove(); pending");
        let removed_before_call = promise(&mut engine, "img.decode()");
        engine.pump_jobs().unwrap();
        assert!(matches!(removed_before_checkpoint.state(), PromiseState::Rejected(_)));
        assert!(matches!(removed_before_call.state(), PromiseState::Rejected(_)));
        assert!(matches!(waiting.state(), PromiseState::Pending));

        engine.with_document(&mut child, |engine| {
            settle_decodes(&engine.host, &mut engine.ctx).unwrap();
        });
        assert!(matches!(waiting.state(), PromiseState::Rejected(_)));
    }

}
