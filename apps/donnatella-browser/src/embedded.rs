//! Rendering for documents embedded by iframe and frameset browsing contexts.
//!
//! This module has no GTK state: callers provide the child viewport and a
//! resource loader, and receive a decoded bitmap suitable for compositing in
//! the embedding document.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc::{Receiver, TryRecvError}};

use donnatella_dom::{Document, NodeId};
use donnatella_layout::{BoxNode, BoxTree};
use donnatella_render::{DecodedImageResource, Image, ImageResources, PangoMetrics};

use crate::child_history;
use crate::child_runtime::ChildViewport;

/// Rendered state for one child browsing context. Callers retain the DOM and
/// box tree to route hit tests within the child instead of the parent page.
pub(crate) struct EmbeddedDocument {
    pub(crate) url: String,
    pub(crate) base_url: String,
    pub(crate) security_url: String,
    pub(crate) document: Document,
    pub(crate) tree: Box<BoxTree>,
    pub(crate) image: Image,
    pub(crate) nested: HashMap<NodeId, EmbeddedDocument>,
    embedding_source: Option<NestedSource>,
    static_iframe_id: Option<u64>,
    preview_id: Option<u64>,
    owner_resource: Option<LiveSource>,
    offset: [f64; 2],
    pub(crate) paint: ChildPaint,
    source: Arc<str>,
    pub(crate) document_token: Arc<()>,
    pub(crate) load_pending: bool,
    pub(crate) runtime: Option<crate::child_events::Snapshot>,
    pub(crate) history_entry: Option<crate::child_history::Entry>,
    pub(crate) initiator: Option<donnatella_js::NavigationInitiator>,
}

/// Identifies the author-selected source of a live embedded document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveSource {
    Resource(EmbeddedKind, u64),
    Frame(Arc<LiveFrameSource>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LiveFrameSource {
    source: crate::frames::InlineSource,
    sandbox: Option<String>,
}

impl LiveSource {
    pub(crate) fn of(doc: &Document, node: NodeId) -> Option<Self> {
        if doc.is_frame_element(node) {
            Some(Self::Frame(Arc::new(LiveFrameSource {
                source: crate::frames::InlineSource::read(doc, node)?,
                sandbox: iframe_attribute(doc, node, "sandbox").map(str::to_owned),
            })))
        } else {
            let kind = EmbeddedKind::of(doc, node)?;
            Some(Self::Resource(kind, kind.revision(doc, node)))
        }
    }

    pub(crate) fn matches(&self, doc: &Document, node: NodeId) -> bool {
        if !doc.is_live_node(node) || !doc.is_connected(node) || doc.in_dormant_object_declaration(node) {
            return false;
        }
        match self {
            Self::Resource(kind, revision) => EmbeddedKind::of(doc, node) == Some(*kind)
                && kind.revision(doc, node) == *revision
                && (*kind != EmbeddedKind::Embed || !doc.embed_represents_nothing(node)),
            Self::Frame(source) => source.source.matches(doc, node)
                && source.sandbox.as_deref() == iframe_attribute(doc, node, "sandbox"),
        }
    }

    pub(crate) fn is_frame(&self) -> bool {
        matches!(self, Self::Frame(_))
    }
}

fn iframe_attribute<'a>(doc: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
    doc.is_html_element(node, "iframe").then(|| doc.get_attribute(node, name)).flatten()
}

/// An embedding element and the particular live document it displayed.
#[derive(Clone, Debug)]
pub(crate) struct LiveHop {
    pub node: NodeId,
    source: LiveSource,
    pub token: Arc<()>,
}

impl LiveHop {
    pub(crate) fn from_runtime(doc: &Document, node: NodeId, token: Arc<()>) -> Option<Self> {
        let hop = Self { node, source: LiveSource::of(doc, node)?, token };
        hop.matches(doc).then_some(hop)
    }

    pub(crate) fn from_presented(doc: &Document, node: NodeId, child: &EmbeddedDocument) -> Option<Self> {
        child.runtime.as_ref()?;
        let hop = Self { node, source: child.owner_resource.clone()?, token: child.document_token.clone() };
        hop.matches(doc).then_some(hop)
    }

    pub(crate) fn same_path(old: &[Self], new: &[Self]) -> bool {
        old.len() == new.len() && old.iter().zip(new)
            .all(|(old, new)| old.node == new.node && Arc::ptr_eq(&old.token, &new.token))
    }

    pub(crate) fn is_frame(&self) -> bool {
        self.source.is_frame()
    }

    pub(crate) fn matches(&self, doc: &Document) -> bool {
        self.source.matches(doc, self.node)
            && doc.dialog_allows_interaction(self.node)
            && crate::form_state::disclosure_visible(doc, self.node)
    }
}

pub(crate) struct LiveHit<'a> {
    pub path: Vec<LiveHop>,
    pub document: &'a EmbeddedDocument,
    pub node: NodeId,
    pub point: [f64; 2],
}

impl LiveHit<'_> {
    pub(crate) fn static_link(&self) -> Option<NestedStaticLink> {
        let leaf = self.document;
        EmbeddedDocument::static_link_at(&leaf.document, &leaf.tree, &leaf.nested, self.node, self.point)
    }
}

/// Enter the exact live bitmap under the hit, preserving every viewport transform.
pub(crate) fn live_nested_hit<'a>(
    doc: &Document, tree: &BoxTree, nested: &'a HashMap<NodeId, EmbeddedDocument>,
    hit: NodeId, point: [f64; 2],
) -> Option<LiveHit<'a>> {
    let child = nested.get(&hit)?;
    let hop = LiveHop::from_presented(doc, hit, child)?;
    let point = child.point_from_parent(tree, hit, point)?;
    let [px, py] = [point[0] - child.offset[0], point[1] - child.offset[1]];
    if !(0.0..f64::from(child.image.width)).contains(&px) || !(0.0..f64::from(child.image.height)).contains(&py) {
        return None;
    }
    let node = donnatella_layout::hit_test_visible_overflow(&child.tree.root, point[0], point[1])?;
    if let Some(mut deeper) = live_nested_hit(&child.document, &child.tree, &child.nested, node, point) {
        deeper.path.insert(0, hop);
        return Some(deeper);
    }
    Some(LiveHit { path: vec![hop], document: child, node, point })
}

/// Test the containing document's divider before entering a neighboring frame.
pub(crate) fn live_divider_at(
    doc: &Document, tree: &BoxTree, paint: &ChildPaint, nested: &HashMap<NodeId, EmbeddedDocument>,
    point: [f64; 2],
) -> Option<(Vec<LiveHop>, crate::frames::FrameDivider, [f64; 2])> {
    if let Some(divider) = paint.frameset.iter().flat_map(|frameset| &frameset.dividers)
        .find(|divider| divider.resizable && divider.contains(point))
    {
        return Some((Vec::new(), divider.clone(), point));
    }
    let node = donnatella_layout::hit_test_visible_overflow(&tree.root, point[0], point[1])?;
    let child = nested.get(&node)?;
    let hop = LiveHop::from_presented(doc, node, child)?;
    let point = child.point_from_parent(tree, node, point)?;
    if !(0..2).all(|axis| {
        let size = [child.image.width, child.image.height][axis];
        (0.0..f64::from(size)).contains(&(point[axis] - child.offset[axis]))
    }) {
        return None;
    }
    let (mut path, divider, point) = live_divider_at(&child.document, &child.tree, &child.paint, &child.nested, point)?;
    path.insert(0, hop);
    Some((path, divider, point))
}

/// Status preview for a map in a retained live descendant. `Some(None)`
/// means the pointer is over a mapped image without an eligible region.
pub(crate) fn live_nested_map_preview(
    doc: &Document, tree: &BoxTree, nested: &HashMap<NodeId, EmbeddedDocument>,
    hit: NodeId, point: [f64; 2],
) -> Option<Option<String>> {
    let stale = |doc: &Document, children: &HashMap<NodeId, EmbeddedDocument>, node| {
        children.get(&node).and_then(|child| child.owner_resource.as_ref())
            .is_some_and(|source| !source.matches(doc, node))
    };
    if stale(doc, nested, hit) { return Some(None); }
    let hit = live_nested_hit(doc, tree, nested, hit, point)?;
    let child = hit.document;
    if stale(&child.document, &child.nested, hit.node) { return Some(None); }
    let doc = &child.document;
    if !crate::image_map::has_map(doc, hit.node) { return None; }
    let preview = (|| {
        if !crate::image_map::allows_focus(doc, hit.node) { return None; }
        let image = crate::image_map::image_box(doc, &child.tree.root, hit.node)?;
        let area = crate::image_map::area_at(doc, hit.node, (hit.point[0], hit.point[1]), crate::image_rect(image))?;
        if !crate::image_map::allows_focus(doc, area) { return None; }
        let href = crate::image_map::area_href(doc, hit.node, area)?;
        if doc.content_attribute(area, "download").is_some() { return None; }
        if crate::frames::link_target(doc, area).is_some_and(|target| {
            !target.is_empty() && !target.eq_ignore_ascii_case("_self")
        }) { return None; }
        let url = crate::image_map::link_url(doc, href);
        allowed_from(&child.security_url, &url).then_some(url)
    })();
    Some(preview)
}

/// Sequential focus targets in live descendant scopes, in document/tab order.
pub(crate) fn live_nested_focus_targets(
    doc: &Document, tree: &BoxTree, nested: &HashMap<NodeId, EmbeddedDocument>,
) -> Vec<(Vec<LiveHop>, NodeId, crate::link_focus::Rect)> {
    let mut groups = Vec::new();
    for node in doc.get_elements_by_tag_name("*") {
        let Some(child) = nested.get(&node) else { continue };
        if !crate::image_map::allows_focus(doc, node) { continue; }
        let Some(hop) = LiveHop::from_presented(doc, node, child) else { continue };
        let Some([left, top, width, height]) = nested_iframe_bounds(&tree.root, node) else { continue };
        if width <= 0. || height <= 0. || child.image.width == 0 || child.image.height == 0 { continue; }
        let mut inner = child.focus_targets();
        for (path, _, rect) in &mut inner {
            path.insert(0, hop.clone());
            rect.0 = left + (rect.0 - child.offset[0]) * width / f64::from(child.image.width);
            rect.1 = top + (rect.1 - child.offset[1]) * height / f64::from(child.image.height);
            rect.2 *= width / f64::from(child.image.width);
            rect.3 *= height / f64::from(child.image.height);
        }
        let index = doc.get_attribute(node, "tabindex").and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(0);
        if index >= 0 { groups.push((index == 0, index, inner)); }
    }
    groups.sort_by_key(|(ordinary, index, _)| (*ordinary, *index));
    groups.into_iter().flat_map(|(_, _, inner)| inner).collect()
}

impl EmbeddedDocument {
    fn repaint_marquees(
        &mut self, offsets: Option<&HashMap<NodeId, [f64; 2]>>, descendant_changed: bool, metrics: &PangoMetrics,
    ) -> bool {
        if let Some(offsets) = offsets {
            self.paint.update_marquee_frame(&mut self.tree, &mut self.image, self.offset, offsets, metrics)
        } else if descendant_changed {
            self.paint.render(&self.tree, self.offset, metrics).is_some_and(|image| {
                self.image = image;
                true
            })
        } else {
            false
        }
    }

    fn focus_targets(&self) -> Vec<(Vec<LiveHop>, NodeId, crate::link_focus::Rect)> {
        let mut ordered = Vec::new();
        let targets = crate::frames::child_focus_targets(&self.document, &self.tree);
        let mut nested = live_nested_focus_targets(&self.document, &self.tree, &self.nested);
        for node in self.document.get_elements_by_tag_name("*") {
            if let Some(target) = targets.iter().find(|target| target.node == node) {
                if let Some(&rect) = target.rects.first() {
                    let index = self.document.get_attribute(node, "tabindex").and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(0);
                    if index >= 0 { ordered.push((index == 0, index, (Vec::new(), node, rect))); }
                }
            }
            let mut selected = Vec::new();
            nested.retain(|entry| {
                if entry.0.first().is_some_and(|hop| hop.node == node) { selected.push(entry.clone()); false } else { true }
            });
            let index = self.document.get_attribute(node, "tabindex").and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(0);
            if index >= 0 { for item in selected { ordered.push((index == 0, index, item)); } }
        }
        ordered.sort_by_key(|(ordinary, index, _)| (*ordinary, *index));
        ordered.into_iter().map(|(_, _, item)| item).collect()
    }
}

/// Plan a bottom-up reveal without mutating the presented snapshots.
pub(crate) fn plan_focus_reveal(
    doc: &Document, tree: &BoxTree, nested: &HashMap<NodeId, EmbeddedDocument>,
    path: &[LiveHop], node: NodeId,
) -> Option<(crate::link_focus::Rect, Vec<[f64; 2]>)> {
    let (hop, rest) = path.split_first()?;
    let child = nested.get(&hop.node)?;
    let presented = LiveHop::from_presented(doc, hop.node, child)?;
    if !Arc::ptr_eq(&presented.token, &hop.token) || !hop.matches(doc) { return None; }
    let (rect, offsets) = if rest.is_empty() {
        let target = crate::frames::child_focus_targets(&child.document, &child.tree)
            .into_iter().find(|target| target.node == node)?;
        (*target.rects.first()?, Vec::new())
    } else {
        plan_focus_reveal(&child.document, &child.tree, &child.nested, rest, node)?
    };
    let viewport = [f64::from(child.image.width), f64::from(child.image.height)];
    if viewport[0] <= 0. || viewport[1] <= 0. { return None; }
    let offset = child.paint.constrain(crate::frame_scroll::Motion::Reveal(rect).target(child.offset, viewport));
    let [left, top, width, height] = nested_iframe_bounds(&tree.root, hop.node)?;
    if width <= 0. || height <= 0. { return None; }
    let rect = (left + (rect.0 - offset[0]) * width / viewport[0],
        top + (rect.1 - offset[1]) * height / viewport[1],
        rect.2 * width / viewport[0], rect.3 * height / viewport[1]);
    let mut all = vec![offset];
    all.extend(offsets);
    Some((rect, all))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NestedSource {
    pub(crate) src: Option<String>,
    pub(crate) srcdoc: Option<String>,
    pub(crate) base_url: String,
    pub(crate) sandbox: Option<String>,
}

impl NestedSource {
    pub(crate) fn for_element(doc: &Document, node: NodeId, base_url: &str) -> Self {
        let srcdoc = iframe_attribute(doc, node, "srcdoc").map(str::to_owned);
        Self {
            src: srcdoc.is_none().then(|| doc.get_attribute(node, "src")).flatten().map(str::to_owned),
            srcdoc,
            base_url: base_url.split_once('#').map_or(base_url, |(base, _)| base).to_owned(),
            sandbox: iframe_attribute(doc, node, "sandbox").map(str::to_owned),
        }
    }

    pub(crate) fn same_attributes(&self, other: &Self) -> bool {
        self.src == other.src && self.srcdoc == other.srcdoc && self.sandbox == other.sandbox
    }

    fn allows_scripts(&self) -> bool {
        self.sandbox.as_deref().is_none_or(|value| {
            value.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case("allow-scripts"))
        })
    }
}

impl EmbeddedDocument {
    pub(crate) fn viewport_offset(&self) -> [f64; 2] {
        self.offset
    }

    /// Project a parent point into this document. Captured pointers may be
    /// outside the embedded viewport, so callers decide whether to clip.
    pub(crate) fn point_from_parent(
        &self, tree: &BoxTree, node: NodeId, point: [f64; 2],
    ) -> Option<[f64; 2]> {
        let [left, top, width, height] = nested_iframe_bounds(&tree.root, node)?;
        if width <= 0.0 || height <= 0.0 { return None; }
        Some([
            (point[0] - left) * f64::from(self.image.width) / width + self.offset[0],
            (point[1] - top) * f64::from(self.image.height) / height + self.offset[1],
        ])
    }

    pub(crate) fn point_to_parent(
        &self, tree: &BoxTree, node: NodeId, point: [f64; 2],
    ) -> Option<[f64; 2]> {
        let [left, top, width, height] = nested_iframe_bounds(&tree.root, node)?;
        let [raster_width, raster_height] = [self.image.width, self.image.height].map(f64::from);
        if width <= 0.0 || height <= 0.0 || raster_width == 0.0 || raster_height == 0.0 { return None; }
        Some([
            left + (point[0] - self.offset[0]).clamp(0.0, raster_width) * width / raster_width,
            top + (point[1] - self.offset[1]).clamp(0.0, raster_height) * height / raster_height,
        ])
    }

    fn nested_link_at(&self, point: [f64; 2]) -> Option<(Vec<NodeId>, NodeId, NodeId)> {
        let [x, y] = [point[0] - self.offset[0], point[1] - self.offset[1]];
        if !(0.0..f64::from(self.image.width)).contains(&x)
            || !(0.0..f64::from(self.image.height)).contains(&y)
        {
            return None;
        }
        let hit = donnatella_layout::hit_test_visible_overflow(&self.tree.root, point[0], point[1])?;
        if !self.document.dialog_allows_interaction(hit)
            || !crate::form_state::disclosure_visible(&self.document, hit)
        {
            return None;
        }
        if self.nested.contains_key(&hit) {
            return Self::static_link_path_at(&self.tree, &self.nested, hit, point);
        }
        let link = crate::pressed_anchor(&self.document, hit)?;
        self.document.is_html_element(link, "a").then_some((Vec::new(), link, hit))
    }

    fn static_link_path_at(
        tree: &BoxTree, nested: &HashMap<NodeId, EmbeddedDocument>, hit: NodeId, point: [f64; 2],
    ) -> Option<(Vec<NodeId>, NodeId, NodeId)> {
        let child = nested.get(&hit)?;
        if child.runtime.is_some() || child.static_iframe_id.is_none() {
            return None;
        }
        let point = child.point_from_parent(tree, hit, point)?;
        let (mut path, link, leaf_hit) = child.nested_link_at(point)?;
        path.insert(0, hit);
        Some((path, link, leaf_hit))
    }

    fn fragment_for_link(&self, link: NodeId) -> Option<String> {
        let (url, target) = link_for_hit(&self.document, link)?;
        if target.is_some_and(|target| !target.is_empty() && !target.eq_ignore_ascii_case("_self"))
            || !url.contains('#')
            || !crate::fragment::same_document(&self.url, &url)
        {
            return None;
        }
        Some(url)
    }

    #[cfg(test)]
    pub(crate) fn nested_fragment_at(&self, x: f64, y: f64) -> Option<(Vec<NodeId>, String)> {
        let point = [x + self.offset[0], y + self.offset[1]];
        let hit = donnatella_layout::hit_test_visible_overflow(&self.tree.root, point[0], point[1])?;
        let fragment = Self::static_fragment_at(&self.document, &self.tree, &self.nested, hit, point)?;
        Some((fragment.path, fragment.url))
    }

    fn set_nested_pointer_active(
        &mut self, path: &[NodeId], hit: Option<NodeId>, metrics: &PangoMetrics,
    ) -> bool {
        if let Some((&node, rest)) = path.split_first() {
            let Some(child) = self.nested.get_mut(&node) else { return false };
            if !child.set_nested_pointer_active(rest, hit, metrics) { return false; }
            self.paint.set_image(node, child.image.clone());
        } else if self.document.set_pointer_active(hit) {
            let (tree, positions) = self.paint.layout(&self.document, None, metrics);
            let extent = ChildPaint::extent(&tree);
            self.offset = self.paint.constrain_to(self.offset, extent);
            self.paint.set_extent(extent);
            self.paint.scrollports = positions;
            let (tree, marquee_base) = self.paint.marquee_layout(tree);
            *self.tree = tree;
            self.paint.set_marquee_base(marquee_base);
        } else {
            return false;
        }
        let Some(image) = self.paint.render(&self.tree, self.offset, metrics) else { return false };
        self.image = image;
        true
    }

    /// Repaint a static preview through the captured live hosts, checking
    /// each host's identity before changing a descendant's active state.
    pub(crate) fn repaint_static_link(
        document: &Document, nested: &mut HashMap<NodeId, EmbeddedDocument>, paint: &mut ChildPaint,
        live_path: &[LiveHop], link: &NestedStaticLink, active: bool, metrics: &PangoMetrics,
    ) -> bool {
        let (node, child) = if let Some((hop, rest)) = live_path.split_first() {
            let Some(child) = nested.get_mut(&hop.node) else { return false };
            if LiveHop::from_presented(document, hop.node, child)
                .is_none_or(|current| !Arc::ptr_eq(&hop.token, &current.token))
                || !Self::repaint_static_link(&child.document, &mut child.nested, &mut child.paint,
                    rest, link, active, metrics)
            {
                return false;
            }
            let Some(image) = child.paint.render(&child.tree, child.offset, metrics) else { return false };
            child.image = image;
            (hop.node, child)
        } else {
            if !Self::static_link_is_current(document, nested, link) {
                return false;
            }
            let Some((&node, rest)) = link.path.split_first() else { return false };
            let Some(child) = nested.get_mut(&node) else { return false };
            if !child.set_nested_pointer_active(rest, active.then_some(link.hit), metrics) { return false; }
            (node, child)
        };
        paint.set_image(node, child.image.clone());
        true
    }

    pub(crate) fn activate_nested_fragment(
        &mut self,
        path: &[NodeId],
        url: &str,
        metrics: &PangoMetrics,
    ) -> bool {
        if let Some((&node, rest)) = path.split_first() {
            let Some(child) = self.nested.get_mut(&node) else { return false };
            if !child.activate_nested_fragment(rest, url, metrics) { return false; }
            self.paint.set_image(node, child.image.clone());
            let Some(image) = self.paint.render(&self.tree, self.offset, metrics) else { return false };
            self.image = image;
            return true;
        }
        if !crate::fragment::same_document(&self.url, url) { return false; }
        self.url = url.to_owned();
        self.document.set_url(Some(url.to_owned()));
        let fragment = url.split_once('#').map_or("", |(_, fragment)| fragment);
        let (tree, _) = self.paint.layout(&self.document, None, metrics);
        let extent = ChildPaint::extent(&tree);
        let y = crate::fragment::scroll_y(&self.document, &tree.root, fragment).unwrap_or(0.0);
        let offset = self.paint.constrain_to([self.offset[0], y], extent);
        self.paint.set_extent(extent);
        let (tree, marquee_base) = self.paint.marquee_layout(tree);
        let Some(image) = self.paint.render(&tree, offset, metrics) else { return false };
        self.paint.set_marquee_base(marquee_base);
        *self.tree = tree;
        self.image = image;
        self.offset = offset;
        true
    }

    #[cfg(test)]
    pub(crate) fn static_fragment_at(
        document: &Document, tree: &BoxTree, nested: &HashMap<NodeId, EmbeddedDocument>,
        hit: NodeId, point: [f64; 2],
    ) -> Option<crate::frames::NestedFragment> {
        let link = Self::static_link_at(document, tree, nested, hit, point)?;
        Self::static_fragment_for_link(document, nested, link)
    }

    pub(crate) fn static_fragment_for_link(
        document: &Document, nested: &HashMap<NodeId, EmbeddedDocument>, link: NestedStaticLink,
    ) -> Option<crate::frames::NestedFragment> {
        let (leaf, sources, preview_ids) = Self::static_preview(document, nested, &link.path)?;
        if preview_ids != link.preview_ids {
            return None;
        }
        let url = leaf.fragment_for_link(link.link)?;
        let activates_declaration = crate::fragment::declared_object(&leaf.document, &url).is_some();
        Some(crate::frames::NestedFragment { path: link.path, url, sources, preview_ids, activates_declaration })
    }

    pub(crate) fn static_link_at(
        document: &Document, tree: &BoxTree, nested: &HashMap<NodeId, EmbeddedDocument>,
        hit: NodeId, point: [f64; 2],
    ) -> Option<NestedStaticLink> {
        if !document.dialog_allows_interaction(hit) || !crate::form_state::disclosure_visible(document, hit) {
            return None;
        }
        let (path, link, hit) = Self::static_link_path_at(tree, nested, hit, point)?;
        let (_, _, preview_ids) = Self::static_preview(document, nested, &path)?;
        Some(NestedStaticLink { path, preview_ids, link, hit })
    }

    fn static_link_is_current(
        document: &Document, nested: &HashMap<NodeId, EmbeddedDocument>, link: &NestedStaticLink,
    ) -> bool {
        Self::static_preview(document, nested, &link.path)
            .is_some_and(|(leaf, _, ids)| ids == link.preview_ids && leaf.document.is_connected(link.link))
    }

    pub(crate) fn capture_nested_fragment(
        document: &Document, nested: &HashMap<NodeId, EmbeddedDocument>, path: Vec<NodeId>, url: String,
    ) -> Option<crate::frames::NestedFragment> {
        let (leaf, sources, preview_ids) = Self::static_preview(document, nested, &path)?;
        if !crate::fragment::same_document(&leaf.url, &url) {
            return None;
        }
        let activates_declaration = crate::fragment::declared_object(&leaf.document, &url).is_some();
        Some(crate::frames::NestedFragment { path, url, sources, preview_ids, activates_declaration })
    }

    fn static_preview<'a>(
        document: &Document, nested: &'a HashMap<NodeId, EmbeddedDocument>, path: &[NodeId],
    ) -> Option<(&'a EmbeddedDocument, Vec<NestedSource>, Vec<u64>)> {
        let mut sources = Vec::with_capacity(path.len());
        let mut preview_ids = Vec::with_capacity(path.len());
        let mut children = nested;
        let mut parent = document;
        let mut leaf = None;
        for &node in path {
            if !parent.is_frame_element(node) || !parent.is_connected(node) {
                return None;
            }
            let child = children.get(&node)?;
            let source = NestedSource::for_element(parent, node, &document_base_url(parent));
            if child.runtime.is_some() || child.embedding_source.as_ref() != Some(&source) {
                return None;
            }
            sources.push(source);
            preview_ids.push(child.static_iframe_id?);
            parent = &child.document;
            children = &child.nested;
            leaf = Some(child);
        }
        Some((leaf?, sources, preview_ids))
    }

    pub(crate) fn into_frame(self, slot: crate::frames::FrameSlot) -> crate::frames::FrameContent {
        let targets = crate::frames::child_focus_targets(&self.document, &self.tree);
        let scripted = self.runtime.is_some();
        let (forms, revision) = self.runtime
            .map_or_else(Default::default, |snapshot| (snapshot.forms, snapshot.revision));
        crate::frames::FrameContent {
            slot,
            targets,
            source: self.source,
            document_token: self.document_token,
            scripted,
            forms,
            revision,
            history_entry: self.history_entry,
            initiator: self.initiator,
            base_url: self.base_url,
            security_url: self.security_url,
            document: self.document,
            tree: *self.tree,
            image: self.image,
            nested: self.nested,
            nested_fragments: Default::default(),
            paint: self.paint,
            offset: self.offset,
            scrolling: true,
            scrollbars_always: false,
        }
    }
}

/// The exact hyperlink and sequence of static previews pressed by the pointer.
#[derive(Clone)]
pub(crate) struct NestedStaticLink {
    pub(crate) path: Vec<NodeId>,
    preview_ids: Vec<u64>,
    link: NodeId,
    pub(crate) hit: NodeId,
}

impl NestedStaticLink {
    pub(crate) fn same_link(&self, other: &Self) -> bool {
        self.link == other.link && self.path == other.path && self.preview_ids == other.preview_ids
    }
}

/// Fetched child source after redirects, with the response's effective URL
/// retained for the child document's base URL.
#[derive(Clone)]
pub(crate) struct EmbeddedResponse {
    pub(crate) policy: donnatella_dom::Policy,
    pub(crate) status: u16,
    pub(crate) url: String,
    pub(crate) content_type: String,
    pub(crate) body: Vec<u8>,
    pub(crate) refresh_header: Option<String>,
    pub(crate) default_style: Option<String>,
    pub(crate) referrer_policy: Option<donnatella_net::ReferrerPolicy>,
    pub(crate) image_preloads: donnatella_render::ResponseImagePreloads,
}

impl EmbeddedResponse {
    pub(crate) fn from_fetch(response: donnatella_net::FetchResponse, default_type: &str) -> Self {
        Self {
            policy: donnatella_dom::Policy::response(&response.final_url.to_string(), &response.headers),
            status: response.status,
            url: response.final_url.to_string(),
            content_type: response.header("content-type").unwrap_or(default_type).into(),
            refresh_header: response.header("refresh").map(str::to_owned),
            default_style: donnatella_render::default_stylesheet_set(&response).map(str::to_owned),
            referrer_policy: response.referrer_policy(),
            image_preloads: donnatella_render::ResponseImagePreloads::from_response(&response),
            body: response.body,
        }
    }

    pub(crate) fn cancels_navigation(&self) -> bool {
        matches!(self.status, 204 | 205)
    }

    pub(crate) fn from_blob_url(loader: &donnatella_js::BlobUrlLoader, url: &str) -> Option<Self> {
        loader.fetch(url).map(|response| Self::from_fetch(response, ""))
    }

    pub(crate) fn decode_markup(
        &self, media_type: &str, parent: Option<(&str, &str)>, scripting: bool,
    ) -> donnatella_html::DecodedMarkup {
        if object_mime(media_type) == "text/plain" {
            use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

            let (encoding, skip) = Encoding::for_bom(&self.body).unwrap_or_else(|| {
                let charset = donnatella_html::content_type_charset_parameter(self.content_type.as_bytes());
                let encoding = charset.as_deref().and_then(Encoding::for_label_no_replacement)
                    .unwrap_or_else(|| if std::str::from_utf8(&self.body).is_ok() { UTF_8 } else { WINDOWS_1252 });
                (encoding, 0)
            });
            return donnatella_html::DecodedMarkup {
                text: encoding.decode_without_bom_handling(&self.body[skip..]).0.into_owned(),
                encoding: encoding.name(),
            };
        }
        let xml = media_type.to_ascii_lowercase().contains("xml") || self.url.ends_with(".xhtml");
        let inherited = parent.and_then(|(parent_url, encoding)| {
            let parent = donnatella_net::Url::parse(parent_url).ok()?;
            let child = donnatella_net::Url::parse(&self.url).ok()?;
            parent.same_http_origin(&child).then_some(encoding)
        });
        donnatella_html::decode_markup_with_scripting(&self.body, &self.content_type, xml, inherited, scripting)
    }
}

pub(crate) const MAX_NESTED_EMBED_DEPTH: usize = 8;
pub(crate) const MAX_NESTED_EMBED_DOCUMENTS: usize = 128;
pub(crate) const MAX_NESTED_EMBED_PIXELS: usize = 16 * 1024 * 1024;
const MAX_NESTED_RESPONSE_CACHE_ENTRIES: usize = 128;
pub(crate) const MAX_NESTED_RESPONSE_CACHE_BYTES: usize = 16 * 1024 * 1024;

type PreviewObject = (u64, NodeId);

struct PreviewRequest {
    url: String,
    state: PreviewResponse,
}

enum PreviewResponse {
    Pending(Receiver<Option<EmbeddedResponse>>),
    Failed,
    Uncached,
}

enum PreviewFetch {
    Pending,
    Ready(Option<Arc<EmbeddedResponse>>),
    FetchSynchronously,
}

#[derive(Default)]
pub(crate) struct NestedResponseCache {
    entries: HashMap<String, Arc<EmbeddedResponse>>,
    bytes: usize,
    preview_requests: HashMap<PreviewObject, PreviewRequest>,
    seen_previews: HashSet<PreviewObject>,
}

impl NestedResponseCache {
    fn get(&self, url: &str) -> Option<Arc<EmbeddedResponse>> {
        self.entries.get(url).cloned()
    }

    fn insert(&mut self, url: String, response: Arc<EmbeddedResponse>) {
        let response_bytes = response.body.len();
        if self.entries.contains_key(&url)
            || self.entries.len() >= MAX_NESTED_RESPONSE_CACHE_ENTRIES
            || self.bytes.saturating_add(response_bytes) > MAX_NESTED_RESPONSE_CACHE_BYTES
        {
            return;
        }
        self.bytes += response_bytes;
        self.entries.insert(url, response);
    }

    fn fetch_preview(
        &mut self, key: PreviewObject, url: &str,
        start: impl FnOnce() -> Receiver<Option<EmbeddedResponse>>,
    ) -> PreviewFetch {
        if let Some(response) = self.get(url) {
            return PreviewFetch::Ready(Some(response));
        }
        self.seen_previews.insert(key);
        let request = self.preview_requests.entry(key).or_insert_with(|| PreviewRequest {
            url: String::new(),
            state: PreviewResponse::Uncached,
        });
        if request.url != url {
            request.url = url.to_owned();
            request.state = PreviewResponse::Pending(start());
        }
        let response = match &request.state {
            PreviewResponse::Pending(receiver) => match receiver.try_recv() {
                Ok(response) => response,
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) => return PreviewFetch::Pending,
            },
            PreviewResponse::Failed => return PreviewFetch::Ready(None),
            PreviewResponse::Uncached => return PreviewFetch::FetchSynchronously,
        };
        let Some(response) = response.map(Arc::new) else {
            request.state = PreviewResponse::Failed;
            return PreviewFetch::Ready(None);
        };
        // Oversized responses can serve this paint, but keep the existing
        // cache limits when the preview is painted again.
        request.state = PreviewResponse::Uncached;
        self.insert(url.to_owned(), response.clone());
        PreviewFetch::Ready(Some(response))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize { self.entries.len() }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize { self.bytes }
}

struct NestedBudget {
    remaining: usize,
    pixels: usize,
}

struct NestedPaint<'a> {
    budget: NestedBudget,
    responses: &'a mut NestedResponseCache,
    iframes: &'a mut crate::nested_iframes::NestedIframes,
    load_stylesheet: &'a dyn Fn(&str, &str, Option<donnatella_net::CorsMode>, bool) -> Option<donnatella_render::StylesheetResource>,
    image_client: Option<&'a donnatella_net::Client>,
    preview_wake: Option<&'a ObjectWake>,
}

pub(crate) fn fetch_stylesheet(
    security_url: &str, url: &str, cors: Option<donnatella_net::CorsMode>, opaque: bool,
) -> Option<donnatella_render::StylesheetResource> {
    if !allowed_from(security_url, url) { return None; }
    donnatella_render::fetch_stylesheet_resource(&crate::page_client(), security_url, url, cors, opaque)
}

/// Parse, style, lay out, and paint one embedded HTML or XHTML document.
/// Relative resources resolve against `base_url`, and layout uses the child
/// browsing context's viewport dimensions rather than the parent viewport.
pub(crate) fn render_embedded_document(
    source: &str,
    base_url: &str,
    content_type: &str,
    width: u32,
    height: u32,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Option<EmbeddedDocument> {
    render_embedded_document_with_frame_margins(source, base_url, content_type, width, height, None, None, load)
}

pub(crate) fn render_embedded_document_with_frame_margins(
    source: &str,
    base_url: &str,
    content_type: &str,
    width: u32,
    height: u32,
    margin_width: Option<&str>,
    margin_height: Option<&str>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Option<EmbeddedDocument> {
    let fetch = |url: &str| {
        load(url).map(|body| EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: url.to_owned(),
            content_type: "text/html".to_owned(),
            body,
        })
    };
    render_embedded_document_with_base(
        source, base_url, base_url, base_url, content_type, [width, height], true,
        (margin_width, margin_height), &fetch, load,
    )
}

fn render_embedded_document_with_base(
    source: &str,
    document_url: &str,
    inherited_base: &str,
    security_url: &str,
    content_type: &str,
    [width, height]: [u32; 2],
    scripting: bool,
    (margin_width, margin_height): (Option<&str>, Option<&str>),
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Option<EmbeddedDocument> {
    let doc = parse_embedded_document(source, document_url, inherited_base, content_type, scripting, (margin_width, margin_height));
    let mut nested_responses = NestedResponseCache::default();
    let load_stylesheet = |_: &str, url: &str, cors: Option<donnatella_net::CorsMode>, _| {
        if cors.is_some() { return None; }
        load(url).map(|bytes| donnatella_render::StylesheetResource::from_bytes(bytes, false))
    };
    paint_embedded_document(
        doc, Arc::from(source), [width.clamp(1, 4096), height.clamp(1, 4096)], 1.0,
        security_url, document_url, None, None, Default::default(), fetch, load,
        &load_stylesheet, None, &mut nested_responses, &mut Default::default(), false, None, None, Default::default(),
    ).map(|document| *document)
}

pub(crate) fn parse_embedded_document(
    source: &str,
    document_url: &str,
    inherited_base: &str,
    content_type: &str,
    scripting: bool,
    (margin_width, margin_height): (Option<&str>, Option<&str>),
) -> Document {
    parse_embedded_document_with_fallback(source, document_url, inherited_base, content_type,
        scripting, (margin_width, margin_height)).0
}

/// Return the alternate HTML source when the live parser must use a noframes body.
pub(crate) fn parse_embedded_document_with_fallback(
    source: &str,
    document_url: &str,
    inherited_base: &str,
    content_type: &str,
    scripting: bool,
    (margin_width, margin_height): (Option<&str>, Option<&str>),
) -> (Document, Option<String>) {
    let parse_html = || donnatella_html::parse_document_with_scripting(source, scripting);
    let mime = object_mime(content_type);
    let try_xml = mime.contains("xml") || document_url.ends_with(".xhtml")
        || source.trim_start().starts_with("<?xml");
    let mut doc = if mime == "text/plain" {
        plain_text_document(source, scripting)
    } else if let Some(doc) = crate::xml_document::parse(source, document_url, content_type, try_xml) {
        doc
    } else {
        parse_html()
    };
    let alternate = crate::frames::activate_empty_frameset_fallback(&mut doc);
    let scripting = scripting && doc.scripting_enabled;
    let doc = finish_embedded_document(doc, document_url, inherited_base, scripting, (margin_width, margin_height));
    (doc, alternate)
}

fn plain_text_document(source: &str, scripting: bool) -> Document {
    let mut doc = donnatella_html::parse_document_with_scripting(
        "<!doctype html><pre style='white-space:pre-wrap; overflow-wrap:break-word'></pre>",
        scripting,
    );
    doc.content_type = Some("text/plain");
    let pre = doc.get_elements_by_tag_name("pre")[0];
    let text = doc.create_text(&source.replace("\r\n", "\n").replace('\r', "\n"));
    doc.append_child(pre, text);
    doc
}

fn finish_embedded_document(
    mut doc: Document,
    document_url: &str,
    inherited_base: &str,
    scripting: bool,
    (margin_width, margin_height): (Option<&str>, Option<&str>),
) -> Document {
    doc.scripting_enabled = scripting;
    doc.container_frame_margin_width = margin_width.map(str::to_owned);
    doc.container_frame_margin_height = margin_height.map(str::to_owned);
    let document_url = document_url.to_owned();
    doc.set_url(Some(document_url.clone()));
    crate::fragment::activate_declared_object(&mut doc, &document_url);
    if inherited_base != document_url {
        doc.inherited_base_url = Some(inherited_base.to_owned());
    }
    doc
}

pub(crate) enum LiveChild {
    Resource(ObjectDocument),
    Frame,
}

pub(crate) struct EmbeddedObjectPaint<'a> {
    pub(crate) resources: ObjectResources,
    pub(crate) live_frames: bool,
    pub(crate) render: &'a mut dyn FnMut(&Document, NodeId, LiveChild, ChildViewport) -> Option<EmbeddedDocument>,
}

#[derive(Clone, Copy)]
pub(crate) struct PreviewPolicy {
    pub(crate) allow_meta_refresh: bool,
    pub(crate) opaque_origin: bool,
}

impl Default for PreviewPolicy {
    fn default() -> Self {
        Self { allow_meta_refresh: true, opaque_origin: false }
    }
}

pub(crate) fn paint_embedded_document(
    doc: Document,
    source: Arc<str>,
    [width, height]: [u32; 2],
    dpr: f64,
    security_url: &str,
    scroll_url: &str,
    css: Option<String>,
    image_requests: Option<EmbeddedImageRequests>,
    scroll: EmbeddedScroll,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
    load_stylesheet: &dyn Fn(&str, &str, Option<donnatella_net::CorsMode>, bool) -> Option<donnatella_render::StylesheetResource>,
    image_client: Option<&donnatella_net::Client>,
    nested_responses: &mut NestedResponseCache,
    nested_iframes: &mut crate::nested_iframes::NestedIframes,
    allow_lazy: bool,
    objects: Option<EmbeddedObjectPaint<'_>>,
    preview_wake: Option<&ObjectWake>,
    preview_policy: PreviewPolicy,
) -> Option<Box<EmbeddedDocument>> {
    nested_responses.seen_previews.clear();
    let mut nested = NestedPaint {
        budget: NestedBudget { remaining: MAX_NESTED_EMBED_DOCUMENTS, pixels: MAX_NESTED_EMBED_PIXELS },
        responses: nested_responses,
        iframes: nested_iframes,
        load_stylesheet,
        image_client,
        preview_wake,
    };
    let result = paint_embedded_document_bounded(
        doc, source, [width.clamp(1, 4096), height.clamp(1, 4096)], dpr, security_url,
        scroll_url, css, image_requests, scroll, fetch, load, MAX_NESTED_EMBED_DEPTH,
        &mut nested, None, allow_lazy, preview_policy, objects,
    );
    nested.iframes.finish_paint();
    nested_responses.preview_requests.retain(|key, _| nested_responses.seen_previews.contains(key));
    result
}

#[derive(Default)]
pub(crate) struct EmbeddedImageRequests {
    pub(crate) images: HashMap<NodeId, Image>,
    pub(crate) natural: HashMap<NodeId, (u32, u32)>,
    pub(crate) deferred: HashMap<NodeId, String>,
}

#[derive(Default)]
pub(crate) struct EmbeddedScroll {
    pub(crate) elements: HashMap<NodeId, [f64; 2]>,
    pub(crate) viewport: Option<[f64; 2]>,
    pub(crate) frameset_tracks: HashMap<NodeId, crate::frames::TrackOverride>,
}

fn admit_preview_response(
    response: &EmbeddedResponse, security_url: &str, raster_pixels: &std::cell::Cell<usize>,
) -> Option<()> {
    if !allowed_from(security_url, &response.url) { return None; }
    // Refuse oversized raster resources before the decoder allocates.
    // SVG and other document resources are bounded when laid out.
    let mime = object_mime(&response.content_type);
    let raster_type = mime.starts_with("image/") && mime != "image/svg+xml";
    let dimensions = donnatella_render::image::image_dimensions(&response.body).or_else(|| {
        // Match the renderer's lenient GIF fallback, whose header may
        // be readable even when the general image parser rejects it.
        let bytes = &response.body;
        if bytes.len() < 13 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
            return None;
        }
        Some((u16::from_le_bytes([bytes[6], bytes[7]]) as u32,
              u16::from_le_bytes([bytes[8], bytes[9]]) as u32))
    });
    if let Some((width, height)) = dimensions {
        let pixels = (width as usize).checked_mul(height as usize)?;
        if pixels > raster_pixels.get() { return None; }
        raster_pixels.set(raster_pixels.get() - pixels);
    } else if raster_type {
        return None;
    }
    Some(())
}

#[derive(Clone, Copy)]
struct PreviewImages<'a> {
    id: u64,
    preloads: Option<&'a donnatella_render::ResponseImagePreloads>,
}

fn load_static_document_images(
    doc: &Document,
    css: &str,
    viewport: donnatella_render::ImageViewport,
    metrics: &PangoMetrics,
    security_url: &str,
    opaque_origin: bool,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
    nested: &mut NestedPaint<'_>,
    preview: Option<PreviewImages<'_>>,
) -> EmbeddedImageRequests {
    let preloads = preview.and_then(|preview| {
        let preloads = preview.preloads?;
        (!preloads.is_empty() && nested.iframes.start_image_preloads(preview.id)).then_some(preloads)
    });
    let client = crate::child_runtime::image_client_for_document(nested.image_client, doc, opaque_origin);
    let frames = std::cell::RefCell::new(&mut *nested.iframes);
    let origin = (!opaque_origin && !doc.policy.sandboxed_origin())
        .then(|| donnatella_render::image_origin_for_document(doc)).flatten();
    let allow_file = donnatella_net::Url::parse(security_url).is_ok_and(|url| url.scheme() == "file");
    let load_resource = |url: &str, options: donnatella_render::ImageRequestOptions| {
        if !allowed_from(security_url, url) || !doc.policy.allows("img-src", url) {
            return None;
        }
        let load = || match client.as_deref() {
            Some(client) => donnatella_render::image::fetch_image_request_response(
                client, url, allow_file, origin.as_ref(), origin.is_none(), options,
            ).map(|response| response.body),
            None if options.cors.is_none() => load(url),
            None => None,
        };
        match preview {
            Some(preview) => frames.borrow_mut().image_resource(preview.id, url, options, load),
            None => load().map(Arc::from),
        }
    };
    let decoded = std::cell::RefCell::new(HashMap::<_, Option<Image>>::new());
    let load_decoded = |url: &str, options| {
        decoded.borrow_mut().entry((url.to_owned(), options)).or_insert_with(|| {
            donnatella_render::decode_image(&load_resource(url, options)?)
        }).clone()
    };
    let sources = donnatella_render::select_images_for_layout(doc, css, viewport, metrics);
    if let Some(preloads) = preloads {
        let used: HashSet<_> = sources.values().map(|source| (source.url.as_str(), source.options)).collect();
        for (url, options) in preloads.requests(doc, viewport) {
            if used.contains(&(url.as_str(), options)) {
                // Reuse the decoded bitmap in this paint even when the
                // retained byte cache has reached its size limit.
                let _ = load_decoded(&url, options);
            } else {
                let _ = load_resource(&url, options);
            }
        }
    }
    let images = donnatella_render::load_selected_image_requests(&sources, &|source| load_decoded(&source.url, source.options));
    let natural = donnatella_render::image_intrinsic_sizes(&images, &sources);
    EmbeddedImageRequests { images, natural, deferred: HashMap::new() }
}

fn paint_embedded_document_bounded(
    doc: Document,
    source: Arc<str>,
    [width, height]: [u32; 2],
    dpr: f64,
    security_url: &str,
    scroll_url: &str,
    css: Option<String>,
    image_requests: Option<EmbeddedImageRequests>,
    scroll: EmbeddedScroll,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
    depth: usize,
    nested_paint: &mut NestedPaint<'_>,
    preview: Option<PreviewImages<'_>>,
    allow_lazy: bool,
    preview_policy: PreviewPolicy,
    mut objects: Option<EmbeddedObjectPaint<'_>>,
) -> Option<Box<EmbeddedDocument>> {
    let _csp = crate::DocumentPolicy::with_csp(&doc.policy);
    let _policy = crate::DocumentPolicy::enter(doc.url.as_deref()
        .filter(|url| is_http_url(url)).unwrap_or(security_url));
    let owner = preview.map(|preview| preview.id);
    let document_url = doc.url.clone().unwrap_or_default();
    let effective_base = document_base_url(&doc);
    let resource_allowed = |url: &str| allowed_from(security_url, url);
    let safe_load = |url: &str| (resource_allowed(url) && doc.policy.allows("img-src", url)).then(|| load(url)).flatten();

    let viewport = donnatella_render::ImageViewport {
        width: f64::from(width),
        height: Some(f64::from(height)),
        device_pixel_ratio: dpr,
    };
    let css = css.unwrap_or_else(|| donnatella_render::collect_author_css_with_request(&doc, viewport, &|url, cors| {
        (resource_allowed(url) && doc.policy.allows("style-src-elem", url))
            .then(|| (nested_paint.load_stylesheet)(security_url, url, cors, preview_policy.opaque_origin || doc.policy.sandboxed_origin()))
            .flatten()
    }));
    let metrics = PangoMetrics::new();
    let EmbeddedImageRequests { mut images, mut natural, mut deferred } = image_requests.unwrap_or_else(|| {
        load_static_document_images(
            &doc, &css, viewport, &metrics, security_url, preview_policy.opaque_origin,
            load, nested_paint, preview,
        )
    });
    let mut unavailable = donnatella_render::image::unavailable_images(&doc, &images);
    unavailable.retain(|node| !deferred.contains_key(node));
    natural.extend(deferred.keys().map(|&node| (node, (0, 0))));
    for (node, image) in donnatella_render::collect_background_images(
        &doc,
        &css,
        f64::from(width),
        &|url| safe_load(url),
    ) {
        images.entry(node).or_insert(image);
    }

    let posters = donnatella_render::load_selected_images(
        &donnatella_render::select_video_posters(&doc),
        &|url| safe_load(url).and_then(|bytes| donnatella_render::decode_image(&bytes)),
    );
    natural.retain(|&node, _| !doc.is_html_element(node, "video"));
    natural.extend(posters.iter().map(|(&node, poster)| (node, poster.natural_size())));
    // Static iframe previews do not have a child runtime. Load their object
    // and embed resources through the same eligibility and MIME rules as live
    // children, while retaining the preview's network boundary and budget.
    let mut static_objects = if objects.is_none() && depth > 0 && nested_paint.budget.remaining > 0 {
        let styles = donnatella_layout::style_page(&doc, &css, Some(viewport.width), viewport.height);
        let mut cache = ObjectResourceCache::default();
        cache.set_nested_request_limit(nested_paint.budget.remaining);
        let responses = std::cell::RefCell::new(&mut *nested_paint.responses);
        let raster_pixels = std::cell::Cell::new(nested_paint.budget.pixels);
        let background = owner.zip(nested_paint.preview_wake);
        let load_response = |node, kind, url: &str| {
            if !allowed_from(security_url, url) {
                return ObjectFetch::Complete(None);
            }
            if let Some((owner, wake)) = background {
                if is_http_url(url) && doc.legacy_object_standby(node).is_some() {
                    match responses.borrow_mut().fetch_preview((owner, node), url, || {
                        let client = donnatella_net::Client {
                            max_response_bytes: Some(MAX_NESTED_RESPONSE_CACHE_BYTES),
                            ..crate::page_client()
                        };
                        fetch_object_in_background(
                            &client, kind, url, doc.url.as_deref(), security_url, wake.clone(),
                        )
                    }) {
                        PreviewFetch::Pending => return ObjectFetch::PendingPreview,
                        PreviewFetch::Ready(response) => return ObjectFetch::Complete(
                            response.filter(|response| admit_preview_response(response, security_url, &raster_pixels).is_some())
                                .map(|response| (*response).clone()),
                        ),
                        PreviewFetch::FetchSynchronously => {}
                    }
                }
            }
            let cached = responses.borrow().get(url);
            let response = cached.as_deref().cloned().or_else(|| {
                if nested_paint.image_client.is_some() {
                    fetch_object_response(&crate::page_client(), kind, url)
                } else {
                    fetch(url)
                }
            });
            let response = response.filter(|response| admit_preview_response(response, security_url, &raster_pixels).is_some());
            if cached.is_none() {
                if let Some(response) = &response {
                    responses.borrow_mut().insert(url.to_owned(), Arc::new(response.clone()));
                }
            }
            ObjectFetch::Complete(response)
        };
        let resources = load_object_resources_with_fetch(
            &doc, Some(&styles), &load_response, &HashMap::new(), &HashMap::new(),
            &HashMap::new(), &HashMap::new(), &mut cache,
        );
        nested_paint.budget.remaining = nested_paint.budget.remaining.saturating_sub(cache.entries.len());
        nested_paint.budget.pixels = raster_pixels.get();
        Some(resources)
    } else {
        None
    };
    let resources = objects.as_mut().map(|objects| &mut objects.resources).or(static_objects.as_mut());
    let object_fetch_pending = resources.as_ref().is_some_and(|resources| resources.fetch_pending);
    let standby_document = resources.as_ref().and_then(|resources| ObjectStandbyPaint::new(&doc, &resources.standby));
    let layout_document = standby_document.as_ref().map_or(&doc, |standby| &standby.document);
    let (mut loaded_objects, object_images) = if let Some(resources) = resources {
        let object_images: HashSet<_> = resources.images.keys().copied().collect();
        let loaded = object_images.iter().copied().chain(resources.documents.keys().copied()).collect();
        natural.extend(resources.images.iter().map(|(&node, image)| (node, image.natural_size())));
        natural.extend(resources.documents.iter().map(|(&node, child)| (node, child.natural_size)));
        images.extend(resources.images.drain());
        (loaded, object_images)
    } else {
        (HashSet::new(), HashSet::new())
    };
    let mut frameset = None;
    let (mut tree, mut markers) = donnatella_layout::frameset::frame_box_tree_with_dividers(
        layout_document, f64::from(width), f64::from(height), &scroll.frameset_tracks,
    ).map(|(tree, dividers)| {
        frameset = Some(Box::new(FramesetPaint { dividers, tracks: scroll.frameset_tracks }));
        (tree, Default::default())
    }).unwrap_or_else(|| {
        donnatella_render::layout_with_embedded_objects(
            layout_document, &css, viewport.width, viewport.height, &metrics, &natural,
            &unavailable, &loaded_objects, &object_images, &|url| safe_load(url),
        )
    });
    // Reserve each static document's actual laid-out viewport before treating
    // its object as loaded. Relayout after budget rejections so fallback is
    // visible and later viewport measurements reflect that fallback.
    if let Some(resources) = &mut static_objects {
        loop {
            let mut remaining = nested_paint.budget.pixels;
            let mut rejected = Vec::new();
            for node in doc.get_elements_by_tag_name("*") {
                if !resources.documents.contains_key(&node) { continue; }
                let Some([_, _, width, height]) = nested_iframe_bounds(&tree.root, node) else { continue };
                let viewport = [width, height].map(|size| size.ceil().clamp(1.0, 4096.0) as usize);
                let pixels = viewport[0] * viewport[1];
                if pixels > remaining { rejected.push(node); } else { remaining -= pixels; }
            }
            if rejected.is_empty() {
                nested_paint.budget.pixels = remaining;
                break;
            }
            for node in rejected {
                resources.documents.remove(&node);
                loaded_objects.remove(&node);
                natural.remove(&node);
            }
            (tree, markers) = donnatella_render::layout_with_embedded_objects(
                layout_document, &css, viewport.width, viewport.height, &metrics, &natural,
                &unavailable, &loaded_objects, &object_images, &|url| safe_load(url),
            );
        }
    }
    if let Some(standby) = &standby_document {
        standby.retarget_boxes(&mut tree);
    }
    let scrollports = donnatella_layout::apply_scroll_offsets(&mut tree, &scroll.elements);
    let mut paint = ChildPaint {
        viewport: [width, height],
        extent: ChildPaint::extent(&tree),
        marquee: None,
        images,
        markers,
        posters,
        css,
        natural,
        unavailable,
        loaded_objects,
        object_images,
        frameset,
        scrollports,
        viewport_scroll_requested: scroll.viewport.is_some(),
        lazy_images: crate::lazy_images::LazyImages {
            deferred: crate::lazy_images::laid_out_loads(&tree.root, &mut deferred),
            ..Default::default()
        },
        lazy_iframes: Default::default(),
        lazy_live_iframes: Default::default(),
    };
    let y = scroll_url.split_once('#')
        .and_then(|(_, name)| crate::fragment::scroll_y(&doc, &tree.root, name)).unwrap_or(0.0);
    let offset = paint.constrain(scroll.viewport.unwrap_or([0.0, y]));
    let mut nested = HashMap::new();
    let mut live_frames = HashSet::new();
    if let Some(mut objects) = objects {
        for node in doc.get_elements_by_tag_name("*") {
            let source = if let Some(document) = objects.resources.documents.remove(&node) {
                LiveChild::Resource(document)
            } else if objects.live_frames && doc.is_frame_element(node)
                && !doc.in_dormant_object_declaration(node)
            {
                live_frames.insert(node);
                LiveChild::Frame
            } else {
                continue;
            };
            let Some(frame) = nested_iframe_box(&tree.root, node) else { continue };
            let viewport = ChildViewport::from_box(frame);
            if let Some(mut child) = (objects.render)(&doc, node, source, viewport) {
                child.owner_resource = LiveSource::of(&doc, node);
                paint.images.insert(node, child.image.clone());
                nested.insert(node, child);
            }
        }
    }
    if let Some(mut resources) = static_objects {
        for node in doc.get_elements_by_tag_name("*") {
            let Some(object) = resources.documents.remove(&node) else { continue };
            let Some([_, _, width, height]) = nested_iframe_bounds(&tree.root, node) else { continue };
            let viewport = [width, height].map(|dimension| dimension.ceil().clamp(1.0, 4096.0) as u32);
            let ObjectDocumentSource::Loaded(source) = object.source else { continue };
            let child_url = source.document.url.as_deref().unwrap_or("about:blank");
            // an object inside a sandboxed preview stays sandboxed
            let child_security = if preview_policy.opaque_origin { "about:blank" }
                else if is_about_blank(child_url) { security_url } else { child_url };
            let child_identity = NestedSource {
                src: Some(child_url.to_owned()), srcdoc: None,
                base_url: effective_base.clone(), sandbox: None,
            };
            let Some(request) = nested_paint.iframes.select(owner, node, child_identity, false).render else { continue };
            let mut child_doc = source.document.clone();
            child_doc.scripting_enabled = false;
            if let Some(child) = paint_embedded_document_bounded(
                child_doc, source.markup.clone(), viewport, dpr, child_security, child_url,
                None, None, Default::default(), fetch, load, depth - 1, nested_paint,
                Some(PreviewImages { id: request.id, preloads: Some(&source.image_preloads) }), false, preview_policy, None,
            ) {
                paint.images.insert(node, child.image.clone());
                nested.insert(node, *child);
            }
        }
    }
    if depth > 0 && nested_paint.budget.remaining > 0 {
        let mut deferred = HashMap::new();
        load_nested_iframes(
            &mut paint.images, &mut nested, layout_document, &tree, &effective_base, security_url,
            fetch, load, depth, nested_paint, owner, dpr, allow_lazy, preview_policy, &live_frames, &mut deferred,
        );
        paint.lazy_iframes.deferred = crate::lazy_images::laid_out_loads(&tree.root, &mut deferred);
    }
    if let Some(id) = owner {
        prepare_preview_marquees(nested_paint.iframes, id, &doc, &mut tree, &mut paint);
    }
    let image = paint.render(&tree, offset, &metrics)?;
    // FrameLoads decides whether a live iframe's navigation delays its parent.
    let load_pending = object_fetch_pending
        || nested.iter().any(|(node, child)| !live_frames.contains(node) && child.load_pending);
    Some(Box::new(EmbeddedDocument {
        url: document_url,
        base_url: effective_base,
        security_url: security_url.to_owned(),
        document: doc,
        tree: Box::new(tree),
        image,
        nested,
        embedding_source: None,
        static_iframe_id: None,
        preview_id: owner,
        owner_resource: None,
        paint,
        offset,
        source,
        document_token: Arc::default(),
        load_pending,
        runtime: None,
        history_entry: None,
        initiator: None,
    }))
}

// Keep the optional animation tree off the recursive embedded paint stack.
#[inline(never)]
fn prepare_preview_marquees(
    registry: &mut crate::nested_iframes::NestedIframes, id: u64, doc: &Document,
    tree: &mut BoxTree, paint: &mut ChildPaint,
) {
    let offsets = registry.prepare_marquees(id, doc, tree, std::time::Instant::now());
    if !offsets.is_empty() {
        let base = Box::new(BoxTree { root: tree.root.clone() });
        donnatella_layout::marquee::apply_offsets(tree, &offsets);
        paint.marquee = Some(Box::new(MarqueePaint { base, offsets }));
    }
}

fn load_preview_refresh(
    target: &crate::nested_iframes::RefreshTarget,
    policy: &donnatella_dom::Policy,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    revalidate: bool,
) -> Option<EmbeddedResponse> {
    if !allowed_from(&target.security_url, &target.url) || !policy.allows("frame-src", &target.url) { return None; }
    let response = if revalidate && is_http_url(&target.url) {
        let client = donnatella_net::Client {
            max_response_bytes: Some(MAX_NESTED_RESPONSE_CACHE_BYTES),
            revalidate: true,
            policy: crate::PAGE_POLICY.with_borrow(|context| context.clone().with_csp(policy).destination("frame-src")),
            ..crate::page_client()
        };
        let response = donnatella_net::fetch_http_with(&target.referrer.client(&client), &target.url).ok()?;
        if !(200..300).contains(&response.status) { return None; }
        EmbeddedResponse::from_fetch(response, "text/html")
    } else {
        fetch(&target.url)?
    };
    (allowed_from(&target.security_url, &response.url) && policy.allows("frame-src", &response.url) && response.policy.embedded(policy).is_some()).then_some(response)
}

fn load_nested_iframes(
    images: &mut HashMap<NodeId, Image>,
    nested: &mut HashMap<NodeId, EmbeddedDocument>,
    parent: &Document,
    tree: &BoxTree,
    parent_base: &str,
    security_url: &str,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
    depth: usize,
    nested_paint: &mut NestedPaint<'_>,
    owner: Option<u64>,
    parent_dpr: f64,
    allow_lazy: bool,
    preview_policy: PreviewPolicy,
    live_frames: &HashSet<NodeId>,
    deferred: &mut HashMap<NodeId, u64>,
) {
    for node in parent.document_tree_navigable_containers() {
        if !parent.is_frame_element(node) || live_frames.contains(&node) || nested_paint.budget.remaining == 0 {
            continue;
        }
        let Some(frame) = nested_iframe_box(&tree.root, node) else { continue };
        let viewport = ChildViewport::from_box(frame);
        let dpr = viewport.device_pixel_ratio(Some(parent_dpr));
        let viewport = viewport.size;
        let pixels = viewport[0] as usize * viewport[1] as usize;
        if pixels > nested_paint.budget.pixels { continue; }

        let source_identity = NestedSource::for_element(parent, node, parent_base);
        if source_identity.srcdoc.is_none() && source_identity.src.as_deref().is_none_or(|src| src.trim().is_empty()) {
            continue;
        }
        let lazy = allow_lazy && iframe_attribute(parent, node, "loading").is_some_and(|value| value.eq_ignore_ascii_case("lazy"));
        let selection = nested_paint.iframes.select(owner, node, source_identity, lazy);
        if let Some(request) = selection.deferred {
            deferred.insert(node, request);
        }
        let Some(mut request) = selection.render else { continue };
        if let Some(target) = nested_paint.iframes.take_refresh(owner, node, request.id) {
            let inline = request.response.is_none() && request.source.srcdoc.is_some();
            if target.url == "about:srcdoc" && inline {
                if let Some(replacement) = nested_paint.iframes.commit_refresh(owner, node, request.id, None) {
                    request = replacement;
                }
            } else if target.url.contains('#') && target.url != target.document_url
                && crate::fragment::same_document(&target.document_url, &target.url)
            {
                nested_paint.iframes.refresh_fragment(owner, node, request.id, target.url);
            } else if let Some(response) = load_preview_refresh(&target, &parent.policy, fetch, nested_paint.preview_wake.is_some()) {
                if let Some(replacement) = nested_paint.iframes.commit_refresh(owner, node, request.id, Some(response)) {
                    request = replacement;
                }
            }
        }
        let child = (|| {
            let source_identity = request.source;
            let inline = source_identity.srcdoc.as_deref().filter(|_| request.response.is_none());
            let (mut child, child_source, child_security_url, refresh_header, image_preloads) = if let Some(markup) = inline {
                let mut child = parse_embedded_document(
                    markup, parent.url.as_deref().unwrap_or("about:blank"), &source_identity.base_url, "text/html", false, (None, None),
                );
                crate::refresh_referrer::inherit_for_srcdoc(&mut child, parent);
                child.set_policy(parent.policy.inherited());
                child.apply_meta_policy();
                (child, Arc::<str>::from(markup), security_url.to_owned(), None, None)
            } else {
                let response = if let Some(response) = request.response {
                    response
                } else {
                    let src = source_identity.src.as_deref()?;
                    let resolved = donnatella_net::Url::parse(&source_identity.base_url)
                        .and_then(|base| donnatella_net::Url::parse_with_base_and_encoding(src, Some(&base), parent.character_encoding))
                        .map_or_else(|_| src.to_owned(), |url| url.to_string());
                    if !allowed_from(security_url, &resolved) || !parent.policy.allows("frame-src", &resolved) { return None; }
                    if let Some(response) = nested_paint.responses.get(&resolved) {
                        response
                    } else {
                        let response = Arc::new(fetch(&resolved)?);
                        if !allowed_from(security_url, &response.url) { return None; }
                        nested_paint.responses.insert(resolved, response.clone());
                        response
                    }
                };
                if !allowed_from(security_url, &response.url) || !parent.policy.allows("frame-src", &response.url) { return None; }
                let policy = response.policy.embedded(&parent.policy)?;
                let decoded = response.decode_markup(&response.content_type, None, false);
                let mut document = parse_embedded_document(
                    &decoded.text, &response.url, &response.url, &response.content_type, false, (None, None),
                );
                document.set_policy(policy);
                document.apply_meta_policy();
                document.character_encoding = decoded.encoding;
                document.initialize_preferred_stylesheet_set(response.default_style.clone());
                document.set_referrer_metadata(response.referrer_policy.map(|policy| policy.as_str().to_owned()), None);
                (document, Arc::<str>::from(decoded.text), response.url.clone(), response.refresh_header.clone(), Some(response))
            };

            if let Some(fragments) = nested_paint.iframes.fragments(owner, node, request.id) {
                let original_url = child.url.clone().unwrap_or_default();
                for url in &fragments.declarations {
                    if crate::fragment::same_document(&original_url, url) {
                        crate::fragment::activate_declared_object(&mut child, url);
                    }
                }
                if crate::fragment::same_document(&original_url, &fragments.latest) {
                    child.set_url(Some(fragments.latest.clone()));
                }
            }

            nested_paint.budget.remaining -= 1;
            nested_paint.budget.pixels -= pixels;
            let child_scroll_url = child.url.clone().unwrap_or_default();
            let sandbox = crate::child_runtime::ScriptSettings::for_frame(false, source_identity.sandbox.as_deref());
            let child_policy = PreviewPolicy {
                allow_meta_refresh: preview_policy.allow_meta_refresh && sandbox.meta_refresh_allowed,
                opaque_origin: preview_policy.opaque_origin || sandbox.opaque_origin,
            };
            let child_security_url = if child_policy.opaque_origin { "about:blank" } else { &child_security_url };
            let mut child = paint_embedded_document_bounded(
                child, child_source, viewport, dpr, child_security_url, &child_scroll_url,
                None, None, Default::default(), fetch, load, depth - 1, nested_paint,
                Some(PreviewImages { id: request.id, preloads: image_preloads.as_deref().map(|response| &response.image_preloads) }),
                allow_lazy && source_identity.allows_scripts(), child_policy, None,
            )?;
            if !child.load_pending {
                nested_paint.iframes.observe_refresh(
                    owner, node, request.id, &child.document, child_security_url,
                    refresh_header.as_deref(), child_policy,
                    inline.map(|_| source_identity.base_url.as_str()),
                );
            }
            child.embedding_source = Some(source_identity);
            child.static_iframe_id = Some(request.id);
            Some(child)
        })();
        if child.as_ref().is_none_or(|child| !child.load_pending) {
            nested_paint.iframes.complete(owner, node, request.id);
        }
        let Some(child) = child else { continue };
        images.insert(node, child.image.clone());
        nested.insert(node, *child);
    }
}

pub(crate) fn nested_iframe_bounds(root: &donnatella_layout::BoxNode, node: NodeId) -> Option<[f64; 4]> {
    let frame = nested_iframe_box(root, node)?;
    Some([frame.x, frame.y, frame.width, frame.height])
}

fn nested_iframe_box(root: &donnatella_layout::BoxNode, node: NodeId) -> Option<&donnatella_layout::BoxNode> {
    if root.kind == donnatella_layout::BoxKind::Replaced {
        return (root.element == Some(node)).then_some(root);
    }
    root.children.iter().find_map(|child| nested_iframe_box(child, node))
}

/// Retained layout resources for repainting a child without loading it again.
pub(crate) struct ChildPaint {
    viewport: [u32; 2],
    extent: [f64; 2],
    marquee: Option<Box<MarqueePaint>>,
    images: HashMap<NodeId, Image>,
    markers: donnatella_render::MarkerImages,
    posters: HashMap<NodeId, Image>,
    css: String,
    natural: HashMap<NodeId, (u32, u32)>,
    unavailable: HashSet<NodeId>,
    loaded_objects: HashSet<NodeId>,
    object_images: HashSet<NodeId>,
    frameset: Option<Box<FramesetPaint>>,
    pub(crate) lazy_images: crate::lazy_images::LazyImages,
    pub(crate) lazy_iframes: crate::lazy_images::LazyLoads<u64>,
    pub(crate) lazy_live_iframes: crate::lazy_images::LazyLoads<u64>,
    pub(crate) scrollports: HashMap<NodeId, donnatella_layout::Scrollport>,
    pub(crate) viewport_scroll_requested: bool,
}

struct MarqueePaint {
    base: Box<BoxTree>,
    offsets: HashMap<NodeId, [f64; 2]>,
}

struct FramesetPaint {
    dividers: Vec<crate::frames::FrameDivider>,
    tracks: HashMap<NodeId, crate::frames::TrackOverride>,
}

impl ChildPaint {
    pub(crate) fn marquee_layout(&self, mut tree: BoxTree) -> (BoxTree, Option<Box<BoxTree>>) {
        let Some(marquee) = &self.marquee else { return (tree, None) };
        let base = Box::new(BoxTree { root: tree.root.clone() });
        donnatella_layout::marquee::apply_offsets(&mut tree, &marquee.offsets);
        (tree, Some(base))
    }

    pub(crate) fn set_marquee_base(&mut self, base: Option<Box<BoxTree>>) {
        if let Some((marquee, base)) = self.marquee.as_mut().zip(base) {
            marquee.base = base;
        }
    }

    pub(crate) fn update_marquee_frame(
        &mut self, tree: &mut BoxTree, image: &mut Image, offset: [f64; 2],
        offsets: &HashMap<NodeId, [f64; 2]>, metrics: &PangoMetrics,
    ) -> bool {
        let base = self.marquee.as_ref().map_or(&*tree, |marquee| marquee.base.as_ref());
        let mut visual = BoxTree { root: base.root.clone() };
        donnatella_layout::marquee::apply_offsets(&mut visual, offsets);
        let Some(next_image) = self.render(&visual, offset, metrics) else { return false };
        let previous = std::mem::replace(tree, visual);
        if offsets.is_empty() {
            self.marquee = None;
        } else {
            self.marquee.get_or_insert_with(|| Box::new(MarqueePaint {
                base: Box::new(previous), offsets: HashMap::new(),
            })).offsets.clone_from(offsets);
        }
        *image = next_image;
        true
    }

    pub(crate) fn update_nested_marquees(
        &mut self, nested: &mut HashMap<NodeId, EmbeddedDocument>,
        updates: &[crate::child_runtime::MarqueeUpdate], metrics: &PangoMetrics,
    ) -> bool {
        let mut changed = false;
        for update in updates {
            let Some(child) = nested.get_mut(&update.node) else { continue };
            if !Arc::ptr_eq(&child.document_token, &update.token) { continue; }
            let descendants = child.paint.update_nested_marquees(&mut child.nested, &update.nested, metrics);
            let previews = child.paint.update_preview_marquees(&mut child.nested, &update.previews, metrics);
            if child.repaint_marquees(update.offsets.as_ref(), descendants || previews, metrics) {
                self.set_image(update.node, child.image.clone());
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn update_preview_marquees(
        &mut self, nested: &mut HashMap<NodeId, EmbeddedDocument>,
        updates: &HashMap<u64, HashMap<NodeId, [f64; 2]>>, metrics: &PangoMetrics,
    ) -> bool {
        if updates.is_empty() { return false; }
        let mut changed = false;
        for (&node, child) in nested {
            let Some(id) = child.preview_id else { continue };
            let descendants = child.paint.update_preview_marquees(&mut child.nested, updates, metrics);
            if child.repaint_marquees(updates.get(&id), descendants, metrics) {
                self.set_image(node, child.image.clone());
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn set_image(&mut self, node: NodeId, image: Image) {
        self.images.insert(node, image);
    }

    pub(crate) fn accepts_wheel(&self, doc: &Document, hit: NodeId, delta: [f64; 2]) -> bool {
        doc.dialog_allows_interaction(hit)
            && std::iter::successors(Some(hit), |&node| doc.flat_parent(node)).any(|node| {
                self.scrollports.get(&node).is_some_and(|port| {
                    (0..2).any(|axis| delta[axis] != 0.0 && (port.user_axes[axis] || port.stop_scroll_chain[axis]))
                })
            })
    }

    pub(crate) fn content_extent(&self) -> [f64; 2] {
        self.extent
    }

    pub(crate) fn layout(
        &self,
        doc: &Document,
        restored: Option<HashMap<NodeId, [f64; 2]>>,
        metrics: &PangoMetrics,
    ) -> (BoxTree, HashMap<NodeId, donnatella_layout::Scrollport>) {
        let [width, height] = self.viewport.map(f64::from);
        let empty = HashMap::new();
        let tracks = self.frameset.as_ref().map_or(&empty, |frameset| &frameset.tracks);
        if let Some(tree) = donnatella_layout::frameset::frame_box_tree(doc, width, height, tracks) {
            return (tree, HashMap::new());
        }
        let styles = donnatella_layout::style_page_for_layout(doc, &self.css, width, Some(height), metrics);
        let markers = self.markers.iter().map(|(&id, image)| (id, image.intrinsic_size())).collect();
        let mut tree = styles.build_box_tree(doc, donnatella_layout::box_tree::ImageSizes {
            replaced: &self.natural,
            unavailable: &self.unavailable,
            markers: &markers,
            objects: &self.loaded_objects,
            object_images: &self.object_images,
        });
        donnatella_layout::Layout::new(metrics).run_with_viewport(&mut tree, width, Some(height));
        let mut offsets: HashMap<_, _> = self.scrollports.iter()
            .filter_map(|(&node, port)| (port.offset != [0.0; 2]).then_some((node, port.offset)))
            .collect();
        offsets.extend(restored.into_iter().flatten());
        let positions = donnatella_layout::apply_scroll_offsets(&mut tree, &offsets);
        (tree, positions)
    }

    pub(crate) fn extent(tree: &BoxTree) -> [f64; 2] {
        [donnatella_render::content_width(tree), donnatella_render::content_height(tree)]
    }

    pub(crate) fn set_extent(&mut self, extent: [f64; 2]) {
        self.extent = extent;
    }

    pub(crate) fn constrain_to(&self, offset: [f64; 2], extent: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|axis| {
            offset[axis].clamp(0.0, (extent[axis] - f64::from(self.viewport[axis])).max(0.0))
        })
    }

    pub(crate) fn constrain(&self, offset: [f64; 2]) -> [f64; 2] {
        self.constrain_to(offset, self.extent)
    }

    pub(crate) fn render(&self, tree: &BoxTree, offset: [f64; 2], metrics: &PangoMetrics) -> Option<Image> {
        self.render_with_images(tree, offset, &self.images, metrics, None)
    }

    pub(crate) fn render_blink_phase(
        &self,
        document: &Document,
        tree: &BoxTree,
        nested: &HashMap<NodeId, EmbeddedDocument>,
        offset: [f64; 2],
        metrics: &PangoMetrics,
    ) -> Option<Image> {
        self.render_indicator_frame(document, tree, nested, offset, metrics, true, None)
    }

    pub(crate) fn render_indicator_frame(
        &self,
        document: &Document,
        tree: &BoxTree,
        nested: &HashMap<NodeId, EmbeddedDocument>,
        offset: [f64; 2],
        metrics: &PangoMetrics,
        hide_blink: bool,
        position: Option<f64>,
    ) -> Option<Image> {
        let hidden = hide_blink.then(|| crate::blink::hidden_phase(document, tree)).flatten();
        let mut alternate_images = None;
        for (&node, child) in nested {
            if let Some(image) = child.paint.render_indicator_frame(
                &child.document, &child.tree, &child.nested, child.offset, metrics, hide_blink, position,
            ) {
                alternate_images.get_or_insert_with(|| self.images.clone()).insert(node, image);
            }
        }
        let tree = hidden.as_ref().unwrap_or(tree);
        if hidden.is_none() && alternate_images.is_none()
            && !position.is_some_and(|_| crate::progress_animation::has_pulse(&tree.root))
        {
            return None;
        }
        self.render_with_images(
            tree,
            offset,
            alternate_images.as_ref().unwrap_or(&self.images),
            metrics,
            position,
        )
    }

    fn render_with_images(
        &self,
        tree: &BoxTree,
        offset: [f64; 2],
        images: &HashMap<NodeId, Image>,
        metrics: &PangoMetrics,
        progress_position: Option<f64>,
    ) -> Option<Image> {
        let [width, height] = self.viewport;
        let resources = ImageResources { elements: images, markers: &self.markers, posters: &self.posters, text_ink: None, progress_position };
        let surface = donnatella_render::render_viewport_with_resources(
            width as i32, height as i32, tree, offset, resources, metrics,
        ).ok()?;
        rgba_image(surface, width, height)
    }
}

pub(crate) fn rgba_image(mut surface: cairo::ImageSurface, width: u32, height: u32) -> Option<Image> {
    surface.flush();
    let stride = usize::try_from(surface.stride()).ok()?;
    let pixels = surface.data().ok()?;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for row in pixels.chunks_exact(stride).take(height as usize) {
        for px in row.chunks_exact(4).take(width as usize) {
            // Cairo ARGB32 is premultiplied BGRA in memory on our targets.
            let alpha = u16::from(px[3]);
            let unpremultiply = |channel: u8| -> u8 {
                if alpha == 0 { 0 } else { ((u16::from(channel) * 255 + alpha / 2) / alpha).min(255) as u8 }
            };
            rgba.extend_from_slice(&[
                unpremultiply(px[2]),
                unpremultiply(px[1]),
                unpremultiply(px[0]),
                px[3],
            ]);
        }
    }
    Some(Image::from_rgba(width, height, rgba))
}

pub(crate) fn is_about_blank(url: &str) -> bool {
    donnatella_net::Url::parse(url).is_ok_and(|url| url.scheme() == "about" && url.path == "blank")
}

/// Load each iframe's source document and return its rendered state keyed by
/// the iframe element. Blank and srcdoc documents inherit the embedding base.
/// An accepted POST response bypasses the source loader.
pub(crate) fn load_iframe_documents(
    parent: &Document,
    replaced_objects: &HashSet<NodeId>,
    used_viewport: &dyn Fn(NodeId) -> Option<ChildViewport>,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
    navigated_urls: &HashMap<NodeId, String>,
    posted_responses: &HashMap<NodeId, &EmbeddedResponse>,
    epochs: &HashMap<NodeId, u64>,
    children: &mut crate::child_runtime::ChildDocuments,
    iframe_loads: &mut crate::frame_loading::FrameLoads,
    mut agent: Option<&mut donnatella_js::JsEngine>,
) -> HashMap<NodeId, EmbeddedDocument> {
    let base = document_base_url(parent);
    parent.get_elements_by_tag_name("iframe").into_iter()
        .filter(|&node| parent.is_html_element(node, "iframe"))
        .filter(|&node| !parent.in_dormant_object_declaration(node))
        .filter(|&node| {
            !std::iter::successors(parent.parent(node), |&node| parent.parent(node))
                .any(|ancestor| replaced_objects.contains(&ancestor))
        })
        .filter_map(|node| {
            let viewport = used_viewport(node)
                // A hidden frame has no box. Keep its last viewport
                // instead of resizing the running child to the HTML defaults.
                .or_else(|| children.retained_iframe_viewport(node, parent.iframe_connection_epoch(node)))
                .unwrap_or_else(|| [
                    dimension(parent.get_attribute(node, "width"), 300),
                    dimension(parent.get_attribute(node, "height"), 150),
                ].into());
            render_child_frame(
                parent, node, &base, None, viewport, epochs.get(&node).copied().unwrap_or_default(),
                navigated_urls.get(&node).map(String::as_str), posted_responses.get(&node).copied(),
                fetch, load, children, iframe_loads, agent.as_deref_mut(),
                &mut crate::child_runtime::LiveEmbedBudget::default(),
            ).map(|child| (node, child))
        })
        .collect()
}

pub(crate) fn render_child_frame(
    parent: &Document,
    node: NodeId,
    base: &str,
    containing_child: Option<(&str, crate::child_runtime::ScriptSettings)>,
    viewport: ChildViewport,
    epoch: u64,
    navigated_url: Option<&str>,
    posted_response: Option<&EmbeddedResponse>,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
    children: &mut crate::child_runtime::ChildDocuments,
    loads: &mut crate::frame_loading::FrameLoads,
    mut agent: Option<&mut donnatella_js::JsEngine>,
    budget: &mut crate::child_runtime::LiveEmbedBudget,
) -> Option<EmbeddedDocument> {
    use crate::child_runtime::{ScriptSettings, Source};
    use crate::frame_loading::Load;

    let _csp = crate::DocumentPolicy::with_csp(&parent.policy);
    let parent_url = parent.url.as_deref().unwrap_or("about:blank");
    let connection = parent.iframe_connection_epoch(node);
    let margins = (parent.get_attribute(node, "marginwidth"), parent.get_attribute(node, "marginheight"));
    let settings = |sandbox: Option<&str>| containing_child.map_or_else(
        || ScriptSettings::for_frame(parent.scripting_enabled, sandbox),
        |(_, scripts)| scripts.for_descendant_frame(sandbox),
    );
    let security = containing_child.map_or(parent_url, |(url, _)| url);
    if let (Some(srcdoc), Some(engine)) = (iframe_attribute(parent, node, "srcdoc"), agent.as_deref_mut()) {
        let matches = |doc: &Document| {
            doc.is_frame_element(node) && doc.is_connected(node)
                && doc.iframe_connection_epoch(node) == connection
                && doc.get_attribute(node, "srcdoc") == Some(srcdoc)
                && doc.get_attribute(node, "sandbox") == parent.get_attribute(node, "sandbox")
        };
        if !matches(&engine.host.doc.borrow()) {
            return None;
        }
        children.pump_initial_frame_images(engine, node, connection, viewport, security);
        // A load listener can replace the source or disconnect this frame.
        if !matches(&engine.host.doc.borrow()) {
            return None;
        }
    }
    loads.collect_initial_navigation(parent, node, agent.as_deref_mut());
    let selection = loads.select(parent, node, parent_url, base, navigated_url, posted_response.is_some(), epoch,
        children.restored_document_matches(node, parent));
    if let Load::Start { navigation, parent_url, base, url, sandbox, initiator } = selection {
        let referrer = children.refresh_referrer(node);
        let source = if let Some(response) = posted_response {
            Source::Posted(response)
        } else if let Some(url) = &url {
            if is_about_blank(url) {
                Source::Blank { url, inherited_base: &base, initiator: initiator.as_ref() }
            } else if let Some(referrer) = referrer.as_ref() {
                Source::Refresh(url, referrer)
            } else {
                Source::Url(url)
            }
        } else if let Some(markup) = iframe_attribute(parent, node, "srcdoc") {
            Source::Inline { markup, inherited_base: &base }
        } else {
            Source::Blank { url: "about:blank", inherited_base: &base, initiator: None }
        };
        let effective_parent = containing_child.map_or(parent_url.as_str(), |_| security);
        let child = children.render_with_budget(
            node, epoch, Some(connection), source, effective_parent, Some(parent.character_encoding),
            settings(sandbox.as_deref()), viewport, margins, fetch, load, agent.as_deref_mut(), budget,
        );
        loads.observe_child(node, navigation, child.as_ref());
        if let Ok(child) = child {
            return Some(child);
        }
    }
    children.render_frame_fallback_with_budget(
        node, epoch, connection, security, base, parent.character_encoding,
        settings(iframe_attribute(parent, node, "sandbox")), viewport, margins, fetch, load, agent, budget,
    )
}

#[derive(Default)]
pub(crate) struct ObjectResources {
    pub(crate) images: HashMap<NodeId, Image>,
    pub(crate) documents: HashMap<NodeId, ObjectDocument>,
    pub(crate) completions: Vec<ObjectCompletion>,
    pub(crate) standby: HashSet<NodeId>,
    pub(crate) fetch_pending: bool,
}

pub(crate) fn navigation_directive(doc: &Document, node: NodeId) -> &'static str {
    if EmbeddedKind::of(doc, node).is_some() { "object-src" } else { "frame-src" }
}

pub(crate) fn object_intrinsic_sizes<'a>(
    images: &'a HashMap<NodeId, Image>,
    documents: &'a HashMap<NodeId, ObjectDocument>,
) -> impl Iterator<Item = (NodeId, donnatella_js::ObjectIntrinsicSize)> + 'a {
    use donnatella_js::ObjectIntrinsicSize;
    images.iter().map(|(&node, image)| (node, ObjectIntrinsicSize::Image(image.natural_size())))
        .chain(documents.iter().map(|(&node, child)| (node, ObjectIntrinsicSize::Document(child.natural_size))))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmbeddedKind {
    Object,
    Embed,
}

impl EmbeddedKind {
    pub(crate) fn of(doc: &Document, node: NodeId) -> Option<Self> {
        if doc.is_html_element(node, "object") {
            Some(Self::Object)
        } else if doc.is_html_element(node, "embed") {
            Some(Self::Embed)
        } else {
            None
        }
    }

    pub(crate) fn revision(self, doc: &Document, node: NodeId) -> u64 {
        match self {
            Self::Object => doc.object_resource_revision(node),
            Self::Embed => doc.embed_resource_revision(node),
        }
    }

    fn url_attribute(self) -> &'static str {
        match self {
            Self::Object => "data",
            Self::Embed => "src",
        }
    }
}

pub(crate) struct ObjectCompletion {
    pub(crate) node: NodeId,
    pub(crate) kind: &'static str,
    pub(crate) needs_child: bool,
    resource: EmbeddedKind,
    revision: u64,
}

pub(crate) struct ObjectDocument {
    source: ObjectDocumentSource,
    pub(crate) natural_size: (u32, u32),
}

enum ObjectDocumentSource {
    Loaded(Arc<ObjectSource>),
    Restored { entry: child_history::Entry, epoch: u64 },
}

#[derive(Clone)]
pub(crate) struct ObjectSource {
    pub(crate) refresh_header: Option<String>,
    pub(crate) image_preloads: donnatella_render::ResponseImagePreloads,
    pub(crate) revision: u64,
    pub(crate) document: Document,
    pub(crate) markup: Arc<str>,
    pub(crate) network_get: bool,
    pub(crate) navigation_image: Option<(String, DecodedImageResource)>,
}

#[derive(Clone, PartialEq, Eq)]
struct ObjectRequest {
    destination: &'static str,
    kind: EmbeddedKind,
    url: Option<String>,
    declared_type: String,
    epoch: u64,
    revision: u64,
    posted: bool,
    scripting: bool,
}

pub(crate) enum ObjectFetch {
    Complete(Option<EmbeddedResponse>),
    Pending(Receiver<Option<EmbeddedResponse>>),
    PendingPreview,
}

pub(crate) type ObjectWake = Arc<dyn Fn() + Send + Sync>;

/// Start an actual standby resource fetch off the paint worker. Dropping the
/// pending receiver on source replacement or document teardown discards its
/// result without asking the UI for another render.
pub(crate) fn fetch_object_in_background(
    client: &donnatella_net::Client, kind: EmbeddedKind, url: &str,
    referer: Option<&str>, security_url: &str, wake: ObjectWake,
) -> Receiver<Option<EmbeddedResponse>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let (mut client, url, security_url) = (client.clone(), url.to_owned(), security_url.to_owned());
    client.policy = client.policy.for_document(&security_url);
    let referer = referer.filter(|url| is_http_url(url)).map(str::to_owned);
    let _ = std::thread::Builder::new().spawn(move || {
        donnatella_net::set_thread_referer(referer);
        let response = fetch_object_response(&client, kind, &url)
            .filter(|response| allowed_from(&security_url, &response.url));
        if sender.send(response).is_ok() {
            wake();
        }
    });
    receiver
}

pub(crate) struct ObjectStandbyPaint {
    pub(crate) document: Document,
    text_owners: HashMap<NodeId, NodeId>,
}

impl ObjectStandbyPaint {
    pub(crate) fn new(doc: &Document, standby: &HashSet<NodeId>) -> Option<Self> {
        (!standby.is_empty()).then(|| {
            let mut document = doc.clone();
            let text_owners = standby.iter().filter_map(|&node| {
                crate::early_paint::replace_object_fallback(&mut document, node).map(|text| (text, node))
            }).collect();
            Self { document, text_owners }
        })
    }

    /// The presented tree shares node IDs with the real DOM. Attribute the
    /// synthetic text to its object so hit testing and accessibility can use it.
    pub(crate) fn retarget_boxes(&self, tree: &mut BoxTree) {
        fn visit(node: &mut BoxNode, owners: &HashMap<NodeId, NodeId>) {
            if let Some(owner) = node.element.and_then(|id| owners.get(&id)) {
                node.element = Some(*owner);
            }
            for child in &mut node.children {
                visit(child, owners);
            }
        }
        visit(&mut tree.root, &self.text_owners);
    }
}

enum CachedObject {
    Pending(Option<Receiver<Option<EmbeddedResponse>>>),
    Document(Arc<ObjectSource>),
    Image { image: Image, response_url: String },
    Error,
    Fallback,
}

struct ObjectAttempt {
    request: ObjectRequest,
    response: CachedObject,
    notified: bool,
}

/// The resource and event state for each current object request.
#[derive(Default)]
pub(crate) struct ObjectResourceCache {
    entries: HashMap<NodeId, ObjectAttempt>,
    next_revision: u64,
    request_limit: Option<usize>,
}

impl ObjectResourceCache {
    pub(crate) fn set_nested_request_limit(&mut self, limit: usize) {
        self.request_limit = Some(limit);
    }

    pub(crate) fn restart(&mut self, node: NodeId, epoch: u64) {
        let Some(mut attempt) = self.entries.remove(&node) else { return };
        if matches!(attempt.response, CachedObject::Pending(_) | CachedObject::Error | CachedObject::Fallback) { return; }
        if let CachedObject::Document(source) = &mut attempt.response {
            Arc::make_mut(source).revision = self.next_revision;
            self.next_revision += 1;
        }
        attempt.request.epoch = epoch;
        attempt.notified = false;
        self.entries.insert(node, attempt);
    }

    pub(crate) fn completion_pending(&self, node: NodeId) -> bool {
        self.entries.get(&node).is_some_and(|attempt| !attempt.notified)
    }

    pub(crate) fn claim_completion(&mut self, completion: &ObjectCompletion, live: &Document) -> bool {
        let node = completion.node;
        if !live.is_live_node(node) || !live.is_connected(node) || live.in_dormant_object_declaration(node)
            || EmbeddedKind::of(live, node) != Some(completion.resource)
            || completion.resource.revision(live, node) != completion.revision
        {
            return false;
        }
        let Some(attempt) = self.entries.get_mut(&node) else { return false };
        attempt.request.revision == completion.revision
            && !std::mem::replace(&mut attempt.notified, true)
    }
}

impl ObjectDocument {
    pub(crate) fn render(
        self,
        node: NodeId,
        parent_url: &str,
        viewport: [u32; 2],
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        children: &mut crate::child_runtime::ChildDocuments,
    ) -> Option<EmbeddedDocument> {
        self.render_with_fetch(node, parent_url, viewport, &|_| None, load, children, None)
    }

    pub(crate) fn render_with_fetch(
        self,
        node: NodeId,
        parent_url: &str,
        viewport: [u32; 2],
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        children: &mut crate::child_runtime::ChildDocuments,
        agent: Option<&mut donnatella_js::JsEngine>,
    ) -> Option<EmbeddedDocument> {
        let (epoch, source, document) = self.source_parts();
        let scripts = crate::child_runtime::ScriptSettings {
            enabled: document.scripting_enabled, opaque_origin: false, forms_allowed: true,
            meta_refresh_allowed: true, link_policy: crate::page_runtime::LinkPolicy::Unrestricted,
        };
        children.render_with_agent(
            node, epoch, None, source, parent_url, None,
            scripts, viewport, (None, None), fetch, load, agent,
        )
    }

    pub(crate) fn render_nested(
        &self,
        node: NodeId,
        parent_url: &str,
        viewport: [u32; 2],
        mut scripts: crate::child_runtime::ScriptSettings,
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        children: &mut crate::child_runtime::ChildDocuments,
        agent: Option<&mut donnatella_js::JsEngine>,
        budget: &mut crate::child_runtime::LiveEmbedBudget,
    ) -> Option<EmbeddedDocument> {
        let (epoch, source, document) = self.source_parts();
        scripts.enabled &= document.scripting_enabled;
        budget.descend(viewport, |budget| {
            children.render_with_budget(
                node, epoch, None, source, parent_url, None,
                scripts, viewport.into(), (None, None), fetch, load, agent, budget,
            ).ok()
        })
    }

    fn source_parts(&self) -> (u64, crate::child_runtime::Source<'_>, &Document) {
        use crate::child_runtime::Source;
        match &self.source {
            ObjectDocumentSource::Loaded(source) => {
                (source.revision, Source::Object(source), &source.document)
            }
            ObjectDocumentSource::Restored { entry, epoch } => {
                (*epoch, Source::History(entry), &entry.response.document)
            }
        }
    }

}

/// Load active object and embed resources. Objects without a usable resource
/// keep their fallback children in the parent layout.
#[cfg(test)]
pub(crate) fn load_object_resources(
    parent: &Document,
    styles: Option<&donnatella_layout::PageStyles>,
    fetch: &dyn Fn(EmbeddedKind, &str) -> Option<EmbeddedResponse>,
    navigated_urls: &HashMap<NodeId, String>,
    posted_responses: &HashMap<NodeId, &EmbeddedResponse>,
    epochs: &HashMap<NodeId, u64>,
    history: &HashMap<NodeId, child_history::RenderHistory>,
    cache: &mut ObjectResourceCache,
) -> ObjectResources {
    load_object_resources_with_fetch(
        parent, styles, &|_, kind, url| ObjectFetch::Complete(fetch(kind, url)), navigated_urls,
        posted_responses, epochs, history, cache,
    )
}

/// Pass the object node to the caller for each actual resource fetch.
pub(crate) fn load_object_resources_with_fetch(
    parent: &Document,
    styles: Option<&donnatella_layout::PageStyles>,
    fetch: &dyn Fn(NodeId, EmbeddedKind, &str) -> ObjectFetch,
    navigated_urls: &HashMap<NodeId, String>,
    posted_responses: &HashMap<NodeId, &EmbeddedResponse>,
    epochs: &HashMap<NodeId, u64>,
    history: &HashMap<NodeId, child_history::RenderHistory>,
    cache: &mut ObjectResourceCache,
) -> ObjectResources {
    let base_url = parent.url.as_deref().unwrap_or("about:blank");
    let effective_base = document_base_url(parent);
    let mut resources = ObjectResources::default();
    let mut active_requests = HashSet::new();
    for node in parent.get_elements_by_tag_name("*") {
        if cache.request_limit.is_some_and(|limit| active_requests.len() >= limit) {
            break;
        }
        let Some(resource) = EmbeddedKind::of(parent, node) else { continue };
        if parent.in_dormant_object_declaration(node)
            || parent.legacy_object_has_classid(node)
            || resource == EmbeddedKind::Embed && parent.embed_represents_nothing(node)
        {
            continue;
        }
        let ancestors = std::iter::successors(parent.flat_parent(node), |&id| parent.flat_parent(id));
        if ancestors.clone().any(|id| {
            resources.images.contains_key(&id) || resources.documents.contains_key(&id)
                || resources.standby.contains(&id) || ["audio", "video", "embed"].iter().any(|tag| parent.is_html_element(id, tag))
        }) || !object_is_rendered(parent, styles, node) {
            continue;
        }
        let declared_type = object_mime(parent.content_attribute(node, "type").unwrap_or(""));
        let supported_type = match resource {
            EmbeddedKind::Object => declared_type.is_empty() || is_object_document(&declared_type)
                || declared_type.starts_with("image/")
                || matches!(declared_type.as_str(), "application/octet-stream" | "text/plain"),
            EmbeddedKind::Embed => !declared_type.starts_with("audio/") && !declared_type.starts_with("video/"),
        };
        if !supported_type { continue; }
        let Some(src) = parent.content_attribute(node, resource.url_attribute()).map(str::trim).filter(|src| !src.is_empty()) else {
            continue;
        };
        let epoch = epochs.get(&node).copied().unwrap_or_default();
        let natural_size = (
            dimension(parent.get_attribute(node, "width"), 300),
            dimension(parent.get_attribute(node, "height"), 150),
        );
        let restored = history.get(&node)
            .filter(|view| view.host.resolve(parent) == Some(node))
            .and_then(|view| view.restored.as_ref());
        if let Some(entry) = restored {
            if allowed_from(base_url, &entry.url) {
                resources.documents.insert(node, ObjectDocument {
                    source: ObjectDocumentSource::Restored { entry: entry.clone(), epoch },
                    natural_size: donnatella_render::svg::document_intrinsic_size(&entry.response.document)
                        .unwrap_or(natural_size),
                });
            }
            continue;
        }
        let posted = posted_responses.get(&node).copied();
        let navigated = navigated_urls.get(&node);
        let url = posted.map(|response| response.url.clone()).or_else(|| navigated.cloned()).or_else(|| {
            if is_about_blank(src) {
                return Some(src.to_owned());
            }
            let base = donnatella_net::Url::parse(&effective_base).ok()?;
            resolve_object_resource_url(parent, node, &base, src).map(|url| url.to_string())
        });
        let request = ObjectRequest {
            destination: "object-src",
            kind: resource, url, declared_type, epoch, revision: resource.revision(parent, node),
            posted: posted.is_some(), scripting: parent.scripting_enabled,
        };
        active_requests.insert(node);
        if !cache.entries.get(&node).is_some_and(|previous| previous.request == request) {
            let response = fetch_object(
                parent, base_url, &request, posted, navigated.is_some(),
                |kind, url| fetch(node, kind, url), &mut cache.next_revision,
            );
            cache.entries.insert(node, ObjectAttempt { request, response, notified: false });
        }
        let attempt = cache.entries.get_mut(&node).expect("current object attempt");
        if let CachedObject::Pending(receiver) = &attempt.response {
            let response = receiver.as_ref().and_then(|receiver| match receiver.try_recv() {
                Ok(response) => Some(response),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            });
            let Some(response) = response else {
                resources.fetch_pending = true;
                if parent.legacy_object_standby(node).is_some() {
                    resources.standby.insert(node);
                }
                continue;
            };
            attempt.response = fetch_object(
                parent, base_url, &attempt.request, posted, navigated.is_some(),
                |_, _| ObjectFetch::Complete(response), &mut cache.next_revision,
            );
        }
        let (kind, needs_child) = match &attempt.response {
            CachedObject::Document(source) if allowed_from(base_url, source.document.url.as_deref().unwrap_or_default()) => {
                resources.documents.insert(node, ObjectDocument {
                    source: ObjectDocumentSource::Loaded(source.clone()),
                    natural_size: donnatella_render::svg::document_intrinsic_size(&source.document)
                        .unwrap_or(natural_size),
                });
                ("load", true)
            }
            CachedObject::Image { image, response_url } if allowed_from(base_url, response_url) => {
                resources.images.insert(node, image.clone());
                ("load", false)
            }
            CachedObject::Error if resource == EmbeddedKind::Embed => ("load", false),
            CachedObject::Error => ("error", false),
            _ => continue,
        };
        if !attempt.notified {
            resources.completions.push(ObjectCompletion { node, kind, needs_child, resource, revision: attempt.request.revision });
        }
    }
    cache.entries.retain(|node, _| active_requests.contains(node));
    resources
}

fn object_is_rendered(parent: &Document, styles: Option<&donnatella_layout::PageStyles>, node: NodeId) -> bool {
    let Some(styles) = styles else { return true };
    let display = |node| styles.elements.get(&node).and_then(|style| style.get("display"));
    if display(node).is_some_and(|value| value.eq_ignore_ascii_case("contents")) {
        return false;
    }
    let mut current = node;
    loop {
        if display(current).is_some_and(|value| value.eq_ignore_ascii_case("none")) {
            return false;
        }
        let Some(ancestor) = parent.flat_parent(current) else { return current == donnatella_dom::DOCUMENT_NODE };
        if parent.is_html_element(ancestor, "details") && !parent.has_attribute(ancestor, "open")
            && parent.details_summary(ancestor) != Some(current)
        {
            return false;
        }
        current = ancestor;
    }
}

fn object_mime(value: &str) -> String {
    value.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

fn fetch_object(
    parent: &Document,
    base_url: &str,
    request: &ObjectRequest,
    posted: Option<&EmbeddedResponse>,
    navigated: bool,
    fetch: impl FnOnce(EmbeddedKind, &str) -> ObjectFetch,
    next_revision: &mut u64,
) -> CachedObject {
    let allowed = |url: &str| allowed_from(base_url, url)
        && (is_about_blank(url) || parent.policy.allows(request.destination, url));
    let Some(url) = request.url.as_deref().filter(|url| allowed(url)) else {
        return CachedObject::Error;
    };
    let fetched;
    let response = if let Some(response) = posted {
        response
    } else if is_about_blank(url) {
        fetched = EmbeddedResponse { policy: Default::default(), status: 200, url: url.to_owned(), content_type: "text/html".into(), body: Vec::new(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() };
        &fetched
    } else {
        fetched = match fetch(request.kind, url) {
            ObjectFetch::Complete(Some(response)) => response,
            ObjectFetch::Complete(None) => return CachedObject::Error,
            ObjectFetch::Pending(receiver) => return CachedObject::Pending(Some(receiver)),
            ObjectFetch::PendingPreview => return CachedObject::Pending(None),
        };
        &fetched
    };
    if !allowed(&response.url) { return CachedObject::Error; }
    let navigated = posted.is_some() || navigated;
    let response_type = object_mime(&response.content_type);
    let declared = if navigated { "" } else { &request.declared_type };
    let binary = response_type == "application/octet-stream"
        || response_type == "text/plain"
            && encoding_rs::Encoding::for_bom(&response.body).is_none()
            && response.body.iter().take(1445).copied().any(|byte| {
                matches!(byte, 0..=8 | 11 | 14..=26 | 28..=31)
            });
    let legacy = parent.legacy_html_compatibility || parent.content_type == Some("application/xhtml+xml");
    let inferred = if declared.is_empty() && response_type.is_empty() {
        donnatella_net::Url::parse(&response.url).ok().and_then(|url| {
            let path = url.path.to_ascii_lowercase();
            if path.ends_with(".xhtml") { Some("application/xhtml+xml") }
            else if path.ends_with(".html") || path.ends_with(".htm") { Some("text/html") }
            else { None }
        }).unwrap_or("")
    } else { "" };
    let is_embed = request.kind == EmbeddedKind::Embed;
    let kind = if (is_embed && !response_type.is_empty()) || (response_type == "text/plain" && !binary) {
        &response_type
    } else if !declared.is_empty() && (legacy || response_type.is_empty() || binary) {
        declared
    } else if !response_type.is_empty() && !binary {
        &response_type
    } else {
        inferred
    };
    let raster_candidate = !is_object_document(kind)
        && (kind.starts_with("image/") || kind.is_empty() || kind == "application/octet-stream");
    let image = raster_candidate.then(|| donnatella_render::decode_image(&response.body)).flatten();
    let navigation_image = match image {
        Some(image) if navigated => {
            let Ok(url) = donnatella_net::Url::parse(&response.url) else { return CachedObject::Error };
            Some((url.to_string(), DecodedImageResource::from_navigation(image, url)))
        }
        Some(image) => return CachedObject::Image { image, response_url: response.url.clone() },
        None => None,
    };
    let plain_text = kind == "text/plain" && !binary;
    if navigation_image.is_none() && !plain_text && !is_object_document(kind)
        && !(navigated && kind.is_empty() && !binary)
    {
        return if kind.starts_with("image/") { CachedObject::Error } else { CachedObject::Fallback };
    }

    let policy = if is_about_blank(&response.url) {
        parent.policy.inherited()
    } else if let Some(policy) = response.policy.embedded(&parent.policy) {
        policy
    } else {
        return CachedObject::Error;
    };
    let (document, markup, encoding) = if let Some((url, _)) = &navigation_image {
        let mut document = donnatella_html::parse_document_with_scripting(
            "<!doctype html><body style='margin:0'><img style='display:block' alt=''>", request.scripting,
        );
        let img = document.get_elements_by_tag_name("img")[0];
        document.set_attribute(img, "src", url);
        document.content_type = match response_type.as_str() {
            "image/png" => Some("image/png"),
            "image/jpeg" => Some("image/jpeg"),
            "image/gif" => Some("image/gif"),
            "image/webp" => Some("image/webp"),
            "image/bmp" => Some("image/bmp"),
            "image/x-icon" => Some("image/x-icon"),
            "image/vnd.microsoft.icon" => Some("image/vnd.microsoft.icon"),
            _ => None,
        };
        let markup = donnatella_dom::serialize_document(&document);
        (document, markup, "UTF-8")
    } else {
        let decoded = response.decode_markup(kind, Some((base_url, parent.character_encoding)), request.scripting);
        let mut document = if plain_text {
            plain_text_document(&decoded.text, request.scripting)
        } else if let Some(mime) = object_xml_type(kind) {
            let Ok(mut document) = donnatella_xml::parse(&decoded.text) else {
                return CachedObject::Error;
            };
            document.content_type = Some(mime);
            document
        } else {
            donnatella_html::parse_document_with_scripting(&decoded.text, request.scripting)
        };
        let alternate = crate::frames::activate_empty_frameset_fallback(&mut document);
        (document, alternate.unwrap_or(decoded.text), decoded.encoding)
    };
    let inherited_base = if is_about_blank(&response.url) { document_base_url(parent) } else { response.url.clone() };
    let mut document = finish_embedded_document(
        document, &response.url, &inherited_base, request.scripting, (None, None),
    );
    document.set_policy(policy);
    document.apply_meta_policy();
    document.character_encoding = encoding;
    document.initialize_preferred_stylesheet_set(response.default_style.clone());
    document.set_referrer_metadata(response.referrer_policy.map(|policy| policy.as_str().to_owned()), None);
    let revision = *next_revision;
    *next_revision += 1;
    CachedObject::Document(Arc::new(ObjectSource {
        revision, document, markup: Arc::from(markup), refresh_header: response.refresh_header.clone(),
        image_preloads: response.image_preloads.clone(),
        network_get: posted.is_none() && is_http_url(&response.url),
        navigation_image,
    }))
}

/// Obtain a parsed document for a live embedded context's GET navigation.
pub(crate) fn load_nested_navigation(
    parent: &Document,
    parent_security_url: &str,
    destination: &'static str,
    url: String,
    initiator: Option<donnatella_js::NavigationInitiator>,
    scripting: bool,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
) -> Option<child_history::Entry> {
    let inherited_origin = is_about_blank(&url);
    let request = ObjectRequest {
        destination,
        kind: EmbeddedKind::Embed, url: Some(url), declared_type: String::new(),
        epoch: 0, revision: 0, posted: false, scripting,
    };
    let CachedObject::Document(source) = fetch_object(
        parent, parent_security_url, &request, None, true, |_, url| ObjectFetch::Complete(fetch(url).filter(|response| !response.cancels_navigation())), &mut 0,
    ) else { return None };
    let url = source.document.url.clone()?;
    let response = Arc::new(child_history::Response {
        document: source.document.clone(),
        markup: source.markup.clone(),
        refresh_header: source.refresh_header.clone(),
        image_preloads: source.image_preloads.clone(),
        inherited_origin,
        blank_initiator: initiator,
        network_get: source.network_get,
        initial_blank: false,
        navigation_image: source.navigation_image.clone(),
    });
    Some(child_history::Entry { response, url, state: None, viewport_offset: None, element_scroll: None, scroll_restoration: Default::default() })
}

/// Retain a frame navigation response after decoding it with that frame's policy.
pub(crate) fn frame_history_response(
    parent: &Document,
    node: NodeId,
    response: EmbeddedResponse,
    scripts: crate::child_runtime::ScriptSettings,
    network_get: bool,
) -> Option<child_history::Entry> {
    if !parent.policy.allows("frame-src", &response.url) {
        return None;
    }
    let policy = response.policy.embedded(&parent.policy)?;
    let inherited_encoding = parent.url.as_deref().filter(|_| !scripts.opaque_origin).map(|url| (url, parent.character_encoding));
    let decoded = response.decode_markup(&response.content_type, inherited_encoding, scripts.enabled);
    let margins = (parent.get_attribute(node, "marginwidth"), parent.get_attribute(node, "marginheight"));
    let (mut document, alternate) = parse_embedded_document_with_fallback(
        &decoded.text, &response.url, &response.url, &response.content_type, scripts.enabled, margins,
    );
    document.set_policy(policy);
    document.apply_meta_policy();
    document.character_encoding = decoded.encoding;
    document.initialize_preferred_stylesheet_set(response.default_style);
    document.set_referrer_metadata(response.referrer_policy.map(|policy| policy.as_str().to_owned()), None);
    Some(child_history::Entry {
        response: Arc::new(child_history::Response {
            document,
            markup: alternate.unwrap_or(decoded.text).into(),
            refresh_header: response.refresh_header,
            image_preloads: response.image_preloads,
            inherited_origin: false,
            blank_initiator: None,
            network_get,
            initial_blank: false,
            navigation_image: None,
        }),
        url: response.url,
        state: None,
        viewport_offset: None,
        element_scroll: None,
        scroll_restoration: Default::default(),
    })
}

/// Parse a completed POST response without reissuing its request.
pub(crate) fn load_nested_post_response(
    parent: &Document, parent_security_url: &str, kind: EmbeddedKind,
    response: &EmbeddedResponse,
) -> Option<child_history::Entry> {
    if !allowed_from(parent_security_url, &response.url) { return None; }
    let request = ObjectRequest {
        destination: "object-src",
        kind, url: Some(response.url.clone()), declared_type: String::new(),
        epoch: 0, revision: 0, posted: true, scripting: parent.scripting_enabled,
    };
    let CachedObject::Document(source) = fetch_object(
        parent, parent_security_url, &request, Some(response), true, |_, _| ObjectFetch::Complete(None), &mut 0,
    ) else { return None };
    let url = source.document.url.clone()?;
    let response = Arc::new(child_history::Response {
        document: source.document.clone(), markup: source.markup.clone(),
        refresh_header: source.refresh_header.clone(), image_preloads: source.image_preloads.clone(),
        inherited_origin: false, blank_initiator: None,
        network_get: false,
        initial_blank: false,
        navigation_image: source.navigation_image.clone(),
    });
    Some(child_history::Entry { response, url, state: None, viewport_offset: None, element_scroll: None, scroll_restoration: Default::default() })
}

fn is_object_document(mime: &str) -> bool {
    mime == "text/html" || object_xml_type(mime).is_some()
}

fn object_xml_type(mime: &str) -> Option<&'static str> {
    match mime {
        "application/xhtml+xml" => Some("application/xhtml+xml"),
        "application/xml" => Some("application/xml"),
        "text/xml" => Some("text/xml"),
        "image/svg+xml" => Some("image/svg+xml"),
        _ => None,
    }
}

fn dimension(value: Option<&str>, default: u32) -> u32 {
    value
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
        .clamp(1, 4096)
}

pub(crate) fn document_base_url(doc: &Document) -> String {
    let fallback = doc.url.as_deref().unwrap_or("about:blank");
    let parsed = donnatella_net::Url::parse(fallback).ok();
    donnatella_render::resolve_document_base(doc, parsed.as_ref())
        .map_or_else(|| fallback.to_owned(), |base| base.to_string())
}

pub(crate) fn link_for_hit(doc: &Document, hit: NodeId) -> Option<(String, Option<String>)> {
    let mut node = hit;
    loop {
        if crate::link_focus::is_link(doc, node) {
            let href = doc.get_attribute(node, "href")?;
            let base = document_base_url(doc);
            let url = donnatella_net::Url::parse(&base)
                .and_then(|base| base.join(href))
                .map(|url| url.to_string())
                .unwrap_or_else(|_| href.to_owned());
            let target = crate::frames::link_target(doc, node).map(str::to_owned);
            return Some((url, target));
        }
        node = doc.parent(node)?;
    }
}

pub(crate) fn fetch_object_response(
    client: &donnatella_net::Client, kind: EmbeddedKind, url: &str,
) -> Option<EmbeddedResponse> {
    let request = donnatella_net::Url::parse(url).ok()?;
    let client = donnatella_net::Client { policy: client.policy.clone().destination("object-src"), ..client.clone() };
    let response = match request.scheme() {
        "http" | "https" => donnatella_net::fetch_http_with(&client, url),
        _ => donnatella_net::fetch_with(&client, url),
    }.ok()?;
    if kind == EmbeddedKind::Object && !(200..300).contains(&response.status) {
        return None;
    }
    Some(EmbeddedResponse::from_fetch(response, ""))
}

pub(crate) fn is_blob_url(url: &str) -> bool {
    donnatella_net::Url::parse(url).is_ok_and(|url| url.scheme() == "blob")
}

pub(crate) fn is_http_url(url: &str) -> bool {
    donnatella_net::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

pub(crate) fn resolve_object_resource_url(
    doc: &Document,
    node: NodeId,
    base: &donnatella_net::Url,
    source: &str,
) -> Option<donnatella_net::Url> {
    let codebase = doc.legacy_object_codebase(node).and_then(|codebase| {
        donnatella_net::Url::parse_with_base_and_encoding(
            codebase.trim(), Some(base), doc.character_encoding,
        ).ok()
    });
    donnatella_net::Url::parse_with_base_and_encoding(
        source, Some(codebase.as_ref().unwrap_or(base)), doc.character_encoding,
    ).ok()
}

pub(crate) fn allowed_from(base_url: &str, target_url: &str) -> bool {
    if target_url == "about:blank" { return true; }
    let Ok(target) = donnatella_net::Url::parse(target_url) else { return false };
    if target.scheme() != "file" {
        return matches!(target.scheme(), "http" | "https" | "data" | "about" | "blob");
    }
    donnatella_net::Url::parse(base_url).is_ok_and(|base| base.scheme() == "file")
}

#[cfg(test)]
fn load_object_fixture(
    parent: &Document,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    navigated_urls: &HashMap<NodeId, String>,
    posted_responses: &HashMap<NodeId, &EmbeddedResponse>,
) -> ObjectResources {
    load_object_resources(parent, None, &|_, url| fetch(url), navigated_urls, posted_responses, &HashMap::new(), &HashMap::new(), &mut Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restricted_response(url: &str, header: &str, value: &str, body: &str) -> EmbeddedResponse {
        EmbeddedResponse::from_fetch(donnatella_net::FetchResponse {
            final_url: donnatella_net::Url::parse(url).unwrap(),
            crossed_origin: false,
            status: 200,
            reason: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: vec![(header.into(), value.into())],
            body: body.as_bytes().to_vec(),
        }, "text/html")
    }

    #[test]
    fn frame_source_blocks_requests_and_redirected_documents() {
        let origin = "https://parent.test/";
        let mut parent = donnatella_html::parse(
            "<iframe id=direct src='https://foreign.test/'></iframe><iframe id=redirected src='/redirect'></iframe>",
        );
        parent.set_url(Some(origin.into()));
        parent.policy = donnatella_dom::Policy::response(
            origin, &[("content-security-policy".into(), "frame-src 'self'".into())],
        );
        let redirect = "https://parent.test/redirect";
        assert!(load_nested_navigation(&parent, origin, "frame-src", "https://foreign.test/".into(),
            None, true, &|_| panic!("disallowed iframe URL was fetched")).is_none());
        assert!(load_nested_navigation(&parent, origin, "frame-src", redirect.into(),
            None, true, &|url| {
                assert_eq!(url, redirect);
                Some(restricted_response("https://foreign.test/", "x-unrelated", "", "<p>Redirected</p>"))
            }).is_none());
    }

    #[test]
    fn nested_frame_ancestors_checks_the_full_chain() {
        let outer_url = "https://outer.test/";
        let middle_url = "https://middle.test/";
        let leaf_url = "https://middle.test/leaf";
        let mut outer = donnatella_html::parse("<iframe></iframe>");
        outer.set_url(Some(outer_url.into()));
        outer.policy = donnatella_dom::Policy::response(outer_url, &[]);
        let outer_frame = outer.get_elements_by_tag_name("iframe")[0];
        let scripts = crate::child_runtime::ScriptSettings::for_frame(true, None);
        let middle = frame_history_response(&outer, outer_frame,
            restricted_response(middle_url, "x-unrelated", "", "<iframe></iframe>"), scripts, true)
            .unwrap();
        let middle = &middle.response.document;
        let middle_frame = middle.get_elements_by_tag_name("iframe")[0];
        for (header, value) in [
            ("content-security-policy", "frame-ancestors 'self'"),
            ("x-frame-options", "SAMEORIGIN"),
        ] {
            assert!(frame_history_response(middle, middle_frame,
                restricted_response(leaf_url, header, value, "<p>Protected</p>"), scripts, true).is_none());
        }
        assert!(frame_history_response(middle, middle_frame, restricted_response(
            leaf_url, "content-security-policy", "frame-ancestors https://outer.test 'self'", "<p>Allowed</p>"
        ), scripts, true).is_some());
    }

    #[test]
    fn objects_use_object_src_and_response_frame_restrictions() {
        let origin = "https://parent.test/";
        let mut parent = donnatella_html::parse("<object id=target data='/preview'></object>");
        parent.set_url(Some(origin.into()));
        parent.policy = donnatella_dom::Policy::response(
            origin, &[("content-security-policy".into(), "frame-src https:; object-src 'none'".into())],
        );
        let target = parent.get_element_by_id("target").unwrap();
        let objects = load_object_fixture(&parent, &|_| panic!("blocked object was fetched"),
            &HashMap::new(), &HashMap::new());
        assert!(!objects.documents.contains_key(&target));

        parent.policy = donnatella_dom::Policy::response(
            origin, &[("content-security-policy".into(), "frame-src https:; object-src 'self'".into())],
        );
        let fetched = std::cell::Cell::new(false);
        let objects = load_object_fixture(&parent, &|url| {
            fetched.set(true);
            Some(restricted_response(url, "x-frame-options", "DENY", "<p>Protected</p>"))
        }, &HashMap::new(), &HashMap::new());
        assert!(fetched.get());
        assert!(!objects.documents.contains_key(&target));
    }


    #[test]
    fn directly_embedded_explicit_xml_error_stays_an_inert_xml_document() {
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml">
            <body><script>window.ran = true;</script><b></body></html>"#;
        let url = "https://example.test/frame";
        let malformed = parse_embedded_document(source, url, url, "application/xhtml+xml", true, (Some("7"), None));
        assert_eq!(malformed.url.as_deref(), Some(url));
        assert_eq!(malformed.container_frame_margin_width.as_deref(), Some("7"));
        assert!(malformed.is_xml && !malformed.scripting_enabled);
        assert!(malformed.get_element_by_id("xml-error").is_some());
        assert!(malformed.get_elements_by_tag_name("script").is_empty());
        let response = EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: url.to_owned(), content_type: "image/svg+xml".into(), body: source.as_bytes().to_vec(),
            refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
        };
        let parent = donnatella_html::parse("<iframe src='/frame'></iframe>");
        let frame = parent.get_elements_by_tag_name("iframe")[0];
        let entry = frame_history_response(
            &parent, frame, response, crate::child_runtime::ScriptSettings::for_frame(true, None), true,
        ).unwrap();
        assert_eq!(entry.response.document.content_type, Some("application/xml"));
        assert!(entry.response.document.is_xml && !entry.response.document.scripting_enabled);
        assert!(entry.response.document.get_element_by_id("xml-error").is_some());

        let well_formed = source.replace("<b></body>", "<b /></body>");
        let good = parse_embedded_document(&well_formed, url, url, "application/xhtml+xml", true, (None, None));
        assert!(good.is_xml && good.scripting_enabled);
        assert_eq!(good.get_elements_by_tag_name("script").len(), 1);
        let html = parse_embedded_document(source, url, url, "text/html", true, (None, None));
        assert!(!html.is_xml && html.scripting_enabled);
        assert_eq!(html.get_elements_by_tag_name("script").len(), 1);
    }

    #[test]
    fn retained_static_preview_marquee_moves_pixels_and_hit_geometry_until_replacement() {
        let source = "<!doctype html><style>body{margin:0}iframe{border:0}</style>
            <iframe id=preview width=180 height=50 srcdoc=\"<style>body{margin:0}a{display:inline-block;width:18px;height:18px;background:magenta}</style>
            <marquee id=m width=150 height=25 behavior=alternate direction=right scrolldelay=60 scrollamount=6><a id=link href='/next'>x</a></marquee>\"></iframe>";
        let mut doc = donnatella_html::parse_document(source);
        doc.set_url(Some("https://example.test/parent".into()));
        let preview_node = doc.get_element_by_id("preview").unwrap();
        let mut registry = crate::nested_iframes::NestedIframes::default();
        let mut cache = NestedResponseCache::default();
        let paint = |doc: &Document, registry: &mut crate::nested_iframes::NestedIframes, cache: &mut NestedResponseCache| {
            registry.begin_paint(HashSet::new());
            paint_embedded_document(
                doc.clone(), Arc::from(source), [200, 60], 1.0,
                "https://example.test/parent", "https://example.test/parent",
                None, None, Default::default(), &|_| None, &|_| None, &|_, _, _, _| None,
                None, cache, registry, false, None, None,
                PreviewPolicy { allow_meta_refresh: false, opaque_origin: false },
            ).unwrap()
        };
        let mut parent = paint(&doc, &mut registry, &mut cache);
        let preview = &parent.nested[&preview_node];
        let preview_id = preview.preview_id.unwrap();
        let marquee = preview.document.get_element_by_id("m").unwrap();
        let link = preview.document.get_element_by_id("link").unwrap();
        let initial_image = preview.image.rgba.clone();
        let now = registry.next_marquee_frame().unwrap() + std::time::Duration::from_millis(420);
        let updates = registry.sample_marquees(now);
        let dx = updates[&preview_id][&marquee][0];
        assert!(dx > 20.0);
        assert!(parent.paint.update_preview_marquees(&mut parent.nested, &updates, &PangoMetrics::new()));
        let preview = &parent.nested[&preview_node];
        let hit_link = |x| donnatella_layout::hit_test(&preview.tree.root, x, 8.0)
            .and_then(|node| crate::pressed_anchor(&preview.document, node));
        assert_eq!(hit_link(dx + 8.0), Some(link));
        assert_ne!(hit_link(8.0), Some(link));
        assert_ne!(preview.image.rgba.as_ref(), initial_image.as_ref());
        let repainted = paint(&doc, &mut registry, &mut cache);
        assert_eq!(repainted.nested[&preview_node].preview_id, Some(preview_id));
        doc.set_attribute(preview_node, "srcdoc", "<p>replacement</p>");
        let mut replaced = paint(&doc, &mut registry, &mut cache);
        assert_ne!(replaced.nested[&preview_node].preview_id, Some(preview_id));
        assert!(registry.next_marquee_frame().is_none());
        assert!(!replaced.paint.update_preview_marquees(&mut replaced.nested, &updates, &PangoMetrics::new()));
    }

    fn load_iframe_fixture(
        parent: &Document,
        used_viewport: &dyn Fn(NodeId) -> Option<[u32; 2]>,
        fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        navigated_urls: &HashMap<NodeId, String>,
        posted_responses: &HashMap<NodeId, &EmbeddedResponse>,
    ) -> HashMap<NodeId, EmbeddedDocument> {
        load_iframe_documents(parent, &HashSet::new(), &|node| used_viewport(node).map(ChildViewport::from), fetch, load, navigated_urls, posted_responses,
            &HashMap::new(), &mut crate::child_runtime::ChildDocuments::default(), &mut Default::default(), None)
    }

    #[test]
    fn replaced_object_fallback_does_not_load_its_nested_iframe() {
        let doc = donnatella_html::parse("<object id=parent><div><iframe src='https://example.test/fallback'></iframe></div></object>");
        let object = doc.get_element_by_id("parent").unwrap();
        let frames = load_iframe_documents(&doc, &HashSet::from([object]), &|_| None,
            &|_| panic!("replaced fallback should not fetch"), &|_| None,
            &HashMap::new(), &HashMap::new(), &HashMap::new(), &mut Default::default(), &mut Default::default(), None);
        assert!(frames.is_empty());
    }

    #[test]
    fn initial_child_fragments_scroll_without_inheriting_the_parent_hash() {
        let markup = "<style>html,body{margin:0}</style><div style='height:210px'></div>
                      <a name=legacy></a><div id=target style='height:170px'>content</div>";
        let explicit = render_embedded_document(
            markup, "https://example.test/child#legacy", "text/html", 220, 100, &|_| None,
        ).unwrap();
        assert_eq!(explicit.offset[1], 210.0);
        assert!(explicit.document.fragment_target().is_some());

        let mut parent = donnatella_html::parse(&format!(r#"<iframe srcdoc="{markup}"></iframe>"#));
        parent.set_url(Some("https://example.test/container#target".into()));
        let node = parent.get_elements_by_tag_name("iframe")[0];
        let slot = crate::frames::FrameSlot { node, name: None, src: None, bounds: [0.0, 0.0, 300.0, 150.0] };
        let mut children = crate::child_runtime::ChildDocuments::default();
        let mut render_local = |parent: &Document| {
            load_iframe_documents(parent, &HashSet::new(), &|_| None, &|_| None, &|_| None, &HashMap::new(),
                &HashMap::new(), &HashMap::new(), &mut children, &mut Default::default(), None)
                .remove(&node).unwrap().into_frame(slot.clone())
        };
        let local = render_local(&parent);
        assert_eq!(local.document.fragment_target(), None);
        assert_eq!(local.offset, [0.0; 2]);
        let mut state = crate::frames::FrameState::default();
        state.content.push(local);
        let metrics = PangoMetrics::new();
        let (document, paint) = state.content[0]
            .paint_fragment("about:srcdoc#target".into(), &metrics).unwrap();
        state.install_fragment(node, document, paint);
        let token = state.content[0].document_token.clone();

        parent.set_url(Some("https://example.test/container#different".into()));
        let mut resized = render_local(&parent);
        resized.restore_child_state(&state.child_snapshots(), &metrics);
        crate::frame_scroll::restore(&mut resized, &state.scroll_offsets(), &metrics);
        assert!(Arc::ptr_eq(&token, &resized.document_token));
        assert_eq!(resized.document.url.as_deref(), Some("about:srcdoc#target"));
        assert!(resized.document.fragment_target().is_some());
        assert!(resized.offset[1] > 0.0);
    }

    #[test]
    fn iframe_body_margin_attributes_match_page_rendering_precedence() {
        let mut parent = donnatella_html::parse(
            "<iframe src='top-left.html' marginwidth='10' marginheight='10'></iframe><iframe src='body-margins.html' marginwidth='10' marginheight='10'></iframe>",
        );
        parent.set_url(Some("https://example.test/index.html".into()));
        let children = load_iframe_fixture(
            &parent,
            &|_| Some([320, 180]),
            &|url| {
                let body = if url.ends_with("top-left.html") {
                    "<!doctype html><body topmargin=20 leftmargin=20>support</body>"
                } else {
                    "<!doctype html><body marginwidth=20 marginheight=20>support</body>"
                };
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    refresh_header: None,
                    default_style: None, referrer_policy: None, image_preloads: Default::default(),
                    url: url.to_owned(),
                    content_type: "text/html".into(),
                    body: body.as_bytes().to_vec(),
                })
            },
            &|_| None,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(children.len(), 2);
        for child in children.values() {
            assert_eq!(child.tree.root.children[0].props.margin, [donnatella_css::Length::Px(20.0); 4]);
            let body = child.document.body().unwrap();
            assert_ne!(child.document.get_attribute(body, "marginwidth").as_deref(), Some("10"));
            assert_ne!(child.document.get_attribute(body, "marginheight").as_deref(), Some("10"));
        }
    }

    #[test]
    fn iframe_sandbox_parses_and_paints_noscript_fallback() {
        let child = "<style>body{margin:0}</style><noscript><div id='fallback' style='background:#f00;height:24px'>P<b>AS</b>S</div></noscript>";
        let mut parent = donnatella_html::parse(&format!(
            "<iframe sandbox srcdoc=\"{child}\"></iframe><iframe sandbox src=child></iframe>
             <iframe sandbox='allow-scripts' srcdoc=\"{child}\"></iframe>"
        ));
        parent.set_url(Some("https://example.test/index".into()));
        let frames = load_iframe_fixture(
            &parent, &|_| Some([96, 40]), &|url| Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
                url: url.to_owned(),
                content_type: "text/html".into(),
                body: child.as_bytes().to_vec(),
            }), &|_| None, &HashMap::new(), &HashMap::new(),
        );
        let nodes = parent.get_elements_by_tag_name("iframe");
        for node in &nodes[..2] {
            let frame = &frames[node];
            let fallback = frame.document.get_element_by_id("fallback").unwrap();
            assert_eq!(frame.document.text_content(fallback), "PASS");
            assert_eq!(&frame.image.rgba[..4], &[255, 0, 0, 255]);
        }
        let script_frame = &frames[&nodes[2]];
        assert!(script_frame.document.get_element_by_id("fallback").is_none());
        assert_ne!(&script_frame.image.rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn nested_post_response_is_parsed_and_rejects_file_origin_escape() {
        let mut parent = donnatella_html::parse("<iframe></iframe>");
        parent.set_url(Some("https://example.test/container".into()));
        let response = EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: "https://example.test/result".into(), content_type: "text/html".into(),
            body: b"<!doctype html><p>posted response</p>".to_vec(),
            refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
        };
        for kind in [EmbeddedKind::Object, EmbeddedKind::Embed] {
            let entry = load_nested_post_response(&parent, "https://example.test/container", kind, &response).unwrap();
            assert_eq!(entry.url, "https://example.test/result");
            let node = entry.response.document.get_elements_by_tag_name("p")[0];
            assert_eq!(entry.response.document.child_text_content(node), "posted response");
            let mut escaped = response.clone(); escaped.url = "file:///tmp/secret".into();
            assert!(load_nested_post_response(&parent, "https://example.test/container", kind, &escaped).is_none());
        }
    }

    #[test]
    fn iframe_post_history_retains_the_response_and_respects_disabled_scripts() {
        let parent = donnatella_html::parse("<iframe sandbox marginwidth=9 marginheight=7></iframe>");
        let iframe = parent.get_elements_by_tag_name("iframe")[0];
        let entry = frame_history_response(
            &parent,
            iframe,
            EmbeddedResponse::from_fetch(donnatella_net::FetchResponse {
                final_url: donnatella_net::Url::parse("https://example.test/order/receipt").unwrap(),
                crossed_origin: false,
                status: 200,
                reason: "OK".into(),
                version: "HTTP/1.1".into(),
                headers: vec![
                    ("content-type".into(), "text/html; charset=UTF-8".into()),
                    ("refresh".into(), "10;url=/next".into()),
                    ("default-style".into(), "Receipt".into()),
                    ("referrer-policy".into(), "no-referrer".into()),
                    ("link".into(), "<one.png>; rel=preload; as=image; imagesrcset=\"two.png 2x\"".into()),
                ],
                body: "<!doctype html><noscript><p id=receipt>Résumé</p></noscript>".as_bytes().to_vec(),
            }, "text/html"),
            crate::child_runtime::ScriptSettings::for_frame(true, Some("")),
            false,
        ).unwrap();
        let response = &entry.response;
        let document = &response.document;
        assert!(!response.network_get);
        assert!(!response.inherited_origin);
        assert_eq!(entry.url, "https://example.test/order/receipt");
        assert_eq!(document.url.as_deref(), Some(entry.url.as_str()));
        assert_eq!(response.refresh_header.as_deref(), Some("10;url=/next"));
        assert_eq!(document.preferred_stylesheet_set(), Some("Receipt"));
        assert_eq!(document.referrer_policy(), Some("no-referrer"));
        let viewport = donnatella_render::ImageViewport { width: 220.0, height: Some(120.0), device_pixel_ratio: 2.0 };
        assert_eq!(response.image_preloads.urls(document, viewport), ["https://example.test/order/two.png"]);
        let message = document.get_element_by_id("receipt").unwrap();
        assert_eq!(document.child_text_content(message), "Résumé");
    }

    #[test]
    fn inline_post_responses_render_by_element_without_fetching_the_sources() {
        let mut parent = donnatella_html::parse(
            "<iframe name=frame src='/iframe-old'></iframe>
             <object name=object type='text/html' data='/object-old'></object>",
        );
        parent.url = Some("https://example.test/parent".into());
        let iframe = parent.get_elements_by_tag_name("iframe")[0];
        let object = parent.get_elements_by_tag_name("object")[0];
        let framed = EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: "https://another.test/redirected/iframe".into(),
            content_type: "text/html".into(),
            body: b"<style>body { margin: 0 } div { background: #f00; height: 50px }</style><div></div>".to_vec(),
        };
        let object_document = EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: "https://example.test/redirected/object".into(),
            content_type: "text/html".into(),
            body: b"<style>body { margin: 0 } div { background: #00f; height: 50px }</style><div></div>".to_vec(),
        };
        let cached = HashMap::from([(iframe, &framed), (object, &object_document)]);
        let fetch = |url: &str| panic!("cached response attempted to fetch {url}");
        for _ in 0..2 {
            let frames = load_iframe_fixture(&parent, &|_| None, &fetch, &|_| None, &HashMap::new(), &cached);
            assert_eq!(frames[&iframe].document.url.as_deref(), Some(framed.url.as_str()));
            assert_eq!(&frames[&iframe].image.rgba[..4], &[255, 0, 0, 255]);
            let mut objects = load_object_fixture(&parent, &fetch, &HashMap::new(), &cached);
            let child = objects.documents.remove(&object).unwrap().render(object, "https://example.test/", [100, 50], &|_| None, &mut Default::default()).unwrap();
            assert_eq!(child.document.url.as_deref(), Some(object_document.url.as_str()));
            assert_eq!(&child.image.rgba[..4], &[0, 0, 255, 255]);
        }
    }

    #[test]
    fn iframe_srcdoc_is_rendered_at_its_own_viewport() {
        let mut parent = donnatella_html::parse(
            "<iframe width='96' height='48' srcdoc='<style>body{background:#ff0000}</style><p>child</p>'></iframe>",
        );
        parent.url = Some("https://example.test/page.html".into());
        let images = load_iframe_fixture(&parent, &|_| None, &|_| None, &|_| None, &HashMap::new(), &HashMap::new());
        let frame = parent.get_elements_by_tag_name("iframe")[0];
        let child = images.get(&frame).expect("srcdoc child document");
        let image = &child.image;
        assert_eq!((image.width, image.height), (96, 48));
        assert!(image.rgba.chunks_exact(4).any(|pixel| pixel[0] > 220 && pixel[1] < 50));
        assert_eq!(child.url, "about:srcdoc");
        assert_eq!(child.base_url, "https://example.test/page.html");
        assert!(child.document.get_elements_by_tag_name("p").len() == 1);
        assert_eq!(child.tree.root.width, 96.0);
    }

    #[test]
    fn nested_live_map_preview_uses_leaf_viewport_and_navigation_policy() {
        let fetch = |url: &str| {
            let body = match url {
                "https://example.test/outer" => "<style>html,body{margin:0}object{display:block}</style><object id=o data='/leaf' width=80 height=60></object>",
                "https://example.test/leaf" => "<style>html,body{margin:0}img{display:block;border:5px solid black}</style><div style='height:20px'></div><map name=m><area id=a shape=rect coords='0,0,20,20' href='next'><area id=b tabindex=2 shape=rect coords='30,0,45,20' href='other'></map><img id=i width=60 height=40 usemap='#m'><input id=field tabindex=1><input id=disabled disabled tabindex=1><a id=hidden style='display:none' href='/hidden'>hidden</a><div inert><a id=inert href='/inert'>inert</a></div>",
                _ => panic!("unexpected request {url}"),
            };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.into(), content_type: "text/html".into(), body: body.as_bytes().into(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
        };
        let mut children = crate::child_runtime::ChildDocuments::default();
        let mut outer = children.render(1, 0, crate::child_runtime::Source::Url("https://example.test/outer"),
            "https://example.test/", None, crate::child_runtime::ScriptSettings::for_frame(true, None),
            [120,90], (None,None), &fetch, &|_| None).unwrap();
        let object = outer.document.get_element_by_id("o").unwrap();
        let [x,y,w,h] = nested_iframe_bounds(&outer.tree.root, object).unwrap();
        let leaf = outer.nested.get_mut(&object).unwrap();
        assert!(leaf.runtime.is_some());
        let image = leaf.document.get_element_by_id("i").unwrap();
        let area = leaf.document.get_element_by_id("a").unwrap();
        let rect = crate::image_rect(crate::image_map::image_box(&leaf.document, &leaf.tree.root, image).unwrap());
        leaf.offset = [0., 10.];
        let point = [x + (rect.0 + 10. - leaf.offset[0]) * w / f64::from(leaf.image.width),
                     y + (rect.1 + 10. - leaf.offset[1]) * h / f64::from(leaf.image.height)];
        assert_eq!(live_nested_map_preview(&outer.document, &outer.tree, &outer.nested, object, point),
                   Some(Some("https://example.test/next".into())));
        let targets = live_nested_focus_targets(&outer.document, &outer.tree, &outer.nested);
        assert_eq!(targets.len(), 3);
        let (revealed, offsets) = plan_focus_reveal(&outer.document, &outer.tree, &outer.nested,
            &targets[0].0, targets[0].1).expect("live focus reveal");
        assert_eq!(offsets.len(), 1);
        assert!(offsets[0][1] > 10.0, "offscreen field scrolls its own viewport");
        assert!(revealed.1 >= y && revealed.1 + revealed.3 <= y + h + 0.01);
        assert_eq!(targets[0].1, outer.nested[&object].document.get_element_by_id("field").unwrap());
        assert_eq!(targets[1].1, outer.nested[&object].document.get_element_by_id("b").unwrap(),
            "positive tabindex precedes ordinary regions");
        assert_eq!(targets[2].0[0].node, object);
        assert_eq!(targets[2].1, area);
        assert!((targets[2].2.1 - (y + (rect.1 - 10.) * h / f64::from(outer.nested[&object].image.height))).abs() < 0.01,
            "focus geometry must account for the child viewport offset");
        outer.nested.get_mut(&object).unwrap().document.set_attribute(area, "href", "file:///tmp/private");
        assert_eq!(live_nested_map_preview(&outer.document, &outer.tree, &outer.nested, object, point), Some(None));
        outer.nested.get_mut(&object).unwrap().document.set_attribute(area, "href", "/next");
        outer.nested.get_mut(&object).unwrap().document.set_attribute(area, "target", "_top");
        assert_eq!(live_nested_map_preview(&outer.document, &outer.tree, &outer.nested, object, point), Some(None));
        outer.nested.get_mut(&object).unwrap().document.set_attribute(area, "target", "_self");
        assert_eq!(live_nested_map_preview(&outer.document, &outer.tree, &outer.nested, object, point),
                   Some(Some("https://example.test/next".into())));
        outer.document.set_attribute(object, "data", "/replacement");
        assert_eq!(live_nested_map_preview(&outer.document, &outer.tree, &outer.nested, object, point), Some(None),
                   "the old bitmap must not expose links after its owner changes source");
        assert!(plan_focus_reveal(&outer.document, &outer.tree, &outer.nested,
            &targets[0].0, targets[0].1).is_none());
        assert!(live_nested_focus_targets(&outer.document, &outer.tree, &outer.nested).is_empty(),
            "the old bitmap must not expose focus targets after its owner changes source");
    }

    #[test]
    fn embedded_documents_paint_nested_iframes_in_their_viewports() {
        let calls = std::cell::Cell::new(0);
        let frame = render_embedded_document(
            "<style>html,body{margin:0}iframe{display:block;border:0}</style><iframe src='/nested' width='40' height='30'></iframe>",
            "https://example.test/parent", "text/html", 80, 50,
            &|url| {
                calls.set(calls.get() + 1);
                assert_eq!(url, "https://example.test/nested");
                Some(b"<style>html,body{margin:0;background:#ff0000}</style><p>nested</p>".to_vec())
            },
        ).expect("parent embedded document renders");
        assert_eq!(calls.get(), 1);
        let pixel = (10 * frame.image.width as usize + 10) * 4;
        assert_eq!(&frame.image.rgba[pixel..pixel + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn static_iframe_src_uses_document_encoding_and_preserves_redirect_url() {
        let url = "https://parent.test/outer";
        let source = "<base href='/assets/'><iframe src='preview.html?ß'></iframe>";
        let mut doc = parse_embedded_document(source, url, url, "text/html", false, (None, None));
        doc.character_encoding = "windows-1252";
        let iframe = doc.get_elements_by_tag_name("iframe")[0];
        let redirected = "https://parent.test/redirected?%C3%9F";
        let fetch = |url: &str| {
            assert_eq!(url, "https://parent.test/assets/preview.html?%DF");
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None, default_style: None, referrer_policy: None,
                image_preloads: Default::default(), url: redirected.to_owned(),
                content_type: "text/html; charset=utf-8".to_owned(), body: b"<p>Preview</p>".to_vec(),
            })
        };
        let frame = paint_embedded_document(
            doc, Arc::from(source), [400, 200], 1.0, url, url, None, None, Default::default(),
            &fetch, &|_| None, &|_, _, _, _| None, None,
            &mut Default::default(), &mut Default::default(), false, None, None, Default::default(),
        ).unwrap();
        assert_eq!(frame.nested[&iframe].url, redirected);
    }

    #[test]
    fn static_iframe_preview_uses_a_separate_stylesheet_loader() {
        let url = "https://parent.test/outer";
        let inner_url = "https://child.test/inner";
        let inner = br#"<!doctype html>
            <link rel=stylesheet href=/styles/valid.css>
            <link rel=stylesheet href=/invalid.css>
            <style>html,body{margin:0}div{width:30px;height:30px}</style>
            <div id=linked></div><div id=imported></div>"#;
        let fetch = |url: &str| {
            assert_eq!(url, inner_url);
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(),
                content_type: "text/html".into(),
                body: inner.to_vec(),
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let load_stylesheet = |security_url: &str, url: &str, _, _| {
            assert_eq!(security_url, inner_url);
            match url {
                "https://child.test/styles/valid.css" => {
                    Some(donnatella_render::StylesheetResource::from_bytes(
                        b"@import 'import.css'; #linked { background: #11e132 }".to_vec(), false,
                    ))
                }
                "https://child.test/styles/import.css" => {
                    Some(donnatella_render::StylesheetResource::from_bytes(
                        b"#imported { background: #1122ee }".to_vec(), false,
                    ))
                }
                "https://child.test/invalid.css" => None,
                _ => panic!("unexpected stylesheet request: {url}"),
            }
        };
        let source = "<iframe src='https://child.test/inner' width=60 height=70></iframe>";
        let doc = parse_embedded_document(
            source, url, url, "text/html", false, (None, None),
        );
        let iframe = doc.get_elements_by_tag_name("iframe")[0];
        let frame = paint_embedded_document(
            doc, Arc::from(source), [100, 100], 1.0, url, url, None, None, Default::default(),
            &fetch, &|url| panic!("stylesheet loaded as paint resource: {url}"),
            &load_stylesheet, None, &mut Default::default(), &mut Default::default(), false, None, None, Default::default(),
        ).unwrap();
        let pixels = &frame.nested[&iframe].image.rgba;
        for expected in [[17, 225, 50, 255], [17, 34, 238, 255]] {
            assert!(pixels.chunks_exact(4).any(|pixel| pixel == expected));
        }
    }

    #[test]
    fn static_iframe_preview_loads_nested_embed_and_object_without_scripts() {
        const PNG: &[u8] = &[137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,2,0,0,0,144,119,83,222,0,0,0,12,73,68,65,84,120,156,99,16,124,104,4,0,2,43,1,37,57,222,207,83,0,0,0,0,73,69,78,68,174,66,96,130];
        let requested = std::cell::RefCell::new(Vec::new());
        let fetch = |url: &str| {
            requested.borrow_mut().push(url.to_owned());
            let (mime, body): (&str, &[u8]) = match url {
                "https://example.test/inner" => ("text/html; charset=windows-1252", br#"<!doctype html>
                    <style>html,body{margin:0}embed,object{display:block;width:30px;height:30px}</style>
                    <embed src='/green&#xE5;.png?q=&#xE5;' type='image/png'>
                    <object data='/blue&#xE5;.svg?q=&#xE5;' type='image/svg+xml'></object>
                    <embed src='/hidden.png' style='display:none'><embed src='file:///tmp/private.png'>
                    <script>window.bad = true</script>"#),
                "https://example.test/green%C3%A5.png?q=%E5" => ("image/png", PNG),
                "https://example.test/blue%C3%A5.svg?q=%E5" => ("image/svg+xml", br##"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30"><rect width="30" height="30" fill="#1122ee"/></svg>"##),
                _ => panic!("unexpected or blocked request: {url}"),
            };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.to_owned(), content_type: mime.into(), body: body.to_vec(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
        };
        let doc = parse_embedded_document(
            "<style>html,body{margin:0}iframe{display:block;border:0}</style><iframe src='/inner' width='60' height='70'></iframe>",
            "https://example.test/outer", "https://example.test/outer", "text/html", false, (None,None),
        );
        let mut responses = NestedResponseCache::default();
        let mut iframes = crate::nested_iframes::NestedIframes::default();
        for _ in 0..2 {
            let frame = paint_embedded_document(
                doc.clone(), Arc::from(""), [80,80], 1.0, "https://example.test/outer", "https://example.test/outer",
                None, None, Default::default(), &fetch, &|_| None, &|_, _, _, _| None,
                None, &mut responses, &mut iframes, false, None, None, Default::default(),
            ).expect("static preview renders");
            let inner = &frame.nested[&doc.get_elements_by_tag_name("iframe")[0]];
            assert!(!inner.document.scripting_enabled);
            assert!(inner.image.rgba.chunks_exact(4).any(|p| p[0] < 120 && p[1] > 180 && p[2] < 150), "PNG embed not painted");
            assert!(inner.image.rgba.chunks_exact(4).any(|p| p[0] < 80 && p[1] < 80 && p[2] > 180), "SVG object not painted");
        }
        assert_eq!(requested.borrow().len(), 3, "responses must be reused on repaint");
    }

    #[test]
    fn static_preview_preloads_use_child_dpr_and_share_retained_requests() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (stop, stopped) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut requests = Vec::new();
            while Instant::now() < deadline && matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                let mut stream: TcpStream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut request = BufReader::new(&stream);
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                let path = line.split_ascii_whitespace().nth(1).unwrap().to_owned();
                let mut referer = false;
                loop {
                    line.clear();
                    if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
                    referer |= line.to_ascii_lowercase().starts_with("referer:");
                }
                requests.push((path.clone(), referer));
                let (status, headers, body) = match path.as_str() {
                    "/preview" => (
                        "302 Found",
                        "Location: /final/index.html\r\nLink: </wrong.png>; rel=preload; as=image\r\n",
                        "",
                    ),
                    "/final/index.html" => (
                        "200 OK",
                        concat!(
                            "Content-Type: text/html\r\nReferrer-Policy: no-referrer\r\n",
                            "Link: <low.svg>; rel=preload; as=image; imagesrcset=\"high.svg 3x\"\r\n",
                            "Link: <fallback.svg>; rel=preload; as=image; imagesrcset=\"small.svg 150w, large.svg 450w\"; imagesizes=\"(min-width: 300px) 300px, 150px\"\r\n",
                            "Link: <header.svg>; rel=preload; as=image; media=\"(max-width: 250px)\"\r\n",
                        ),
                        concat!(
                            "<!doctype html><base href='/assets/'><img src=low.svg srcset='high.svg 3x'>",
                            "<object data=/object.html type=text/html width=40 height=40></object>",
                            "<embed src=/embed.html type=text/html width=40 height=40>",
                        ),
                    ),
                    "/opaque.html" => (
                        "200 OK",
                        concat!(
                            "Content-Type: text/html\r\nReferrer-Policy: unsafe-url\r\n",
                            "Link: </opaque.svg>; rel=preload; as=image\r\n",
                        ),
                        "<!doctype html><img src=/opaque.svg>",
                    ),
                    "/object.html" => (
                        "200 OK",
                        concat!(
                            "Content-Type: text/html\r\nReferrer-Policy: no-referrer\r\n",
                            "Link: <object-1.svg>; rel=preload; as=image; imagesrcset=\"object-3.svg 3x\"\r\n",
                        ),
                        "<!doctype html><img src=object-1.svg srcset='object-3.svg 3x'>",
                    ),
                    "/embed.html" => (
                        "200 OK",
                        concat!(
                            "Content-Type: text/html\r\nReferrer-Policy: no-referrer\r\n",
                            "Link: <embed-1.svg>; rel=preload; as=image; imagesrcset=\"embed-3.svg 3x\"\r\n",
                        ),
                        "<!doctype html><img src=embed-1.svg srcset='embed-3.svg 3x'>",
                    ),
                    _ => (
                        "200 OK",
                        "Content-Type: image/svg+xml\r\n",
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12" fill="green"/></svg>"#,
                    ),
                };
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });

        let markup = concat!(
            "<iframe style='width:220px;height:80px;border:0;zoom:2' src=/preview></iframe>",
            "<iframe sandbox src=/opaque.html></iframe>",
        );
        let doc = parse_embedded_document(markup, &url, &url, "text/html", false, (None, None));
        let mut responses = NestedResponseCache::default();
        let mut iframes = crate::nested_iframes::NestedIframes::default();
        let client = donnatella_net::Client { timeout: Some(Duration::from_secs(2)), ..Default::default() };
        let load_document = |url: &str| {
            donnatella_net::fetch_http_with(&client, url).ok()
                .map(|response| EmbeddedResponse::from_fetch(response, "text/html"))
        };
        for dpr in [1.5, 1.5, 0.5] {
            iframes.begin_paint(HashSet::new());
            let frame = paint_embedded_document(
                doc.clone(), Arc::from(markup), [600, 190], dpr, &url, &url,
                None, None, Default::default(), &load_document, &|_| None, &|_, _, _, _| None, Some(&client),
                &mut responses, &mut iframes, false, None, None, Default::default(),
            ).unwrap();
            let child = &frame.nested[&doc.get_elements_by_tag_name("iframe")[0]];
            assert_eq!(child.paint.viewport, [220, 80]);
            assert_eq!(child.nested.len(), 2);
            assert!(child.image.rgba.chunks_exact(4).any(|pixel| pixel == [0, 128, 0, 255]));
        }
        stop.send(()).unwrap();
        assert_eq!(server.join().unwrap(), [
            ("/preview".into(), false),
            ("/final/index.html".into(), false),
            ("/assets/high.svg".into(), false),
            ("/assets/large.svg".into(), false),
            ("/assets/header.svg".into(), false),
            ("/object.html".into(), false),
            ("/embed.html".into(), false),
            ("/object-3.svg".into(), false),
            ("/embed-3.svg".into(), false),
            ("/opaque.html".into(), false),
            ("/opaque.svg".into(), false),
            // A later device scale change reselects the img. The header
            // source sets still belong to the initial viewport and DPR.
            ("/assets/low.svg".into(), false),
            ("/object-1.svg".into(), false),
            ("/embed-1.svg".into(), false),
        ]);
    }

    #[test]
    fn static_embedded_resource_redirect_cannot_cross_file_boundary() {
        let fetch = |url: &str| {
            let (response_url, body) = if url.ends_with("/inner") {
                (url.to_owned(), b"<object data='/escape' type='text/html'><p>safe fallback</p></object>".to_vec())
            } else {
                ("file:///tmp/private.html".to_owned(), b"<p>private</p>".to_vec())
            };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, url: response_url, content_type: "text/html".into(), body, refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
        };
        let frame = render_embedded_document_with_base(
            "<iframe src='/inner'></iframe>", "https://example.test/outer", "https://example.test/outer",
            "https://example.test/outer", "text/html", [100,100], false, (None,None), &fetch, &|_| None,
        ).expect("static frame renders");
        let inner = frame.nested.values().next().expect("inner frame");
        assert!(inner.nested.is_empty());
        let fallback = inner.document.get_elements_by_tag_name("p")[0];
        assert_eq!(inner.document.child_text_content(fallback), "safe fallback");
    }

    #[test]
    fn sandboxed_local_preview_uses_fallback_for_local_objects() {
        let url = "file:///preview/parent.html";
        let frame = render_embedded_document_with_base(
            r#"<iframe sandbox srcdoc="<!doctype html public '-//W3C//DTD HTML 4.01 Transitional//EN'><object data='private.html' standby='Loading'><p>Fallback</p></object>"></iframe>"#,
            url, url, url, "text/html", [320, 160], false, (None, None),
            &|url| panic!("sandboxed preview fetched {url}"), &|_| None,
        ).expect("parent renders");
        let preview = frame.nested.values().next().expect("sandboxed preview renders");
        assert!(!preview.document.scripting_enabled);
        let object = preview.document.get_elements_by_tag_name("object")[0];
        assert_eq!(preview.document.legacy_object_standby(object), Some("Loading"));
        assert_eq!(preview.document.text_content(object), "Fallback");
        assert!(preview.nested.is_empty());
    }

    #[test]
    fn standby_preview_replacement_drops_the_old_pending_response() {
        let mut cache = NestedResponseCache::default();
        let (send, receive) = std::sync::mpsc::channel();
        let old = (1, 2);
        let new = (2, 2);
        let url = "https://example.test/slow";
        assert!(matches!(cache.fetch_preview(old, url, || receive), PreviewFetch::Pending));
        assert!(matches!(cache.fetch_preview(old, url, || panic!("duplicate request")), PreviewFetch::Pending));

        cache.seen_previews.clear();
        let (current, response) = std::sync::mpsc::channel();
        assert!(matches!(cache.fetch_preview(new, url, || response), PreviewFetch::Pending));
        cache.preview_requests.retain(|key, _| cache.seen_previews.contains(key));
        assert!(send.send(None).is_err(), "retired preview received a response");
        assert!(cache.get(url).is_none());

        current.send(None).unwrap();
        assert!(matches!(cache.fetch_preview(new, url, || panic!("duplicate request")), PreviewFetch::Ready(None)));
        assert!(matches!(cache.fetch_preview(new, url, || panic!("restarted failed preview")), PreviewFetch::Ready(None)));
    }

    #[test]
    fn static_preview_budget_rejection_keeps_object_fallback_visible() {
        let doc = parse_embedded_document(
            "<object id=o data='/child' type='text/html' width=40 height=40><p id=fallback>fallback</p></object>",
            "https://example.test/outer", "https://example.test/outer", "text/html", false, (None,None),
        );
        let object = doc.get_element_by_id("o").unwrap();
        let fallback = doc.get_element_by_id("fallback").unwrap();
        let fetch = |url: &str| Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: url.to_owned(), content_type: "text/html".into(), body: b"<p>loaded</p>".to_vec(),
            refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
        });
        let mut responses = NestedResponseCache::default();
        let mut iframes = crate::nested_iframes::NestedIframes::default();
        let mut nested = NestedPaint {
            budget: NestedBudget { remaining: 1, pixels: 10 },
            responses: &mut responses,
            iframes: &mut iframes,
            load_stylesheet: &|_, _, _, _| None,
            image_client: None,
            preview_wake: None,
        };
        let preview = paint_embedded_document_bounded(
            doc, Arc::from(""), [80,80], 1.0, "https://example.test/outer", "https://example.test/outer",
            None, None, Default::default(), &fetch, &|_| None, 2, &mut nested, None, false, Default::default(), None,
        ).expect("budgeted preview renders");
        assert!(!preview.paint.loaded_objects.contains(&object));
        assert!(preview.nested.is_empty());
        assert!(nested_iframe_bounds(&preview.tree.root, object).is_none());
        fn contains(node: &donnatella_layout::BoxNode, id: NodeId) -> bool {
            node.element == Some(id) || node.children.iter().any(|child| contains(child, id))
        }
        assert!(contains(&preview.tree.root, fallback), "fallback must be laid out");
    }

    #[test]
    fn static_preview_raster_budget_rejects_before_decode() {
        const PNG: &[u8] = &[137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,2,0,0,0,144,119,83,222,0,0,0,12,73,68,65,84,120,156,99,16,124,104,4,0,2,43,1,37,57,222,207,83,0,0,0,0,73,69,78,68,174,66,96,130];
        let doc = parse_embedded_document(
            "<object id=o data='/image' type='image/png'><p id=fallback>fallback</p></object>",
            "https://example.test/outer", "https://example.test/outer", "text/html", false, (None,None),
        );
        let object = doc.get_element_by_id("o").unwrap();
        let fetch = |url: &str| Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.to_owned(), content_type: "image/png".into(),
            body: PNG.to_vec(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() });
        let mut responses = NestedResponseCache::default();
        let mut iframes = crate::nested_iframes::NestedIframes::default();
        let mut nested = NestedPaint {
            budget: NestedBudget { remaining: 1, pixels: 0 },
            responses: &mut responses,
            iframes: &mut iframes,
            load_stylesheet: &|_, _, _, _| None,
            image_client: None,
            preview_wake: None,
        };
        let preview = paint_embedded_document_bounded(
            doc, Arc::from(""), [80,80], 1.0, "https://example.test/outer", "https://example.test/outer",
            None, None, Default::default(), &fetch, &|_| None, 2, &mut nested, None, false, Default::default(), None,
        ).expect("budgeted preview renders");
        assert!(!preview.paint.loaded_objects.contains(&object));
        assert!(!preview.paint.images.contains_key(&object));
        assert_eq!(nested.budget.pixels, 0);
    }

    #[test]
    fn sandboxed_previews_load_images_without_a_referrer() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let length = stream.read(&mut request).unwrap();
            let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'><rect width='2' height='2' fill='red'/></svg>";
            write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Type: image/svg+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", svg.len()).unwrap();
            stream.write_all(svg).unwrap();
            String::from_utf8_lossy(&request[..length]).to_ascii_lowercase()
        });
        let mut doc = donnatella_html::parse(&format!("<img src='{origin}/x.svg'>"));
        let image = doc.get_elements_by_tag_name("img")[0];
        // what an <object> in a sandboxed frame looks like: an address of its own
        doc.url = Some(format!("{origin}/private"));
        let client = donnatella_net::Client::default();
        let mut responses = NestedResponseCache::default();
        let mut iframes = crate::nested_iframes::NestedIframes::default();
        let mut nested = NestedPaint {
            budget: NestedBudget { remaining: 1, pixels: 100 },
            responses: &mut responses,
            iframes: &mut iframes,
            load_stylesheet: &|_, _, _, _| None,
            image_client: Some(&client),
            preview_wake: None,
        };
        let preview = paint_embedded_document_bounded(
            doc, Arc::from(""), [80,80], 1.0, &origin, &origin,
            None, None, Default::default(), &|_| None, &|_| None, 0, &mut nested, None, false,
            PreviewPolicy { opaque_origin: true, ..Default::default() }, None,
        ).expect("sandboxed image preview renders");
        let request = server.join().unwrap();
        assert!(request.starts_with("get /x.svg"), "{request}");
        assert!(!request.contains("referer:"), "{request}");
        assert_eq!(preview.paint.images[&image].natural_size(), (2, 2));
    }

    #[test]
    fn nested_same_document_fragment_link_scrolls_only_its_child_context() {
        let mut parent = render_embedded_document(
            "<style>html,body{margin:0}iframe{display:block;border:0}</style><iframe src='/nested' width='80' height='30'></iframe>",
            "https://example.test/parent", "text/html", 80, 30,
            &|url| {
                assert_eq!(url, "https://example.test/nested");
                Some(b"<base target='_blank'><style>html,body{margin:0}a{display:block;height:20px}#spacer{height:100px}#target{height:24px;background:#00ff00}</style><a href='#target' target=''>jump</a><div id='spacer'></div><div id='target'></div>".to_vec())
            },
        ).expect("nested frame renders");
        let iframe = parent.document.get_elements_by_tag_name("iframe")[0];
        let (path, url) = parent.nested_fragment_at(5.0, 5.0).expect("nested anchor hit");
        assert_eq!(path, vec![iframe]);
        assert_eq!(url, "https://example.test/nested#target");
        assert!(parent.activate_nested_fragment(&path, &url, &PangoMetrics::new()));
        assert_eq!(parent.nested[&iframe].url, url);
        assert!(parent.nested[&iframe].offset[1] > 0.0);
        assert!(parent.nested[&iframe].image.rgba.chunks_exact(4).any(|pixel| pixel[1] > 220));
    }

    #[test]
    fn nested_static_link_paints_and_tracks_the_pressed_preview_and_anchor() {
        let parent = render_embedded_document(
            "<style>html,body{margin:0}iframe{display:block;border:0}</style>\
             <iframe src='/middle' width='70' height='40'></iframe>",
            "https://example.test/outer", "text/html", 80, 50,
            &|url| match url.rsplit('/').next() {
                Some("middle") => Some(b"<style>html,body{margin:0}iframe{display:block;border:0}</style>\
                    <iframe src='/inner' width='60' height='40'></iframe>".to_vec()),
                Some("inner") => Some(b"<style>html,body{margin:0}a{background:blue;display:block;height:10px}\
                    a:active{background:lime}</style><a href='#end'>One</a><a href='#end'>Two</a>\
                    <a href='/unsupported'>Other document</a><div id='end' style='height:100px'></div>".to_vec()),
                _ => None,
            },
        ).expect("static previews render");
        let middle = parent.document.get_elements_by_tag_name("iframe")[0];
        let inner = parent.nested[&middle].document.get_elements_by_tag_name("iframe")[0];
        let mut frame = parent.into_frame(crate::frames::FrameSlot {
            node: 9, name: None, src: None, bounds: [0.0, 0.0, 80.0, 50.0],
        });
        let initially = frame.image.rgba.clone();
        let first = frame.nested_static_link_at([5.0, 5.0]).expect("first link");
        assert_eq!(first.path, [middle, inner]);
        assert!(!first.same_link(&frame.nested_static_link_at([5.0, 15.0]).expect("different link")));
        assert!(frame.nested_static_link_at([5.0, 25.0]).is_some());
        assert!(frame.nested_fragment_at(5.0, 25.0).is_none());
        let metrics = PangoMetrics::new();
        assert!(frame.set_nested_pointer_active(&[], &first, true, &metrics));
        assert_ne!(frame.image.rgba, initially);
        assert!(frame.nested[&middle].nested[&inner].document.is_pointer_active(first.link));
        assert!(frame.set_nested_pointer_active(&[], &first, false, &metrics));
        assert_eq!(frame.image.rgba, initially);
        let preview = frame.nested.get_mut(&middle).unwrap().nested.get_mut(&inner).unwrap();
        preview.static_iframe_id = preview.static_iframe_id.map(|id| id + 1);
        assert!(!frame.set_nested_pointer_active(&[], &first, true, &metrics));
        let replacement = frame.nested_static_link_at([5.0, 5.0]).unwrap();
        assert!(!first.same_link(&replacement));
        frame.nested.get_mut(&middle).unwrap().runtime = Some(crate::child_events::Snapshot {
            forms: Default::default(), revision: 0,
        });
        assert!(frame.nested_static_link_at([5.0, 5.0]).is_none());
        assert!(!frame.set_nested_pointer_active(&[], &replacement, true, &metrics));

        // The same preview can sit under a live child realm. Painting walks
        // through that child but still leaves its own DOM active state alone.
        frame.nested.get_mut(&middle).unwrap().owner_resource = LiveSource::of(&frame.document, middle);
        let hit = frame.live_hit_at(5.0, 5.0).expect("live intermediate frame");
        let link = hit.static_link().expect("nested static anchor");
        let path = hit.path;
        assert_eq!(link.path, [inner]);
        assert!(frame.set_nested_pointer_active(&path, &link, true, &metrics));
        assert_ne!(frame.image.rgba, initially);
        assert!(frame.nested[&middle].nested[&inner].document.is_pointer_active(link.link));
        assert!(frame.set_nested_pointer_active(&path, &link, false, &metrics));
        assert_eq!(frame.image.rgba, initially);

        frame.nested.get_mut(&middle).unwrap().document_token = Arc::new(());
        let current = frame.live_hit_at(5.0, 5.0).unwrap();
        assert!(!LiveHop::same_path(&path, &current.path));
        assert!(!frame.set_nested_pointer_active(&path, &link, true, &metrics));
    }

    #[test]
    fn nested_fragment_hit_testing_respects_ancestor_overflow_clips() {
        let parent = render_embedded_document(
            "<style>html,body{margin:0}div{width:10px;height:10px;overflow:hidden}iframe{display:block;border:0}</style><div><iframe src='/nested' width='40' height='30'></iframe></div>",
            "https://example.test/parent", "text/html", 60, 50,
            &|url| {
                assert_eq!(url, "https://example.test/nested");
                Some(b"<style>html,body{margin:0}a{display:block;height:20px}</style><a href='#target'>jump</a><div style='height:100px'></div><div id='target'></div>".to_vec())
            },
        ).expect("clipped nested frame renders");
        assert!(parent.nested_fragment_at(5.0, 5.0).is_some());
        assert!(parent.nested_fragment_at(20.0, 5.0).is_none());
    }

    #[test]
    fn nested_iframe_loading_is_bounded_and_respects_file_boundary() {
        let calls = std::cell::Cell::new(0);
        let frame = render_embedded_document(
            "<iframe src='/loop' width='12' height='12'></iframe>",
            "https://example.test/parent", "text/html", 30, 30,
            &|url| {
                calls.set(calls.get() + 1);
                assert_eq!(url, "https://example.test/loop");
                Some(b"<iframe src='/loop' width='12' height='12'></iframe>".to_vec())
            },
        ).expect("bounded parent render completes");
        assert!(calls.get() <= MAX_NESTED_EMBED_DEPTH);
        assert_eq!((frame.image.width, frame.image.height), (30, 30));
        let forbidden = std::cell::Cell::new(false);
        let _ = render_embedded_document(
            "<iframe src='file:///etc/passwd' width='20' height='20'></iframe>",
            "https://example.test/parent", "text/html", 30, 30,
            &|_| { forbidden.set(true); None },
        ).expect("remote parent still paints");
        assert!(!forbidden.get());
    }

    #[test]
    fn remote_nested_document_cannot_inherit_local_file_permissions() {
        let requested = std::cell::RefCell::new(Vec::new());
        let _ = render_embedded_document(
            "<iframe src='https://remote.test/remote.html' width='40' height='30'></iframe>",
            "file:///tmp/local.html", "text/html", 80, 50,
            &|url| {
                requested.borrow_mut().push(url.to_owned());
                if url == "https://remote.test/remote.html" {
                    Some(b"<img src='file:///etc/passwd'><iframe src='file:///tmp/secret.html'></iframe>".to_vec())
                } else {
                    panic!("blocked file URL reached the resource loader: {url}");
                }
            },
        ).expect("local parent document renders");
        assert_eq!(requested.borrow().as_slice(), &["https://remote.test/remote.html"]);
    }

    #[test]
    fn nested_iframe_paint_obeys_ancestor_overflow_clips() {
        let frame = render_embedded_document(
            "<style>html,body{margin:0}iframe{display:block;border:0}</style><div style='width:10px;height:10px;overflow:hidden'><iframe src='/nested' width='40' height='30'></iframe></div>",
            "https://example.test/parent", "text/html", 60, 50,
            &|url| {
                assert_eq!(url, "https://example.test/nested");
                Some(b"<style>html,body{margin:0;background:#ff0000}</style>".to_vec())
            },
        ).expect("clipped parent renders");
        let visible = (5 * frame.image.width as usize + 5) * 4;
        let clipped = (20 * frame.image.width as usize + 20) * 4;
        assert_eq!(&frame.image.rgba[visible..visible + 4], &[255, 0, 0, 255]);
        assert_ne!(&frame.image.rgba[clipped..clipped + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn iframe_src_is_resolved_against_parent_document_url() {
        let mut parent = donnatella_html::parse("<iframe src='child.html'></iframe>");
        parent.url = Some("https://example.test/dir/page.html".into());
        let requested = std::cell::RefCell::new(Vec::new());
        let _documents = load_iframe_fixture(&parent, &|_| None, &|url| {
            requested.borrow_mut().push(url.to_owned());
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
                url: url.to_owned(),
                content_type: "text/html".into(),
                body: b"<p>child</p>".to_vec(),
            })
        }, &|_| None, &HashMap::new(), &HashMap::new());
        assert!(requested.borrow().iter().any(|url| url == "https://example.test/dir/child.html"));
    }

    #[test]
    fn remote_iframe_cannot_load_local_file_sources() {
        let mut parent = donnatella_html::parse("<iframe src='file:///tmp/private.html'></iframe>");
        parent.url = Some("https://example.test/page.html".into());
        let requested = std::cell::Cell::new(false);
        let documents = load_iframe_fixture(&parent, &|_| None, &|_| {
            requested.set(true);
            None
        }, &|_| None, &HashMap::new(), &HashMap::new());
        assert!(documents.is_empty());
        assert!(!requested.get());
    }

    #[test]
    fn remote_srcdoc_cannot_use_a_file_base_to_load_local_resources() {
        let mut parent = donnatella_html::parse(
            "<base href='file:///tmp/'><iframe name='remote' srcdoc=\"<img src='private.png'><a href='secret.html'>secret</a>\"></iframe>",
        );
        parent.url = Some("https://example.test/page.html".into());
        let requested = std::cell::Cell::new(false);
        let mut children = load_iframe_fixture(&parent, &|_| None, &|_| None, &|_| {
            requested.set(true);
            None
        }, &HashMap::new(), &HashMap::new());
        assert_eq!(children.len(), 1);
        assert!(!requested.get());
        let iframe = parent.get_elements_by_tag_name("iframe")[0];
        let child = children.remove(&iframe).unwrap();
        let slot = crate::frames::FrameSlot { node: iframe, name: Some("remote".into()), src: None, bounds: [0.0, 0.0, 300.0, 150.0] };
        let content = [child.into_frame(slot.clone())];
        assert_eq!(crate::frames::link_at(&[slot], &content, 10.0, 10.0), None);
    }

    #[test]
    fn srcdoc_resources_and_child_links_use_inherited_or_declared_base() {
        let mut parent = donnatella_html::parse(
            "<iframe srcdoc=\"<base href='/assets/'><img src='pixel.png'><a href='next.html'>next</a>\"></iframe>",
        );
        parent.url = Some("https://example.test/dir/page.html".into());
        let requested = std::cell::RefCell::new(Vec::new());
        let children = load_iframe_fixture(&parent, &|_| None, &|_| None, &|url| {
            requested.borrow_mut().push(url.to_owned());
            None
        }, &HashMap::new(), &HashMap::new());
        let iframe = parent.get_elements_by_tag_name("iframe")[0];
        let child = children.get(&iframe).expect("srcdoc rendered");
        assert!(requested.borrow().iter().any(|url| url == "https://example.test/assets/pixel.png"));
        let anchor = child.document.get_elements_by_tag_name("a")[0];
        let (url, _) = link_for_hit(&child.document, anchor).expect("child link URL");
        assert_eq!(url, "https://example.test/assets/next.html");
    }

    #[test]
    fn srcdoc_precedes_src_and_inherits_the_parent_base() {
        let mut parent = donnatella_html::parse(
            "<base href='/shared/'><iframe src='ignored.html' srcdoc=\"<img src='pixel.png'>\"></iframe>",
        );
        parent.url = Some("https://example.test/docs/page.html".into());
        let fetched_src = std::cell::Cell::new(false);
        let requested = std::cell::RefCell::new(Vec::new());
        let children = load_iframe_fixture(&parent, &|_| None, &|_| {
            fetched_src.set(true);
            None
        }, &|url| {
            requested.borrow_mut().push(url.to_owned());
            None
        }, &HashMap::new(), &HashMap::new());
        assert!(!fetched_src.get());
        assert!(requested.borrow().iter().any(|url| url == "https://example.test/shared/pixel.png"));
        let iframe = parent.get_elements_by_tag_name("iframe")[0];
        assert_eq!(children[&iframe].url, "about:srcdoc");
        assert_eq!(children[&iframe].base_url, "https://example.test/shared/");
    }

    #[test]
    fn initial_srcdoc_image_load_can_remove_its_frame_before_navigation_commits() {
        let mut parent = donnatella_html::parse_document("<iframe id=frame srcdoc=child></iframe>");
        parent.url = Some("https://example.test/".into());
        let mut engine = donnatella_js::JsEngine::new(parent.clone()).unwrap();
        engine.eval(r#"
            let outcome = "pending";
            const frame = document.getElementById("frame");
            const initial = frame.contentDocument;
            const image = initial.createElement("img");
            image.onload = () => {
                outcome = initial.URL;
                frame.remove();
            };
            image.src = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABAQMAAAAl21bKAAAAA1BMVEUAgACc+aWRAAAACklEQVQI12NgAAAAAgAB4iG8MwAAAABJRU5ErkJggg==";
        "#).unwrap();
        let mut children = crate::child_runtime::ChildDocuments::with_image_client(donnatella_net::Client::default());
        let documents = load_iframe_documents(
            &parent, &HashSet::new(), &|_| None, &|_| None, &|_| None,
            &HashMap::new(), &HashMap::new(), &HashMap::new(),
            &mut children, &mut Default::default(), Some(&mut engine),
        );
        assert!(documents.is_empty());
        assert_eq!(engine.eval("outcome").unwrap().as_string().unwrap().to_std_string_escaped(), "about:blank");
        assert_eq!(engine.eval("frame.contentDocument === null").unwrap().as_boolean(), Some(true));
    }

    #[test]
    fn relative_srcdoc_base_applies_once_to_child_resources() {
        let mut parent = donnatella_html::parse(
            r#"<base href="shared/"><iframe srcdoc="<base href='assets/'><img src='pixel.png'>"></iframe>"#,
        );
        parent.url = Some("https://example.test/docs/page.html".into());
        let requested = std::cell::RefCell::new(Vec::new());
        let children = load_iframe_fixture(&parent, &|_| None, &|_| None, &|url| {
            requested.borrow_mut().push(url.to_owned());
            None
        }, &HashMap::new(), &HashMap::new());
        assert_eq!(*requested.borrow(), ["https://example.test/docs/shared/assets/pixel.png"]);
        let iframe = parent.get_elements_by_tag_name("iframe")[0];
        assert_eq!(children[&iframe].base_url, "https://example.test/docs/shared/assets/");
        assert_eq!(children[&iframe].document.url.as_deref(), Some("about:srcdoc"));
    }

    #[test]
    fn iframe_child_links_stay_in_the_child_or_resolve_named_targets() {
        let mut parent = donnatella_html::parse(
            "<iframe name='left' width='150' height='60' srcdoc=\"<a href='next.html' target='right'>next</a>\"></iframe><iframe name='right' width='150' height='60' srcdoc='<p>right</p>'></iframe>",
        );
        parent.url = Some("https://example.test/docs/page.html".into());
        let mut children = load_iframe_fixture(&parent, &|_| None, &|_| None, &|_| None, &HashMap::new(), &HashMap::new());
        let left = parent.get_elements_by_tag_name("iframe")[0];
        let right = parent.get_elements_by_tag_name("iframe")[1];
        let slots = vec![
            crate::frames::FrameSlot { node: left, name: Some("left".into()), src: None, bounds: [0.0, 0.0, 150.0, 60.0] },
            crate::frames::FrameSlot { node: right, name: Some("right".into()), src: None, bounds: [150.0, 0.0, 150.0, 60.0] },
        ];
        let content = slots.iter().map(|slot| {
            let child = children.remove(&slot.node).unwrap();
            child.into_frame(slot.clone())
        }).collect::<Vec<_>>();
        assert_eq!(
            crate::frames::link_at(&slots, &content, 10.0, 10.0),
            Some(crate::frames::FrameLink { target: crate::frames::Target::Frame(right), url: "https://example.test/docs/next.html".into(), download: None }),
        );
    }
}

#[cfg(test)]
mod object_tests {
    use super::*;

    #[test]
    fn about_blank_object_finishes_as_a_child_document_without_fetching() {
        let mut doc = donnatella_html::parse_document("<!doctype html><object data='about:blank'></object>");
        let url = "https://example.test/page";
        doc.set_url(Some(url.into()));
        let node = doc.get_elements_by_tag_name("object")[0];
        let mut resources = load_object_fixture(&doc, &|_| panic!("about:blank should not fetch"), &HashMap::new(), &HashMap::new());
        let child = resources.documents.remove(&node).unwrap();
        assert_eq!(resources.completions.len(), 1);
        assert_eq!(resources.completions[0].kind, "load");
        assert!(resources.completions[0].needs_child);
        let frame = child.render(node, url, [100, 80], &|_| None, &mut Default::default()).unwrap();
        assert_eq!(frame.document.url.as_deref(), Some("about:blank"));
        assert_eq!(frame.document.inherited_base_url.as_deref(), Some(url));
    }

    #[test]
    fn object_outcomes_follow_response_type_and_current_request() {
        let mut doc = donnatella_html::parse_document(
            "<!doctype html><div style='display:none'><object data='/hidden'></object></div>\
             <details><summary>Closed</summary><object data='/closed'></object></details>\
             <object id=ok data='/page' type='image/png'></object>\
             <object id=bad data='/bad' type='image/png'>fallback</object>",
        );
        doc.set_url(Some("https://example.test/parent".into()));
        let ok = doc.get_element_by_id("ok").unwrap();
        let bad = doc.get_element_by_id("bad").unwrap();
        let fetches = std::cell::Cell::new(0);
        let fetch = |url: &str| {
            fetches.set(fetches.get() + 1);
            let (content_type, body) = match url {
                "https://example.test/page" => ("text/html", b"<p>page".as_slice()),
                "https://example.test/bad" => ("image/png", b"invalid PNG".as_slice()),
                _ => panic!("object should not be fetched: {url}"),
            };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.into(), content_type: content_type.into(), body: body.into(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
        };
        let load = |doc: &Document, cache: &mut ObjectResourceCache| {
            let styles = donnatella_layout::style_page(doc, "", Some(800.0), None);
            load_object_resources(doc, Some(&styles), &|_, url| fetch(url), &HashMap::new(), &HashMap::new(),
                &HashMap::new(), &HashMap::new(), cache)
        };
        let mut cache = ObjectResourceCache::default();
        let resources = load(&doc, &mut cache);
        assert!(resources.documents.contains_key(&ok));
        assert_eq!(resources.completions.iter().map(|e| (e.node, e.kind, e.needs_child)).collect::<Vec<_>>(),
            [(ok, "load", true), (bad, "error", false)]);
        assert!(cache.claim_completion(&resources.completions[0], &doc));
        doc.set_attribute(bad, "data", "/bad");
        assert!(!cache.claim_completion(&resources.completions[1], &doc));
        let retry = load(&doc, &mut cache);
        assert_eq!(retry.completions.len(), 1);
        assert!(cache.claim_completion(&retry.completions[0], &doc));
        assert!(load(&doc, &mut cache).completions.is_empty());
        assert_eq!(fetches.get(), 3);
    }

    #[test]
    fn pending_object_standby_is_paint_only_and_cannot_complete_after_replacement() {
        let mut doc = donnatella_html::parse_with_mode(
            "<object id='leaf' data='/first' standby='Preparing'><object data='/fallback'>Fallback</object></object>",
            donnatella_html::ParserMode::Html4,
        );
        doc.set_url(Some("https://example.test/parent".into()));
        let node = doc.get_element_by_id("leaf").unwrap();
        let (first_send, first_recv) = std::sync::mpsc::channel();
        let (second_send, second_recv) = std::sync::mpsc::channel();
        let fetches = std::cell::RefCell::new(HashMap::from([
            ("https://example.test/first", first_recv),
            ("https://example.test/second", second_recv),
        ]));
        let load = |doc: &Document, cache: &mut ObjectResourceCache| {
            load_object_resources_with_fetch(doc, None, &|_, _, url| {
                if url.ends_with("/fallback") {
                    return ObjectFetch::Complete(None);
                }
                ObjectFetch::Pending(fetches.borrow_mut().remove(url).expect("one fetch per request"))
            }, &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new(), cache)
        };
        let mut cache = ObjectResourceCache::default();
        let pending = load(&doc, &mut cache);
        assert_eq!(pending.standby, HashSet::from([node]));
        assert!(pending.documents.is_empty() && pending.completions.is_empty());
        let painted = ObjectStandbyPaint::new(&doc, &pending.standby).unwrap();
        assert_eq!(painted.document.text_content(node), "Preparing");
        let mut tree = donnatella_layout::build_and_layout(
            &painted.document, "", 800.0, &donnatella_layout::MockMetrics,
        );
        painted.retarget_boxes(&mut tree);
        fn verify_ids(node: &BoxNode, doc: &Document) {
            if let Some(id) = node.element {
                assert!(doc.is_live_node(id), "synthetic text leaked into hit testing");
            }
            for child in &node.children {
                verify_ids(child, doc);
            }
        }
        verify_ids(&tree.root, &doc);
        assert_eq!(doc.text_content(node), "Fallback");
        assert_eq!(load(&doc, &mut cache).standby, pending.standby);

        doc.set_attribute(node, "data", "/second");
        assert_eq!(load(&doc, &mut cache).standby, pending.standby);
        assert!(first_send.send(None).is_err(), "replaced request still owns its receiver");
        second_send.send(Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: "https://example.test/second".into(),
            body: b"<!doctype html><p>Replacement".to_vec(),
            content_type: "text/html".into(),
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
        })).unwrap();
        let done = load(&doc, &mut cache);
        assert!(done.standby.is_empty());
        assert!(done.documents.contains_key(&node));
        assert_eq!(done.completions.len(), 1);
        assert_eq!(done.completions[0].kind, "load");
        assert!(cache.claim_completion(&done.completions[0], &doc));
        assert!(load(&doc, &mut cache).completions.is_empty());
    }

    #[test]
    fn fragment_references_instantiate_a_legacy_object_with_a_fresh_document() {
        let parent_url = "https://example.test/page";
        let mut doc = donnatella_html::parse_with_mode(
            "<object declare id='décor' data='/child' type='text/html'>
                <object data='/dormant-fallback'></object>
             </object>",
            donnatella_html::ParserMode::Html4,
        );
        doc.set_url(Some(parent_url.into()));
        let node = doc.get_element_by_id("décor").unwrap();
        let fetches = std::cell::Cell::new(0);
        let fetch = |url: &str| {
            assert_eq!(url, "https://example.test/child");
            fetches.set(fetches.get() + 1);
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(), url: url.into(), content_type: "text/html".into(),
                body: br#"<p id=status>initial</p><script>
                    let visits = 0;
                    function update() {document.getElementById('status').textContent=String(++visits)}
                    update(); addEventListener('resize', update);
                </script>"#.to_vec(),
            })
        };
        let mut cache = ObjectResourceCache::default();
        let mut children = crate::child_runtime::ChildDocuments::default();
        let load = |doc: &Document, epoch, cache: &mut ObjectResourceCache| {
            load_object_resources(doc, None, &|_, url| fetch(url), &HashMap::new(), &HashMap::new(),
                &HashMap::from([(node, epoch)]), &HashMap::new(), cache)
        };
        assert!(load(&doc, 0, &mut cache).documents.is_empty());
        assert_eq!(fetches.get(), 0);
        let reference = "https://example.test/page#d%C3%A9cor";
        assert_eq!(crate::fragment::activate_declared_object(&mut doc, reference), Some(node));
        for (epoch, width, visits) in [(0, 100, "1"), (0, 120, "2"), (1, 120, "1")] {
            if epoch == 1 {
                assert_eq!(crate::fragment::activate_declared_object(&mut doc, reference), Some(node));
                cache.restart(node, epoch);
            }
            let mut resources = load(&doc, epoch, &mut cache);
            let child = resources.documents.remove(&node).unwrap()
                .render(node, parent_url, [width, 100], &|_| None, &mut children).unwrap();
            let status = child.document.get_element_by_id("status").unwrap();
            assert_eq!(child.document.text_content(status), visits);
            assert_eq!(fetches.get(), 1);
        }
    }

    #[test]
    fn object_document_keeps_the_response_and_script_state_until_navigation() {
        let mut doc = donnatella_html::parse("<object data='/child'></object>");
        doc.set_url(Some("https://example.test/page".into()));
        let node = doc.get_elements_by_tag_name("object")[0];
        let mut cache = ObjectResourceCache::default();
        let mut children = crate::child_runtime::ChildDocuments::default();
        let fetches = std::cell::Cell::new(0);
        let fetch = |url: &str| {
            fetches.set(fetches.get() + 1);
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
                url: url.into(),
                content_type: "text/html".into(),
                body: br#"<p id=status>initial</p><script>
                    let visits = 0;
                    function update() {document.getElementById('status').textContent=String(++visits)}
                    update(); addEventListener('resize', update);
                </script>"#.to_vec(),
            })
        };
        for (epoch, width, visits, expected_fetches) in [(0, 100, "1", 1), (0, 120, "2", 1), (1, 120, "1", 2)] {
            let mut resources = load_object_resources(&doc, None, &|_, url| fetch(url), &HashMap::new(), &HashMap::new(), &HashMap::from([(node, epoch)]), &HashMap::new(), &mut cache);
            let child = resources.documents.remove(&node).unwrap()
                .render(node, "https://example.test/page", [width, 100], &|_| None, &mut children).unwrap();
            let status = child.document.get_element_by_id("status").unwrap();
            assert_eq!(child.document.text_content(status), visits);
            assert_eq!(fetches.get(), expected_fetches);
        }
    }

    #[test]
    fn objects_load_plain_text_without_interpreting_markup() {
        let mut parent = donnatella_html::parse_with_mode(
            "<object id='plain' data='/plain.xhtml' type='text/html'>fallback</object>
             <object id='utf16' data='/utf16'>fallback</object>
             <object id='binary' data='/binary'>fallback</object>",
            donnatella_html::ParserMode::Html4,
        );
        parent.set_url(Some("https://example.test/page".into()));
        let literal = "<meta charset=windows-1251>café\n<script>unexpected()</script>";
        let resources = load_object_fixture(&parent, &|url| {
            let body = match url.rsplit('/').next().unwrap() {
                "plain.xhtml" => b"<meta charset=windows-1251>caf\xc3\xa9\r\n<script>unexpected()</script>".to_vec(),
                "utf16" => vec![0xff, 0xfe, b'A', 0, 0xe9, 0],
                "binary" => vec![0, 1, 2, 3],
                _ => panic!("unexpected object URL: {url}"),
            };
            Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(), content_type: "text/plain".into(), body,
                refresh_header: None, default_style: None, referrer_policy: None,
                image_preloads: Default::default(),
            })
        }, &HashMap::new(), &HashMap::new());
        for (id, encoding, expected) in [("plain", "UTF-8", literal), ("utf16", "UTF-16LE", "Aé")] {
            let node = parent.get_element_by_id(id).unwrap();
            let ObjectDocumentSource::Loaded(source) = &resources.documents[&node].source else {
                panic!("expected a child document");
            };
            let doc = &source.document;
            assert_eq!(doc.content_type, Some("text/plain"));
            assert_eq!(doc.character_encoding, encoding);
            assert_eq!(doc.text_content(doc.get_elements_by_tag_name("pre")[0]), expected);
            assert!(doc.get_elements_by_tag_name("script").is_empty());
            assert!(doc.get_elements_by_tag_name("meta").is_empty());
            assert!(resources.completions.iter().any(|event| event.node == node && event.kind == "load" && event.needs_child));
        }
        assert!(!resources.documents.contains_key(&parent.get_element_by_id("binary").unwrap()));
    }

    #[test]
    fn frame_history_plain_text_keeps_transport_encoding_and_literal_content() {
        let mut parent = donnatella_html::parse("<iframe sandbox marginwidth=9></iframe>");
        parent.set_url(Some("https://example.test/page".into()));
        let frame = parent.get_elements_by_tag_name("iframe")[0];
        let entry = frame_history_response(
            &parent,
            frame,
            EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: "https://example.test/readme.xhtml".into(),
                content_type: "Text/Plain; charset=windows-1252".into(),
                body: b"\n<p>caf\xe9</p>\rsecond line".to_vec(),
                refresh_header: None, default_style: None, referrer_policy: None,
                image_preloads: Default::default(),
            },
            crate::child_runtime::ScriptSettings::for_frame(true, Some("")),
            true,
        ).unwrap();
        let doc = &entry.response.document;
        assert_eq!(doc.content_type, Some("text/plain"));
        assert_eq!(doc.character_encoding, "windows-1252");
        assert_eq!(doc.container_frame_margin_width.as_deref(), Some("9"));
        assert!(!doc.scripting_enabled);
        assert!(doc.get_elements_by_tag_name("p").is_empty());
        assert_eq!(doc.text_content(doc.get_elements_by_tag_name("pre")[0]), "\n<p>café</p>\nsecond line");
    }

    #[test]
    fn nested_object_post_renders_plain_text_without_parsing_markup() {
        let url = "https://example.test/result";
        let page = donnatella_html::parse("<object data='/start'></object>");
        let text = "<script>unexpected()</script>\ncafé";
        let response = EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            url: url.into(),
            content_type: "text/plain; charset=utf-8".into(),
            body: text.as_bytes().to_vec(),
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
        };
        let entry = load_nested_post_response(
            &page, "https://example.test/start", EmbeddedKind::Object, &response,
        ).unwrap();
        let doc = &entry.response.document;
        assert_eq!(entry.url, url);
        assert!(!entry.response.network_get);
        assert_eq!(doc.content_type, Some("text/plain"));
        let pre = doc.get_elements_by_tag_name("pre")[0];
        assert_eq!(doc.text_content(pre), text);
        assert!(doc.get_elements_by_tag_name("script").is_empty());
    }

    #[test]
    fn supported_documents_and_images_load_while_failures_keep_fallback() {
        let mut doc = donnatella_html::parse("<base href='/assets/'><object id='html' type='text/html' data='child.html' width='96' height='48'>fallback</object><object id='image' type='image/svg+xml' data='image.svg'>fallback</object><object id='bad' type='image/png' data='bad.png'><a href='fallback'>fallback</a></object><object id='xml' type='application/xhtml+xml' data='broken.xhtml'>bad xml fallback</object><object id='media' type='video/webm' data='movie.webm'>media</object><object id='file' type='text/html' data='file:///tmp/secret'>private</object>");
        doc.url = Some("https://example.test/path/page.html".into());
        let requested = std::cell::RefCell::new(Vec::new());
        let resources = load_object_fixture(&doc, &|url| {
            requested.borrow_mut().push(url.to_owned());
            let body = if url.ends_with("child.html") { b"<style>body{background:red}</style>child".to_vec() }
                else if url.ends_with("image.svg") { b"<svg xmlns='http://www.w3.org/2000/svg' width='7' height='5'><rect width='7' height='5' fill='red'/></svg>".to_vec() }
                else { b"not valid content".to_vec() };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(), url: url.into(), content_type: "application/octet-stream".into(), body })
        }, &HashMap::new(), &HashMap::new());
        assert_eq!(resources.documents[&doc.get_element_by_id("html").unwrap()].natural_size, (96, 48));
        let svg = &resources.documents[&doc.get_element_by_id("image").unwrap()];
        assert_eq!(svg.natural_size, (7, 5));
        let ObjectDocumentSource::Loaded(svg) = &svg.source else {
            panic!("expected the loaded SVG document");
        };
        assert_eq!(svg.document.content_type, Some("image/svg+xml"));
        for id in ["bad", "xml", "media", "file"] {
            let node = doc.get_element_by_id(id).unwrap();
            assert!(!resources.images.contains_key(&node) && !resources.documents.contains_key(&node));
        }
        assert!(!requested.borrow().iter().any(|url| url.contains("movie.webm") || url.contains("secret")));
        assert!(requested.borrow().iter().any(|url| url == "https://example.test/assets/child.html"));
    }
    #[test]
    fn svg_object_document_uses_response_mime_and_paints_the_xml_root() {
        const SVG: &str = "<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 40 20'><rect width='40' height='20' fill='#0b8d4a'/></svg>";
        let page = "https://example.test/index.html";
        let mut document = donnatella_html::parse_document(
            "<!doctype html><object data='graphic' type='image/svg+xml'></object>",
        );
        document.set_url(Some(page.to_owned()));
        let node = document.get_elements_by_tag_name("object")[0];
        for mime in ["image/svg+xml", "text/xml", "application/xml"] {
            let mut loaded = load_object_fixture(&document, &|url| Some(EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.to_owned(),
                content_type: format!("{mime}; charset=utf-8"),
                body: SVG.as_bytes().to_vec(),
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            }), &HashMap::new(), &HashMap::new());
            let child = loaded.documents.remove(&node).unwrap()
                .render(node, page, [80, 40], &|_| None, &mut Default::default()).unwrap();
            assert_eq!(child.document.content_type, Some(mime));
            let root = child.document.document_element().unwrap();
            assert_eq!(child.document.element_namespace(root), Some(&donnatella_dom::Namespace::Svg));
            let pixel = (20 * child.image.width as usize + 40) * 4;
            assert_eq!(&child.image.rgba[pixel..pixel + 4], &[11, 141, 74, 255]);
        }
    }

    #[test]
    fn inferred_content_type_and_failed_redirect_do_not_expose_local_files() {
        let mut doc = donnatella_html::parse("<object id='inferred' data='child.html'></object><object id='redirect' type='text/html' data='remote'></object>");
        doc.url = Some("https://example.test/page.html".into());
        let resources = load_object_fixture(&doc, &|url| Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: if url.ends_with("remote") { "file:///tmp/private".into() } else { url.into() },
            content_type: "text/html; charset=utf-8".into(), body: b"<p>hello</p>".to_vec(),
        }), &HashMap::new(), &HashMap::new());
        assert!(resources.documents.contains_key(&doc.get_element_by_id("inferred").unwrap()));
        assert!(!resources.documents.contains_key(&doc.get_element_by_id("redirect").unwrap()));
    }
    #[test]
    fn object_links_use_child_viewport_without_intercepting_parent_links() {
        use crate::frames::{FrameSlot, FrameState, Target};
        let mut doc = donnatella_html::parse(
            "<a id='parent' href='/parent'>parent</a>
             <object id='child' name='child' type='text/html' data='/start' width='100' height='50'>
               fallback
             </object>",
        );
        doc.url = Some("https://example.test/page.html".into());
        let child = doc.get_element_by_id("child").unwrap();
        let fetch = |url: &str| Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: url.into(),
            content_type: "text/html".into(),
            body: if url.ends_with("/start") {
                b"<base href='/paths/'><a href='next'>next</a>".to_vec()
            } else {
                b"<p>destination</p>".to_vec()
            },
        });
        let load = |_: &str| None;
        let mut resources = load_object_fixture(&doc, &fetch, &HashMap::new(), &HashMap::new());
        let slot = FrameSlot {
            node: child,
            name: Some("child".into()),
            src: None,
            bounds: [20.0, 30.0, 200.0, 100.0],
        };
        let frame = resources.documents.remove(&child).unwrap().render(child, "https://example.test/page.html", [200, 100], &load, &mut Default::default()).unwrap().into_frame(slot.clone());
        let mut state = FrameState::default();
        state.slots.push(slot);
        state.content.push(frame);
        let parent_link = doc.get_element_by_id("parent").unwrap();
        assert_eq!(state.inline_link_at(parent_link, 39.0, 52.0), None);
        assert_eq!(state.inline_link_at(child, 210.0, 110.0), Some(None));
        let Some(Some(crate::frames::FrameLink { target: Target::Frame(target), url, download: None })) = state.inline_link_at(child, 39.0, 42.0) else {
            panic!("expected the child link at its resolved viewport coordinates");
        };
        assert_eq!(target, child);
        assert_eq!(url, "https://example.test/paths/next");
        state.urls.insert(target, url);
        let resources = load_object_fixture(&doc, &fetch, &state.urls, &HashMap::new());
        let loaded = &resources.documents[&child];
        let ObjectDocumentSource::Loaded(source) = &loaded.source else {
            panic!("expected a freshly loaded object document");
        };
        assert_eq!(source.document.url.as_deref(), Some("https://example.test/paths/next"));
        assert!(source.document.text_content(donnatella_dom::DOCUMENT_NODE).contains("destination"));
    }

    #[test]
    fn object_history_restores_a_fresh_blank_realm_with_the_inherited_origin() {
        let url = "https://example.test/parent";
        let mut parent = donnatella_html::parse(
            "<base href='https://assets.example.test/resources/'><object id='embedded' data='about:blank'></object>",
        );
        parent.set_url(Some(url.to_owned()));
        let node = parent.get_element_by_id("embedded").unwrap();
        let revision = parent.object_resource_revision(node);
        let mut engine = donnatella_js::JsEngine::new(parent.clone()).unwrap();
        let mut children = crate::child_runtime::ChildDocuments::default();
        let blank = load_object_fixture(
            &parent, &|_| panic!("about:blank must not fetch"), &HashMap::new(), &HashMap::new(),
        ).documents.remove(&node).unwrap();
        let snapshot = blank.render_with_fetch(
            node, url, [80, 60], &|_| None, &|_| None, &mut children, Some(&mut engine),
        ).unwrap();
        engine.set_object_document(node, revision, children.document_realm(node));
        assert!(engine.eval(r#"
            const object = document.getElementById('embedded');
            const first = object.contentDocument;
            first.body.textContent = 'old content';
            first.URL === 'about:blank' && first.baseURI === 'https://assets.example.test/resources/';
        "#).unwrap().to_boolean());
        let entry = snapshot.history_entry.unwrap();
        let restored = ObjectDocument {
            source: ObjectDocumentSource::Restored { entry, epoch: 1 },
            natural_size: (80, 60),
        };
        let snapshot = restored.render_with_fetch(
            node, url, [80, 60], &|_| panic!("history must reuse the response"), &|_| None,
            &mut children, Some(&mut engine),
        ).unwrap();
        engine.set_object_document(node, revision, children.document_realm(node));
        assert_eq!(snapshot.document.url.as_deref(), Some("about:blank"));
        assert!(engine.eval(r#"
            const restored = object.contentDocument;
            restored !== first && restored.body.textContent === '' &&
              restored.baseURI === first.baseURI && first.defaultView === null &&
              first.body.textContent === 'old content';
        "#).unwrap().to_boolean());
    }

    #[test]
    fn legacy_classid_uses_fallback_without_instantiating_param_references() {
        let markup = r##"<body>
            <object id="declared" declare="declare" type="image/gif" data="/referent.gif"></object>
            <object id="viewer" classid="/viewer" type="text/html" data="/poem.html">
              <param id="font" name="font" value="#declared" valuetype="object" />
              <object id="alternative" type="text/html" data="/fallback.html">Text fallback</object>
            </object>
            </body>"##;
        let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml">{markup}</html>"#);
        for mut document in [
            donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
            donnatella_xml::parse(&xhtml).unwrap(),
        ] {
            document.set_url(Some("https://example.test/parent".into()));
            let declared = document.get_element_by_id("declared").unwrap();
            let viewer = document.get_element_by_id("viewer").unwrap();
            let alternative = document.get_element_by_id("alternative").unwrap();
            let font = document.get_element_by_id("font").unwrap();
            let fetched = std::cell::RefCell::new(Vec::new());
            let fetch = |url: &str| {
                assert!(url.ends_with("/fallback.html") || url.ends_with("/poem.html"), "unexpected request {url}");
                fetched.borrow_mut().push(url.to_owned());
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(), content_type: "text/html".into(), body: b"<p>Loaded</p>".to_vec(),
                    refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut cache = ObjectResourceCache::default();
            let load = |doc: &Document, cache: &mut ObjectResourceCache| {
                load_object_resources(
                    doc, None, &|_, url| fetch(url), &HashMap::new(), &HashMap::new(),
                    &HashMap::new(), &HashMap::new(), cache,
                )
            };
            let initial = load(&document, &mut cache);
            assert_eq!(initial.documents.keys().copied().collect::<Vec<_>>(), [alternative]);
            assert!(document.is_dormant_object_declaration(declared));
            assert_eq!(document.content_attribute(font, "value"), Some("#declared"));
            assert_eq!(document.content_attribute(font, "valuetype"), Some("object"));
            assert_eq!(fetched.borrow().as_slice(), ["https://example.test/fallback.html"]);

            document.remove_attribute(viewer, "classid");
            let host = crate::frames::InlineTarget::from_document(&document, viewer).unwrap();
            let source = crate::frames::InlineSource::read(&document, viewer).unwrap();
            let revision = document.object_resource_revision(viewer);
            let native = load(&document, &mut cache);
            assert_eq!(native.documents.keys().copied().collect::<Vec<_>>(), [viewer]);
            assert!(document.is_dormant_object_declaration(declared));
            assert_eq!(fetched.borrow().as_slice(), [
                "https://example.test/fallback.html", "https://example.test/poem.html",
            ]);

            document.set_attribute(viewer, "classid", "/unsupported");
            assert_ne!(document.object_resource_revision(viewer), revision);
            assert!(host.resolve(&document).is_none());
            assert!(!source.matches(&document, viewer));
            let fallback = load(&document, &mut cache);
            assert_eq!(fallback.documents.keys().copied().collect::<Vec<_>>(), [alternative]);
            assert!(document.is_dormant_object_declaration(declared));
        }
    }

    #[test]
    fn legacy_object_codebase_resolves_data_and_invalidates_live_targets() {
        let parent_url = "https://example.test/root/index.html";
        let cases = [
            ("text/html", r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01//EN">"#, true),
            ("application/xhtml+xml", "", true),
            ("text/html", "<!doctype html>", false),
        ];
        for (mime, doctype, legacy) in cases {
            let html = format!(r#"{doctype}<html xmlns="http://www.w3.org/1999/xhtml">
                <head><base href="/assets/" /></head><body>
                <object id="leaf" type="text/html" codebase="initial/" data="child.html"></object>
                </body></html>"#);
            let mut doc = parse_embedded_document(&html, parent_url, parent_url, mime, true, (None, None));
            let node = doc.get_element_by_id("leaf").unwrap();
            let revision = doc.object_resource_revision(node);
            let target = crate::frames::InlineTarget::from_document(&doc, node).unwrap();
            let requests = std::cell::RefCell::new(Vec::new());
            let fetch = |url: &str| {
                requests.borrow_mut().push(url.to_owned());
                Some(EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(),
                    content_type: "text/html".into(),
                    body: b"<!doctype html><p>Resource</p>".to_vec(),
                    refresh_header: None,
                    default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let mut cache = ObjectResourceCache::default();
            let mut load = |doc: &Document| {
                load_object_resources(doc, None, &|_, url| fetch(url),
                    &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new(), &mut cache)
            };
            assert!(load(&doc).documents.contains_key(&node));
            doc.set_attribute(node, "codebase", "updated/");
            assert_eq!(doc.object_resource_revision(node) != revision, legacy);
            assert_eq!(target.resolve(&doc).is_none(), legacy);
            assert!(load(&doc).documents.contains_key(&node));
            if legacy {
                assert_eq!(*requests.borrow(), [
                    "https://example.test/assets/initial/child.html",
                    "https://example.test/assets/updated/child.html",
                ]);
                doc.set_attribute(node, "codebase", "file:///private/");
                assert!(!load(&doc).documents.contains_key(&node));
                assert_eq!(requests.borrow().len(), 2);
            } else {
                assert_eq!(*requests.borrow(), ["https://example.test/assets/child.html"]);
            }
        }
    }

    #[test]
    fn embedded_resources_encode_queries_and_preserve_inherited_fragments() {
        let url = "https://example.test/root/index.html";
        let html = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01//EN">
            <base href='/assets/'><object id='legacy' codebase='leafå.html?q=å' data='#å'></object>
            <embed id='plain' codebase='ignored/' src='embedå.html?q=å#å'>"#;
        let mut doc = parse_embedded_document(html, url, url, "text/html", true, (None, None));
        doc.character_encoding = "windows-1252";
        let requests = std::cell::RefCell::new(Vec::new());
        let resources = load_object_fixture(
            &doc,
            &|url| {
                requests.borrow_mut().push(url.to_owned());
                None
            },
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(resources.documents.is_empty());
        assert_eq!(
            *requests.borrow(),
            [
                "https://example.test/assets/leaf%C3%A5.html?q=%E5#%C3%A5",
                "https://example.test/assets/embed%C3%A5.html?q=%E5#%C3%A5",
            ],
        );
    }

    #[test]
    fn object_history_restoration_uses_cached_response_for_the_original_host() {
        let mut parent = donnatella_html::parse("<object id='x' data='/start'></object>");
        parent.url = Some("https://example.test/parent".into());
        let node = parent.get_element_by_id("x").unwrap();
        let markup = "<p id='receipt'>Cached receipt</p>";
        let url = "https://example.test/receipt";
        let document = parse_embedded_document(markup, url, url, "text/html", true, (None, None));
        let entry = child_history::Entry {
            response: Arc::new(child_history::Response { document, markup: Arc::from(markup), refresh_header: None, image_preloads: Default::default(), inherited_origin: false, blank_initiator: None, network_get: false, initial_blank: false, navigation_image: None }),
            url: format!("{url}#receipt"),
            state: None,
            viewport_offset: None,
            element_scroll: None,
            scroll_restoration: Default::default(),
        };
        let history = HashMap::from([(node, child_history::RenderHistory {
            host: crate::frames::InlineTarget::from_document(&parent, node).unwrap(),
            restored: Some(entry),
            blank_initiator: None,
            position: donnatella_js::HistoryPosition {
                length: 2,
                ..Default::default()
            },
            refresh_referrer: None,
        })]);
        let mut cache = ObjectResourceCache::default();
        let mut resources = load_object_resources(
            &parent, None, &|_, _| panic!("cached receipt should not fetch"),
            &HashMap::new(), &HashMap::new(), &HashMap::new(), &history, &mut cache,
        );
        let rendered = resources.documents.remove(&node).unwrap().render(
            node, "https://example.test/parent", [200, 100], &|_| None, &mut Default::default(),
        ).unwrap();
        assert_eq!(rendered.document.url.as_deref(), Some("https://example.test/receipt#receipt"));
        assert!(rendered.document.get_element_by_id("receipt").is_some());

        parent.set_attribute(node, "data", "/replacement");
        let resources = load_object_resources(&parent, None, &|_, url| {
            assert_eq!(url, "https://example.test/replacement");
            None
        }, &HashMap::new(), &HashMap::new(), &HashMap::new(), &history, &mut cache);
        assert!(!resources.documents.contains_key(&node));
    }

    #[test]
    fn embed_resources_follow_rendering_eligibility_and_response_type() {
        let mut parent = donnatella_html::parse(
            "<!doctype html><embed id=svg src=svg type=text/xml><embed id=xml src=xml type=image/svg+xml>
             <embed id=failed src=failed><embed id=plain src=plain>
             <embed id=empty><embed src=hidden style=display:none><video><embed src=in-video></video>
             <object data=svg><embed src=in-loaded-object></object>
             <object data=unsupported><embed id=fallback src=svg></object>",
        );
        parent.set_url(Some("https://example.test/parent".into()));
        let node = |id| parent.get_element_by_id(id).unwrap();
        let styles = donnatella_layout::style_page(&parent, "", Some(800.0), None);
        let fetch = |_, url: &str| {
            let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="45"/>"#;
            let (mime, body) = match url.rsplit('/').next().unwrap() {
                "svg" => ("image/svg+xml", svg.as_slice()),
                "xml" => ("text/xml", svg.as_slice()),
                "plain" => ("text/plain", b"<script>alert(1)</script>".as_slice()),
                "failed" => return None,
                "unsupported" => ("application/x-unsupported", b"plugin".as_slice()),
                _ => panic!("inactive embed should not fetch: {url}"),
            };
            Some(EmbeddedResponse { policy: Default::default(), status: 200, url: url.into(), content_type: mime.into(), body: body.into(), refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default() })
        };
        let mut cache = ObjectResourceCache::default();
        let resources = load_object_resources(&parent, Some(&styles), &fetch, &HashMap::new(), &HashMap::new(),
            &HashMap::new(), &HashMap::new(), &mut cache);
        for (id, expected_type) in [("svg", "image/svg+xml"), ("xml", "text/xml"), ("fallback", "image/svg+xml"), ("plain", "text/plain")] {
            let document = &resources.documents[&node(id)];
            let ObjectDocumentSource::Loaded(source) = &document.source else { panic!("expected a loaded response") };
            assert_eq!(source.document.content_type, Some(expected_type));
            if id == "svg" {
                assert_eq!(document.natural_size, (90, 45));
            }
            if id == "plain" {
                assert!(source.document.get_elements_by_tag_name("script").is_empty());
            }
        }
        assert!(!resources.documents.contains_key(&node("empty")));
        let failed = resources.completions.iter().find(|entry| entry.node == node("failed")).unwrap();
        assert_eq!((failed.kind, failed.needs_child), ("load", false));
        assert!(cache.claim_completion(failed, &parent));
        assert!(!cache.claim_completion(failed, &parent));
    }

    #[test]
    fn xhtml_object_document_renders() {
        let mut doc = donnatella_html::parse("<object id='x' type='application/xhtml+xml' data='child.xhtml' width='50' height='30'>fallback</object>");
        doc.url = Some("https://example.test/page".into());
        let resources = load_object_fixture(&doc, &|url| Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: url.into(), content_type: "application/xhtml+xml".into(),
            body: b"<html xmlns='http://www.w3.org/1999/xhtml'><body><p>child</p></body></html>".to_vec(),
        }), &HashMap::new(), &HashMap::new());
        let mut documents = resources.documents;
        let child = documents.remove(&doc.get_element_by_id("x").unwrap()).unwrap();
        assert_eq!(child.natural_size, (50, 30));
        let image = child.render(1, "https://example.test/page", [80, 40], &|_| None, &mut Default::default()).unwrap().image;
        assert_eq!((image.width, image.height), (80, 40));
    }

    #[test]
    fn object_child_document_paints_its_nested_iframe() {
        let mut parent = donnatella_html::parse(
            "<object id='embedded' type='text/html' data='object.html' width='80' height='50'></object>",
        );
        parent.set_url(Some("https://example.test/page".into()));
        let objects = load_object_fixture(&parent, &|url| Some(EmbeddedResponse {
            policy: Default::default(),
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: url.to_owned(), content_type: "text/html".into(),
            body: b"<style>html,body{margin:0}iframe{display:block;border:0}</style><iframe src='nested.html' width='40' height='30'></iframe>".to_vec(),
        }), &HashMap::new(), &HashMap::new());
        let object = parent.get_element_by_id("embedded").unwrap();
        let child = objects.documents.into_values().next().unwrap();
        let rendered = child.render_with_fetch(
            object, "https://example.test/page", [80, 50],
            &|url| {
                assert_eq!(url, "https://example.test/nested.html");
                Some(EmbeddedResponse { policy: Default::default(), status: 200, refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(), url: url.to_owned(), content_type: "text/html".into(), body: b"<style>html,body{margin:0;background:#0000ff}</style>".to_vec() })
            },
            &|_| None, &mut Default::default(), None,
        ).expect("object document renders");
        let pixel = (10 * rendered.image.width as usize + 10) * 4;
        assert_eq!(&rendered.image.rgba[pixel..pixel + 4], &[0, 0, 255, 255]);
    }
}
