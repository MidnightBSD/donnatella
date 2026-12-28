//! Layout measurements for scripts: `offsetWidth`, `getBoundingClientRect`
//! and friends. The page is laid out when a script asks, and the result is
//! reused until the DOM changes.

use crate::host::{DomHost, Loader};
use donnatella_dom::{Document, NodeId};
use donnatella_layout::box_tree::{BoxKind, BoxNode, BoxTree, Display, Position};
use donnatella_render::{ImageViewport, StylesheetResource};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

type StylesheetLoader = Rc<dyn Fn(&str) -> Option<StylesheetResource>>;
use std::time::{Duration, Instant};

/// Once a page has spent this long on script-driven layouts, scripts keep
/// seeing the last result, so a read/write loop cannot stall the page.
const LAYOUT_BUDGET: Duration = Duration::from_secs(2);

/// One element's border box in document coordinates. Edges are ordered top,
/// right, bottom, left.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ElementBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub margin: [f64; 4],
    pub padding: [f64; 4],
    pub border: [f64; 4],
    /// `None` for inline elements, which have no box of their own.
    pub display: Option<Display>,
    pub positioned: bool,
    pub unscrolled: [f64; 2],
}

impl ElementBox {
    pub fn content_width(&self) -> f64 {
        (self.width - self.padding[1] - self.padding[3] - self.border[1] - self.border[3]).max(0.0)
    }

    pub fn content_height(&self) -> f64 {
        (self.height - self.padding[0] - self.padding[2] - self.border[0] - self.border[2]).max(0.0)
    }

    fn union(&mut self, other: &ElementBox) {
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        self.x = self.x.min(other.x);
        self.y = self.y.min(other.y);
        self.width = right - self.x;
        self.height = bottom - self.y;
    }
}

pub(crate) type Boxes = Rc<HashMap<NodeId, ElementBox>>;

pub(crate) struct Geometry {
    pub width: f64,
    pub height: f64,
    metrics: Option<donnatella_render::PangoMetrics>,
    stylesheet_loader: Option<StylesheetLoader>,
    /// Original stylesheet responses, reused when viewport or sheet state changes.
    sheets: RefCell<HashMap<String, Option<StylesheetResource>>>,
    cache: Option<Boxes>,
    embed_sizes: HashMap<NodeId, (u64, (u32, u32))>,
    styles: BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    spent: Duration,
    pub(crate) element_scroll: HashMap<NodeId, [f64; 2]>,
    pub(crate) scrollports: HashMap<NodeId, donnatella_layout::Scrollport>,
    pub(crate) viewport_scroll: [f64; 2],
    pub(crate) viewport_limit: [f64; 2],
    pub(crate) requested_viewport: Option<crate::scroll::ViewportScroll>,
    pub(crate) scroll_revision: u64,
    pub(crate) scroll_events: std::collections::BTreeSet<NodeId>,
}

impl Default for Geometry {
    fn default() -> Self {
        Geometry {
            width: 800.0,
            height: 600.0,
            metrics: None,
            stylesheet_loader: None,
            sheets: RefCell::default(),
            cache: None,
            embed_sizes: HashMap::new(),
            styles: BTreeMap::new(),
            spent: Duration::ZERO,
            element_scroll: HashMap::new(),
            scrollports: HashMap::new(),
            viewport_scroll: [0.0; 2],
            viewport_limit: [0.0; 2],
            requested_viewport: None,
            scroll_revision: 0,
            scroll_events: Default::default(),
        }
    }
}

impl Geometry {
    /// Scrolling changes visual coordinates without invalidating style or
    /// the unscrolled layout used by offset geometry.
    pub(crate) fn move_cached_descendants(&mut self, doc: &Document, node: NodeId, delta: [f64; 2]) {
        let Some(cache) = &mut self.cache else { return };
        let boxes = Rc::make_mut(cache);
        let mut pending = doc.flat_children(node).into_owned();
        while let Some(node) = pending.pop() {
            if let Some(rect) = boxes.get_mut(&node) {
                rect.x -= delta[0];
                rect.y -= delta[1];
            }
            pending.extend_from_slice(&doc.flat_children(node));
        }
    }
}

impl crate::JsEngine {
    /// Install intrinsic sizes from the browser's current embed responses.
    pub fn set_embed_intrinsic_sizes(&self, sizes: HashMap<NodeId, (u64, (u32, u32))>) {
        let mut geometry = self.host.geometry.borrow_mut();
        if geometry.embed_sizes != sizes {
            geometry.embed_sizes = sizes;
            geometry.cache = None;
        }
    }

    pub fn set_stylesheet_loader(&self, loader: Loader) {
        self.set_stylesheet_resource_loader(Rc::new(move |url| {
            let bytes = loader(url)?;
            Some(StylesheetResource {
                origin_clean: false,
                text: String::from_utf8_lossy(&bytes).into_owned(),
            })
        }));
    }

    pub fn set_stylesheet_resource_loader(&self, loader: StylesheetLoader) {
        let allow_files = self.host.allow_local_files.get();
        let mut geometry = self.host.geometry.borrow_mut();
        geometry.stylesheet_loader = Some(Rc::new(move |url| {
            if !allow_files && crate::is_file_url(url) {
                return None;
            }
            loader(url)
        }));
        geometry.sheets.get_mut().clear();
        geometry.cache = None;
    }

    /// Deliver the load result of each current author sheet at a document task
    /// checkpoint. Handlers may replace or detach other sheets in the batch.
    pub fn pump_stylesheet_tasks(&mut self) -> boa_engine::JsResult<()> {
        self.host.doc.borrow_mut().start_stylesheet_associations();
        for _ in 0..50 {
            let sheets = donnatella_render::author_sheets(&self.host.doc.borrow());
            let active: std::collections::HashSet<_> = sheets.iter().map(|(node, _)| *node).collect();
            self.completed_stylesheets.retain(|node, _| active.contains(node));
            let mut fired = false;
            for (node, sheet) in sheets {
                if self.completed_stylesheets.get(&node) == Some(&sheet)
                    || donnatella_render::author_sheet(&self.host.doc.borrow(), node).as_ref() != Some(&sheet)
                {
                    continue;
                }
                let success = {
                    let geometry = self.host.geometry.borrow();
                    let success = sheet.load(&|url| self.host.load_stylesheet(&geometry, url)).1;
                    self.host.record_stylesheet_association(node, &sheet, &geometry);
                    success
                };
                self.completed_stylesheets.insert(node, sheet);
                let event = crate::UiEvent {
                    kind: if success { "load" } else { "error" },
                    bubbles: false,
                    cancelable: false,
                };
                self.dispatch_ui_event(node, event)?;
                fired = true;
            }
            if !fired {
                break;
            }
        }
        Ok(())
    }

    /// Use the same resource cache for the rendered page and script measurements.
    pub fn author_stylesheets(&self, document: &Document, viewport: ImageViewport) -> String {
        self.host.stylesheets(document, &self.host.geometry.borrow(), viewport)
    }
}

impl DomHost {
    /// Set the viewport that script measurements are made against.
    pub fn set_viewport(&self, width: f64, height: Option<f64>) {
        let mut geometry = self.geometry.borrow_mut();
        let height = height.unwrap_or(600.0);
        // Every render reports the viewport; keep the measurements unless
        // it or the document changed since they were taken.
        if [geometry.width, geometry.height] == [width, height] && !self.layout_stale.get() {
            return;
        }
        geometry.width = width;
        geometry.height = height;
        geometry.cache = None;
    }

    pub(crate) fn viewport(&self) -> (f64, f64) {
        let geometry = self.geometry.borrow();
        (geometry.width, geometry.height)
    }

    pub(crate) fn element_boxes(&self) -> Boxes {
        let mut geometry = self.geometry.borrow_mut();
        let stale = self.layout_stale.replace(false);
        if let Some(cache) = &geometry.cache {
            if !stale || geometry.spent >= LAYOUT_BUDGET {
                return cache.clone();
            }
        }
        let started = Instant::now();
        let boxes = Rc::new(self.measure(&mut geometry));
        geometry.spent += started.elapsed();
        geometry.cache = Some(boxes.clone());
        boxes
    }

    pub(crate) fn focus_styles(&self, doc: &Document) -> BTreeMap<NodeId, donnatella_css::ComputedStyle> {
        let geometry = self.geometry.borrow();
        let viewport = ImageViewport {
            width: geometry.width,
            height: Some(geometry.height),
            device_pixel_ratio: 1.0,
        };
        let css = self.stylesheets(doc, &geometry, viewport);
        donnatella_layout::style_document_full_vh(doc, &css, Some(viewport.width), viewport.height).0
    }

    pub(crate) fn computed_cascaded_value(&self, node: NodeId, name: &str, initial: &str) -> Option<String> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&node)?;
        Some(style.get(name).unwrap_or(initial).to_owned())
    }

    pub(crate) fn physical_box_property(&self, node: NodeId, name: &str) -> Option<&'static str> {
        self.element_boxes();
        self.geometry.borrow().styles.get(&node)?.physical_box_property(name)
    }

    pub(crate) fn computed_size_limit(&self, node: NodeId, name: &str) -> Option<String> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&node)?;
        let initial = if name.starts_with("min-") { "0px" } else { "none" };
        let value = style.get(name).unwrap_or(initial);
        if let Some(length) = donnatella_css::parse_length_raw(&donnatella_css::Tokenizer::tokenize(value)) {
            if !matches!(length, donnatella_css::Length::Auto | donnatella_css::Length::Percent(_)) {
                let font_size = |style: &donnatella_css::ComputedStyle| {
                    style.get("font-size").and_then(|size| size.strip_suffix("px"))
                        .and_then(|size| size.parse().ok()).unwrap_or(16.0)
                };
                let root_size = self.doc.borrow().document_element()
                    .and_then(|root| geometry.styles.get(&root)).map_or(16.0, font_size);
                return Some(format!("{}px", length.to_px(font_size(style), root_size, None)));
            }
        }
        Some(value.into())
    }

    pub(crate) fn computed_color(&self, node: NodeId) -> Option<String> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&node)?;
        let tokens = style.get("color").map(donnatella_css::Tokenizer::tokenize).unwrap_or_default();
        if let Some(relative) = donnatella_css::computed_relative_rgb(&tokens) {
            return Some(relative);
        }
        let color = donnatella_css::parse_color(&tokens)
            .unwrap_or(donnatella_css::Color::BLACK);
        let donnatella_css::Color { r, g, b, a } = color;
        Some(if a == 1.0 {
            format!("rgb({r}, {g}, {b})")
        } else {
            format!("rgba({r}, {g}, {b}, {a})")
        })
    }

    /// The computed `transform` value for `getComputedStyle`: per spec the
    /// resolved matrix string (`matrix(a, b, c, d, e, f)`), or `none`.
    /// em lengths resolve against the default font size (the computed font
    /// is not threaded through here).
    pub(crate) fn computed_transform_value(&self, node: NodeId) -> Option<String> {
        let boxes = self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&node)?;
        let b = boxes.get(&node)?;
        let props = donnatella_layout::box_tree::resolve_props(
            style,
            &donnatella_css::FontSpec::default(),
            donnatella_css::Color::BLACK,
        );
        let fmt = |v: f64| -> String {
            let rounded = (v * 1000.0).round() / 1000.0;
            if rounded == rounded.trunc() {
                format!("{}", rounded as i64)
            } else {
                format!("{rounded}")
            }
        };
        match donnatella_layout::box_tree::transform_matrix(&props, b.x, b.y, b.width, b.height) {
            Some(m) => Some(format!(
                "matrix({}, {}, {}, {}, {}, {})",
                fmt(m[0]),
                fmt(m[1]),
                fmt(m[2]),
                fmt(m[3]),
                fmt(m[4]),
                fmt(m[5])
            )),
            None => Some("none".to_string()),
        }
    }

    fn measure(&self, geometry: &mut Geometry) -> HashMap<NodeId, ElementBox> {
        let doc = self.doc.borrow();
        let viewport = ImageViewport {
            width: geometry.width,
            height: Some(geometry.height),
            device_pixel_ratio: 1.0,
        };
        let css = self.stylesheets(&doc, geometry, viewport);
        let selected = donnatella_render::select_image_sources(&doc, viewport);
        let requests = self.image_requests.borrow();
        let mut sizes: HashMap<_, _> = requests.iter()
            .filter_map(|(&node, request)| Some((node, request.natural_size?)))
            .collect();
        let unavailable = doc.shadow_including_elements().into_iter().filter(|&node| {
            (doc.is_html_element(node, "img") || doc.is_input_type(node, "image"))
                && requests.get(&node).map_or_else(|| !selected.contains_key(&node), |request| request.natural_size.is_none())
        }).collect();
        for node in selected.keys().copied().filter(|&node| doc.is_html_element(node, "img")) {
            if !requests.contains_key(&node) {
                sizes.insert(node, (0, 0));
            }
        }
        drop(requests);
        sizes.extend(geometry.embed_sizes.iter().filter_map(|(&node, &(revision, size))| {
            (doc.is_live_node(node) && doc.is_html_element(node, "embed")
                && doc.embed_resource_revision(node) == revision).then_some((node, size))
        }));
        let width = geometry.width;
        let height = geometry.height;
        let metrics = geometry.metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let page = donnatella_layout::style_page(&doc, &css, Some(width), Some(height));
        let (mut tree, _) = donnatella_render::layout_styled_page(
            &doc,
            &page,
            width,
            Some(height),
            metrics,
            &sizes,
            &unavailable,
            &HashSet::new(),
            &HashSet::new(),
            &|_| None,
        );
        let mut boxes = element_boxes(&doc, &tree);
        geometry.scrollports = donnatella_layout::apply_scroll_offsets(&mut tree, &geometry.element_scroll);
        geometry.element_scroll = geometry.scrollports.iter().filter_map(|(&node, port)| {
            (port.offset != [0.0; 2]).then_some((node, port.offset))
        }).collect();
        geometry.viewport_limit = [
            (donnatella_render::content_width(&tree) - width).max(0.0),
            (donnatella_render::content_height(&tree) - height).max(0.0),
        ];
        if !geometry.element_scroll.is_empty() {
            let mut visual = element_boxes(&doc, &tree);
            for (&id, rect) in &mut visual {
                if let Some(original) = boxes.get(&id) {
                    rect.unscrolled = [original.x, original.y];
                }
            }
            boxes = visual;
        }
        geometry.styles = page.elements;
        boxes
    }

    /// The document's author CSS: `<style>` elements and linked sheets.
    fn stylesheets(&self, doc: &Document, geometry: &Geometry, viewport: ImageViewport) -> String {
        donnatella_render::collect_author_css(doc, viewport, &|url| self.load_stylesheet(geometry, url))
    }

    pub(crate) fn load_preceding_stylesheets(&self, before: Option<NodeId>) {
        self.doc.borrow_mut().start_stylesheet_associations();
        let sheets = donnatella_render::author_sheets_before(&self.doc.borrow(), before);
        let geometry = self.geometry.borrow();
        for (node, sheet) in sheets {
            sheet.load(&|url| self.load_stylesheet(&geometry, url));
            self.record_stylesheet_association(node, &sheet, &geometry);
        }
    }

    pub(crate) fn associate_preferred_stylesheets(&self, initial_only: bool) {
        if !self.doc.borrow_mut().start_stylesheet_associations() && initial_only {
            return;
        }
        let doc = self.doc.borrow();
        if doc.preferred_stylesheet_set().is_some() {
            return;
        }
        let geometry = self.geometry.borrow();
        for (node, sheet) in donnatella_render::author_sheets(&doc) {
            let title = donnatella_render::preferred_stylesheet_candidate(&doc, node, &sheet, &|url| {
                self.load_stylesheet(&geometry, url).is_some()
            });
            if title.is_some_and(|title| doc.record_preferred_stylesheet(title)) {
                self.mark_dirty();
                break;
            }
        }
    }

    fn record_stylesheet_association(&self, node: NodeId, sheet: &donnatella_render::AuthorSheet, geometry: &Geometry) {
        let doc = self.doc.borrow();
        if doc.preferred_stylesheet_set().is_none() {
            let title = donnatella_render::preferred_stylesheet_candidate(&doc, node, sheet, &|url| {
                geometry.sheets.borrow().get(url).is_some_and(Option::is_some)
            });
            if title.is_some_and(|title| doc.record_preferred_stylesheet(title)) {
                self.mark_dirty();
            }
        }
    }

    pub(crate) fn cached_stylesheet_resource(&self, url: &str) -> Option<StylesheetResource> {
        self.geometry.borrow().sheets.borrow().get(url)?.clone()
    }

    fn load_stylesheet(&self, geometry: &Geometry, url: &str) -> Option<String> {
        geometry.sheets.borrow_mut().entry(url.to_owned()).or_insert_with(|| {
            if let Some(load) = &geometry.stylesheet_loader {
                return load(url);
            }
            let bytes = self.loader.as_ref()?(url)?;
            Some(StylesheetResource {
                origin_clean: false,
                text: String::from_utf8_lossy(&bytes).into_owned(),
            })
        }).as_ref().map(|sheet| sheet.text.clone())
    }

}

fn element_boxes(doc: &Document, tree: &BoxTree) -> HashMap<NodeId, ElementBox> {
    let mut own = HashMap::new();
    let mut runs = HashMap::new();
    collect(&tree.root, 0.0, &mut own, &mut runs);
    include_inline(doc, donnatella_dom::DOCUMENT_NODE, &mut own, &runs);
    for rect in own.values_mut() {
        rect.unscrolled = [rect.x, rect.y];
    }
    own
}

fn add(boxes: &mut HashMap<NodeId, ElementBox>, node: NodeId, rect: ElementBox) {
    boxes.entry(node).and_modify(|b| b.union(&rect)).or_insert(rect);
}

fn collect(
    node: &BoxNode,
    containing_width: f64,
    own: &mut HashMap<NodeId, ElementBox>,
    runs: &mut HashMap<NodeId, ElementBox>,
) {
    let props = &node.props;
    let px = |length: &donnatella_css::Length| {
        let value = length.to_px(props.font.size_px, 16.0, Some(containing_width));
        if value.is_finite() { value } else { 0.0 }
    };
    let rect = ElementBox {
        x: node.x,
        y: node.y,
        width: node.width,
        height: node.height,
        ..ElementBox::default()
    };
    if let Some(element) = node.element {
        match node.kind {
            BoxKind::TextRun => add(runs, element, rect),
            BoxKind::Line | BoxKind::AnonymousBlock | BoxKind::Marker => {}
            _ => {
                own.insert(element, ElementBox {
                    margin: std::array::from_fn(|i| px(&props.margin[i])),
                    padding: std::array::from_fn(|i| px(&props.padding[i])),
                    border: std::array::from_fn(|i| px(&props.border_width[i])),
                    display: Some(props.display),
                    positioned: props.position != Position::Static,
                    ..rect
                });
            }
        }
    }
    let inner = (node.width
        - px(&props.padding[1]) - px(&props.padding[3])
        - px(&props.border_width[1]) - px(&props.border_width[3]))
        .max(0.0);
    for child in &node.children {
        collect(child, inner, own, runs);
    }
}

/// Give elements without a box of their own the bounds of their contents.
fn include_inline(
    doc: &Document,
    node: NodeId,
    own: &mut HashMap<NodeId, ElementBox>,
    runs: &HashMap<NodeId, ElementBox>,
) {
    for &child in doc.children(node) {
        include_inline(doc, child, own, runs);
    }
    if own.contains_key(&node) || doc.element_name(node).is_none() {
        return;
    }
    let mut bounds = runs.get(&node).copied();
    for child in doc.children(node) {
        if let Some(rect) = own.get(child) {
            match &mut bounds {
                Some(bounds) => bounds.union(rect),
                None => bounds = Some(ElementBox { display: None, positioned: false, margin: [0.0; 4], padding: [0.0; 4], border: [0.0; 4], ..*rect }),
            }
        }
    }
    if let Some(bounds) = bounds {
        own.insert(node, bounds);
    }
}
