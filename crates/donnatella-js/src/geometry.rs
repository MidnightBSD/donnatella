//! Layout measurements for scripts: `offsetWidth`, `getBoundingClientRect`
//! and friends. The page is laid out when a script asks, and the result is
//! reused until the DOM changes.

use crate::host::{DomHost, Loader};
use donnatella_css::selector::PseudoElement;
use donnatella_dom::{DOCUMENT_NODE, Document, NodeId};
use donnatella_layout::box_tree::{BorderStyle, BoxKind, BoxNode, BoxSizing, BoxTree, Display, LegacyBaseFonts, Position};
use donnatella_layout::frameset::{DividerAxis, TrackOverride, frame_box_tree, frame_layout};
use donnatella_net::CorsMode;
use donnatella_render::{ImageViewport, StylesheetResource};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

type StylesheetLoader = Rc<dyn Fn(&str, Option<CorsMode>, bool) -> Option<StylesheetResource>>;
use std::time::{Duration, Instant};

/// A layout that observers may repeat as often as they like.
const CHEAP_LAYOUT: Duration = Duration::from_millis(20);
/// Pause between other layouts for observers, in multiples of the last one.
const OBSERVATION_PAUSE: u32 = 4;
/// Once a page has spent this long on script-driven layouts, scripts keep
/// seeing the last result for a while, so a read/write loop cannot stall the
/// page.
const LAYOUT_BUDGET: Duration = Duration::from_secs(2);
/// How long that is, as a multiple of what the last layout took.
const LAYOUT_PAUSE: u32 = 4;
/// Elements created since the last layout are not in its result, and a script
/// that adds a dialog and centers it would see a size of 0x0. For this long
/// they are laid out on their own instead. The same goes, with a budget of its
/// own, for an element that a script keeps measuring while it changes the page,
/// such as a menu that loses entries until it fits: the last result would never
/// let it finish.
const ALONE_BUDGET: Duration = Duration::from_secs(2);
/// Elements that take longer than this on their own are not worth repeating.
const CHEAP_ALONE: Duration = Duration::from_millis(250);
/// A script that measures one element this often is waiting for a new result.
/// Holding it back only keeps the script busy, so the page is laid out again.
const MAX_STALE_READS: u32 = 100;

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
    pub css_border_width: [f64; 4],
    pub css_border_style: [BorderStyle; 4],
    /// `None` for inline elements, which have no box of their own.
    pub display: Option<Display>,
    pub(crate) rendered_legend: bool,
    pub(crate) fieldset_content_viewport: Option<[f64; 4]>,
    pub(crate) base_select_listbox: bool,
    pub(crate) custom_select_picker: bool,
    /// Layout containment also establishes fixed-position containing blocks.
    pub(crate) layout_containment: bool,
    image_button_offset: Option<[f64; 2]>,
    pub position: Option<Position>,
    pub border_box: bool,
    pub iframe_zoom: Option<f64>,
    pub unscrolled: [f64; 2],
}

impl ElementBox {
    pub fn is_positioned(&self) -> bool {
        !matches!(self.position, None | Some(Position::Static))
    }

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

/// How often a script measured an element of an outdated layout.
#[derive(Default)]
struct StaleRead {
    count: u32,
    /// The page's state at the last measurement, and how often it differed.
    change: u64,
    changes: u32,
    /// The element laid out on its own after that change.
    alone: Option<Option<ElementBox>>,
}

/// Intrinsic size of an object representation selected by the browser.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ObjectIntrinsicSize {
    Image((u32, u32)),
    Document((u32, u32)),
}

struct MeasurementImages {
    sizes: HashMap<NodeId, (u32, u32)>,
    unavailable: HashSet<NodeId>,
    objects: HashSet<NodeId>,
    object_images: HashSet<NodeId>,
}

pub(crate) struct Geometry {
    pub width: f64,
    pub height: f64,
    metrics: Option<donnatella_render::PangoMetrics>,
    styler: donnatella_layout::PageStyler,
    stylesheet_loader: Option<StylesheetLoader>,
    /// Original stylesheet responses, reused when viewport or sheet state changes.
    sheets: RefCell<HashMap<(String, Option<CorsMode>), Option<StylesheetResource>>>,
    cache: Option<Boxes>,
    /// A separate layout for script queries into one path of skipped disclosures.
    details_measurement: Option<(Vec<NodeId>, Boxes)>,
    embed_sizes: HashMap<NodeId, (u64, (u32, u32))>,
    object_sizes: HashMap<NodeId, (u64, ObjectIntrinsicSize)>,
    frameset_overrides: HashMap<NodeId, TrackOverride>,
    pub(crate) styles: BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    legacy_basefonts: LegacyBaseFonts,
    pub(crate) pseudo_styles: donnatella_layout::box_tree::PseudoStyles,
    pub(crate) pseudo_boxes: PseudoBoxes,
    spent: Duration,
    /// When a page over budget may be laid out again.
    next_layout: Option<Instant>,
    /// When another table-dependent geometry read may bypass a layout pause.
    next_table_refresh: Option<Instant>,
    /// When observers may have a changed page laid out again.
    next_observation: Option<Instant>,
    /// Nodes in the document at the last layout. Later ones have higher IDs.
    known_nodes: usize,
    /// Time spent on new elements and on repeatedly measured ones.
    spent_alone: [Duration; 2],
    alone_took: HashMap<NodeId, Duration>,
    /// Elements measured since the last layout.
    stale_reads: HashMap<NodeId, StaleRead>,
    pub(crate) element_scroll: HashMap<NodeId, [f64; 2]>,
    pub(crate) scrollports: HashMap<NodeId, donnatella_layout::Scrollport>,
    marquee_offsets: HashMap<NodeId, [f64; 2]>,
    /// The last layout, scrolled as shown, for hit testing.
    tree: Option<BoxTree>,
    pub(crate) viewport_scroll: [f64; 2],
    pub(crate) viewport_limit: [f64; 2],
    pub(crate) requested_viewport: Option<crate::scroll::ViewportScroll>,
    /// Where the front end last said the viewport is.
    pub(crate) native_scroll: [f64; 2],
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
            details_measurement: None,
            embed_sizes: HashMap::new(),
            object_sizes: HashMap::new(),
            frameset_overrides: HashMap::new(),
            styles: BTreeMap::new(),
            legacy_basefonts: LegacyBaseFonts::default(),
            pseudo_styles: BTreeMap::new(),
            pseudo_boxes: BTreeMap::new(),
            spent: Duration::ZERO,
            next_layout: None,
            next_table_refresh: None,
            next_observation: None,
            known_nodes: 0,
            spent_alone: [Duration::ZERO; 2],
            alone_took: HashMap::new(),
            stale_reads: HashMap::new(),
            element_scroll: HashMap::new(),
            scrollports: HashMap::new(),
            marquee_offsets: HashMap::new(),
            tree: None,
            viewport_scroll: [0.0; 2],
            viewport_limit: [0.0; 2],
            requested_viewport: None,
            native_scroll: [0.0; 2],
            scroll_revision: 0,
            scroll_events: Default::default(),
        }
    }
}

impl Geometry {
    pub(crate) fn viewport_scroll_chain_stop(&self) -> [bool; 2] {
        self.tree.as_ref().map_or([false; 2], |tree| tree.root.props.stop_scroll_chain)
    }

    /// Whether scripts have to do with the last layout for now.
    fn paused(&self) -> bool {
        self.cache.is_some()
            && self.spent >= LAYOUT_BUDGET
            && self.next_layout.is_some_and(|next| Instant::now() < next)
    }

    /// Scrolling changes visual coordinates without invalidating style or
    /// the unscrolled layout used by offset geometry.
    pub(crate) fn move_cached_descendants(&mut self, doc: &Document, node: NodeId, delta: [f64; 2]) {
        self.details_measurement = None;
        let Some(cache) = &mut self.cache else { return };
        let boxes = Rc::make_mut(cache);
        let fieldset = boxes.get(&node).is_some_and(|b| b.fieldset_content_viewport.is_some());
        if fieldset {
            if let Some(tree) = &mut self.tree {
                donnatella_layout::shift_fieldset_scrollport(tree, node, delta);
            }
        }
        let button = self.pseudo_boxes.contains_key(&(node, PseudoElement::SelectPicker))
            .then(|| doc.select_button(node)).flatten();
        let mut pending = doc.flat_children(node).into_owned();
        pending.retain(|child| {
            Some(*child) != button && !(fieldset && boxes.get(child).is_some_and(|b| b.rendered_legend))
        });
        while let Some(node) = pending.pop() {
            if let Some(rect) = boxes.get_mut(&node) {
                rect.x -= delta[0];
                rect.y -= delta[1];
                if let Some(viewport) = &mut rect.fieldset_content_viewport {
                    viewport[0] -= delta[0];
                    viewport[1] -= delta[1];
                }
            }
            pending.extend_from_slice(&doc.flat_children(node));
        }
    }
}

impl crate::JsEngine {
    pub fn frameset_track_overrides(&self) -> HashMap<NodeId, TrackOverride> {
        self.host.geometry.borrow().frameset_overrides.clone()
    }

    pub fn resize_frameset_divider(&self, frameset: NodeId, axis: DividerAxis, boundary: usize, coordinate: f64) -> bool {
        let doc = self.host.doc.borrow();
        let mut geometry = self.host.geometry.borrow_mut();
        let Some((_, dividers)) = frame_layout(&doc, geometry.width, geometry.height, &geometry.frameset_overrides) else {
            return false;
        };
        let Some(divider) = dividers.iter().find(|divider| {
            divider.frameset == frameset && divider.axis == axis && divider.boundary == boundary
        }) else { return false };
        if divider.coordinate == coordinate {
            return false;
        }
        if !divider.resize_tracks(coordinate, &mut geometry.frameset_overrides) {
            return false;
        }
        geometry.cache = None;
        true
    }

    /// Synchronize the track sizes selected by native divider drags.
    pub fn set_frameset_track_overrides(&self, overrides: &HashMap<NodeId, TrackOverride>) {
        let mut geometry = self.host.geometry.borrow_mut();
        if geometry.frameset_overrides != *overrides {
            geometry.frameset_overrides.clone_from(overrides);
            geometry.cache = None;
        }
    }

    /// Whether the current layout puts this select's options in the page.
    pub fn is_base_select_listbox(&self, node: NodeId) -> bool {
        self.host.element_box(node).is_some_and(|element| element.base_select_listbox)
    }

    /// Move to a scrollport edge, advancing one page when already at the edge.
    pub fn listbox_page_target(&self, select: NodeId, options: &[NodeId], active: NodeId, forward: bool) -> Option<NodeId> {
        let boxes = self.host.element_boxes();
        let panel = self.host.geometry.borrow().pseudo_boxes.get(&(select, PseudoElement::SelectPicker)).copied();
        let list = panel.or_else(|| boxes.get(&select).copied())?;
        let current = boxes.get(&active)?;
        let top = list.y + list.border[0];
        let bottom = list.y + list.height - list.border[2];
        let viewport = bottom - top;
        let visible = options.iter().copied().filter(|option| {
            boxes.get(option).is_some_and(|rect| rect.y >= top - 0.5 && rect.y + rect.height <= bottom + 0.5)
        });
        let edge = if forward { visible.last() } else { visible.into_iter().next() };
        if let Some(edge) = edge.filter(|&edge| {
            let rect = boxes[&edge];
            if forward { rect.y > current.y } else { rect.y < current.y }
        }) {
            return Some(edge);
        }
        let index = options.iter().position(|&node| node == active)?;
        if forward {
            let rest = &options[index + 1..];
            let edge = current.y + viewport;
            rest.iter().copied().take_while(|option| boxes.get(option).is_some_and(|rect| rect.y + rect.height <= edge + 0.5))
                .last().or_else(|| rest.first().copied())
        } else {
            let rest = &options[..index];
            let edge = current.y + current.height - viewport;
            rest.iter().rev().copied().take_while(|option| boxes.get(option).is_some_and(|rect| rect.y >= edge - 0.5))
                .last().or_else(|| rest.last().copied())
        }
    }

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

    /// Publish the intrinsic sizes and revisions of the worker's selected object resources.
    pub fn set_object_intrinsic_sizes(
        &self, doc: &Document, sizes: impl Iterator<Item = (NodeId, ObjectIntrinsicSize)>,
    ) {
        let sizes = {
            let live = self.host.doc.borrow();
            sizes.filter_map(|(node, size)| {
                let revision = doc.object_resource_revision(node);
                (doc.is_html_element(node, "object") && current_object_representation(&live, node, revision))
                    .then_some((node, (revision, size)))
            }).collect()
        };
        let mut geometry = self.host.geometry.borrow_mut();
        if geometry.object_sizes != sizes {
            geometry.object_sizes = sizes;
            geometry.cache = None;
        }
    }

    /// Publish paint-time movement without invalidating the layout cache.
    pub fn set_marquee_offsets(&self, offsets: &HashMap<NodeId, [f64; 2]>) {
        self.host.geometry.borrow_mut().marquee_offsets.clone_from(offsets);
    }

    pub fn set_stylesheet_loader(&self, loader: Loader) {
        self.set_stylesheet_resource_loader(Rc::new(move |url| {
            let bytes = loader(url)?;
            Some(StylesheetResource::from_bytes(bytes, false))
        }));
    }

    pub fn set_stylesheet_resource_loader(&self, loader: Rc<dyn Fn(&str) -> Option<StylesheetResource>>) {
        self.set_stylesheet_request_loader(Rc::new(move |url, cors, _| cors.is_none().then(|| loader(url)).flatten()));
    }

    pub fn set_stylesheet_request_loader(&self, loader: StylesheetLoader) {
        let allow_files = self.host.allow_local_files.get();
        let mut geometry = self.host.geometry.borrow_mut();
        geometry.stylesheet_loader = Some(Rc::new(move |url, cors, opaque| {
            if !allow_files && crate::is_file_url(url) {
                return None;
            }
            loader(url, cors, opaque)
        }));
        geometry.sheets.get_mut().clear();
        geometry.cache = None;
    }

    /// Deliver the load result of each current author sheet at a document task
    /// checkpoint. Handlers may replace or detach other sheets in the batch.
    pub fn pump_stylesheet_tasks(&mut self) -> boa_engine::JsResult<()> {
        use crate::bindings::child_document::Container;
        let mut frames = VecDeque::new();
        let enqueue_frames = |host: &Rc<DomHost>, frames: &mut VecDeque<_>| {
            let initial = host.initial_frames.borrow();
            if initial.is_empty() {
                return;
            }
            for node in host.doc.borrow().document_tree_navigable_containers() {
                if let Some(frame) = initial.get(&node) {
                    frames.push_back((host.clone(), node, frame.initialization.connection_epoch));
                }
            }
        };
        Self::pump_stylesheet_document_group(&self.host, &mut self.ctx)?;
        enqueue_frames(&self.host, &mut frames);
        while let Some((owner, node, epoch)) = frames.pop_front() {
            if owner.retired.get() || !Container::Frame(epoch).is_current(&owner.doc.borrow(), node) {
                continue;
            }
            let initial = owner.initial_frames.borrow().get(&node)
                .filter(|frame| frame.initialization.connection_epoch == epoch)
                .map(|frame| frame.document.host().clone());
            if let Some(host) = initial {
                Self::pump_stylesheet_document_group(&host, &mut self.ctx)?;
                enqueue_frames(&host, &mut frames);
            }
        }
        Ok(())
    }

    fn pump_stylesheet_document_group(host: &Rc<DomHost>, ctx: &mut boa_engine::Context) -> boa_engine::JsResult<()> {
        for document in host.task_documents() {
            if !document.retired.get() {
                Self::pump_document_stylesheets(&document, ctx)?;
            }
        }
        Ok(())
    }

    fn pump_document_stylesheets(host: &Rc<DomHost>, ctx: &mut boa_engine::Context) -> boa_engine::JsResult<()> {
        use donnatella_render::AuthorSheet;

        host.doc.borrow_mut().start_stylesheet_associations();
        for _ in 0..50 {
            let mut sheets = donnatella_render::author_sheets(&host.doc.borrow());
            if !host.has_browsing_context.get() {
                sheets.retain(|(_, sheet)| matches!(sheet, AuthorSheet::Inline { .. }));
            }
            let active: std::collections::HashSet<_> = sheets.iter().map(|(node, _)| *node).collect();
            host.completed_stylesheets.borrow_mut().retain(|node, _| active.contains(node));
            let mut fired = false;
            for (node, sheet) in sheets {
                if host.retired.get() {
                    return Ok(());
                }
                if host.completed_stylesheets.borrow().get(&node) == Some(&sheet)
                    || donnatella_render::author_sheet(&host.doc.borrow(), node).as_ref() != Some(&sheet)
                {
                    continue;
                }
                let success = {
                    let geometry = host.geometry.borrow();
                    let success = sheet.load_with_request(&|url, cors| host.load_stylesheet(&geometry, url, cors)).1;
                    host.record_stylesheet_association(node, &sheet, &geometry);
                    success
                };
                host.completed_stylesheets.borrow_mut().insert(node, sheet);
                if host.doc.borrow().stylesheet_processing_instruction_data(node).is_some() {
                    continue;
                }
                Self::dispatch_stylesheet_result(host, node, success, ctx)?;
                fired = true;
            }
            if host.has_browsing_context.get() {
                fired |= Self::report_preloads(host, ctx)?;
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
        donnatella_render::stylesheet_set_titles(&doc, &|url, cors, integrity| {
            sheets.get(&(url.to_owned(), cors)).and_then(Option::as_ref).is_some_and(|sheet| sheet.matches_integrity(integrity))
        })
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

    /// Tell `<link rel=preload>` elements how their resource fared; scripts
    /// wait for that before they use it. Stylesheets are fetched here. Other
    /// kinds are fetched when they are used, so they always report success.
    fn report_preloads(host: &Rc<DomHost>, ctx: &mut boa_engine::Context) -> boa_engine::JsResult<bool> {
        let links: Vec<_> = {
            let doc = host.doc.borrow();
            doc.get_elements_by_tag_name("link").into_iter().filter_map(|node| {
                let rel = doc.get_attribute(node, "rel")?;
                if !rel.split_ascii_whitespace().any(|word| {
                    word.eq_ignore_ascii_case("preload") || word.eq_ignore_ascii_case("modulepreload")
                }) {
                    return None;
                }
                let is = |wanted: &str| doc.get_attribute(node, "as").is_some_and(|kind| kind.eq_ignore_ascii_case(wanted));
                // `pump_image_preloads` fetches images and reports on them
                if is("image") {
                    return None;
                }
                let url = donnatella_render::resolve_link(&doc, doc.get_attribute(node, "href")?)?;
                let style = is("style");
                let cors = style.then(|| donnatella_render::stylesheet_cors_mode(&doc, node)).flatten();
                let integrity = doc.get_attribute(node, "integrity").unwrap_or_default().to_owned();
                Some((node, (url, style, cors, integrity)))
            }).collect()
        };
        let present: HashSet<_> = links.iter().map(|(node, ..)| *node).collect();
        host.completed_preloads.borrow_mut().retain(|node, _| present.contains(node));
        let mut fired = false;
        for (node, request) in links {
            let (url, style, cors, integrity) = &request;
            if host.retired.get() {
                break;
            }
            if host.completed_preloads.borrow().get(&node) == Some(&request) {
                continue;
            }
            let success = !style || host.load_stylesheet(&host.geometry.borrow(), url, *cors)
                .is_some_and(|resource| resource.matches_integrity(integrity));
            host.completed_preloads.borrow_mut().insert(node, request);
            Self::dispatch_stylesheet_result(host, node, success, ctx)?;
            fired = true;
        }
        Ok(fired)
    }

    fn dispatch_stylesheet_result(
        host: &Rc<DomHost>, node: NodeId, success: bool, ctx: &mut boa_engine::Context,
    ) -> boa_engine::JsResult<()> {
        let kind = if success { "load" } else { "error" };
        let event = crate::UiEvent { kind, bubbles: false, cancelable: false };
        crate::events::dispatch(ctx, host, node, event, crate::events::EventDetail::None)?;
        ctx.run_jobs()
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

    pub(crate) fn window_viewport(&self) -> (f64, f64) {
        self.refresh_embedded_viewport();
        self.viewport()
    }

    /// Child viewport queries can run inside the same task that resized an
    /// embedding element. Update layout without advancing the paint or event loop.
    fn refresh_embedded_viewport(&self) -> bool {
        if !self.has_embedding_element.get() {
            return true;
        }
        let Some(window) = crate::bindings::document_realm(self)
            .and_then(|realm| crate::WindowProxy::in_realm(&realm)) else { return true };
        let Some((owner, node)) = window.current_layout_owner(self) else { return false };
        // Resolve ancestors first. Measuring the owner's box uses its updated
        // dimensions and does not enter this child or rewalk the ancestors.
        if !owner.refresh_embedded_viewport() {
            return false;
        }
        let Some(element) = owner.measured_element_box(node) else { return false };
        let [width, height] = donnatella_layout::box_tree::embedded_viewport_size(
            [element.width, element.height], element.iframe_zoom.unwrap_or(1.0),
        ).map(f64::from);
        let mut geometry = self.geometry.borrow_mut();
        if [geometry.width, geometry.height] != [width, height] {
            geometry.width = width;
            geometry.height = height;
            geometry.cache = None;
        }
        true
    }

    pub(crate) fn image_submit_point_from_client(&self, node: NodeId, [x, y]: [i32; 2]) -> Option<(i32, i32)> {
        if !self.doc.borrow().is_input_type(node, "image") {
            return None;
        }
        let rect = self.element_box(node)?;
        let [left, top] = rect.image_button_offset?;
        let [scroll_x, scroll_y] = self.scroll_position(DOCUMENT_NODE);
        let x = f64::from(x) + scroll_x - rect.x;
        let y = f64::from(y) + scroll_y - rect.y;
        ((0.0..=rect.width).contains(&x) && (0.0..=rect.height).contains(&y))
            .then(|| ((x - left).round() as i32, (y - top).round() as i32))
    }

    pub(crate) fn element_box(&self, node: NodeId) -> Option<ElementBox> {
        if !self.refresh_embedded_viewport() { return None; }
        self.measured_element_box(node)
    }

    fn measured_element_box(&self, node: NodeId) -> Option<ElementBox> {
        let mut geometry = self.geometry_for_measurement();
        if self.layout_stale.get() && geometry.paused() {
            let new = node as usize >= geometry.known_nodes;
            // A cell laid out alone loses the rows and columns that give it
            // its geometry. Give newly inserted table parts one exact refresh,
            // without granting repeated exceptions to read/write loops.
            if new && geometry.next_table_refresh.is_none_or(|next| Instant::now() >= next) {
                let in_table = {
                    let doc = self.doc.borrow();
                    crate::bindings::table::table_of_row_or_cell(&doc, node)
                        .is_some_and(|table| doc.is_connected(table))
                };
                if in_table {
                    let previous_cooldown = geometry.next_layout.take();
                    drop(geometry);
                    let boxes = self.measured_element_boxes();
                    let mut geometry = self.geometry.borrow_mut();
                    geometry.next_table_refresh = previous_cooldown.max(geometry.next_layout);
                    return boxes.get(&node).copied();
                }
            }
            let affordable = geometry.spent_alone[usize::from(!new)] < ALONE_BUDGET;
            let change = self.layout_changes.get();
            let read = geometry.stale_reads.entry(node).or_default();
            read.count += 1;
            if read.count == 1 || read.change != change {
                read.change = change;
                read.changes += 1;
                read.alone = None;
            }
            if let Some(found) = read.alone {
                return found;
            }
            let (count, repeated) = (read.count, read.changes > 1);
            let cheap = geometry.alone_took.get(&node).is_none_or(|&took| took < CHEAP_ALONE);
            if affordable && (new || repeated && cheap) {
                let started = Instant::now();
                let found = self.measure_alone(&mut geometry, node);
                let took = started.elapsed();
                geometry.spent_alone[usize::from(!new)] += took;
                geometry.alone_took.insert(node, took);
                if let Some(read) = geometry.stale_reads.get_mut(&node) {
                    read.alone = Some(found);
                }
                return found;
            }
            if count > MAX_STALE_READS {
                geometry.next_layout = None;
            }
        }
        drop(geometry);
        self.measured_element_boxes().get(&node).copied()
    }

    pub(crate) fn element_box_for_query(&self, node: NodeId) -> Option<ElementBox> {
        if !self.refresh_embedded_viewport() { return None; }
        self.measured_element_box(node).or_else(|| self.skipped_details_boxes(node)?.get(&node).copied())
    }

    pub(crate) fn element_boxes_for_query(&self, node: NodeId) -> Boxes {
        if !self.refresh_embedded_viewport() {
            return Rc::new(HashMap::new());
        }
        let boxes = self.measured_element_boxes();
        if boxes.contains_key(&node) {
            boxes
        } else {
            self.skipped_details_boxes(node).unwrap_or(boxes)
        }
    }

    fn skipped_details_boxes(&self, node: NodeId) -> Option<Boxes> {
        let doc = self.doc.borrow();
        let mut geometry = self.geometry.borrow_mut();
        if self.layout_stale.get() || !doc.is_connected(node) {
            return None;
        }
        let mut path = Vec::new();
        let mut child = node;
        while let Some(ancestor) = doc.flat_parent(child).or_else(|| doc.parent(child)) {
            if doc.is_html_element(ancestor, "details") && doc.details_summary(ancestor) != Some(child) {
                let style = geometry.pseudo_styles.get(&(ancestor, PseudoElement::DetailsContent));
                if style.and_then(|style| style.get("display")) == Some("none") {
                    return None;
                }
                if style.and_then(|style| style.get("content-visibility"))
                    .map_or(!doc.has_attribute(ancestor, "open"), |value| value.eq_ignore_ascii_case("hidden"))
                {
                    path.push(ancestor);
                }
            }
            child = ancestor;
        }
        let outer = *path.last()?;
        if let Some((previous_path, cached)) = &geometry.details_measurement {
            if *previous_path == path {
                return Some(cached.clone());
            }
        }
        if geometry.paused() {
            return None;
        }
        let original = *geometry.pseudo_boxes.get(&(outer, PseudoElement::DetailsContent))?;
        let started = Instant::now();
        let (width, height) = (geometry.width, geometry.height);
        let viewport = ImageViewport { width, height: Some(height), device_pixel_ratio: 1.0 };
        let css = self.stylesheets(&doc, &geometry, viewport);
        let MeasurementImages { sizes, unavailable, objects, object_images } = self.measurement_images(&doc, &geometry, viewport);
        let Geometry { metrics, styler, .. } = &mut *geometry;
        let metrics = metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let mut page = styler.style(&doc, &css, width, Some(height), metrics);
        for &details in &path {
            let style = page.pseudo.entry((details, PseudoElement::DetailsContent)).or_insert_with(|| {
                let mut style = donnatella_css::ComputedStyle::default();
                style.props.insert("display".into(), "block".into());
                style
            });
            style.props.insert("content-visibility".into(), "visible".into());
            let contain = style.get("contain").filter(|value| *value != "none").unwrap_or("");
            style.props.insert("contain".into(), format!("{contain} layout paint style"));
        }
        let (mut tree, _) = donnatella_render::layout_styled_page(
            &doc, &page, width, Some(height), metrics, &sizes, &unavailable,
            &objects, &object_images, &|_| None,
        );
        let mut pseudo = PseudoBoxes::new();
        let mut boxes = element_boxes(&doc, &tree, &page.elements, &mut pseudo);
        if !geometry.element_scroll.is_empty() {
            donnatella_layout::apply_scroll_offsets(&mut tree, &geometry.element_scroll);
            let mut visual = element_boxes(&doc, &tree, &page.elements, &mut PseudoBoxes::new());
            for (&id, rect) in &mut visual {
                if let Some(original) = boxes.get(&id) {
                    rect.unscrolled = original.unscrolled;
                }
            }
            boxes = visual;
        }
        if let Some(measured) = pseudo.get(&(outer, PseudoElement::DetailsContent)) {
            let [dx, dy] = [original.x - measured.x, original.y - measured.y];
            let summary = doc.details_summary(outer);
            let mut pending = doc.flat_children(outer).into_owned();
            pending.retain(|&child| Some(child) != summary);
            let mut content = HashSet::new();
            while let Some(child) = pending.pop() {
                if content.insert(child) {
                    pending.extend_from_slice(&doc.flat_children(child));
                }
            }
            for (&id, rect) in &mut boxes {
                if content.contains(&id) {
                    rect.x += dx;
                    rect.y += dy;
                    rect.unscrolled[0] += dx;
                    rect.unscrolled[1] += dy;
                } else if let Some(visible) = geometry.cache.as_ref().and_then(|cache| cache.get(&id)) {
                    *rect = *visible;
                }
            }
        }
        let took = started.elapsed();
        geometry.spent += took;
        geometry.next_layout = Some(Instant::now() + took * LAYOUT_PAUSE);
        let boxes = Rc::new(boxes);
        geometry.details_measurement = Some((path, boxes.clone()));
        Some(boxes)
    }

    pub(crate) fn check_element_visibility(&self, node: NodeId, check_opacity: bool, check_visibility: bool) -> bool {
        if !self.has_browsing_context.get() {
            return false;
        }
        let boxes = self.element_boxes();
        let doc = self.doc.borrow();
        let geometry = self.geometry.borrow();
        let property = |node, name| geometry.styles.get(&node).and_then(|style| style.get(name));
        let is = |node, name, expected: &str| {
            property(node, name).is_some_and(|value| value.eq_ignore_ascii_case(expected))
        };
        if is(node, "display", "contents")
            || (check_visibility && (is(node, "visibility", "hidden") || is(node, "visibility", "collapse")))
        {
            return false;
        }
        // A native listbox represents its rows inside the select's control box.
        let native_listbox_row = || {
            (doc.is_html_element(node, "option") || doc.is_html_element(node, "optgroup"))
                && doc.option_select(node).is_some_and(|select| {
                    doc.select_display_size(select) > 1
                        && boxes.get(&select).is_some_and(|rect| !rect.base_select_listbox)
                })
        };
        if !boxes.contains_key(&node) && !native_listbox_row() {
            return false;
        }
        for ancestor in std::iter::successors(Some(node), |&node| doc.flat_parent(node)) {
            if ancestor == DOCUMENT_NODE {
                return true;
            }
            if is(ancestor, "display", "none")
                || (ancestor != node && is(ancestor, "content-visibility", "hidden"))
                || (check_opacity && property(ancestor, "opacity").is_some_and(|value| {
                    value.trim_end_matches('%').trim().parse::<f64>().is_ok_and(|opacity| opacity <= 0.0)
                }))
            {
                return false;
            }
        }
        false
    }

    /// The topmost element at a viewport point, `None` outside the viewport.
    pub(crate) fn element_at(&self, x: f64, y: f64, resolve_image_map: bool) -> Option<NodeId> {
        self.element_boxes();
        let [left, top] = self.scroll_position(donnatella_dom::DOCUMENT_NODE);
        let geometry = self.geometry.borrow();
        if !(x >= 0.0 && y >= 0.0 && x < geometry.width && y < geometry.height) {
            return None;
        }
        let tree = geometry.tree.as_ref()?;
        let shifted;
        let tree = if geometry.marquee_offsets.is_empty() {
            tree
        } else {
            let mut adjusted = BoxTree { root: tree.root.clone() };
            donnatella_layout::marquee::apply_offsets(&mut adjusted, &geometry.marquee_offsets);
            shifted = adjusted;
            &shifted
        };
        let point = (x + left, y + top);
        let hit = donnatella_layout::hit_test_visible_overflow(&tree.root, point.0, point.1)?;
        if !resolve_image_map {
            return Some(hit);
        }
        use donnatella_layout::image_map;
        let doc = self.doc.borrow();
        if !image_map::has_map(&doc, hit) {
            return Some(hit);
        }
        image_map::image_box(&doc, &tree.root, hit)
            .and_then(|image| image_map::area_at(&doc, hit, point, image_map::image_rect(image)))
            .or(Some(hit))
    }

    pub(crate) fn marquee_content_offset(&self, node: NodeId) -> [f64; 2] {
        let geometry = self.geometry.borrow();
        if geometry.marquee_offsets.is_empty() {
            return [0.0; 2];
        }
        let doc = self.doc.borrow();
        let parent = |node: NodeId| doc.flat_parent(node).or_else(|| doc.parent(node));
        std::iter::successors(parent(node), |&node| parent(node))
            .filter_map(|node| geometry.marquee_offsets.get(&node))
            .fold([0.0, 0.0], |[x, y], &[dx, dy]| [x + dx, y + dy])
    }

    pub(crate) fn viewport_contains(&self, x: f64, y: f64) -> bool {
        let geometry = self.geometry.borrow();
        x >= 0.0 && y >= 0.0 && x < geometry.width && y < geometry.height
    }

    fn geometry_for_measurement(&self) -> std::cell::RefMut<'_, Geometry> {
        let mut geometry = self.geometry.borrow_mut();
        if self.layout_stale.get() && !geometry.object_sizes.is_empty() {
            let doc = self.doc.borrow();
            let count = geometry.object_sizes.len();
            geometry.object_sizes.retain(|&node, &mut (revision, _)| {
                current_object_representation(&doc, node, revision)
            });
            // Even a throttled layout must stop using a superseded object resource.
            if geometry.object_sizes.len() != count {
                geometry.cache = None;
            }
        }
        geometry
    }

    pub(crate) fn element_boxes(&self) -> Boxes {
        if !self.refresh_embedded_viewport() {
            return Rc::new(HashMap::new());
        }
        self.measured_element_boxes()
    }

    fn measured_element_boxes(&self) -> Boxes {
        let mut geometry = self.geometry_for_measurement();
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
        geometry.stale_reads.clear();
        geometry.next_layout = Some(Instant::now() + took * LAYOUT_PAUSE);
        geometry.next_observation = (took > CHEAP_LAYOUT).then(|| Instant::now() + took * OBSERVATION_PAUSE);
        geometry.cache = Some(boxes.clone());
        boxes
    }

    /// How long observers have to wait before they look at the page again.
    /// While scripts change a large page, a layout for every round of timers
    /// would take most of the time.
    pub(crate) fn observation_delay(&self) -> Option<Duration> {
        let next = self.geometry.borrow().next_observation.filter(|_| self.layout_stale.get())?;
        next.checked_duration_since(Instant::now()).filter(|delay| !delay.is_zero())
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

    /// The displayed region inherits from its image, independently of the area DOM style.
    pub(crate) fn image_map_cursor(&self, image: NodeId, region: NodeId) -> Option<String> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&region).filter(|style| style.cursor_declared)
            .or_else(|| geometry.styles.get(&image))?;
        style.get("cursor").map(str::to_owned)
    }

    pub(crate) fn computed_cascaded_value(&self, node: NodeId, name: &str, initial: &str) -> Option<String> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&node)?;
        Some(style.get(name).unwrap_or(initial).to_owned())
    }

    pub(crate) fn computed_font_value(&self, node: NodeId, name: &str) -> Option<String> {
        self.element_boxes();
        let geometry = self.geometry.borrow();
        let style = geometry.styles.get(&node)?;
        if name == "font-size" {
            if let Some(size) = geometry.legacy_basefonts.font_size(&self.doc.borrow(), node, &geometry.styles) {
                return Some(format!("{size}px"));
            }
            return Some(style.get(name).unwrap_or("16px").into());
        }
        Some(style.get(name).or_else(|| geometry.legacy_basefonts.face(node)).unwrap_or("sans-serif").into())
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
        if let Some(value) = style.get("color") {
            if let Some(color) = crate::style::resolved_color(value) {
                return Some(color);
            }
        } else if let Some(donnatella_css::Color { r, g, b, .. }) = geometry.legacy_basefonts.color(node) {
            return Some(format!("rgb({r}, {g}, {b})"));
        }
        Some("rgb(0, 0, 0)".into())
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

    /// Collect current image and object representations for script layout.
    fn measurement_images(
        &self, doc: &Document, geometry: &Geometry, viewport: ImageViewport,
    ) -> MeasurementImages {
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
        let mut objects = HashSet::new();
        let mut object_images = HashSet::new();
        for (&node, &(_, representation)) in &geometry.object_sizes {
            let size = match representation {
                ObjectIntrinsicSize::Image(size) => {
                    object_images.insert(node);
                    size
                }
                ObjectIntrinsicSize::Document(size) => size,
            };
            sizes.insert(node, size);
            objects.insert(node);
        }
        MeasurementImages { sizes, unavailable, objects, object_images }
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
        if let Some(tree) = frame_box_tree(&doc, width, height, &geometry.frameset_overrides) {
            return element_boxes(&doc, &tree, &geometry.styles, &mut PseudoBoxes::new()).remove(&node);
        }
        let viewport = ImageViewport { width, height: Some(height), device_pixel_ratio: 1.0 };
        let css = self.stylesheets(&doc, geometry, viewport);
        let page = geometry.styler.style_alone(&doc, node, &css, width, Some(height));
        let MeasurementImages { sizes, unavailable, objects, object_images } = self.measurement_images(&doc, geometry, viewport);
        let metrics = geometry.metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let (tree, _) = donnatella_render::layout_styled_page(
            &doc, &page, width, Some(height), metrics, &sizes, &unavailable,
            &objects, &object_images, &|_| None,
        );
        let boxes = element_boxes(&doc, &tree, &page.elements, &mut PseudoBoxes::new());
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
        geometry.details_measurement = None;
        let doc = self.doc.borrow();
        let viewport = ImageViewport {
            width: geometry.width,
            height: Some(geometry.height),
            device_pixel_ratio: 1.0,
        };
        let css = self.stylesheets(&doc, geometry, viewport);
        let MeasurementImages { sizes, unavailable, objects, object_images } = self.measurement_images(&doc, geometry, viewport);
        let width = geometry.width;
        let height = geometry.height;
        let metrics = geometry.metrics.get_or_insert_with(donnatella_render::PangoMetrics::new);
        let page = geometry.styler.style(&doc, &css, width, Some(height), metrics);
        let mut tree = frame_box_tree(&doc, width, height, &geometry.frameset_overrides).unwrap_or_else(|| {
            donnatella_render::layout_styled_page(
                &doc, &page, width, Some(height), metrics, &sizes, &unavailable, &objects, &object_images, &|_| None,
            ).0
        });
        let mut pseudo_boxes = PseudoBoxes::new();
        let mut boxes = element_boxes(&doc, &tree, &page.elements, &mut pseudo_boxes);
        geometry.scrollports = donnatella_layout::apply_scroll_offsets(&mut tree, &geometry.element_scroll);
        geometry.element_scroll = geometry.scrollports.iter().filter_map(|(&node, port)| {
            (port.offset != [0.0; 2]).then_some((node, port.offset))
        }).collect();
        geometry.viewport_limit = [
            (donnatella_render::content_width(&tree) - width).max(0.0),
            (donnatella_render::content_height(&tree) - height).max(0.0),
        ];
        if !geometry.element_scroll.is_empty() {
            let mut visual = element_boxes(&doc, &tree, &page.elements, &mut PseudoBoxes::new());
            for (&id, rect) in &mut visual {
                if let Some(original) = boxes.get(&id) {
                    rect.unscrolled = [original.x, original.y];
                }
            }
            boxes = visual;
        }
        geometry.legacy_basefonts = LegacyBaseFonts::collect(&doc);
        geometry.styles = page.elements;
        geometry.tree = Some(tree);
        geometry.pseudo_styles = page.pseudo;
        geometry.pseudo_boxes = pseudo_boxes;
        boxes
    }

    /// The document's author CSS: `<style>` elements and linked sheets.
    fn stylesheets(&self, doc: &Document, geometry: &Geometry, viewport: ImageViewport) -> String {
        donnatella_render::collect_author_css_with_request(doc, viewport, &|url, cors| self.load_stylesheet(geometry, url, cors))
    }

    pub(crate) fn load_preceding_stylesheets(&self, before: Option<NodeId>) {
        self.doc.borrow_mut().start_stylesheet_associations();
        let sheets = donnatella_render::author_sheets_before(&self.doc.borrow(), before);
        let geometry = self.geometry.borrow();
        for (node, sheet) in sheets {
            sheet.load_with_request(&|url, cors| self.load_stylesheet(&geometry, url, cors));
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
            let title = donnatella_render::preferred_stylesheet_candidate(&doc, node, &sheet, &|url, cors, integrity| {
                self.load_stylesheet(&geometry, url, cors).is_some_and(|sheet| sheet.matches_integrity(integrity))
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
            let title = donnatella_render::preferred_stylesheet_candidate(&doc, node, sheet, &|url, cors, integrity| {
                geometry.sheets.borrow().get(&(url.to_owned(), cors)).and_then(Option::as_ref).is_some_and(|sheet| sheet.matches_integrity(integrity))
            });
            if title.is_some_and(|title| doc.record_preferred_stylesheet(title)) {
                self.mark_dirty();
            }
        }
    }

    pub(crate) fn cached_stylesheet_resource(&self, url: &str, cors: Option<CorsMode>) -> Option<StylesheetResource> {
        self.geometry.borrow().sheets.borrow().get(&(url.to_owned(), cors))?.clone()
    }

    pub(crate) fn inherit_initial_stylesheet_loader(&self, owner: &DomHost) {
        self.geometry.borrow_mut().stylesheet_loader = owner.geometry.borrow().stylesheet_loader.clone();
    }

    fn load_stylesheet(&self, geometry: &Geometry, url: &str, cors: Option<CorsMode>) -> Option<StylesheetResource> {
        if !self.allow_local_files.get() && crate::is_file_url(url) {
            return None;
        }
        geometry.sheets.borrow_mut().entry((url.to_owned(), cors)).or_insert_with(|| {
            if let Some(load) = &geometry.stylesheet_loader {
                return load(url, cors, self.opaque_origin.get());
            }
            if cors.is_some() { return None; }
            let bytes = self.loader.as_ref()?(url)?;
            Some(StylesheetResource::from_bytes(bytes, false))
        }).clone()
    }

}

fn element_boxes(
    doc: &Document,
    tree: &BoxTree,
    styles: &BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    pseudos: &mut PseudoBoxes,
) -> HashMap<NodeId, ElementBox> {
    let mut own = HashMap::new();
    let mut runs = HashMap::new();
    collect(&tree.root, 0.0, &mut own, &mut runs, pseudos);
    include_inline(doc, DOCUMENT_NODE, styles, &mut own, &runs);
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
    let (border_width, border_style) = node.computed_border();
    let measured = || ElementBox {
        margin: node.used_inline_margin.as_deref().copied()
            .unwrap_or_else(|| std::array::from_fn(|i| px(&props.margin[i]))),
        padding: std::array::from_fn(|i| px(&props.padding[i])),
        border: std::array::from_fn(|i| px(&props.border_width[i])),
        css_border_width: border_width.map(|width| px(&width)),
        css_border_style: *border_style,
        display: Some(props.display),
        rendered_legend: node.rendered_legend,
        fieldset_content_viewport: node.fieldset_content_viewport().filter(|_| {
            use donnatella_layout::Overflow;
            node.props.overflow.iter().any(|mode| matches!(mode, Overflow::Auto | Overflow::Scroll | Overflow::Hidden))
        }),
        base_select_listbox: node.is_base_select_listbox(),
        custom_select_picker: node.custom_select_picker,
        layout_containment: node.establishes_fixed_containing_block(),
        image_button_offset: node.image_button_content_rect().map(|rect| [rect[0] - node.x, rect[1] - node.y]),
        position: Some(props.position),
        border_box: props.box_sizing == BoxSizing::BorderBox,
        iframe_zoom: (props.iframe_zoom != 1.0).then_some(props.iframe_zoom),
        ..rect
    };
    if let Some(element) = node.element {
        match node.kind {
            BoxKind::TextRun => add(runs, element, rect),
            BoxKind::Line | BoxKind::AnonymousBlock | BoxKind::Marker => {}
            _ => {
                if let Some([x, y, width, height]) = node.ruby_base_bounds() {
                    // Ruby columns share their container's ID. Inline ruby
                    // geometry includes all base fragments but no annotations.
                    // A real outer block (including a rendered legend) keeps
                    // its own box when its children form anonymous columns.
                    let base = ElementBox { x, y, width, height, ..measured() };
                    own.entry(element).and_modify(|outer| {
                        if !outer.rendered_legend && outer.display == Some(donnatella_layout::Display::InlineBlock) {
                            outer.union(&base);
                        }
                    }).or_insert(base);
                } else {
                    own.insert(element, measured());
                }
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
    styles: &BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    own: &mut HashMap<NodeId, ElementBox>,
    runs: &HashMap<NodeId, ElementBox>,
) {
    for &child in doc.children(node) {
        include_inline(doc, child, styles, own, runs);
    }
    if own.contains_key(&node) || doc.element_name(node).is_none()
        || styles.get(&node).and_then(|style| style.get("display")) == Some("contents")
    {
        return;
    }
    let mut bounds = runs.get(&node).copied();
    for child in doc.children(node) {
        if let Some(rect) = own.get(child).or_else(|| runs.get(child)) {
            match &mut bounds {
                Some(bounds) => bounds.union(rect),
                None => bounds = Some(ElementBox { display: None, position: None, margin: [0.0; 4], padding: [0.0; 4], border: [0.0; 4], ..*rect }),
            }
        }
    }
    if let Some(bounds) = bounds {
        own.insert(node, bounds);
    }
}

fn current_object_representation(doc: &Document, node: NodeId, revision: u64) -> bool {
    doc.is_live_node(node) && doc.is_connected(node) && doc.is_html_element(node, "object")
        && doc.object_resource_revision(node) == revision
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_slot_rectangles_match_track_layout_after_resize_and_drag() {
        let doc = donnatella_html::parse(
            "<frameset id=outer cols='120,*'><frame id=left>
             <frameset id=right rows='50%,50%'><frame id=upper><frame id=lower></frameset></frameset>",
        );
        let outer = doc.get_element_by_id("outer").unwrap();
        let mut engine = crate::JsEngine::new(doc).unwrap();
        engine.set_viewport(320.0, Some(180.0));
        engine.eval(r#"
            const measure = () => ['outer', 'left', 'right', 'upper', 'lower'].map(id => {
                const element = document.getElementById(id);
                const { x, y, width, height } = element.getBoundingClientRect();
                const rects = element.getClientRects();
                if (rects.length !== 1 || rects[0].x !== x || rects[0].y !== y ||
                    element.clientWidth !== width || element.clientHeight !== height)
                    throw Error(id + ' has inconsistent geometry');
                return [x, y, width, height].join(',');
            }).join(';');
            if (measure() !== '0,0,320,180;0,0,120,180;126,0,194,180;126,0,194,87;126,93,194,87')
                throw Error(measure());
        "#).unwrap();
        engine.set_viewport(430.0, Some(224.0));
        engine.eval(r#"
            if (measure() !== '0,0,430,224;0,0,120,224;126,0,304,224;126,0,304,109;126,115,304,109')
                throw Error(measure());
        "#).unwrap();
        assert!(engine.resize_frameset_divider(outer, DividerAxis::Columns, 1, 203.0));
        engine.eval(r#"
            if (measure() !== '0,0,430,224;0,0,200,224;206,0,224,224;206,0,224,109;206,115,224,109')
                throw Error(measure());
        "#).unwrap();
        engine.eval("document.getElementById('left').setAttribute('noresize', '')").unwrap();
        assert!(!engine.resize_frameset_divider(outer, DividerAxis::Columns, 1, 300.0));
    }

    #[test]
    fn object_image_geometry_uses_only_the_current_loaded_response() {
        let doc = donnatella_html::parse("<!doctype html><object id=o data=a.png></object>");
        let node = doc.get_element_by_id("o").unwrap();
        let mut engine = crate::JsEngine::new(doc.clone()).unwrap();
        engine.eval("const object = document.getElementById('o')").unwrap();
        fn width(engine: &mut crate::JsEngine) -> f64 {
            engine.eval("object.offsetWidth").unwrap().as_number().unwrap()
        }

        assert_eq!(width(&mut engine), 0.0);
        engine.set_object_intrinsic_sizes(&doc, [(node, ObjectIntrinsicSize::Image((24, 17)))].into_iter());
        assert_eq!(width(&mut engine), 24.0);
        assert_eq!(
            engine.eval("object.getBoundingClientRect().height").unwrap().as_number(),
            Some(17.0),
        );
        {
            let mut geometry = engine.host.geometry.borrow_mut();
            geometry.spent = LAYOUT_BUDGET;
            geometry.next_layout = Some(Instant::now() + Duration::from_secs(30));
        }
        engine.eval("object.data = 'b.png'").unwrap();
        assert_eq!(width(&mut engine), 0.0);
        engine.set_object_intrinsic_sizes(&doc, [(node, ObjectIntrinsicSize::Image((24, 17)))].into_iter());
        assert_eq!(width(&mut engine), 0.0, "stale worker snapshot");

        let current = engine.host.doc.borrow().clone();
        engine.set_object_intrinsic_sizes(&current, [(node, ObjectIntrinsicSize::Image((42, 19)))].into_iter());
        assert_eq!(width(&mut engine), 42.0);
        engine.eval("object.type = 'text/html'").unwrap();
        assert_eq!(width(&mut engine), 0.0);
        let current = engine.host.doc.borrow().clone();
        engine.set_object_intrinsic_sizes(&current, [(node, ObjectIntrinsicSize::Image((42, 19)))].into_iter());
        assert_eq!(width(&mut engine), 42.0);
        engine.eval(r#"
            const foreign = document.implementation.createHTMLDocument();
            foreign.body.appendChild(foreign.adoptNode(object));
        "#).unwrap();
        assert_eq!(width(&mut engine), 0.0);
        engine.eval("document.body.appendChild(document.adoptNode(object))").unwrap();
        assert_eq!(width(&mut engine), 0.0);
    }

    #[test]
    fn object_document_geometry_replaces_fallback_only_for_the_current_resource() {
        let doc = donnatella_html::parse(
            "<!doctype html><object id=o data=child.html style='display:inline-block;font-size:0;line-height:0'>
             <span id=fallback style='display:inline-block;width:19px;height:15px'></span>
             </object>",
        );
        let node = doc.get_element_by_id("o").unwrap();
        let mut engine = crate::JsEngine::new(doc.clone()).unwrap();
        engine.eval("const object = document.getElementById('o')").unwrap();
        let assert_geometry = |engine: &mut crate::JsEngine, expected: &str| {
            let actual = engine.eval("[object.offsetWidth, object.offsetHeight, object.firstElementChild.offsetWidth].join(',')")
                .unwrap().as_string().unwrap().to_std_string().unwrap();
            assert_eq!(actual, expected);
        };

        assert_geometry(&mut engine, "19,15,19");
        engine.set_object_intrinsic_sizes(&doc, [(node, ObjectIntrinsicSize::Document((300, 150)))].into_iter());
        assert_geometry(&mut engine, "300,150,0");
        engine.eval("object.data = 'child.svg'").unwrap();
        engine.set_object_intrinsic_sizes(&doc, [(node, ObjectIntrinsicSize::Document((300, 150)))].into_iter());
        assert_geometry(&mut engine, "19,15,19");
        let current = engine.host.doc.borrow().clone();
        engine.set_object_intrinsic_sizes(&current, [(node, ObjectIntrinsicSize::Document((73, 41)))].into_iter());
        assert_geometry(&mut engine, "73,41,0");
        engine.set_object_intrinsic_sizes(&current, std::iter::empty());
        assert_geometry(&mut engine, "19,15,19");
    }

    #[test]
    fn ruby_levels_alternate_around_the_measured_base() {
        let doc = donnatella_html::parse_document(
            "<div><ruby id=r>base<rtc id=first><rt>a</rt></rtc>
             <rtc><rt>b</rt></rtc><rtc><rt>c</rt></rtc></ruby></div>",
        );
        let mut engine = crate::JsEngine::new(doc).unwrap();
        let result = engine.eval(r#"
            const ruby = document.querySelector('#r');
            const first = document.querySelector('#first');
            const annotations = Array.from(ruby.querySelectorAll('rt'));
            function sides() {
                const base = ruby.getBoundingClientRect();
                return annotations.map(rt => {
                    const rect = rt.getBoundingClientRect();
                    return rect.top < base.top ? 'over' : rect.bottom > base.bottom ? 'under' : '?';
                }).join(',');
            }
            const initial = [getComputedStyle(ruby).rubyPosition, sides()];
            ruby.style.rubyPosition = 'under alternate';
            const fromUnder = [ruby.style.rubyPosition, sides()];
            ruby.style.rubyPosition = '';
            first.style.rubyPosition = 'under';
            [...initial, ...fromUnder, sides()].join(';')
        "#).unwrap();
        assert_eq!(result.as_string().unwrap().to_std_string().unwrap(),
            "alternate;over,under,over;alternate under;under,over,under;under,over,under");
    }

    #[test]
    fn inserted_table_cells_get_one_exact_refresh_during_a_layout_pause() {
        let doc = donnatella_html::parse_document(
            "<style>body,table{margin:0;border-spacing:0} td{height:20px;padding:0;line-height:1}</style>
             <table><tbody id=rows><tr><td>old</td></tr></tbody></table>",
        );
        let mut engine = crate::JsEngine::new(doc).unwrap();
        engine.eval("var rows = document.getElementById('rows'); rows.offsetHeight").unwrap();
        let cooldown = Instant::now() + Duration::from_secs(3600);
        {
            let mut geometry = engine.host.geometry.borrow_mut();
            geometry.spent = LAYOUT_BUDGET;
            geometry.spent_alone = [ALONE_BUDGET; 2];
            geometry.next_layout = Some(cooldown);
        }

        let result = engine.eval(
            "var misplaced = document.createElement('td');
             document.body.append(misplaced);
             misplaced.getBoundingClientRect().height",
        ).unwrap();
        assert_eq!(result.as_number(), Some(0.0));
        assert!(engine.host.geometry.borrow().next_table_refresh.is_none());

        let result = engine.eval(
            "var cellMarkup = '<tr><td rowspan=2 id=a>span</td><td>one</td></tr>' +
                              '<tr><td id=b>two</td></tr>';
             rows.innerHTML = cellMarkup;
             var bottom = id => document.getElementById(id).getBoundingClientRect().bottom;
             bottom('a') === 40 && bottom('b') === 40",
        ).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
        assert_eq!(engine.host.geometry.borrow().next_table_refresh, Some(cooldown));

        let cached_boxes = {
            let mut geometry = engine.host.geometry.borrow_mut();
            geometry.next_layout = Some(cooldown);
            geometry.cache.clone().unwrap()
        };
        let result = engine.eval(
            "rows.innerHTML = cellMarkup + '<tr><td id=third>three</td></tr>';
             bottom('third')",
        ).unwrap();
        assert_eq!(result.as_number(), Some(0.0));
        assert!(Rc::ptr_eq(engine.host.geometry.borrow().cache.as_ref().unwrap(), &cached_boxes));
    }

    /// A menu loses entries until it fits, on a page over its layout budget.
    #[test]
    fn a_script_that_shrinks_an_element_until_it_fits_finishes() {
        for spent_alone in [Duration::ZERO, ALONE_BUDGET] {
            let doc = donnatella_html::parse_document(
                "<style>#menu{float:left} i{float:left;width:50px;height:9px}</style>\
                 <div id=menu><i></i><i></i><i></i><i></i><i></i><i></i></div>",
            );
            let mut engine = crate::JsEngine::new(doc).unwrap();
            engine.eval("var menu = document.getElementById('menu'); menu.offsetWidth").unwrap();
            {
                let mut geometry = engine.host.geometry.borrow_mut();
                geometry.spent = LAYOUT_BUDGET;
                geometry.spent_alone = [Duration::ZERO, spent_alone];
                geometry.next_layout = Some(Instant::now() + Duration::from_secs(3600));
            }
            let result = engine.eval(
                "var rounds = 0, LEFT = 4;
                 while (menu.getBoundingClientRect().width > 210 && rounds < 1000) {
                     rounds++;
                     var shown = menu.querySelectorAll('i:not([hidden])');
                     if (shown.length > LEFT) shown[shown.length - 1].hidden = true;
                 }
                 rounds",
            ).unwrap().to_number(&mut engine.ctx).unwrap();
            // The first answer is the last layout's.
            let most = if spent_alone.is_zero() { 3.0 } else { f64::from(MAX_STALE_READS) + 1.0 };
            assert!(result >= 2.0 && result <= most, "{result} rounds");
            // whatever the menu used up, a new dialog can be centered
            engine.host.geometry.borrow_mut().next_layout = Some(Instant::now() + Duration::from_secs(3600));
            let width = engine.eval(
                "var dialog = document.createElement('div'); dialog.style.width = '70px';
                 document.body.appendChild(dialog); dialog.offsetWidth",
            ).unwrap().to_number(&mut engine.ctx).unwrap();
            assert_eq!(width, 70.0);
        }
    }
}
