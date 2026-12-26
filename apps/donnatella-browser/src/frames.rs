//! Frameset fallback while child browsing contexts are not yet available.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use donnatella_dom::{Document, Namespace, NodeId};

use crate::embedded::EmbeddedResponse;
use crate::form_state::{node_path, path_to_node, NodePath};

fn frameset(doc: &Document) -> Option<NodeId> {
    let root = doc.document_element()?;
    doc.children(root).iter().copied().find(|&child| {
        doc.element_name(child) == Some("frameset")
            && doc.element_namespace(child) == Some(&Namespace::Html)
    })
}

/// Convert the fallback into a regular document for the existing page pipeline.
/// HTML noframes is raw text; XHTML noframes contains parsed XML children.
pub(crate) fn fallback(doc: &Document, is_xml: bool) -> Option<Document> {
    frameset(doc)?;
    let node = doc.get_elements_by_tag_name("noframes").into_iter().find(|&id| {
        doc.element_namespace(id) == Some(&Namespace::Html)
    })?;
    let html = if is_xml {
        let mut html = String::new();
        for &child in doc.children(node) {
            donnatella_dom::serialize::serialize_node(doc, child, &mut html);
        }
        html
    } else {
        doc.text_content(node)
    };
    Some(donnatella_html::parse(&html))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_fallback_is_parsed_as_markup() {
        let doc = donnatella_html::parse("<frameset><frame src='a'><noframes><body><a href='next'>Fallback</a></body></noframes></frameset>");
        let fallback = fallback(&doc, false).unwrap();
        let link = fallback.get_elements_by_tag_name("a")[0];
        assert_eq!(fallback.get_attribute(link, "href"), Some("next"));
        assert_eq!(fallback.text_content(link), "Fallback");
    }
    #[test]
    fn xhtml_fallback_and_ordinary_page() {
        let doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><frameset><frame src='a'/><noframes><body><p>Fallback</p></body></noframes></frameset></html>").unwrap();
        let fallback = fallback(&doc, true).unwrap();
        assert_eq!(fallback.text_content(fallback.get_elements_by_tag_name("p")[0]), "Fallback");
        assert!(super::fallback(&donnatella_html::parse("<body>normal</body>"), false).is_none());
    }
}

/// A frame's rectangle in its containing document's viewport coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameSlot {
    pub node: NodeId,
    pub name: Option<String>,
    pub src: Option<String>,
    pub bounds: [f64; 4],
}

#[derive(Clone, Copy, Debug)]
enum Track { Pixels(f64), Percent(f64), Relative(f64) }

fn tracks(value: Option<&str>) -> Vec<Track> {
    let Some(value) = value else { return vec![Track::Relative(1.0)] };
    value.split(',').map(|part| {
        let part = part.trim();
        let finite = |v: &str| v.trim().parse::<f64>().ok()
            .filter(|n| n.is_finite() && *n >= 0.0).map(|n| n.min(1_000_000.0));
        if let Some(v) = part.strip_suffix('*') {
            Track::Relative(if v.trim().is_empty() { 1.0 } else { finite(v).unwrap_or(1.0) })
        } else if let Some(v) = part.strip_suffix('%') {
            Track::Percent(finite(v).unwrap_or(0.0))
        } else {
            Track::Pixels(finite(part).unwrap_or(0.0))
        }
    }).collect()
}

fn track_sizes(spec: &[Track], available: f64) -> Vec<f64> {
    let available = if available.is_finite() { available.max(0.0) } else { 0.0 };
    let mut out: Vec<f64> = spec.iter().map(|t| match t {
        Track::Pixels(n) => *n,
        Track::Percent(n) => available * n / 100.0,
        Track::Relative(_) => 0.0,
    }).collect();
    let total: f64 = out.iter().sum();
    if total > available && total > 0.0 {
        for size in &mut out { *size *= available / total; }
        return out;
    }
    let remaining = available - total;
    let weight: f64 = spec.iter().map(|t| if let Track::Relative(n) = t { *n } else { 0.0 }).sum();
    if weight > 0.0 {
        for (size, track) in out.iter_mut().zip(spec) {
            if let Track::Relative(n) = track { *size = remaining * n / weight; }
        }
    } else if total > 0.0 {
        for size in &mut out { *size += remaining * *size / total; }
    } else if !out.is_empty() {
        let each = available / out.len() as f64;
        out.fill(each);
    }
    out
}

/// Lay out nested framesets in row-major order without manufacturing frames
/// for missing cells. Borders and interactive resizing are not yet included.
pub(crate) fn frame_slots(doc: &Document, width: f64, height: f64) -> Option<Vec<FrameSlot>> {
    fn visit(doc: &Document, set: NodeId, bounds: [f64; 4], out: &mut Vec<FrameSlot>) {
        let cols = track_sizes(&tracks(doc.get_attribute(set, "cols")), bounds[2]);
        let rows = track_sizes(&tracks(doc.get_attribute(set, "rows")), bounds[3]);
        let children = doc.children(set).iter().copied().filter(|&id| {
            doc.is_html_element(id, "frame") || doc.is_html_element(id, "frameset")
        });
        for (index, child) in children.take(cols.len().saturating_mul(rows.len())).enumerate() {
            let column = index % cols.len();
            let row = index / cols.len();
            let cell = [bounds[0] + cols[..column].iter().sum::<f64>(), bounds[1] + rows[..row].iter().sum::<f64>(), cols[column], rows[row]];
            if doc.is_html_element(child, "frameset") {
                visit(doc, child, cell, out);
            } else {
                out.push(FrameSlot { node: child, name: doc.get_attribute(child, "name").map(str::to_owned), src: doc.get_attribute(child, "src").map(str::to_owned), bounds: cell });
            }
        }
    }
    let root = frameset(doc)?;
    let mut out = Vec::new();
    visit(doc, root, [0.0, 0.0, width.max(0.0), height.max(0.0)], &mut out);
    Some(out)
}

#[cfg(test)]
mod geometry_tests {
    use super::*;
    #[test]
    fn mixed_tracks_and_nested_frames_are_row_major() {
        let doc = donnatella_html::parse("<frameset cols='100,25%,*'><frame name='left'><frameset rows='*,2*'><frame name='top'><frame name='bottom'></frameset><frame name='right'></frameset>");
        let slots = frame_slots(&doc, 800., 600.).unwrap();
        assert_eq!(slots.len(), 4);
        assert_eq!(slots[0].bounds, [0., 0., 100., 600.]);
        assert_eq!(slots[1].bounds, [100., 0., 200., 200.]);
        assert_eq!(slots[2].bounds, [100., 200., 200., 400.]);
        assert_eq!(slots[3].bounds, [300., 0., 500., 600.]);
    }
    #[test]
    fn excessive_fixed_sizes_stay_inside_viewport() {
        let doc = donnatella_html::parse("<frameset cols='200,200,*'><frame><frame><frame></frameset>");
        let slots = frame_slots(&doc, 100., 60.).unwrap();
        assert_eq!(slots.iter().map(|f| f.bounds[2]).collect::<Vec<_>>(), vec![50., 50., 0.]);
    }
    #[test]
    fn xhtml_frame_tree_is_recognized() {
        let doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><frameset rows='50%,50%'><frame name='a'/><frame name='b'/></frameset></html>").unwrap();
        let slots = frame_slots(&doc, 400., 200.).unwrap();
        assert_eq!(slots[1].bounds, [0., 100., 400., 100.]);
        assert_eq!(slots[1].name.as_deref(), Some("b"));
    }
}

/// A frameset's nested sets do not create browsing contexts: every frame
/// element here has the frameset document as its parent context.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target { Frame(NodeId), Top, New(Option<String>) }

pub(crate) fn target(slots: &[FrameSlot], current: NodeId, name: Option<&str>) -> Target {
    target_from(slots, name, Target::Frame(current))
}

pub(crate) fn top_level_target(slots: &[FrameSlot], name: Option<&str>) -> Target {
    target_from(slots, name, Target::Top)
}

fn target_from(slots: &[FrameSlot], name: Option<&str>, current: Target) -> Target {
    let Some(name) = name.filter(|name| !name.is_empty()) else { return current };
    if name.eq_ignore_ascii_case("_self") { return current; }
    if name.eq_ignore_ascii_case("_parent") || name.eq_ignore_ascii_case("_top") { return Target::Top; }
    if name.eq_ignore_ascii_case("_blank") { return Target::New(None); }
    slots.iter().find(|slot| slot.name.as_deref() == Some(name))
        .map_or_else(|| Target::New(Some(name.to_owned())), |slot| Target::Frame(slot.node))
}

pub(crate) fn link_target(doc: &Document, node: NodeId) -> Option<&str> {
    element_target(doc, node, None)
}

/// A submitter override or an element target, including an empty one,
/// takes precedence over the first HTML base target.
pub(crate) fn element_target<'a>(doc: &'a Document, node: NodeId, override_target: Option<&'a str>) -> Option<&'a str> {
    let name = override_target.or_else(|| doc.get_attribute(node, "target")).or_else(|| {
        doc.get_elements_by_tag_name("base")
            .into_iter()
            .filter(|&base| doc.is_html_element(base, "base"))
            .find_map(|base| doc.get_attribute(base, "target"))
    })?;
    if name.contains('<') && name.contains(['\t', '\n', '\r']) {
        return Some("_blank");
    }
    if !name.is_empty() && !same_top_level(name)
        && doc.get_attribute(node, "rel").is_some_and(|rel| {
            rel.split_ascii_whitespace()
                .any(|part| part.eq_ignore_ascii_case("noopener") || part.eq_ignore_ascii_case("noreferrer"))
        })
    {
        return Some("_blank");
    }
    Some(name)
}

pub(crate) fn same_top_level(name: &str) -> bool {
    ["_self", "_parent", "_top"].iter().any(|keyword| name.eq_ignore_ascii_case(keyword))
}

#[cfg(test)]
mod target_tests {
    use super::*;
    #[test]
    fn hyperlink_target_uses_first_base_and_preserves_explicit_overrides() {
        let doc = donnatella_html::parse(
            "<base href='/assets/'><base target=work><base target=ignored>
             <a id=inherit href=one>one</a><a id=empty target='' href=two>two</a>
             <a id=explicit target=_top href=three>three</a>
             <area id=noopener rel='NoOpener' href=four>
             <a id=invalid target='tab&#9;&lt;' href=five>five</a>",
        );
        let name = |id| link_target(&doc, doc.get_element_by_id(id).unwrap());
        assert_eq!(name("inherit"), Some("work"));
        assert_eq!(name("empty"), Some(""));
        assert_eq!(name("explicit"), Some("_top"));
        assert_eq!(name("noopener"), Some("_blank"));
        assert_eq!(name("invalid"), Some("_blank"));
    }

    #[test]
    fn targets_preserve_frame_scope_and_keyword_case() {
        let doc = donnatella_html::parse("<frameset cols='*,*'><frame name='menu'><frame name='Main'></frameset>");
        let slots = frame_slots(&doc, 500., 100.).unwrap();
        let (menu, main) = (slots[0].node, slots[1].node);
        assert_eq!(target(&slots, menu, None), Target::Frame(menu));
        assert_eq!(target(&slots, menu, Some("_SELF")), Target::Frame(menu));
        assert_eq!(target(&slots, menu, Some("Main")), Target::Frame(main));
        assert_eq!(target(&slots, menu, Some("main")), Target::New(Some("main".into())));
        assert_eq!(target(&slots, menu, Some("_parent")), Target::Top);
        assert_eq!(target(&slots, menu, Some("_TOP")), Target::Top);
        assert_eq!(target(&slots, menu, Some("_blank")), Target::New(None));
        assert_eq!(top_level_target(&slots, None), Target::Top);
        assert_eq!(top_level_target(&slots, Some("")), Target::Top);
        assert_eq!(top_level_target(&slots, Some("_SELF")), Target::Top);
        assert_eq!(top_level_target(&slots, Some("_BLANK")), Target::New(None));
        assert_eq!(top_level_target(&slots, Some("Main")), Target::Frame(main));
        assert_eq!(top_level_target(&slots, Some("main")), Target::New(Some("main".into())));
    }
}

/// Child document and geometry retained for hit testing in its own viewport.
pub(crate) struct FrameContent {
    pub slot: FrameSlot,
    pub base_url: String,
    pub document: Document,
    pub tree: donnatella_layout::BoxTree,
    pub image: donnatella_render::Image,
    pub paint: crate::embedded::ChildPaint,
    pub offset: [f64; 2],
    pub scrolling: bool,
}

/// Identity of a rendered named document across reparses of its parent.
/// Changes to the target's source, type or sandbox invalidate its responses.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct InlineTarget {
    path: NodePath,
    kind: &'static str,
    attributes: [Option<String>; 7],
}

impl InlineTarget {
    pub(crate) fn from_document(doc: &Document, node: NodeId) -> Option<Self> {
        let kind = ["iframe", "object"].into_iter().find(|name| doc.is_html_element(node, name))?;
        doc.get_attribute(node, "name").filter(|name| !name.is_empty())?;
        let attributes = ["name", "id", "src", "srcdoc", "data", "type", "sandbox"]
            .map(|attr| doc.get_attribute(node, attr).map(str::to_owned));
        Some(Self { path: node_path(doc, node), kind, attributes })
    }

    pub(crate) fn resolve(&self, doc: &Document) -> Option<NodeId> {
        let node = path_to_node(doc, &self.path)?;
        (Self::from_document(doc, node).as_ref() == Some(self)).then_some(node)
    }

    pub(crate) fn is_object(&self) -> bool {
        self.kind == "object"
    }
}

#[derive(Default)]
pub(crate) struct InlinePosts {
    targets: HashMap<NodeId, InlineTarget>,
    responses: HashMap<InlineTarget, Arc<EmbeddedResponse>>,
    pending: HashMap<NodeId, (u64, InlineTarget)>,
}

impl InlinePosts {
    pub(crate) fn update_targets(&mut self, doc: &Document, slots: &[FrameSlot]) {
        self.targets = slots.iter().filter_map(|slot| {
            Some((slot.node, InlineTarget::from_document(doc, slot.node)?))
        }).collect();
        self.pending.retain(|node, (_, target)| self.targets.get(node) == Some(target));
        self.responses.retain(|target, _| target.resolve(doc).is_some());
    }

    pub(crate) fn start(&mut self, node: NodeId) -> Option<(u64, bool)> {
        let target = self.targets.get(&node)?.clone();
        // Tickets survive resets of frame state during parent navigation.
        static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);
        let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
        let is_object = target.is_object();
        self.pending.insert(node, (ticket, target));
        Some((ticket, is_object))
    }

    pub(crate) fn finish(&mut self, node: NodeId, ticket: u64, response: Option<EmbeddedResponse>) -> bool {
        if self.pending.get(&node).is_none_or(|(latest, _)| *latest != ticket) {
            return false;
        }
        let (_, target) = self.pending.remove(&node).expect("pending ticket checked");
        if self.targets.get(&node) != Some(&target) {
            return false;
        }
        if let Some(response) = response {
            self.responses.insert(target, Arc::new(response));
        }
        true
    }

    fn clear_frame(&mut self, node: NodeId) {
        self.pending.remove(&node);
        if let Some(target) = self.targets.get(&node) {
            self.responses.remove(target);
        }
    }

    pub(crate) fn snapshot(&self) -> HashMap<InlineTarget, Arc<EmbeddedResponse>> {
        self.responses.clone()
    }
}

#[derive(Default)]
pub(crate) struct FrameState {
    pub generation: u64,
    pub slots: Vec<FrameSlot>,
    pub content: Vec<FrameContent>,
    pub urls: HashMap<NodeId, String>,
    pub inline_posts: InlinePosts,
    pub scene: Option<crate::frame_scroll::Scene>,
    pub presented: u64,
    pub reset_on_render: HashSet<NodeId>,
}

/// The child document receiving viewport keys in a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    Frameset(NodeId),
    Inline(NodeId),
}

impl Focus {
    pub(crate) fn element_name(self) -> &'static str {
        match self {
            Self::Frameset(_) => "frame",
            Self::Inline(_) => "iframe",
        }
    }

    pub(crate) fn node(self) -> NodeId {
        match self {
            Self::Frameset(node) | Self::Inline(node) => node,
        }
    }
}

/// A hyperlink activation inside a child frame. Coordinates are in the
/// enclosing viewport; the hit test runs in child viewport coordinates.
pub(crate) fn link_at(slots: &[FrameSlot], contents: &[FrameContent], x: f64, y: f64) -> Option<(Target, String)> {
    let content = contents.iter().find(|frame| {
        frame.contains(x, y)
    })?;
    content.link_at(slots, x, y)
}

impl FrameState {
    pub(crate) fn navigate_inline_get(&mut self, node: NodeId, url: String) {
        self.inline_posts.clear_frame(node);
        self.navigate_get(node, url);
    }

    pub(crate) fn navigate_get(&mut self, node: NodeId, url: String) {
        self.reset_scroll(node);
        self.urls.insert(node, url);
    }

    pub(crate) fn reset_scroll(&mut self, node: NodeId) {
        self.reset_on_render.insert(node);
    }

    pub(crate) fn scroll_offsets(&self) -> crate::frame_scroll::Offsets {
        self.content.iter().filter_map(|frame| {
            if frame.offset == [0.0; 2] || self.reset_on_render.contains(&frame.slot.node) { return None; }
            Some((frame.slot.node, (frame.document.url.clone(), frame.offset)))
        }).collect()
    }

    /// Only a child that owns the parent hit can intercept normal page input.
    pub(crate) fn inline_link_at(&self, hit: NodeId, x: f64, y: f64) -> Option<Option<(Target, String)>> {
        let content = self.content.iter().find(|frame| frame.slot.node == hit)?;
        Some(content.link_at(&self.slots, x, y))
    }
}

impl FrameContent {
    pub(crate) fn contains(&self, x: f64, y: f64) -> bool {
        let [left, top, width, height] = self.slot.bounds;
        x >= left && x < left + width && y >= top && y < top + height
    }

    fn link_at(&self, slots: &[FrameSlot], x: f64, y: f64) -> Option<(Target, String)> {
        if !self.contains(x, y) { return None; }
        let [left, top, width, height] = self.slot.bounds;
        let child_x = (x - left) * f64::from(self.image.width) / width + self.offset[0];
        let child_y = (y - top) * f64::from(self.image.height) / height + self.offset[1];
        let doc = &self.document;
        let mut node = donnatella_layout::hit_test_visible_overflow(&self.tree.root, child_x, child_y)?;
        let (href, name) = loop {
            if doc.is_html_element(node, "a") {
                if let Some(href) = doc.get_attribute(node, "href") {
                    break (href, link_target(doc, node));
                }
            }
            node = doc.parent(node)?;
        };
        let document_url = donnatella_net::Url::parse(doc.url.as_deref()?).ok()?;
        let base = donnatella_net::Url::parse(&self.base_url).ok().unwrap_or_else(|| document_url.clone());
        let destination = base.join(href).ok()?;
        if destination.scheme() == "file" && document_url.scheme() != "file" { return None; }
        let url = destination.to_string();
        Some((target(slots, self.slot.node, name), url))
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    #[test]
    fn link_targets_another_frame_using_child_base_url() {
        let host = donnatella_html::parse("<frameset cols='*,*'><frame name='left'><frame name='right'></frameset>");
        let slots = frame_slots(&host, 400., 200.).unwrap();
        let content = vec![
            crate::embedded::render_embedded_document(
                "<head><base href='/assets/' target='right'></head><body><a href='next.html'>next</a></body>",
                "https://example.test/a/start.html", "text/html", 200, 200, &|_| None,
            ).unwrap().into_frame(slots[0].clone()),
        ];
        assert_eq!(link_at(&slots, &content, 10., 10.), Some((Target::Frame(slots[1].node), "https://example.test/assets/next.html".into())));
        assert_eq!(link_at(&slots, &content, 410., 10.), None);
    }
}

#[cfg(test)]
mod inline_post_tests {
    use super::*;

    #[test]
    fn inline_post_cache_survives_relayout_and_discards_superseded_replies() {
        let mut doc = donnatella_html::parse("<iframe name=receipt srcdoc='Original'></iframe>");
        let node = doc.get_elements_by_tag_name("iframe")[0];
        let slots = [FrameSlot {
            node,
            name: Some("receipt".into()),
            src: None,
            bounds: [0., 0., 120., 100.],
        }];
        let mut state = FrameState::default();
        assert_eq!(state.inline_posts.start(node), None);
        state.inline_posts.update_targets(&doc, &slots);
        let (old, _) = state.inline_posts.start(node).unwrap();
        let (latest, _) = state.inline_posts.start(node).unwrap();
        let response = || EmbeddedResponse {
            url: "https://example.test/thanks".into(),
            content_type: "text/html".into(),
            body: b"<p>Submitted</p>".to_vec(),
        };
        assert!(!state.inline_posts.finish(node, old, Some(response())));
        assert!(state.inline_posts.finish(node, latest, Some(response())));
        state.inline_posts.update_targets(&doc, &slots);
        let snapshot = state.inline_posts.snapshot();
        let (target, stored) = snapshot.iter().next().unwrap();
        assert_eq!(target.resolve(&doc), Some(node));
        assert_eq!(stored.url, "https://example.test/thanks");

        let (cancelled, _) = state.inline_posts.start(node).unwrap();
        state.navigate_inline_get(node, "https://example.test/elsewhere".into());
        assert!(state.inline_posts.snapshot().is_empty());
        assert!(!state.inline_posts.finish(node, cancelled, Some(response())));
        assert_eq!(state.urls[&node], "https://example.test/elsewhere");

        let (previous_page, _) = state.inline_posts.start(node).unwrap();
        state = FrameState::default();
        state.inline_posts.update_targets(&doc, &slots);
        let (current, _) = state.inline_posts.start(node).unwrap();
        assert!(!state.inline_posts.finish(node, previous_page, Some(response())));
        assert!(state.inline_posts.finish(node, current, Some(response())));
        let (changed, _) = state.inline_posts.start(node).unwrap();
        doc.set_attribute(node, "sandbox", "");
        state.inline_posts.update_targets(&doc, &slots);
        assert!(state.inline_posts.snapshot().is_empty());
        assert!(!state.inline_posts.finish(node, changed, Some(response())));
    }
}
