//! Layout measurements for scripts: `offsetWidth`, `getBoundingClientRect`
//! and friends. The page is laid out when a script asks, and the result is
//! reused until the DOM changes.

use crate::host::{DomHost, Loader};
use donnatella_css::selector::PseudoElement;
use donnatella_dom::{Document, NodeId};
use donnatella_layout::box_tree::{BoxKind, BoxNode, BoxSizing, BoxTree, Display, Position};
use donnatella_render::{ImageViewport, StylesheetResource};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

type StylesheetLoader = Rc<dyn Fn(&str) -> Option<StylesheetResource>>;
use std::time::{Duration, Instant};

/// Once a page has spent this long on script-driven layouts, scripts keep
/// seeing the last result for a while, so a read/write loop cannot stall the
/// page.
const LAYOUT_BUDGET: Duration = Duration::from_secs(2);
/// How long that is, as a multiple of what the last layout took.
const LAYOUT_PAUSE: u32 = 4;
/// Elements created since the last layout are not in its result, and a script
/// that adds a dialog and centers it would see a size of 0x0. For this long
/// they are laid out on their own instead.
const NEW_ELEMENT_BUDGET: Duration = Duration::from_secs(2);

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
    pub border_box: bool,
    pub iframe_zoom: Option<f64>,
    pub unscrolled: [f64; 2],
}

impl ElementBox {
    pub fn unzoomed(&self, length: f64) -> f64 {
        length / self.iframe_zoom.unwrap_or(1.0)
    }

    pub fn content_width(&self) -> f64 {
        self.unzoomed(self.width - self.padding[1] - self.padding[3] - self.border[1] - self.border[3]).max(0.0)
    }

    pub fn content_height(&self) -> f64 {
        self.unzoomed(self.height - self.padding[0] - self.padding[2] - self.border[0] - self.border[2]).max(0.0)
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
type PseudoBoxes = BTreeMap<(NodeId, PseudoElement), ElementBox>;

pub(crate) struct Geometry {
    pub width: f64,
    pub height: f64,
    metrics: Option<donnatella_render::PangoMetrics>,
    styler: donnatella_layout::PageStyler,
    stylesheet_loader: Option<StylesheetLoader>,
    /// Original stylesheet responses, reused when viewport or sheet state changes.
    sheets: RefCell<HashMap<String, Option<StylesheetResource>>>,
    cache: Option<Boxes>,
    embed_sizes: HashMap<NodeId, (u64, (u32, u32))>,
    pub(crate) styles: BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    pub(crate) pseudo_styles: donnatella_layout::box_tree::PseudoStyles,
    pub(crate) pseudo_boxes: PseudoBoxes,
    spent: Duration,
    /// When a page over budget may be laid out again.
    next_layout: Option<Instant>,
    /// Nodes in the document at the last layout. Later ones have higher IDs.
    known_nodes: usize,
    spent_on_new: Duration,
    pub(crate) element_scroll: HashMap<NodeId, [f64; 2]>,
    pub(crate) scrollports: HashMap<NodeId, donnatella_layout::Scrollport>,
    /// The last layout, scrolled as shown, for hit testing.
    tree: Option<BoxTree>,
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
            styler: Default::default(),
            stylesheet_loader: None,
            sheets: RefCell::default(),
            cache: None,
            embed_sizes: HashMap::new(),
            styles: BTreeMap::new(),
            pseudo_styles: BTreeMap::new(),
            pseudo_boxes: BTreeMap::new(),
            spent: Duration::ZERO,
            next_layout: None,
            known_nodes: 0,
            spent_on_new: Duration::ZERO,
            element_scroll: HashMap::new(),
            scrollports: HashMap::new(),
            tree: None,
            viewport_scroll: [0.0; 2],
            viewport_limit: [0.0; 2],
            requested_viewport: None,
            scroll_revision: 0,
            scroll_events: Default::default(),
        }
    }
}

impl Geometry {
    /// Whether scripts have to do with the last layout for now.
    fn paused(&self) -> bool {
        self.cache.is_some()
            && self.spent >= LAYOUT_BUDGET
            && self.next_layout.is_some_and(|next| Instant::now() < next)
    }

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
    /// Let scripts measure the current page once more, even if they have used
    /// up their time for layouts. For front ends about to take a snapshot.
    pub fn allow_layout(&self) {
        self.host.geometry.borrow_mut().next_layout = None;
    }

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

    pub fn stylesheet_set_titles(&self) -> Vec<String> {
        let doc = self.host.doc.borrow();
        let geometry = self.host.geometry.borrow();
        let sheets = geometry.sheets.borrow();
        donnatella_render::stylesheet_set_titles(&doc, &|url| sheets.get(url).is_some_and(Option::is_some))
    }

    /// Select a currently associated set, or restore the document default.
    pub fn select_stylesheet_set(&self, title: Option<String>) -> bool {
        if title.as_ref().is_some_and(|title| !self.stylesheet_set_titles().contains(title)) {
            return false;
        }
        if self.host.doc.borrow_mut().set_selected_stylesheet_set(title) {
            self.host.mark_dirty();
            return true;
        }
        false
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

    pub(crate) fn element_box(&self, node: NodeId) -> Option<ElementBox> {
        let mut geometry = self.geometry.borrow_mut();
        let new = node as usize >= geometry.known_nodes;
        if new && self.layout_stale.get() && geometry.paused() && geometry.spent_on_new < NEW_ELEMENT_BUDGET {
            let started = Instant::now();
            let found = self.measure_alone(&mut geometry, node);
            geometry.spent_on_new += started.elapsed();
            return found;
        }
        drop(geometry);
        self.element_boxes().get(&node).copied()
    }

    /// The topmost element at a viewport point, `None` outside the viewport.
    pub(crate) fn element_at(&self, x: f64, y: f64) -> Option<NodeId> {
        self.element_boxes();
        let [left, top] = self.scroll_position(donnatella_dom::DOCUMENT_NODE);
        let geometry = self.geometry.borrow();
        if !(x >= 0.0 && y >= 0.0 && x < geometry.width && y < geometry.height) {
            return None;
        }
        let tree = geometry.tree.as_ref()?;
        donnatella_layout::hit_test_visible_overflow(&tree.root, x + left, y + top)
    }

    pub(crate) fn viewport_contains(&self, x: f64, y: f64) -> bool {
        let geometry = self.geometry.borrow();
        x >= 0.0 && y >= 0.0 && x < geometry.width && y < geometry.height
    }

    pub(crate) fn element_boxes(&self) -> Boxes {
        let mut geometry = self.geometry.borrow_mut();
        let stale = self.layout_stale.replace(false);
        if let Some(cache) = &geometry.cache {
            if !stale || geometry.paused() {
                self.layout_stale.set(stale);
                return cache.clone();
            }
        }
        let started = Instant::now();
        let boxes = Rc::new(self.measure(&mut geometry));
        let took = started.elapsed();
        geometry.spent += took;
        geometry.known_nodes = self.doc.borrow().node_count();
        geometry.next_layout = Some(Instant::now() + took * LAYOUT_PAUSE);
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
            if !matches!(length, donnatella_css::Length::Auto) && !length.has_percent() {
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
        Some(crate::style::resolved_color(style.get("color").unwrap_or("black"))
            .unwrap_or_else(|| "rgb(0, 0, 0)".into()))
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

    /// The natural sizes of the images, and the images that have none.
    fn image_sizes(
        &self, doc: &Document, geometry: &Geometry, viewport: ImageViewport,
    ) -> (HashMap<NodeId, (u32, u32)>, HashSet<NodeId>) {
        let selected = donnatella_render::select_image_sources(doc, viewport);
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
        (sizes, unavailable)
    }

    /// Lay out one element as if the page had nothing else in it. Its size is
    /// mostly the same as in the page; its position is taken from its parent
    /// in the last layout.
    fn measure_alone(&self, geometry: &mut Geometry, node: NodeId) -> Option<ElementBox> {
        let doc = self.doc.borrow();
        let above = |node: NodeId| doc.flat_parent(node).or_else(|| doc.parent(node));
        if std::iter::successors(Some(node), |&node| above(node)).last() != Some(donnatella_dom::DOCUMENT_NODE) {
            return None;
        }
        let (width, height) = (geometry.width, geometry.height);
        let viewport = ImageViewport { width, height: Some(height), device_pixel_ratio: 1.0 };
        let css = self.stylesheets(&doc, geometry, viewport);
        let page = geometry.styler.style_alone(&doc, node, &css, width, Some(height));
        let (sizes, unavailable) = self.image_sizes(&doc, geometry, viewport);
        let metrics = geometry.metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let (tree, _) = donnatella_render::layout_styled_page(
            &doc, &page, width, Some(height), metrics, &sizes, &unavailable,
            &HashSet::new(), &HashSet::new(), &|_| None,
        );
        let boxes = element_boxes(&doc, &tree, &mut PseudoBoxes::new());
        let mut found = *boxes.get(&node)?;
        let fixed = std::iter::successors(Some(node), |&node| above(node)).any(|node| {
            page.elements.get(&node).and_then(|style| style.get("position"))
                .is_some_and(|position| position.eq_ignore_ascii_case("fixed"))
        });
        let known = |boxes: &HashMap<NodeId, ElementBox>| above(node).and_then(|parent| boxes.get(&parent).copied());
        if let (false, Some(then), Some(now)) = (fixed, geometry.cache.as_deref().and_then(known), known(&boxes)) {
            found.x += then.x - now.x;
            found.y += then.y - now.y;
        }
        Some(found)
    }

    fn measure(&self, geometry: &mut Geometry) -> HashMap<NodeId, ElementBox> {
        let doc = self.doc.borrow();
        let viewport = ImageViewport {
            width: geometry.width,
            height: Some(geometry.height),
            device_pixel_ratio: 1.0,
        };
        let css = self.stylesheets(&doc, geometry, viewport);
        let (sizes, unavailable) = self.image_sizes(&doc, geometry, viewport);
        let width = geometry.width;
        let height = geometry.height;
        let metrics = geometry.metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let page = geometry.styler.style(&doc, &css, width, Some(height), metrics);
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
        let mut pseudo_boxes = PseudoBoxes::new();
        let mut boxes = element_boxes(&doc, &tree, &mut pseudo_boxes);
        geometry.scrollports = donnatella_layout::apply_scroll_offsets(&mut tree, &geometry.element_scroll);
        geometry.element_scroll = geometry.scrollports.iter().filter_map(|(&node, port)| {
            (port.offset != [0.0; 2]).then_some((node, port.offset))
        }).collect();
        geometry.viewport_limit = [
            (donnatella_render::content_width(&tree) - width).max(0.0),
            (donnatella_render::content_height(&tree) - height).max(0.0),
        ];
        if !geometry.element_scroll.is_empty() {
            let mut visual = element_boxes(&doc, &tree, &mut PseudoBoxes::new());
            for (&id, rect) in &mut visual {
                if let Some(original) = boxes.get(&id) {
                    rect.unscrolled = [original.x, original.y];
                }
            }
            boxes = visual;
        }
        geometry.styles = page.elements;
        geometry.tree = Some(tree);
        geometry.pseudo_styles = page.pseudo;
        geometry.pseudo_boxes = pseudo_boxes;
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

fn element_boxes(doc: &Document, tree: &BoxTree, pseudos: &mut PseudoBoxes) -> HashMap<NodeId, ElementBox> {
    let mut own = HashMap::new();
    let mut runs = HashMap::new();
    collect(&tree.root, 0.0, &mut own, &mut runs, pseudos);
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
    pseudos: &mut PseudoBoxes,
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
    let measured = || ElementBox {
        margin: std::array::from_fn(|i| px(&props.margin[i])),
        padding: std::array::from_fn(|i| px(&props.padding[i])),
        border: std::array::from_fn(|i| px(&props.border_width[i])),
        display: Some(props.display),
        positioned: props.position != Position::Static,
        border_box: props.box_sizing == BoxSizing::BorderBox,
        iframe_zoom: (props.iframe_zoom != 1.0).then_some(props.iframe_zoom),
        ..rect
    };
    if let Some(element) = node.element {
        match node.kind {
            BoxKind::TextRun => add(runs, element, rect),
            BoxKind::Line | BoxKind::AnonymousBlock | BoxKind::Marker => {}
            _ => {
                own.insert(element, measured());
            }
        }
    } else if let Some((origin, pseudo)) = node.generated_pseudo() {
        pseudos.insert((origin, pseudo.clone()), measured());
    }
    let inner = (node.width
        - px(&props.padding[1]) - px(&props.padding[3])
        - px(&props.border_width[1]) - px(&props.border_width[3]))
        .max(0.0);
    for child in &node.children {
        collect(child, inner, own, runs, pseudos);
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
