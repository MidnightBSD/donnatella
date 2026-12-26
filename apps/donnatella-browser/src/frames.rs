//! Frameset fallback while child browsing contexts are not yet available.
use donnatella_dom::{Document, Namespace, NodeId};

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
    pub viewport: [f64; 2],
}

#[derive(Default)]
pub(crate) struct FrameState {
    pub generation: u64,
    pub slots: Vec<FrameSlot>,
    pub content: Vec<FrameContent>,
    pub urls: std::collections::HashMap<NodeId, String>,
}

/// A hyperlink activation inside a child frame. Coordinates are in the
/// enclosing viewport; the hit test runs in child viewport coordinates.
pub(crate) fn link_at(slots: &[FrameSlot], contents: &[FrameContent], x: f64, y: f64) -> Option<(Target, String)> {
    let content = contents.iter().find(|frame| {
        let [left, top, width, height] = frame.slot.bounds;
        x >= left && x < left + width && y >= top && y < top + height
    })?;
    content.link_at(slots, x, y)
}

impl FrameState {
    /// Only a child that owns the parent hit can intercept normal page input.
    pub(crate) fn inline_link_at(&self, hit: NodeId, x: f64, y: f64) -> Option<Option<(Target, String)>> {
        let content = self.content.iter().find(|frame| frame.slot.node == hit)?;
        Some(content.link_at(&self.slots, x, y))
    }
}

impl FrameContent {
    fn link_at(&self, slots: &[FrameSlot], x: f64, y: f64) -> Option<(Target, String)> {
        let [left, top, width, height] = self.slot.bounds;
        if x < left || x >= left + width || y < top || y >= top + height {
            return None;
        }
        let child_x = (x - left) * self.viewport[0] / width;
        let child_y = (y - top) * self.viewport[1] / height;
        let doc = &self.document;
        let mut node = donnatella_layout::hit_test(&self.tree.root, child_x, child_y)?;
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
        let mut left = donnatella_html::parse("<head><base href='/assets/' target='right'></head><body><a href='next.html'>next</a></body>");
        left.url = Some("https://example.test/a/start.html".into());
        let left_tree = donnatella_layout::build_and_layout(&left, "", 200., &donnatella_layout::MockMetrics);
        let right = donnatella_html::parse("<body>right</body>");
        let right_tree = donnatella_layout::build_and_layout(&right, "", 200., &donnatella_layout::MockMetrics);
        let content = vec![FrameContent { slot: slots[0].clone(), base_url: "https://example.test/assets/".into(), document: left, tree: left_tree, viewport: [200., 200.] }, FrameContent { slot: slots[1].clone(), base_url: "about:blank".into(), document: right, tree: right_tree, viewport: [200., 200.] }];
        assert_eq!(link_at(&slots, &content, 10., 10.), Some((Target::Frame(slots[1].node), "https://example.test/assets/next.html".into())));
        assert_eq!(link_at(&slots, &content, 410., 10.), None);
    }
}
