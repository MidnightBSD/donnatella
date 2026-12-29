//! Frameset layout, child browsing contexts, and noframes fallback.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use donnatella_css::logical::PhysicalSide;
use donnatella_dom::{Document, Namespace, NodeId};

use crate::embedded::EmbeddedResponse;
use crate::forms::{is_disabled, is_submit_button};
use crate::form_state::{FormState, hit_control, input_type, text_like};
use crate::form_state::{node_path, path_to_node, NodePath};

pub(crate) fn frameset(doc: &Document) -> Option<NodeId> {
    let root = doc.document_element()?;
    doc.children(root).iter().copied().find(|&child| {
        doc.element_name(child) == Some("frameset")
            && doc.element_namespace(child) == Some(&Namespace::Html)
    })
}

pub(crate) fn noframes(doc: &Document, container: NodeId) -> Option<NodeId> {
    doc.children(container).iter().copied().find(|&node| doc.is_html_element(node, "noframes"))
}

/// Use the alternate body when an embedded frameset has no allocated frames.
pub(crate) fn activate_empty_frameset_fallback(doc: &mut Document) -> Option<String> {
    let container = frameset(doc)?;
    let fallback = noframes(doc, container)?;
    if !frame_slots(doc, 1.0, 1.0)?.is_empty() { return None; }
    activate_noframes(doc, container, fallback)
}

/// Activate the alternate body and keep the document head and root. HTML
/// returns the source for the live parser. XHTML already has parsed nodes.
pub(crate) fn activate_noframes(doc: &mut Document, container: NodeId, fallback: NodeId) -> Option<String> {
    if !doc.is_xml {
        let html = donnatella_dom::serialize::serialize_document_replacing(
            doc, container, &doc.text_content(fallback),
        );
        *doc = donnatella_html::parse_document_with_scripting(&html, doc.scripting_enabled);
        return Some(html);
    }

    let body = doc.children(fallback).iter().copied().find(|&node| doc.is_html_element(node, "body"));
    let body = body.unwrap_or_else(|| {
        let body = doc.create_element("body", Namespace::Html);
        for child in doc.children(fallback).to_vec() {
            doc.append_child(body, child);
        }
        body
    });
    let root = doc.document_element().expect("frameset has a document element");
    doc.insert_before(root, body, Some(container));
    doc.remove_child(root, container);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_fallback_keeps_the_head_and_parser_mode() {
        let mut doc = donnatella_html::parse_document(r#"<!doctype html PUBLIC "-//W3C//DTD HTML 4.01 Frameset//EN" "http://www.w3.org/TR/html4/frameset.dtd">
            <html lang=fr><head><title>Original head</title><base href="https://example.test/base/">
            <style>a { color: red }</style><script>var head = 2 < 3;</script></head>
            <frameset><noframes><body id=alternative><a href=next>Fallback</a></body></noframes></frameset></html>"#);
        let container = frameset(&doc).unwrap();
        let fallback = noframes(&doc, container).unwrap();
        let source = activate_noframes(&mut doc, container, fallback).unwrap();
        assert!(doc.legacy_html_compatibility);
        assert_eq!(doc.text_content(doc.get_elements_by_tag_name("title")[0]), "Original head");
        assert_eq!(doc.get_attribute(doc.document_element().unwrap(), "lang"), Some("fr"));
        assert_eq!(doc.get_attribute(doc.body().unwrap(), "id"), Some("alternative"));
        assert_eq!(doc.text_content(doc.get_elements_by_tag_name("a")[0]), "Fallback");
        assert!(source.contains("var head = 2 < 3;"));
        assert!(source.contains("https://example.test/base/"));
        assert!(frameset(&doc).is_none());
    }
    #[test]
    fn html_frameset_fallback_keeps_scripting_disabled() {
        let mut doc = donnatella_html::parse_document_with_scripting(
            "<frameset><noframes><body><noscript><b id=message>Fallback</b></noscript></body></noframes></frameset>",
            false,
        );
        let container = frameset(&doc).unwrap();
        let fallback = noframes(&doc, container).unwrap();
        assert!(activate_noframes(&mut doc, container, fallback).is_some());
        assert!(!doc.scripting_enabled);
        let message = doc.get_element_by_id("message").unwrap();
        assert_eq!(doc.text_content(message), "Fallback");
        assert!(doc.is_html_element(doc.parent(message).unwrap(), "noscript"));
    }

    #[test]
    fn xhtml_fallback_moves_the_existing_body_and_preserves_namespaces() {
        let mut doc = donnatella_xml::parse(r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:s="http://www.w3.org/2000/svg"><head><title>Original XML</title></head>
            <frameset><noframes><body id="alternate"><s:svg/><p>Fallback</p></body></noframes></frameset></html>"#).unwrap();
        let container = frameset(&doc).unwrap();
        let fallback = noframes(&doc, container).unwrap();
        let body = doc.children(fallback)[0];
        let svg = doc.children(body)[0];
        assert!(activate_noframes(&mut doc, container, fallback).is_none());
        assert!(doc.is_xml);
        assert_eq!(doc.text_content(doc.get_elements_by_tag_name("title")[0]), "Original XML");
        assert_eq!(doc.body(), Some(body));
        assert_eq!(doc.element_namespace(svg), Some(&Namespace::Svg));
        assert_eq!(doc.text_content(body), "Fallback");
        assert!(frameset(&doc).is_none());
    }

    #[test]
    fn fallback_belongs_to_the_top_level_frameset() {
        let doc = donnatella_html::parse("<head><noframes>Ignored head fallback</noframes></head>
            <frameset><frameset><frame src='nested'><noframes>Inner fallback</noframes></frameset>
            <noframes>Outer fallback</noframes></frameset>");
        assert_eq!(doc.text_content(noframes(&doc, frameset(&doc).unwrap()).unwrap()), "Outer fallback");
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DividerAxis { Columns, Rows }

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameDivider {
    pub frameset: NodeId,
    pub axis: DividerAxis,
    pub boundary: usize,
    /// The line where adjacent tracks meet, in parent viewport coordinates.
    pub coordinate: f64,
    /// Span of the other axis, in parent viewport coordinates.
    pub start: f64,
    pub end: f64,
    pub track_sizes: Vec<f64>,
    pub container: [f64; 4],
    pub resizable: bool,
    pub bounds: [f64; 4],
    /// Border strips requested by at least one adjacent frame, split at
    /// nested frame boundaries where inherited settings differ.
    pub border_segments: Vec<[f64; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DividerDrag {
    pub frameset: NodeId,
    pub axis: DividerAxis,
    pub boundary: usize,
    pub pointer_offset: f64,
    pub generation: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TrackOverride {
    pub columns: Option<Vec<f64>>,
    pub rows: Option<Vec<f64>>,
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

fn track_sizes_overridden(spec: &[Track], available: f64, override_values: Option<&[f64]>) -> Vec<f64> {
    if let Some(values) = override_values.filter(|values| values.len() == spec.len()) {
        let total: f64 = values.iter().map(|v| v.max(0.0)).sum();
        if total > 0.0 {
            return values.iter().map(|v| available.max(0.0) * v.max(0.0) / total).collect();
        }
    }
    track_sizes(spec, available)
}

fn explicit_frameborder(doc: &Document, node: NodeId) -> Option<bool> {
    match doc.get_attribute(node, "frameborder").map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("0") => Some(false),
        Some(value) if value.eq_ignore_ascii_case("1") => Some(true),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct FrameBorderMode { value: bool, frameset_override: bool }

fn frameset_border_mode(doc: &Document, node: NodeId, inherited: FrameBorderMode) -> FrameBorderMode {
    if inherited.frameset_override { inherited }
    else { explicit_frameborder(doc, node).map_or(inherited, |value| FrameBorderMode { value, frameset_override: true }) }
}

fn frame_border_mode(doc: &Document, node: NodeId, inherited: FrameBorderMode) -> FrameBorderMode {
    if inherited.frameset_override { inherited }
    else { FrameBorderMode { value: explicit_frameborder(doc, node).unwrap_or(inherited.value), frameset_override: false } }
}

#[derive(Clone, Copy)]
enum FrameEdge { Left, Right, Top, Bottom }

fn frame_cell(bounds: [f64; 4], cols: &[f64], rows: &[f64], index: usize) -> [f64; 4] {
    let column = index % cols.len();
    let row = index / cols.len();
    [bounds[0] + cols[..column].iter().sum::<f64>(), bounds[1] + rows[..row].iter().sum::<f64>(), cols[column], rows[row]]
}

#[derive(Default)]
struct FrameEdgeState {
    border_segments: Vec<[f64; 4]>,
    resize_locked: bool,
}

fn collect_frame_edge(
    doc: &Document,
    node: NodeId,
    inherited: FrameBorderMode,
    bounds: [f64; 4],
    edge: FrameEdge,
    overrides: &HashMap<NodeId, TrackOverride>,
    state: &mut FrameEdgeState,
) {
    if doc.is_html_element(node, "frame") {
        state.resize_locked |= doc.has_attribute(node, "noresize");
        if frame_border_mode(doc, node, inherited).value {
            state.border_segments.push(match edge {
                FrameEdge::Left => [bounds[0] - 2.0, bounds[1], 4.0, bounds[3]],
                FrameEdge::Right => [bounds[0] + bounds[2] - 2.0, bounds[1], 4.0, bounds[3]],
                FrameEdge::Top => [bounds[0], bounds[1] - 2.0, bounds[2], 4.0],
                FrameEdge::Bottom => [bounds[0], bounds[1] + bounds[3] - 2.0, bounds[2], 4.0],
            });
        }
        return;
    }
    if !doc.is_html_element(node, "frameset") { return; }
    let inherited = frameset_border_mode(doc, node, inherited);
    let custom = overrides.get(&node);
    let cols = track_sizes_overridden(&tracks(doc.get_attribute(node, "cols")), bounds[2], custom.and_then(|v| v.columns.as_deref()));
    let rows = track_sizes_overridden(&tracks(doc.get_attribute(node, "rows")), bounds[3], custom.and_then(|v| v.rows.as_deref()));
    let children = doc.children(node).iter().copied().filter(|&id| {
        doc.is_html_element(id, "frame") || doc.is_html_element(id, "frameset")
    }).take(cols.len().saturating_mul(rows.len())).collect::<Vec<_>>();
    match edge {
        FrameEdge::Left | FrameEdge::Right => {
            let column = if matches!(edge, FrameEdge::Left) { 0 } else { cols.len() - 1 };
            for row in 0..rows.len() {
                let index = row * cols.len() + column;
                if let Some(&child) = children.get(index) {
                    collect_frame_edge(doc, child, inherited, frame_cell(bounds, &cols, &rows, index), edge, overrides, state);
                }
            }
        }
        FrameEdge::Top | FrameEdge::Bottom => {
            let row = if matches!(edge, FrameEdge::Top) { 0 } else { rows.len() - 1 };
            for column in 0..cols.len() {
                let index = row * cols.len() + column;
                if let Some(&child) = children.get(index) {
                    collect_frame_edge(doc, child, inherited, frame_cell(bounds, &cols, &rows, index), edge, overrides, state);
                }
            }
        }
    }
}

/// Lay out nested framesets, exposing track dividers alongside frame slots.
pub(crate) fn frame_layout(
    doc: &Document,
    width: f64,
    height: f64,
    overrides: &HashMap<NodeId, TrackOverride>,
) -> Option<(Vec<FrameSlot>, Vec<FrameDivider>)> {
    fn visit(
        doc: &Document, set: NodeId, bounds: [f64; 4], inherited_border: FrameBorderMode, overrides: &HashMap<NodeId, TrackOverride>,
        out: &mut Vec<FrameSlot>, dividers: &mut Vec<FrameDivider>,
    ) {
        let inherited_border = frameset_border_mode(doc, set, inherited_border);
        let custom = overrides.get(&set);
        let column_tracks = tracks(doc.get_attribute(set, "cols"));
        let row_tracks = tracks(doc.get_attribute(set, "rows"));
        let cols = track_sizes_overridden(&column_tracks, bounds[2], custom.and_then(|v| v.columns.as_deref()));
        let rows = track_sizes_overridden(&row_tracks, bounds[3], custom.and_then(|v| v.rows.as_deref()));
        let children = doc.children(set).iter().copied().filter(|&id| {
            doc.is_html_element(id, "frame") || doc.is_html_element(id, "frameset")
        }).take(cols.len().saturating_mul(rows.len())).collect::<Vec<_>>();
        for boundary in 1..cols.len() {
            let mut edge = FrameEdgeState::default();
            for row in 0..rows.len() {
                let left_index = row * cols.len() + boundary - 1;
                let right_index = left_index + 1;
                let (Some(&left), Some(&right)) = (children.get(left_index), children.get(right_index)) else { continue };
                collect_frame_edge(doc, left, inherited_border,
                    frame_cell(bounds, &cols, &rows, left_index), FrameEdge::Right, overrides, &mut edge);
                collect_frame_edge(doc, right, inherited_border,
                    frame_cell(bounds, &cols, &rows, right_index), FrameEdge::Left, overrides, &mut edge);
            }
            let coordinate = bounds[0] + cols[..boundary].iter().sum::<f64>();
            dividers.push(FrameDivider { frameset: set, axis: DividerAxis::Columns, boundary, coordinate,
                start: bounds[1], end: bounds[1] + bounds[3], resizable: !edge.resize_locked,
                track_sizes: cols.clone(), container: bounds,
                bounds: [coordinate - 3.0, bounds[1], 6.0, bounds[3]], border_segments: edge.border_segments });
        }
        for boundary in 1..rows.len() {
            let mut edge = FrameEdgeState::default();
            for column in 0..cols.len() {
                let above_index = (boundary - 1) * cols.len() + column;
                let below_index = above_index + cols.len();
                let (Some(&above), Some(&below)) = (children.get(above_index), children.get(below_index)) else { continue };
                collect_frame_edge(doc, above, inherited_border,
                    frame_cell(bounds, &cols, &rows, above_index), FrameEdge::Bottom, overrides, &mut edge);
                collect_frame_edge(doc, below, inherited_border,
                    frame_cell(bounds, &cols, &rows, below_index), FrameEdge::Top, overrides, &mut edge);
            }
            let coordinate = bounds[1] + rows[..boundary].iter().sum::<f64>();
            dividers.push(FrameDivider { frameset: set, axis: DividerAxis::Rows, boundary, coordinate,
                start: bounds[0], end: bounds[0] + bounds[2], resizable: !edge.resize_locked,
                track_sizes: rows.clone(), container: bounds,
                bounds: [bounds[0], coordinate - 3.0, bounds[2], 6.0], border_segments: edge.border_segments });
        }
        for (index, child) in children.into_iter().enumerate() {
            let cell = frame_cell(bounds, &cols, &rows, index);
            if doc.is_html_element(child, "frameset") {
                visit(doc, child, cell, inherited_border, overrides, out, dividers);
            } else {
                out.push(FrameSlot { node: child, name: slot_name(doc, child), src: doc.get_attribute(child, "src").map(str::to_owned), bounds: cell });
            }
        }
    }
    let root = frameset(doc)?;
    let mut out = Vec::new();
    let mut dividers = Vec::new();
    visit(doc, root, [0.0, 0.0, width.max(0.0), height.max(0.0)],
        FrameBorderMode { value: true, frameset_override: false }, overrides, &mut out, &mut dividers);
    Some((out, dividers))
}

/// Convenience wrapper for callers that only need child rectangles.
pub(crate) fn frame_slots(doc: &Document, width: f64, height: f64) -> Option<Vec<FrameSlot>> {
    frame_layout(doc, width, height, &HashMap::new()).map(|(slots, _)| slots)
}

/// Represent an embedded frameset with the same replaced boxes used for
/// painting and routing input into other embedded documents.
pub(crate) fn embedded_frame_tree(doc: &Document, width: f64, height: f64) -> Option<donnatella_layout::BoxTree> {
    use donnatella_css::Color;
    use donnatella_layout::{BoxKind, BoxNode, BoxTree, ResolvedProps};

    let container = frameset(doc)?;
    let (slots, dividers) = frame_layout(doc, width, height, &HashMap::new())?;
    let mut root = BoxNode::new(BoxKind::Block, Some(container), ResolvedProps::default());
    root.width = width;
    root.height = height;
    for slot in slots {
        let [x, y, width, height] = slot.bounds;
        let mut child = BoxNode::new(BoxKind::Replaced, Some(slot.node), ResolvedProps::default());
        (child.x, child.y, child.width, child.height) = (x, y, width, height);
        root.children.push(child);
    }
    for divider in dividers {
        for [x, y, width, height] in divider.border_segments {
            let strips = match divider.axis {
                DividerAxis::Columns => [[x, y, 2.0, height], [x + 2.0, y, 2.0, height]],
                DividerAxis::Rows => [[x, y, width, 2.0], [x, y + 2.0, width, 2.0]],
            };
            let colors = [Color { r: 219, g: 222, b: 224, a: 1.0 }, Color { r: 140, g: 145, b: 153, a: 1.0 }];
            for ([x, y, width, height], background) in strips.into_iter().zip(colors) {
                let mut props = ResolvedProps::default();
                props.background = Some(background);
                let mut strip = BoxNode::new(BoxKind::Block, None, props);
                (strip.x, strip.y, strip.width, strip.height) = (x, y, width, height);
                root.children.push(strip);
            }
        }
    }
    Some(BoxTree { root })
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

    #[test]
    fn nested_framesets_expose_independent_resizable_tracks_and_noresize() {
        let doc = donnatella_html::parse("<frameset cols='100,*'><frame noresize><frameset rows='*,*'><frame><frame></frameset></frameset>");
        let (slots, dividers) = frame_layout(&doc, 500.0, 300.0, &HashMap::new()).unwrap();
        assert_eq!(slots.len(), 3);
        assert_eq!(dividers.len(), 2);
        assert!(!dividers.iter().find(|d| d.axis == DividerAxis::Columns).unwrap().resizable);
        let nested = dividers.iter().find(|d| d.axis == DividerAxis::Rows).unwrap();
        assert!(nested.resizable);
        assert_eq!(nested.container, [100.0, 0.0, 400.0, 300.0]);
    }

    #[test]
    fn nested_noresize_propagates_only_to_shared_frameset_edges() {
        for (axis_name, axis, cross_axis) in [
            ("cols", DividerAxis::Columns, "rows"),
            ("rows", DividerAxis::Rows, "cols"),
        ] {
            for nested_first in [true, false] {
                for (inner_axis, locked_touches_divider, outer_resizes) in [
                    (axis_name, false, true),
                    (axis_name, true, false),
                    (cross_axis, false, false),
                ] {
                    let lock = "<frame noresize='noresize' />";
                    let free = "<frame />";
                    let lock_first = if nested_first { !locked_touches_divider } else { locked_touches_divider };
                    let (first, second) = if lock_first { (lock, free) } else { (free, lock) };
                    let nested = format!("<frameset id='inner' {inner_axis}='*,100'>{first}{second}</frameset>");
                    let (before, after) = if nested_first { (nested.as_str(), free) } else { (free, nested.as_str()) };
                    let markup = format!("<frameset id='outer' {axis_name}='*,*' frameborder='0'>
                        {before}{after}</frameset>");
                    let documents = [
                        donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4),
                        donnatella_xml::parse(&format!(
                            "<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>"
                        )).unwrap(),
                    ];
                    for doc in documents {
                        let (_, dividers) = frame_layout(&doc, 600.0, 400.0, &HashMap::new()).unwrap();
                        assert_eq!(dividers.len(), 2);
                        let divider = |id| {
                            let node = doc.get_element_by_id(id).unwrap();
                            dividers.iter().find(|divider| divider.frameset == node).unwrap()
                        };
                        let outer = divider("outer");
                        assert_eq!(outer.axis, axis);
                        assert_eq!(outer.resizable, outer_resizes,
                            "{axis_name} {inner_axis} {nested_first} {locked_touches_divider}");
                        assert!(!divider("inner").resizable);
                        assert!(dividers.iter().all(|divider| divider.border_segments.is_empty()));
                    }
                }
            }
        }
    }

    #[test]
    fn divider_resize_preserves_other_tracks_and_updates_nested_geometry() {
        let doc = donnatella_html::parse("<frameset cols='100,25%,*'><frame><frameset rows='*,*'><frame><frame></frameset><frame></frameset>");
        let (_, dividers) = frame_layout(&doc, 800.0, 600.0, &HashMap::new()).unwrap();
        let (frameset, axis, boundary) = dividers.iter().find(|d| d.axis == DividerAxis::Columns)
            .map(|d| (d.frameset, d.axis, d.boundary)).unwrap();
        let mut state = FrameState { generation: 9, presented: 9, dividers, ..Default::default() };
        let drag = DividerDrag { frameset, axis, boundary, pointer_offset: 0.0, generation: 9 };
        assert!(state.resize_divider(drag, 180.0));
        let (slots, _) = frame_layout(&doc, 800.0, 600.0, &state.track_overrides).unwrap();
        let bounds: Vec<_> = slots.iter().map(|slot| slot.bounds).collect();
        assert_eq!(bounds, [
            [0.0, 0.0, 180.0, 600.0],
            [180.0, 0.0, 120.0, 300.0],
            [180.0, 300.0, 120.0, 300.0],
            [300.0, 0.0, 500.0, 600.0],
        ]);
    }

    #[test]
    fn divider_moves_only_its_adjacent_tracks_between_noresize_frames() {
        for (attribute, axis, dimension) in [
            ("cols", DividerAxis::Columns, 2),
            ("rows", DividerAxis::Rows, 3),
        ] {
            let markup = format!("<frameset {attribute}='100,*,*,300'>
                <frame noresize='noresize'/><frame/><frame/><frame noresize='noresize'/></frameset>");
            let documents = [
                donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4),
                donnatella_xml::parse(&format!(
                    "<html xmlns='http://www.w3.org/1999/xhtml'>{markup}</html>"
                )).unwrap(),
            ];
            for doc in documents {
                let (_, dividers) = frame_layout(&doc, 800.0, 800.0, &HashMap::new()).unwrap();
                let set = dividers[0].frameset;
                let mut state = FrameState { generation: 1, dividers, ..Default::default() };
                let drag = DividerDrag {
                    frameset: set, axis, boundary: 2, pointer_offset: 2.0, generation: 1,
                };
                assert!(!state.resize_divider(DividerDrag { boundary: 1, ..drag }, 150.0));
                assert!(!state.resize_divider(DividerDrag { boundary: 3, ..drag }, 550.0));
                for (pointer, expected) in [
                    (302.0, [100.0, 200.0, 200.0, 300.0]),
                    (362.0, [100.0, 260.0, 140.0, 300.0]),
                    (10.0, [100.0, 8.0, 392.0, 300.0]),
                    (750.0, [100.0, 392.0, 8.0, 300.0]),
                    (362.0, [100.0, 260.0, 140.0, 300.0]),
                ] {
                    assert!(state.resize_divider(drag, pointer));
                    let (slots, dividers) = frame_layout(&doc, 800.0, 800.0, &state.track_overrides).unwrap();
                    let sizes: Vec<_> = slots.iter().map(|slot| slot.bounds[dimension]).collect();
                    assert_eq!(sizes, expected, "{attribute} at {pointer}");
                    state.dividers = dividers;
                }
            }
        }
    }

    #[test]
    fn frameborder_requests_are_inherited_and_shared_separators_are_unioned() {
        let hidden = donnatella_html::parse("<frameset cols='*,*'><frame frameborder='0'><frame frameborder='0'></frameset>");
        let (_, dividers) = frame_layout(&hidden, 400.0, 300.0, &HashMap::new()).unwrap();
        assert!(dividers[0].border_segments.is_empty());

        let one_side = donnatella_html::parse("<frameset cols='*,*'><frame frameborder='0'><frame></frameset>");
        let (_, dividers) = frame_layout(&one_side, 400.0, 300.0, &HashMap::new()).unwrap();
        assert_eq!(dividers[0].border_segments.len(), 1);

        let nested = donnatella_html::parse("<frameset cols='*,*'><frame frameborder='0'><frameset rows='*,*'><frame frameborder='1'><frame frameborder='0'></frameset></frameset>");
        let (_, dividers) = frame_layout(&nested, 400.0, 300.0, &HashMap::new()).unwrap();
        let outer = dividers.iter().find(|divider| divider.axis == DividerAxis::Columns).unwrap();
        assert_eq!(outer.border_segments.len(), 1);
        assert_eq!(outer.border_segments[0][1], 0.0);
        assert!((outer.border_segments[0][3] - 150.0).abs() < 0.001);
        let inner = dividers.iter().find(|divider| divider.axis == DividerAxis::Rows).unwrap();
        assert_eq!(inner.border_segments.len(), 1);

        for (set_border, child_border, visible) in [("0", "1", false), ("1", "0", true)] {
            let source = format!("<frameset cols='*,*' frameborder='{set_border}'><frame frameborder='{child_border}'><frame frameborder='{child_border}'></frameset>");
            let doc = donnatella_html::parse(&source);
            let (_, dividers) = frame_layout(&doc, 400.0, 300.0, &HashMap::new()).unwrap();
            assert_eq!(!dividers[0].border_segments.is_empty(), visible, "{source}");
        }
        let nested_override = donnatella_html::parse("<frameset cols='*,*' frameborder='1'><frame><frameset rows='*,*' frameborder='0'><frame><frame></frameset></frameset>");
        let (_, dividers) = frame_layout(&nested_override, 400.0, 300.0, &HashMap::new()).unwrap();
        assert!(!dividers.iter().find(|d| d.axis == DividerAxis::Columns).unwrap().border_segments.is_empty());
        assert!(!dividers.iter().find(|d| d.axis == DividerAxis::Rows).unwrap().border_segments.is_empty());
        let outer_override = donnatella_html::parse("<frameset cols='*,*' frameborder='0'><frame><frameset rows='*,*' frameborder='1'><frame><frame></frameset></frameset>");
        let (_, dividers) = frame_layout(&outer_override, 400.0, 300.0, &HashMap::new()).unwrap();
        assert!(dividers.iter().all(|divider| divider.border_segments.is_empty()));
    }
}

/// A frameset's nested sets do not create browsing contexts: every frame
/// element here has the frameset document as its parent context.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target { Frame(NodeId), Top, New(Option<String>) }

pub(crate) fn slot_name(doc: &Document, node: NodeId) -> Option<String> {
    if doc.is_frame_element(node) {
        doc.frame_target_name(node).filter(|name| !name.is_empty()).map(str::to_owned)
    } else {
        doc.get_attribute(node, "name").map(str::to_owned)
    }
}

pub(crate) fn refresh_frame_slot_names(doc: &Document, slots: &mut [FrameSlot], content: &mut [FrameContent]) {
    for slot in slots.iter_mut().chain(content.iter_mut().map(|frame| &mut frame.slot)) {
        if doc.is_frame_element(slot.node) {
            slot.name = slot_name(doc, slot.node);
        }
    }
}

pub(crate) fn target(slots: &[FrameSlot], current: NodeId, name: Option<&str>) -> Target {
    target_from(name, Target::Frame(current), |name| named_slot(slots, name))
}

pub(crate) fn top_level_target(slots: &[FrameSlot], name: Option<&str>) -> Target {
    target_from(name, Target::Top, |name| named_slot(slots, name))
}

fn named_slot(slots: &[FrameSlot], name: &str) -> Option<NodeId> {
    slots.iter().find(|slot| slot.name.as_deref() == Some(name)).map(|slot| slot.node)
}

fn target_from(name: Option<&str>, current: Target, named: impl FnOnce(&str) -> Option<NodeId>) -> Target {
    let Some(name) = name.filter(|name| !name.is_empty()) else { return current };
    if name.eq_ignore_ascii_case("_self") { return current; }
    if name.eq_ignore_ascii_case("_parent") || name.eq_ignore_ascii_case("_top") { return Target::Top; }
    if name.eq_ignore_ascii_case("_blank") { return Target::New(None); }
    named(name).map_or_else(|| Target::New(Some(name.to_owned())), Target::Frame)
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

    #[test]
    fn frame_name_routes_before_repaint_and_skips_a_replaced_connection() {
        let mut doc = donnatella_html::parse("<frameset><frame id='frame' name='original'></frameset>");
        let node = doc.get_element_by_id("frame").unwrap();
        let slots = frame_slots(&doc, 500.0, 100.0).unwrap();
        let mut state = FrameState::default();
        state.update_inline_sources(&doc, &slots);
        state.slots = slots;

        assert!(doc.set_frame_target_name(node, "renamed".into()));
        state.update_frame_names(&doc.take_frame_name_changes());
        assert_eq!(top_level_target(&state.slots, Some("renamed")), Target::Frame(node));
        assert_eq!(top_level_target(&state.slots, Some("original")), Target::New(Some("original".into())));

        let parent = doc.parent(node).unwrap();
        doc.detach(node);
        doc.append_child(parent, node);
        state.update_frame_names(&doc.take_frame_name_changes());
        assert_eq!(top_level_target(&state.slots, Some("original")), Target::New(Some("original".into())));
        assert_eq!(top_level_target(&state.slots, Some("renamed")), Target::New(Some("renamed".into())));
    }
}

/// Child document and geometry retained for hit testing in its own viewport.
pub(crate) struct FrameContent {
    pub slot: FrameSlot,
    pub base_url: String,
    pub security_url: String,
    pub document: Document,
    pub tree: donnatella_layout::BoxTree,
    pub image: donnatella_render::Image,
    pub paint: crate::embedded::ChildPaint,
    pub offset: [f64; 2],
    pub scrolling: bool,
    pub scrollbars_always: bool,
    pub targets: Vec<ChildFocusTarget>,
    pub forms: FormState,
    pub source: Arc<str>,
    pub document_token: Arc<()>,
    pub scripted: bool,
    pub revision: u64,
    pub history_entry: Option<crate::child_history::Entry>,
    pub initiator: Option<donnatella_js::NavigationInitiator>,
    pub nested: HashMap<NodeId, crate::embedded::EmbeddedDocument>,
    pub(crate) nested_fragments: BTreeMap<Vec<NodeId>, NestedFragment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NestedFragment {
    pub(crate) path: Vec<NodeId>,
    pub(crate) url: String,
    pub(crate) sources: Vec<crate::embedded::NestedSource>,
    pub(crate) preview_ids: Vec<u64>,
    pub(crate) activates_declaration: bool,
}

/// Visible fragments of a sequentially focusable child element.
#[derive(Clone)]
pub(crate) struct ChildFocusTarget {
    pub(crate) node: NodeId,
    pub(crate) rects: Vec<crate::link_focus::Rect>,
}

#[derive(Clone)]
pub(crate) enum FrameTabTarget {
    Direct { node: NodeId, rect: crate::link_focus::Rect },
    NestedFocus { path: Vec<crate::embedded::LiveHop>, node: NodeId, rect: crate::link_focus::Rect },
}

pub(crate) fn form_control(doc: &Document, node: NodeId) -> bool {
    ["input", "textarea", "button"].into_iter().any(|tag| doc.is_html_element(node, tag))
        || doc.is_html_element(node, "select")
}

fn form_control_enabled(doc: &Document, node: NodeId) -> bool {
    let kind = input_type(doc, node);
    form_control(doc, node)
        && !is_disabled(doc, node)
        && (text_like(doc, node) || is_submit_button(doc, node)
            || doc.is_html_element(node, "button")
            || doc.is_html_element(node, "select")
            || doc.temporal_input_kind(node).is_some()
            || doc.is_html_element(node, "input") && matches!(kind.as_str(), "checkbox" | "radio" | "reset" | "file" | "range" | "color"))
}

fn control_boxes(doc: &Document, root: &donnatella_layout::BoxNode, bounds: &mut HashMap<NodeId, Vec<crate::link_focus::Rect>>) {
    if root.table_cell_fully_collapsed {
        return;
    }
    if root.width > 0.0 && root.height > 0.0
        && root.props.visibility == donnatella_layout::Visibility::Visible
    {
        use donnatella_layout::BoxKind;
        if let Some(node) = root.element.filter(|&node| {
            let control_box = root.kind == BoxKind::Replaced
                || matches!(root.kind, BoxKind::Block | BoxKind::InlineBlock)
                    && doc.is_input_type(node, "file");
            control_box && form_control_enabled(doc, node)
        }) {
            bounds.insert(node, vec![(root.x, root.y, root.width, root.height)]);
        }
    }
    for child in &root.children {
        control_boxes(doc, child, bounds);
    }
}

pub(crate) fn child_focus_targets(doc: &Document, tree: &donnatella_layout::BoxTree) -> Vec<ChildFocusTarget> {
    let mut bounds = crate::link_focus::fragments(doc, &tree.root);
    control_boxes(doc, &tree.root, &mut bounds);
    for image in doc.get_elements_by_tag_name("*") {
        if !crate::image_map::has_map(doc, image) || !crate::image_map::allows_focus(doc, image) { continue; }
        let Some(image_box) = crate::image_map::image_box(doc, &tree.root, image) else { continue };
        let rect = crate::image_rect(image_box);
        for area in crate::image_map::links(doc, image) {
            if !crate::image_map::allows_focus(doc, area) { continue; }
            if let Some(bounds_rect) = crate::image_map::focus_bounds(doc, area, rect) {
                bounds.entry(area).or_insert_with(|| vec![bounds_rect]);
            }
        }
    }
    let mut links: Vec<_> = doc.get_elements_by_tag_name("*").into_iter().filter_map(|node| {
        let rects = bounds.remove(&node)?;
        if !crate::image_map::allows_focus(doc, node) || !doc.dialog_allows_interaction(node) {
            return None;
        }
        let index = doc.get_attribute(node, "tabindex")
            .and_then(|value| value.trim().parse::<i32>().ok()).unwrap_or(0);
        (index >= 0).then_some((index, ChildFocusTarget { node, rects }))
    }).collect();
    links.sort_by_key(|&(index, _)| (index == 0, index));
    links.into_iter().map(|(_, link)| link).collect()
}

/// The element selected in one child. Repaints may recreate the child DOM,
/// so check the document, base and href again before reusing the selection.
struct ChildElementFocus {
    frame: NodeId,
    node: NodeId,
    url: Option<String>,
    base_url: String,
    source: Arc<str>,
    href: Option<String>,
}

/// Source attributes that identify a child across paints of its parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InlineSource {
    FrameUrl(Option<String>, u64),
    IframeUrl(Option<String>, u64),
    IframeSrcdoc(String, u64),
    Embed(u64),
    Object {
        data: Option<String>,
        media_type: Option<String>,
        codebase: Option<String>,
    },
}

impl InlineSource {
    pub(crate) fn read(doc: &Document, node: NodeId) -> Option<Self> {
        let attr = |name| doc.get_attribute(node, name).map(str::to_owned);
        if doc.is_html_element(node, "iframe") {
            let connection = doc.iframe_connection_epoch(node);
            Some(attr("srcdoc").map_or_else(
                || Self::IframeUrl(attr("src"), connection),
                |srcdoc| Self::IframeSrcdoc(srcdoc, connection),
            ))
        } else if doc.is_html_element(node, "frame") {
            Some(Self::FrameUrl(attr("src"), doc.frame_connection_epoch(node)))
        } else if doc.is_html_element(node, "object") && !doc.legacy_object_has_classid(node) {
            Some(Self::Object {
                data: attr("data"),
                media_type: attr("type"),
                codebase: doc.legacy_object_codebase(node).map(str::to_owned),
            })
        } else if doc.is_html_element(node, "embed") {
            Some(Self::Embed(doc.embed_resource_revision(node)))
        } else {
            None
        }
    }

    pub(crate) fn matches(&self, doc: &Document, node: NodeId) -> bool {
        if node as usize >= doc.node_count() || !doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
            || doc.in_dormant_object_declaration(node)
        {
            return false;
        }
        let attr = |name| doc.get_attribute(node, name);
        match self {
            Self::FrameUrl(src, connection) => doc.is_html_element(node, "frame")
                && *connection == doc.frame_connection_epoch(node)
                && src.as_deref() == attr("src"),
            Self::IframeUrl(src, connection) => doc.is_html_element(node, "iframe")
                && *connection == doc.iframe_connection_epoch(node)
                && attr("srcdoc").is_none() && src.as_deref() == attr("src"),
            Self::IframeSrcdoc(srcdoc, connection) => doc.is_html_element(node, "iframe")
                && *connection == doc.iframe_connection_epoch(node)
                && Some(srcdoc.as_str()) == attr("srcdoc"),
            Self::Embed(revision) => doc.is_html_element(node, "embed")
                && *revision == doc.embed_resource_revision(node),
            Self::Object { data, media_type, codebase } => doc.is_html_element(node, "object")
                && !doc.legacy_object_has_classid(node)
                && data.as_deref() == attr("data") && media_type.as_deref() == attr("type")
                && codebase.as_deref() == doc.legacy_object_codebase(node),
        }
    }
}

/// Identity of a rendered child across reparses of its parent.
/// Changes to the target's source, type or sandbox invalidate its responses.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct InlineTarget {
    path: NodePath,
    kind: &'static str,
    connection_revision: u64,
    attributes: [Option<String>; 7],
    codebase: Option<String>,
}

impl InlineTarget {
    pub(crate) fn from_document(doc: &Document, node: NodeId) -> Option<Self> {
        if doc.in_dormant_object_declaration(node) || doc.legacy_object_has_classid(node) { return None; }
        let kind = ["frame", "iframe", "object", "embed"].into_iter().find(|name| doc.is_html_element(node, name))?;
        let attributes = ["name", "id", "src", "srcdoc", "data", "type", "sandbox"]
            .map(|attr| doc.get_attribute(node, attr).map(str::to_owned));
        Some(Self {
            path: node_path(doc, node),
            kind,
            connection_revision: if kind == "embed" {
                doc.embed_resource_revision(node)
            } else {
                doc.frame_connection_epoch(node)
            },
            attributes,
            codebase: doc.legacy_object_codebase(node).map(str::to_owned),
        })
    }

    pub(crate) fn resolve(&self, doc: &Document) -> Option<NodeId> {
        let node = path_to_node(doc, &self.path)?;
        (Self::from_document(doc, node).as_ref() == Some(self)).then_some(node)
    }

    pub(crate) fn is_object(&self) -> bool {
        self.kind == "object"
    }

    fn same_iframe_name_source(&self, doc: &Document, node: NodeId) -> bool {
        self.kind == "iframe" && self.connection_revision == doc.frame_connection_epoch(node)
            && self.attributes[0].as_deref() == doc.get_attribute(node, "name")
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
        // An iframe can be a navigation target before its first paint or with
        // no layout box. A frame registered from the live DOM remains current.
        self.targets.retain(|&node, target| target.kind == "iframe" && target.resolve(doc) == Some(node));
        self.targets.extend(slots.iter().filter_map(|slot| {
            Some((slot.node, InlineTarget::from_document(doc, slot.node)?))
        }));
        self.pending.retain(|node, (_, target)| self.targets.get(node) == Some(target));
        self.responses.retain(|target, _| target.resolve(doc).is_some());
    }

    pub(crate) fn target(&self, node: NodeId) -> Option<&InlineTarget> {
        self.targets.get(&node)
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

    fn cancel_pending(&mut self, node: NodeId) {
        self.pending.remove(&node);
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
    pub inline_sources: HashMap<NodeId, InlineSource>,
    pub inline_posts: InlinePosts,
    pub scene: Option<crate::frame_scroll::Scene>,
    pub progress_animation: Option<crate::progress_animation::Animation>,
    pub dividers: Vec<FrameDivider>,
    pub track_overrides: HashMap<NodeId, TrackOverride>,
    pub presented: u64,
    presented_documents: HashMap<NodeId, Arc<()>>,
    pub reset_on_render: HashSet<NodeId>,
    pub child_epochs: HashMap<NodeId, u64>,
    focused_element: Option<ChildElementFocus>,
    pending_fragments: HashMap<NodeId, PendingFragment>,
    pending_reloads: HashMap<NodeId, Arc<()>>,
    pub history: crate::child_history::Histories,
    rendered_history: HashMap<NodeId, (Arc<()>, crate::child_history::Commit)>,
}

pub(crate) struct PendingFragment {
    pub token: Arc<()>,
    pub url: String,
    pub update: crate::child_history::Update,
}

/// The child document receiving viewport keys in a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    Frameset(NodeId),
    Inline(NodeId),
}

impl Focus {
    pub(crate) fn matches_document(self, doc: &Document) -> bool {
        let node = self.node();
        if node as usize >= doc.node_count() {
            return false;
        }
        match self {
            Self::Frameset(_) => doc.is_html_element(node, "frame"),
            Self::Inline(_) => ["iframe", "object", "embed"].iter().any(|tag| doc.is_html_element(node, tag)),
        }
    }

    pub(crate) fn node(self) -> NodeId {
        match self {
            Self::Frameset(node) | Self::Inline(node) => node,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FrameLink {
    pub(crate) target: Target,
    pub(crate) url: String,
    pub(crate) download: Option<crate::downloads::Request>,
}

/// A hyperlink activation inside a child frame. Coordinates are in the
/// enclosing viewport; the hit test runs in child viewport coordinates.
pub(crate) fn link_at(slots: &[FrameSlot], contents: &[FrameContent], x: f64, y: f64) -> Option<FrameLink> {
    let content = contents.iter().find(|frame| {
        frame.contains(x, y)
    })?;
    content.link_at(slots, x, y)
}

pub(crate) fn link_at_click(slots: &[FrameSlot], contents: &[FrameContent], x: f64, y: f64) -> Option<FrameLink> {
    let content = contents.iter().find(|frame| frame.contains(x, y))?;
    content.link_at_click(slots, x, y)
}

impl FrameState {
    pub(crate) fn resize_divider(&mut self, drag: DividerDrag, coordinate: f64) -> bool {
        if self.generation != drag.generation {
            return false;
        }
        let Some(divider) = self.dividers.iter().find(|divider| {
            divider.frameset == drag.frameset && divider.axis == drag.axis
                && divider.boundary == drag.boundary && divider.resizable
        }) else { return false };
        let axis = match drag.axis { DividerAxis::Columns => 0, DividerAxis::Rows => 1 };
        let boundary = drag.boundary;
        if boundary == 0 || boundary >= divider.track_sizes.len() {
            return false;
        }
        let mut resized = divider.track_sizes.clone();
        let previous = boundary - 1;
        let pair_start = divider.container[axis] + resized[..previous].iter().sum::<f64>();
        let pair_size = resized[previous] + resized[boundary];
        // Keep the other boundaries fixed, including distant noresize
        // frames. Clamp the dragged divider within its immediate neighbors.
        const MIN_TRACK_SIZE: f64 = 8.0;
        if pair_size < 2.0 * MIN_TRACK_SIZE {
            return false;
        }
        let before = (coordinate - drag.pointer_offset - pair_start)
            .clamp(MIN_TRACK_SIZE, pair_size - MIN_TRACK_SIZE);
        resized[previous] = before;
        resized[boundary] = pair_size - before;
        let override_entry = self.track_overrides.entry(drag.frameset).or_default();
        if drag.axis == DividerAxis::Columns { override_entry.columns = Some(resized); }
        else { override_entry.rows = Some(resized); }
        true
    }

    /// Resolve form destinations from connected browsing contexts. Iframes
    /// can receive a submission before their first render supplies a slot.
    pub(crate) fn form_target(&mut self, doc: &Document, name: Option<&str>) -> Target {
        let target = target_from(name, Target::Top, |name| {
            doc.get_elements_by_tag_name("*").into_iter().find(|&node| {
                if doc.is_html_element(node, "iframe") {
                    // FrameNames updates rendered slots even when a child’s
                    // Window.name has not reached the parent DOM snapshot.
                    let live_slot = self.inline_posts.target(node)
                        .filter(|target| target.same_iframe_name_source(doc, node))
                        .and_then(|_| self.slots.iter().find(|slot| slot.node == node));
                    let frame_name = live_slot.map_or_else(|| doc.frame_target_name(node), |slot| slot.name.as_deref());
                    return frame_name == Some(name)
                        && !doc.in_dormant_object_declaration(node)
                        && !std::iter::successors(doc.parent(node), |&node| doc.parent(node))
                            .any(|ancestor| doc.is_html_element(ancestor, "object") && self.child(ancestor).is_some());
                }
                doc.get_attribute(node, "name") == Some(name)
                    && self.inline_posts.target(node).is_some_and(|target| target.resolve(doc) == Some(node))
            })
        });
        if let Target::Frame(node) = target {
            if doc.is_html_element(node, "iframe") {
                if let Some(source) = InlineSource::read(doc, node) {
                    if self.inline_sources.get(&node) != Some(&source) {
                        self.urls.remove(&node);
                        self.inline_sources.insert(node, source);
                    }
                }
                if let Some(identity) = InlineTarget::from_document(doc, node) {
                    if !self.inline_posts.target(node).is_some_and(|target| target.same_iframe_name_source(doc, node)) {
                        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.node == node) {
                            slot.name = doc.frame_target_name(node).map(str::to_owned);
                        }
                    }
                    self.inline_posts.targets.insert(node, identity);
                }
            }
        }
        target
    }

    pub(crate) fn update_inline_sources(&mut self, doc: &Document, slots: &[FrameSlot]) {
        let mut next = slots.iter().filter_map(|slot| {
            Some((slot.node, InlineSource::read(doc, slot.node)?))
        }).collect::<HashMap<_, _>>();
        for (&node, source) in &self.inline_sources {
            if matches!(source, InlineSource::IframeUrl(_, _) | InlineSource::IframeSrcdoc(_, _)) && source.matches(doc, node) {
                next.entry(node).or_insert_with(|| source.clone());
            }
        }
        self.urls.retain(|node, _| next.get(node).is_some_and(|source| self.inline_sources.get(node) == Some(source)));
        if let Some(focus) = &self.focused_element {
            if self.inline_sources.get(&focus.frame) != next.get(&focus.frame) {
                self.clear_element_focus();
            }
        }
        self.inline_sources = next;
    }

    pub(crate) fn update_frame_names(&mut self, names: &BTreeMap<NodeId, (u64, Option<String>)>) {
        for slot in self.slots.iter_mut().chain(self.content.iter_mut().map(|frame| &mut frame.slot)) {
            let Some((connection, name)) = names.get(&slot.node) else { continue };
            let old_connection = match self.inline_sources.get(&slot.node) {
                Some(InlineSource::FrameUrl(_, epoch) | InlineSource::IframeUrl(_, epoch)
                    | InlineSource::IframeSrcdoc(_, epoch)) => epoch,
                _ => continue,
            };
            slot.name = if old_connection == connection { name.clone() } else { None };
        }
    }

    /// A fragment stays in the current document and uses the retained render
    /// scene. Defer until that scene is presented if the parent is resizing.
    pub(crate) fn queue_fragment(&mut self, node: NodeId, url: &str, update: crate::child_history::Update) -> bool {
        let Some(frame) = self.child(node) else { return false };
        if !matches!(update, crate::child_history::Update::Traverse(_))
            && (!url.contains('#') || !frame.document.url.as_deref().is_some_and(|current| crate::fragment::same_document(current, url)))
        {
            return false;
        }
        let token = frame.document_token.clone();
        self.inline_posts.cancel_pending(node);
        self.pending_reloads.remove(&node);
        self.pending_fragments.insert(node, PendingFragment { token, url: url.to_owned(), update });
        true
    }

    pub(crate) fn take_fragments(&mut self) -> HashMap<NodeId, PendingFragment> {
        if self.presented != self.generation {
            return HashMap::new();
        }
        std::mem::take(&mut self.pending_fragments)
    }

    pub(crate) fn install_fragment(&mut self, node: NodeId, document: Document, paint: FormPaint) {
        let url = document.url.clone();
        let base = crate::embedded::document_base_url(&document);
        if let Some(focus) = self.focused_element.as_mut().filter(|focus| focus.frame == node) {
            focus.url = url;
            focus.base_url = base.clone();
        }
        if let Some(frame) = self.child_mut(node) {
            frame.base_url = base;
            frame.document = document;
            frame.install_form_paint(paint);
        }
    }

    pub(crate) fn publish_history(&mut self, children: &[FrameContent]) {
        for (node, token, change) in self.history.publish(&self.inline_posts, children) {
            self.rendered_history.insert(node, (token, change));
        }
        self.rendered_history.retain(|node, (token, _)| children.iter()
            .any(|frame| frame.slot.node == *node && Arc::ptr_eq(&frame.document_token, token)));
    }

    pub(crate) fn take_rendered_history(&mut self) -> HashMap<NodeId, (Arc<()>, crate::child_history::Commit)> {
        if self.presented != self.generation { return HashMap::new(); }
        std::mem::take(&mut self.rendered_history)
    }

    pub(crate) fn apply_history_edits(&mut self, node: NodeId, edits: Vec<crate::child_history::ScriptEdit>) {
        let Some(url) = edits.last().map(|(edit, _)| edit.url.clone()) else { return };
        for edit in edits { self.history.edit(node, edit); }
        let Some(frame) = self.child_mut(node) else { return };
        frame.document.set_url_without_fragment_target(Some(url.clone()));
        frame.base_url = crate::embedded::document_base_url(&frame.document);
        let base = frame.base_url.clone();
        if let Some(focus) = self.focused_element.as_mut().filter(|focus| focus.frame == node) {
            focus.url = Some(url);
            focus.base_url = base;
        }
    }

    pub(crate) fn navigate_get(
        &mut self, node: NodeId, url: String, update: crate::child_history::Update,
        initiator: Option<donnatella_js::NavigationInitiator>,
    ) {
        self.inline_posts.clear_frame(node);
        self.history.begin_document(node, update, None, initiator);
        self.reset_scroll(node);
        self.urls.insert(node, url);
    }

    pub(crate) fn restart_inline_object(&mut self, doc: &Document, node: NodeId) -> u64 {
        self.inline_posts.clear_frame(node);
        // Hidden objects can keep a receipt after losing their rendered slot.
        if let Some(target) = InlineTarget::from_document(doc, node) {
            self.inline_posts.responses.remove(&target);
        }
        self.history.forget_document(node);
        self.urls.remove(&node);
        self.presented_documents.remove(&node);
        self.rendered_history.remove(&node);
        self.reset_scroll(node);
        self.child_epochs[&node]
    }

    fn retained_srcdoc(&self, node: NodeId, token: &Arc<()>) -> Option<crate::child_history::Entry> {
        if !self.has_child_document(node, token) { return None; }
        let (_, entry, _) = self.history.traversal(node, 0)?;
        entry.is_srcdoc().then_some(entry)
    }

    /// A declarative refresh replaces the current entry with the inline response.
    pub(crate) fn replace_srcdoc(&mut self, node: NodeId, token: &Arc<()>, url: &str) -> bool {
        let Some(entry) = self.retained_srcdoc(node, token).filter(|entry| entry.url == url) else { return false };
        self.inline_posts.clear_frame(node);
        self.history.begin_document(node, crate::child_history::Update::Replace, Some(entry), None);
        self.reset_scroll(node);
        self.urls.remove(&node);
        true
    }

    /// Scripted reload recreates the document from its inline response and keeps its history state.
    pub(crate) fn reload_srcdoc(&mut self, node: NodeId, token: &Arc<()>) -> bool {
        let Some(entry) = self.retained_srcdoc(node, token) else { return false };
        self.commit_reload(node, entry);
        true
    }

    pub(crate) fn restore_history(&mut self, node: NodeId, entry: crate::child_history::Entry, position: usize) {
        self.inline_posts.clear_frame(node);
        self.history.begin_document(node, crate::child_history::Update::Traverse(position), Some(entry), None);
        self.reset_scroll(node);
        self.urls.remove(&node);
    }

    pub(crate) fn start_reload(&mut self, node: NodeId) -> Arc<()> {
        self.inline_posts.cancel_pending(node);
        self.pending_fragments.remove(&node);
        let ticket = Arc::new(());
        self.pending_reloads.insert(node, ticket.clone());
        ticket
    }

    pub(crate) fn finish_reload(&mut self, node: NodeId, ticket: &Arc<()>) -> bool {
        if self.pending_reloads.get(&node).is_none_or(|pending| !Arc::ptr_eq(pending, ticket)) {
            return false;
        }
        self.pending_reloads.remove(&node);
        true
    }

    pub(crate) fn commit_reload(&mut self, node: NodeId, mut entry: crate::child_history::Entry) {
        if let Some(frame) = self.presented_child(node) {
            entry.viewport_offset = Some(frame.offset);
            entry.element_scroll = Some(frame.history_regions());
        }
        self.inline_posts.clear_frame(node);
        self.history.begin_document(node, crate::child_history::Update::Reload, Some(entry), None);
        self.reset_scroll(node);
        self.urls.remove(&node);
    }

    pub(crate) fn start_post(&mut self, node: NodeId) -> Option<(u64, bool)> {
        let receipt = self.inline_posts.start(node)?;
        self.pending_reloads.remove(&node);
        Some(receipt)
    }

    fn presented_child(&self, node: NodeId) -> Option<&FrameContent> {
        self.child(node).filter(|frame| self.child_was_presented(frame))
    }

    pub(crate) fn save_presented_scroll(&mut self, node: NodeId) {
        if let Some((offset, regions)) = self.presented_child(node).map(|frame| (frame.offset, frame.history_regions())) {
            self.history.save_viewport_offset(node, Some(offset));
            self.history.save_element_scroll(node, regions);
        }
    }

    pub(crate) fn reset_scroll(&mut self, node: NodeId) {
        self.save_presented_scroll(node);
        *self.child_epochs.entry(node).or_default() += 1;
        self.reset_on_render.insert(node);
        self.pending_fragments.remove(&node);
        self.pending_reloads.remove(&node);
        if self.focused_element.as_ref().is_some_and(|focus| focus.frame == node) {
            self.clear_element_focus();
        }
    }

    pub(crate) fn clear_element_focus(&mut self) {
        self.focused_element = None;
    }

    pub(crate) fn child(&self, node: NodeId) -> Option<&FrameContent> {
        self.content.iter().find(|frame| frame.slot.node == node)
    }

    fn selected_node(&self, frame: &FrameContent) -> Option<NodeId> {
        let focus = self.focused_element.as_ref()?;
        (focus.frame == frame.slot.node && focus.url == frame.document.url
            && focus.base_url == frame.base_url && focus.source == frame.source
            && frame.document.get_attribute(focus.node, "href") == focus.href.as_deref())
            .then_some(focus.node)
    }

    fn focused_child_target<'a>(&self, frame: &'a FrameContent) -> Option<&'a ChildFocusTarget> {
        let node = self.selected_node(frame)?;
        frame.targets.iter().find(|target| target.node == node)
    }

    #[cfg(test)]
    pub(crate) fn advance_element_focus(&mut self, node: NodeId, backward: bool) -> Option<crate::link_focus::Rect> {
        let frame = self.child(node)?;
        let current = self.focused_child_target(frame)
            .and_then(|focus| frame.targets.iter().position(|link| link.node == focus.node));
        let index = match (current, backward) {
            (Some(index), true) => index.checked_sub(1)?,
            (Some(index), false) => index + 1,
            (None, true) => frame.targets.len().checked_sub(1)?,
            (None, false) => 0,
        };
        let link = frame.targets.get(index)?;
        let rect = *link.rects.first()?;
        self.select_element(node, link.node);
        Some(rect)
    }

    pub(crate) fn select_element(&mut self, frame: NodeId, node: NodeId) {
        let Some(child) = self.child(frame) else { return };
        self.focused_element = Some(ChildElementFocus {
            frame,
            node,
            url: child.document.url.clone(),
            base_url: child.base_url.clone(),
            source: child.source.clone(),
            href: child.document.get_attribute(node, "href").map(str::to_owned),
        });
    }

    pub(crate) fn focused_node(&self, frame: NodeId) -> Option<NodeId> {
        self.selected_node(self.child(frame)?)
    }

    pub(crate) fn focused_control(&self, frame: NodeId) -> Option<NodeId> {
        let child = self.child(frame)?;
        let selected = self.selected_node(child)?;
        form_control_enabled(&child.document, selected).then_some(selected)
    }

    pub(crate) fn child_mut(&mut self, node: NodeId) -> Option<&mut FrameContent> {
        self.content.iter_mut().find(|frame| frame.slot.node == node)
    }

    pub(crate) fn present(&mut self, generation: u64) {
        self.presented = generation;
        self.presented_documents = self.content.iter()
            .map(|frame| (frame.slot.node, frame.document_token.clone()))
            .collect();
    }

    /// An ordinary repaint keeps the displayed document valid for an action.
    /// A published replacement must wait until the new pixels are presented.
    pub(crate) fn child_was_presented(&self, frame: &FrameContent) -> bool {
        self.has_child_document(frame.slot.node, &frame.document_token)
            && self.presented_documents.get(&frame.slot.node)
                .is_some_and(|token| Arc::ptr_eq(token, &frame.document_token))
    }

    /// A native chooser may outlive the child that opened it. A resize can
    /// replace the raster, while navigation must replace the document token.
    pub(crate) fn child_document_is_current(&self, node: NodeId, token: &Arc<()>) -> bool {
        self.presented == self.generation && self.has_child_document(node, token)
    }

    pub(crate) fn has_child_document(&self, node: NodeId, token: &Arc<()>) -> bool {
        !self.reset_on_render.contains(&node) && self.child(node).is_some_and(|frame| Arc::ptr_eq(&frame.document_token, token))
    }

    pub(crate) fn child_snapshots(&self) -> ChildSnapshots {
        self.content.iter().filter_map(|frame| {
            if self.reset_on_render.contains(&frame.slot.node) {
                return None;
            }
            Some((frame.slot.node, ChildSnapshot {
                url: frame.document.url.clone(),
                base_url: frame.base_url.clone(),
                source: frame.source.clone(),
                document_token: frame.document_token.clone(),
                forms: frame.forms.clone(),
                nested_fragments: frame.nested_fragments.clone(),
            }))
        }).collect()
    }

    pub(crate) fn focused_link_action(&self, node: NodeId) -> Option<FrameLink> {
        if self.presented != self.generation {
            return None;
        }
        let frame = self.child(node)?;
        frame.resolve_link(&self.slots, self.focused_child_target(frame)?.node)
    }

    pub(crate) fn focus_rects(&self, node: NodeId) -> Option<([f64; 4], Vec<[f64; 4]>)> {
        let frame = self.child(node)?;
        let bounds = frame.slot.bounds;
        let rects = self.focused_child_target(frame).map_or_else(
            || vec![bounds],
            |link| link.rects.iter().map(|&(x, y, width, height)| {
                let [left, top, w, h] = bounds;
                let sx = w / f64::from(frame.image.width);
                let sy = h / f64::from(frame.image.height);
                [left + (x - frame.offset[0]) * sx, top + (y - frame.offset[1]) * sy, width * sx, height * sy]
            }).collect(),
        );
        Some((bounds, rects))
    }

    pub(crate) fn scroll_offsets(&self) -> crate::frame_scroll::Offsets {
        self.content.iter().filter_map(|frame| {
            if self.reset_on_render.contains(&frame.slot.node) { return None; }
            Some((frame.slot.node, (frame.document.url.clone(), frame.document_token.clone(), frame.offset)))
        }).collect()
    }

    /// Only a child that owns the parent hit can intercept normal page input.
    pub(crate) fn inline_link_at(&self, hit: NodeId, x: f64, y: f64) -> Option<Option<FrameLink>> {
        let content = self.content.iter().find(|frame| frame.slot.node == hit)?;
        Some(content.link_at(&self.slots, x, y))
    }

    pub(crate) fn inline_link_at_click(&self, hit: NodeId, x: f64, y: f64) -> Option<Option<FrameLink>> {
        let content = self.content.iter().find(|frame| frame.slot.node == hit)?;
        Some(content.link_at_click(&self.slots, x, y))
    }

    pub(crate) fn nested_map_preview(&self, hit: NodeId, x: f64, y: f64) -> Option<Option<String>> {
        if self.presented != self.generation { return None; }
        let frame = self.child(hit)?;
        if !self.child_was_presented(frame) { return None; }
        frame.nested_map_preview(x, y)
    }

    #[cfg(test)]
    pub(crate) fn nested_fragment_at(&self, hit: NodeId, x: f64, y: f64) -> Option<(NestedFragment, Arc<()>)> {
        if self.presented != self.generation { return None; }
        let frame = self.child(hit)?;
        Some((frame.nested_fragment_at(x, y)?, frame.document_token.clone()))
    }

    pub(crate) fn prepare_static_declaration(
        &mut self, node: NodeId, token: &Arc<()>, fragment: &NestedFragment,
    ) -> bool {
        if !self.child_document_is_current(node, token) {
            return false;
        }
        self.child_mut(node).is_some_and(|frame| {
            let current = crate::embedded::EmbeddedDocument::capture_nested_fragment(
                &frame.document, &frame.nested, fragment.path.clone(), fragment.url.clone(),
            );
            if current.as_ref() != Some(fragment) || !fragment.activates_declaration {
                return false;
            }
            // The worker supplies the new fragment on the next render.
            // Do not replay the previous UI scroll over that render.
            frame.nested_fragments.remove(&fragment.path);
            true
        })
    }

    pub(crate) fn activate_nested_fragment(
        &mut self,
        node: NodeId,
        token: &Arc<()>,
        fragment: &NestedFragment,
        metrics: &donnatella_render::PangoMetrics,
    ) -> bool {
        if self.presented != self.generation || !self.child_document_is_current(node, token) {
            return false;
        }
        self.child_mut(node).is_some_and(|frame| {
            let current = crate::embedded::EmbeddedDocument::capture_nested_fragment(
                &frame.document, &frame.nested, fragment.path.clone(), fragment.url.clone(),
            );
            current.as_ref() == Some(fragment) && frame.activate_nested_fragment(fragment, metrics)
        })
    }
}

pub(crate) type ChildSnapshots = HashMap<NodeId, ChildSnapshot>;

#[derive(Clone)]
pub(crate) struct ChildSnapshot {
    url: Option<String>,
    base_url: String,
    source: Arc<str>,
    document_token: Arc<()>,
    forms: FormState,
    nested_fragments: BTreeMap<Vec<NodeId>, NestedFragment>,
}

pub(crate) struct FormPaint {
    tree: donnatella_layout::BoxTree,
    marquee_base: Option<Box<donnatella_layout::BoxTree>>,
    targets: Vec<ChildFocusTarget>,
    pub image: donnatella_render::Image,
    pub(crate) blink_image: Option<donnatella_render::Image>,
    offset: [f64; 2],
    extent: [f64; 2],
    scrollports: HashMap<NodeId, donnatella_layout::Scrollport>,
}

impl FrameContent {
    pub(crate) fn update_marquees(
        &mut self, update: &crate::child_runtime::MarqueeUpdate, metrics: &donnatella_render::PangoMetrics,
    ) -> bool {
        if !Arc::ptr_eq(&self.document_token, &update.token) { return false; }
        let nested = self.paint.update_nested_marquees(&mut self.nested, &update.nested, metrics);
        let previews = self.paint.update_preview_marquees(&mut self.nested, &update.previews, metrics);
        if let Some(offsets) = &update.offsets {
            if !self.paint.update_marquee_frame(&mut self.tree, &mut self.image, self.offset, offsets, metrics) {
                return false;
            }
            self.targets = child_focus_targets(&self.document, &self.tree);
            true
        } else if nested || previews {
            self.paint.render(&self.tree, self.offset, metrics).is_some_and(|image| {
                self.image = image;
                true
            })
        } else {
            false
        }
    }

    /// Install feedback state only if no later script change has been published.
    pub(crate) fn install_validation_snapshot(
        &mut self, revision: u64, mut document: Document, stamp: &donnatella_js::ValidationStamp,
    ) -> bool {
        if !stamp.is_current() || revision < self.revision { return false; }
        if self.document.url.as_deref().zip(document.url.as_deref())
            .is_some_and(|(current, worker)| crate::fragment::same_document(current, worker)) {
            document.set_url(self.document.url.clone());
        }
        self.base_url = crate::embedded::document_base_url(&document);
        self.document = document;
        self.revision = revision;
        true
    }
    pub(crate) fn tab_targets(&self) -> Vec<FrameTabTarget> {
        let mut ordered = Vec::new();
        let mut nested = crate::embedded::live_nested_focus_targets(&self.document, &self.tree, &self.nested);
        for node in self.document.get_elements_by_tag_name("*") {
            let index = self.document.get_attribute(node, "tabindex").and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(0);
            if index < 0 { continue; }
            if let Some(target) = self.targets.iter().find(|target| target.node == node) {
                if let Some(&rect) = target.rects.first() {
                    ordered.push((index == 0, index, FrameTabTarget::Direct { node, rect }));
                }
            }
            let mut selected = Vec::new();
            nested.retain(|entry| {
                if entry.0.first().is_some_and(|hop| hop.node == node) { selected.push(entry.clone()); false } else { true }
            });
            for (path, node, rect) in selected {
                ordered.push((index == 0, index, FrameTabTarget::NestedFocus { path, node, rect }));
            }
        }
        ordered.sort_by_key(|(ordinary, index, _)| (*ordinary, *index));
        ordered.into_iter().map(|(_, _, target)| target).collect()
    }

    pub(crate) fn contains(&self, x: f64, y: f64) -> bool {
        let [left, top, width, height] = self.slot.bounds;
        x >= left && x < left + width && y >= top && y < top + height
    }

    pub(crate) fn child_position(&self, x: f64, y: f64) -> Option<[f64; 2]> {
        if !self.contains(x, y) { return None; }
        self.child_point([x, y])
    }

    pub(crate) fn child_point(&self, [x, y]: [f64; 2]) -> Option<[f64; 2]> {
        let [left, top, width, height] = self.slot.bounds;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some([
            (x - left) * f64::from(self.image.width) / width + self.offset[0],
            (y - top) * f64::from(self.image.height) / height + self.offset[1],
        ])
    }

    pub(crate) fn control_at(&self, x: f64, y: f64) -> Option<(NodeId, (i32, i32))> {
        let [cx, cy] = self.child_position(x, y)?;
        let hit = donnatella_layout::hit_test_visible_overflow(&self.tree.root, cx, cy)?;
        let node = hit_control(&self.document, hit)?;
        if !form_control_enabled(&self.document, node) {
            return None;
        }
        let coordinates = crate::control_box(&self.tree.root, node).map_or((0, 0), |control| {
            crate::image_submit_coordinates(control, [cx, cy])
        });
        Some((node, coordinates))
    }

    pub(crate) fn hit_at(&self, x: f64, y: f64) -> Option<NodeId> {
        let [cx, cy] = self.child_position(x, y)?;
        donnatella_layout::hit_test_visible_overflow(&self.tree.root, cx, cy)
    }

    pub(crate) fn server_map_at(&self, x: f64, y: f64) -> Option<(NodeId, (f64, f64), (f64, f64, f64, f64))> {
        let [cx, cy] = self.child_position(x, y)?;
        let image = donnatella_layout::hit_test_visible_overflow(&self.tree.root, cx, cy)?;
        let rect = crate::image_rect(crate::image_map::image_box(&self.document, &self.tree.root, image)?);
        crate::image_map::server_suffix(&self.document, image, (cx, cy), rect)?;
        Some((image, (cx, cy), rect))
    }

    pub(crate) fn map_at(&self, x: f64, y: f64) -> Option<(NodeId, NodeId, (f64, f64), (f64, f64, f64, f64))> {
        let [cx, cy] = self.child_position(x, y)?;
        let image = donnatella_layout::hit_test_visible_overflow(&self.tree.root, cx, cy)?;
        if !crate::image_map::allows_focus(&self.document, image) { return None; }
        let rect = crate::image_rect(crate::image_map::image_box(&self.document, &self.tree.root, image)?);
        let area = crate::image_map::area_at(&self.document, image, (cx, cy), rect)?;
        if !crate::image_map::allows_focus(&self.document, area) { return None; }
        Some((image, area, (cx, cy), rect))
    }

    pub(crate) fn nested_map_preview(&self, x: f64, y: f64) -> Option<Option<String>> {
        let point = self.child_position(x, y)?;
        let hit = donnatella_layout::hit_test_visible_overflow(&self.tree.root, point[0], point[1])?;
        crate::embedded::live_nested_map_preview(&self.document, &self.tree, &self.nested, hit, point)
    }

    pub(crate) fn live_hit_at(&self, x: f64, y: f64) -> Option<crate::embedded::LiveHit<'_>> {
        let point = self.child_position(x, y)?;
        let hit = donnatella_layout::hit_test_visible_overflow(&self.tree.root, point[0], point[1])?;
        crate::embedded::live_nested_hit(&self.document, &self.tree, &self.nested, hit, point)
    }

    /// Validate the retained path against the latest child snapshots and
    /// project an optional captured pointer into the leaf's coordinates.
    pub(crate) fn live_leaf_at(
        &self, path: &[crate::embedded::LiveHop], point: Option<[f64; 2]>,
    ) -> Option<(&crate::embedded::EmbeddedDocument, Option<[f64; 2]>)> {
        let mut doc = &self.document;
        let mut tree = &self.tree;
        let mut nested = &self.nested;
        let mut point = point.and_then(|point| self.child_point(point));
        let mut leaf = None;
        for hop in path {
            let child = nested.get(&hop.node)?;
            if !hop.matches(doc) || !Arc::ptr_eq(&child.document_token, &hop.token) {
                return None;
            }
            point = point.and_then(|point| child.point_from_parent(tree, hop.node, point));
            doc = &child.document;
            tree = &child.tree;
            nested = &child.nested;
            leaf = Some(child);
        }
        Some((leaf?, point))
    }

    /// Install a newer leaf snapshot only while every embedding hop remains live.
    pub(crate) fn install_live_leaf_snapshot(
        &mut self, path: &[crate::embedded::LiveHop], revision: u64, document: Document,
        stamp: Option<&donnatella_js::ValidationStamp>,
    ) -> bool {
        if stamp.is_some_and(|stamp| !stamp.is_current()) { return false; }
        fn install(doc: &Document, nested: &mut HashMap<NodeId, crate::embedded::EmbeddedDocument>,
            path: &[crate::embedded::LiveHop], revision: u64, mut document: Document) -> bool {
            let Some((hop, rest)) = path.split_first() else { return false };
            let Some(child) = nested.get_mut(&hop.node) else { return false };
            if crate::embedded::LiveHop::from_presented(doc, hop.node, child)
                .is_none_or(|current| !Arc::ptr_eq(&current.token, &hop.token)) { return false; }
            if !rest.is_empty() { return install(&child.document, &mut child.nested, rest, revision, document); }
            let Some(runtime) = child.runtime.as_mut() else { return false };
            if revision < runtime.revision { return false; }
            if child.document.url.as_deref().zip(document.url.as_deref())
                .is_some_and(|(current, worker)| crate::fragment::same_document(current, worker)) {
                document.set_url(child.document.url.clone());
            }
            child.base_url = crate::embedded::document_base_url(&document);
            child.document = document;
            runtime.revision = revision;
            true
        }
        install(&self.document, &mut self.nested, path, revision, document)
    }

    pub(crate) fn live_control_anchor(&self, path: &[crate::embedded::LiveHop], node: NodeId) -> Option<[f64; 2]> {
        let (leaf, _) = self.live_leaf_at(path, None)?;
        let control = crate::control_box(&leaf.tree.root, node)?;
        let mut point = [control.x + control.width / 2.0, control.y + control.height];
        let mut nested = &self.nested;
        let mut tree = &self.tree;
        let mut viewports = Vec::with_capacity(path.len());
        for hop in path {
            let child = nested.get(&hop.node)?;
            viewports.push((child, tree, hop.node));
            nested = &child.nested;
            tree = &child.tree;
        }
        for (child, tree, node) in viewports.into_iter().rev() {
            point = child.point_to_parent(tree, node, point)?;
        }
        let [left, top, width, height] = self.slot.bounds;
        if self.image.width == 0 || self.image.height == 0 || width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some([
            left + (point[0] - self.offset[0]) * width / f64::from(self.image.width),
            top + (point[1] - self.offset[1]) * height / f64::from(self.image.height),
        ])
    }

    pub(crate) fn caret_at(&self, node: NodeId, point: [f64; 2]) -> Option<u32> {
        if !self.document.text_selection_applies(node) { return None; }
        let control = crate::control_box(&self.tree.root, node)?;
        crate::text_caret_at(&self.document, node, control, self.child_point(point)?)
    }

    pub(crate) fn range_position_at(&self, node: NodeId, point: [f64; 2]) -> Option<(f64, f64)> {
        let control = crate::control_box(&self.tree.root, node)?;
        control.range_track()?.position(self.child_point(point)?)
    }

    pub(crate) fn range_start(&self, node: NodeId) -> PhysicalSide {
        crate::control_box(&self.tree.root, node)
            .and_then(|control| control.control_appearance.range_start)
            .unwrap_or(PhysicalSide::Left)
    }

    #[cfg(test)]
    pub(crate) fn nested_fragment_at(&self, x: f64, y: f64) -> Option<NestedFragment> {
        let point = self.child_position(x, y)?;
        let hit = donnatella_layout::hit_test_visible_overflow(&self.tree.root, point[0], point[1])?;
        crate::embedded::EmbeddedDocument::static_fragment_at(
            &self.document, &self.tree, &self.nested, hit, point,
        )
    }

    pub(crate) fn nested_static_link_at(&self, [x, y]: [f64; 2]) -> Option<crate::embedded::NestedStaticLink> {
        let point = self.child_position(x, y)?;
        let hit = self.hit_at(x, y)?;
        crate::embedded::EmbeddedDocument::static_link_at(
            &self.document, &self.tree, &self.nested, hit, point,
        )
    }

    pub(crate) fn set_nested_pointer_active(
        &mut self, live_path: &[crate::embedded::LiveHop], link: &crate::embedded::NestedStaticLink,
        active: bool, metrics: &donnatella_render::PangoMetrics,
    ) -> bool {
        if !crate::embedded::EmbeddedDocument::repaint_static_link(
            &self.document, &mut self.nested, &mut self.paint, live_path, link, active, metrics,
        ) {
            return false;
        }
        let Some(image) = self.paint.render(&self.tree, self.offset, metrics) else { return false };
        self.image = image;
        true
    }

    pub(crate) fn activate_nested_fragment(
        &mut self,
        fragment: &NestedFragment,
        metrics: &donnatella_render::PangoMetrics,
    ) -> bool {
        let current = crate::embedded::EmbeddedDocument::capture_nested_fragment(
            &self.document, &self.nested, fragment.path.clone(), fragment.url.clone(),
        );
        if !current.is_some_and(|current| current.sources == fragment.sources) {
            return false;
        }
        let Some((&node, rest)) = fragment.path.split_first() else { return false };
        let Some(child) = self.nested.get_mut(&node) else { return false };
        if !child.activate_nested_fragment(rest, &fragment.url, metrics) { return false; }
        self.paint.set_image(node, child.image.clone());
        let Some(image) = self.paint.render(&self.tree, self.offset, metrics) else { return false };
        self.image = image;
        self.nested_fragments.insert(fragment.path.clone(), fragment.clone());
        true
    }

    pub(crate) fn extent(&self) -> [f64; 2] {
        self.paint.content_extent()
    }

    pub(crate) fn control_anchor(&self, node: NodeId) -> Option<[f64; 4]> {
        let (x, y, width, height) = self.targets.iter().find(|target| target.node == node)?
            .rects.first().copied()?;
        let [left, top, frame_width, frame_height] = self.slot.bounds;
        if self.image.width == 0 || self.image.height == 0 || frame_width <= 0.0 || frame_height <= 0.0 {
            return None;
        }
        let scale_x = frame_width / f64::from(self.image.width);
        let scale_y = frame_height / f64::from(self.image.height);
        Some([
            left + (x - self.offset[0]) * scale_x,
            top + (y - self.offset[1]) * scale_y,
            width * scale_x,
            height * scale_y,
        ])
    }

    fn history_regions(&self) -> Arc<crate::history_regions::ScrollRegions> {
        Arc::new(crate::history_regions::ScrollRegions::capture_child(
            &self.document_token, &self.document, self.paint.scrollports.iter().map(|(&node, port)| (node, port.offset)),
        ))
    }

    pub(crate) fn paint_controls(&self, metrics: &donnatella_render::PangoMetrics) -> Option<FormPaint> {
        self.paint_document(self.document.clone(), None, None, None, metrics)
    }

    #[cfg(test)]
    pub(crate) fn paint_fragment(&self, url: String, metrics: &donnatella_render::PangoMetrics) -> Option<(Document, FormPaint)> {
        self.paint_history_url(url, true, None, None, metrics)
    }

    pub(crate) fn paint_history_url(
        &self,
        url: String,
        update_fragment_target: bool,
        restored_offset: Option<[f64; 2]>,
        restored_regions: Option<&crate::history_regions::ScrollRegions>,
        metrics: &donnatella_render::PangoMetrics,
    ) -> Option<(Document, FormPaint)> {
        let mut document = self.document.clone();
        let fragment = if update_fragment_target {
            document.set_url(Some(url.clone()));
            Some(url.split_once('#').map_or("", |(_, fragment)| fragment))
        } else {
            document.set_url_without_fragment_target(Some(url));
            None
        };
        let paint = self.paint_document(document.clone(), fragment, restored_offset, restored_regions, metrics)?;
        Some((document, paint))
    }

    fn paint_document(
        &self,
        mut doc: Document,
        fragment: Option<&str>,
        restored_offset: Option<[f64; 2]>,
        restored_regions: Option<&crate::history_regions::ScrollRegions>,
        metrics: &donnatella_render::PangoMetrics,
    ) -> Option<FormPaint> {
        self.forms.apply_to_snapshot(&mut doc, self.scripted);
        if !self.scripted {
            self.forms.apply_selected_files(&mut doc);
        }
        self.forms.apply_output_resets(&mut doc);
        let restored = restored_regions.map(|regions| regions.resolve_child(&self.document_token, &doc));
        let (tree, scrollports) = self.paint.layout(&doc, restored, metrics);
        let extent = crate::embedded::ChildPaint::extent(&tree);
        let offset = restored_offset.unwrap_or_else(|| {
            let mut offset = self.offset;
            if let Some(y) = fragment.and_then(|name| crate::fragment::scroll_y(&doc, &tree.root, name)) {
                offset[1] = y;
            }
            offset
        });
        let offset = self.paint.constrain_to(offset, extent);
        let (tree, marquee_base) = self.paint.marquee_layout(tree);
        let image = self.paint.render(&tree, offset, metrics)?;
        let blink_image = self.paint.render_blink_phase(&doc, &tree, &self.nested, offset, metrics);
        let targets = child_focus_targets(&doc, &tree);
        Some(FormPaint { tree, marquee_base, targets, image, blink_image, offset, extent, scrollports })
    }

    pub(crate) fn install_form_paint(&mut self, paint: FormPaint) {
        self.tree = paint.tree;
        self.paint.set_marquee_base(paint.marquee_base);
        self.targets = paint.targets;
        self.image = paint.image;
        self.offset = paint.offset;
        self.paint.set_extent(paint.extent);
        self.paint.scrollports = paint.scrollports;
    }

    pub(crate) fn restore_child_state(&mut self, snapshots: &ChildSnapshots, metrics: &donnatella_render::PangoMetrics) {
        let Some(snapshot) = snapshots.get(&self.slot.node) else { return };
        let same_document = self.document.url == snapshot.url
            || self.document.url.as_deref().zip(snapshot.url.as_deref())
                .is_some_and(|(current, saved)| crate::fragment::same_document(current, saved));
        let same_base = self.base_url == snapshot.base_url
            || crate::fragment::same_document(&self.base_url, &snapshot.base_url);
        if same_document && same_base && self.source == snapshot.source {
            if self.scripted {
                if !Arc::ptr_eq(&self.document_token, &snapshot.document_token) {
                    return;
                }
            } else {
                self.document_token = snapshot.document_token.clone();
                self.forms = snapshot.forms.clone();
            }
            let location_changed = self.document.url != snapshot.url;
            if location_changed {
                self.document.set_url(snapshot.url.clone());
            }
            if location_changed || !self.forms.is_empty() {
                if let Some(paint) = self.paint_controls(metrics) {
                    self.install_form_paint(paint);
                }
            }
            for fragment in snapshot.nested_fragments.values() {
                self.activate_nested_fragment(fragment, metrics);
            }
        }
    }

    fn link_at(&self, slots: &[FrameSlot], x: f64, y: f64) -> Option<FrameLink> {
        if let Some((image, area, _, _)) = self.map_at(x, y) {
            crate::image_map::area_href(&self.document, image, area)?;
            return self.resolve_link(slots, area);
        }
        self.link_from_hit(slots, self.hit_at(x, y)?)
    }

    pub(crate) fn link_at_click(&self, slots: &[FrameSlot], x: f64, y: f64) -> Option<FrameLink> {
        if self.map_at(x, y).is_some() { return self.link_at(slots, x, y); }
        if let Some((image, point, rect)) = self.server_map_at(x, y) {
            let suffix = crate::image_map::server_suffix(&self.document, image, point, rect)?;
            return self.server_map_link(slots, image, &suffix);
        }
        self.link_at(slots, x, y)
    }

    pub(crate) fn link_from_hit(&self, slots: &[FrameSlot], node: NodeId) -> Option<FrameLink> {
        self.resolve_link(slots, self.link_node(node)?)
    }

    pub(crate) fn link_node(&self, mut node: NodeId) -> Option<NodeId> {
        let doc = &self.document;
        if node as usize >= doc.node_count() || !doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
            || !doc.dialog_allows_interaction(node)
        {
            return None;
        }
        while !crate::link_focus::is_link(doc, node) {
            node = doc.parent(node)?;
        }
        Some(node)
    }

    pub(crate) fn server_map_link(&self, slots: &[FrameSlot], image: NodeId, suffix: &str) -> Option<FrameLink> {
        self.resolve_link_with_suffix(slots, self.link_node(image)?, suffix)
    }

    fn resolve_link(&self, slots: &[FrameSlot], node: NodeId) -> Option<FrameLink> {
        self.resolve_link_with_suffix(slots, node, "")
    }

    fn resolve_link_with_suffix(&self, slots: &[FrameSlot], node: NodeId, suffix: &str) -> Option<FrameLink> {
        let doc = &self.document;
        let href = doc.get_attribute(node, "href")?;
        let name = link_target(doc, node);
        let document_url = donnatella_net::Url::parse(doc.url.as_deref()?).ok()?;
        let base = donnatella_net::Url::parse(&self.base_url).ok().unwrap_or_else(|| document_url.clone());
        let destination = base.join(href).ok()?;
        let mut url = destination.to_string();
        url.push_str(suffix);
        if !crate::embedded::allowed_from(&self.security_url, &url) { return None; }
        let download = crate::downloads::Request::from_link(doc, node, &url);
        Some(FrameLink { target: target(slots, self.slot.node, name), url, download })
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    #[test]
    fn child_marquee_repaints_use_the_current_token_and_unshifted_layout() {
        let source = "<!doctype html><style>body{margin:0} a{display:inline-block;width:18px;height:18px}</style>
            <marquee id=m width=150 height=30><a id=link href='/next'>x</a></marquee>";
        let slot = FrameSlot { node: 9, name: None, src: None, bounds: [0., 0., 180., 50.] };
        let mut frame = crate::embedded::render_embedded_document(
            source, "https://example.test/child", "text/html", 180, 50, &|_| None,
        ).unwrap().into_frame(slot);
        let marquee = frame.document.get_element_by_id("m").unwrap();
        let link = frame.document.get_element_by_id("link").unwrap();
        let metrics = donnatella_render::PangoMetrics::new();
        let mut update = crate::child_runtime::MarqueeUpdate {
            node: frame.slot.node, token: Arc::new(()),
            offsets: Some(HashMap::from([(marquee, [42.0, 0.0])])),
            nested: Vec::new(),
            previews: HashMap::new(),
        };
        let hit_link = |frame: &FrameContent, x| frame.hit_at(x, 8.0).and_then(|node| frame.link_node(node));
        assert_eq!(hit_link(&frame, 8.0), Some(link));
        assert!(!frame.update_marquees(&update, &metrics));
        update.token = frame.document_token.clone();
        assert!(frame.update_marquees(&update, &metrics));
        assert_eq!(hit_link(&frame, 50.0), Some(link));
        let paint = frame.paint_controls(&metrics).unwrap();
        frame.install_form_paint(paint);
        assert_eq!(hit_link(&frame, 50.0), Some(link));
        update.offsets = Some(HashMap::from([(marquee, [64.0, 0.0])]));
        assert!(frame.update_marquees(&update, &metrics));
        assert_eq!(hit_link(&frame, 72.0), Some(link));
        assert_ne!(hit_link(&frame, 50.0), Some(link));
    }

    #[test]
    fn child_server_map_click_uses_child_image_coordinates() {
        let slot = FrameSlot { node: 9, name: None, src: None, bounds: [100., 50., 160., 120.] };
        let source = "<!doctype html><style>html,body{margin:0}img{display:block;border:5px solid black}</style>
            <a href='/route'><img id=i width=60 height=40 ismap></a>";
        let frame = crate::embedded::render_embedded_document(
            source, "https://example.test/child", "text/html", 80, 60, &|_| None,
        ).unwrap().into_frame(slot.clone());
        let image = frame.document.get_element_by_id("i").unwrap();
        let geometry = crate::image_map::image_box(&frame.document, &frame.tree.root, image).unwrap();
        let (x,y,_,_) = crate::image_rect(geometry);
        let point = (100. + (x + 42.) * 2., 50. + (y + 18.) * 2.);
        assert_eq!(frame.link_at_click(&[slot.clone()], point.0, point.1).unwrap().url, "https://example.test/route?42,18");
        assert_eq!(frame.link_at(&[slot], point.0, point.1).unwrap().url, "https://example.test/route");
    }

    #[test]
    fn child_image_map_uses_viewport_coordinates_and_exposes_focus() {
        let slot = FrameSlot { node: 9, name: None, src: None, bounds: [100., 50., 160., 120.] };
        let source = "<!doctype html><style>html,body{margin:0}img{display:block;border:5px solid black}</style>
            <map name=m><area id=a shape=rect coords='0,0,20,20' href='/next'></map>
            <img id=i width=60 height=40 usemap='#m'>";
        let frame = crate::embedded::render_embedded_document(
            source, "https://example.test/child", "text/html", 80, 60, &|_| None,
        ).unwrap().into_frame(slot.clone());
        let area = frame.document.get_element_by_id("a").unwrap();
        let image = frame.document.get_element_by_id("i").unwrap();
        let geometry = crate::image_map::image_box(&frame.document, &frame.tree.root, image).unwrap();
        let (x,y,_,_) = crate::image_rect(geometry);
        let point = (100. + (x + 10.) * 2., 50. + (y + 10.) * 2.);
        assert_eq!(frame.map_at(point.0, point.1).map(|value| value.1), Some(area));
        assert_eq!(frame.link_at(&[slot.clone()], point.0, point.1).unwrap().url, "https://example.test/next");
        assert_eq!(frame.link_from_hit(&[slot], area).unwrap().url, "https://example.test/next");
        assert!(frame.targets.iter().any(|target| target.node == area));
        assert!(frame.map_at(102., 52.).is_none(), "border is outside the image content");
    }

    #[test]
    fn nested_fragment_activation_is_bound_to_the_presented_child_token() {
        let slot = FrameSlot { node: 9, name: None, src: None, bounds: [0.0, 0.0, 80.0, 30.0] };
        let source = "<style>html,body{margin:0}iframe{display:block;border:0}</style><iframe width='80' height='30' srcdoc=\"<style>html,body{margin:0}a{display:block;height:20px}#spacer{height:100px}</style><a href='#target'>jump</a><div id='spacer'></div><div id='target'>end</div>\"></iframe>";
        let mut child = crate::embedded::render_embedded_document(
            source, "https://example.test/outer", "text/html", 80, 30, &|_| None,
        ).unwrap().into_frame(slot.clone());
        child.scripted = true;
        let mut state = FrameState { slots: vec![slot], content: vec![child], generation: 1, presented: 1, ..Default::default() };
        let (fragment, token) = state.nested_fragment_at(9, 5.0, 5.0).expect("nested fragment target");
        let metrics = donnatella_render::PangoMetrics::new();
        assert!(state.activate_nested_fragment(9, &token, &fragment, &metrics));
        assert_eq!(state.child(9).unwrap().nested.values().next().unwrap().url, fragment.url);
        let resized_slot = FrameSlot {
            bounds: [0.0, 0.0, 95.0, 40.0],
            ..state.slots[0].clone()
        };
        let mut resized = crate::embedded::render_embedded_document(
            source, "https://example.test/outer", "text/html", 95, 40, &|_| None,
        ).unwrap().into_frame(resized_slot);
        resized.document_token = token.clone();
        resized.scripted = true;
        resized.restore_child_state(&state.child_snapshots(), &metrics);
        let restored = resized.nested.values().next().unwrap();
        assert_eq!(restored.url, fragment.url);
        assert_eq!(resized.nested_fragments.len(), 1);
        state.reset_scroll(9);
        assert!(!state.activate_nested_fragment(9, &token, &fragment, &metrics));
    }

    #[test]
    fn nested_fragment_activation_rejects_a_replaced_nested_source() {
        let slot = FrameSlot { node: 9, name: None, src: None, bounds: [0.0, 0.0, 80.0, 30.0] };
        let source = "<style>html,body{margin:0}iframe{display:block;border:0}</style><iframe width='80' height='30' srcdoc=\"<style>html,body{margin:0}a{display:block;height:20px}#gap{height:100px}</style><a href='#target'>jump</a><div id='gap'></div><div id='target'>end</div>\"></iframe>";
        let child = crate::embedded::render_embedded_document(
            source, "https://example.test/outer", "text/html", 80, 30, &|_| None,
        ).unwrap().into_frame(slot.clone());
        let mut state = FrameState { slots: vec![slot], content: vec![child], generation: 1, presented: 1, ..Default::default() };
        let (fragment, token) = state.nested_fragment_at(9, 5.0, 5.0).expect("nested fragment target");
        let node = fragment.path[0];
        state.child_mut(9).unwrap().document.set_attribute(node, "srcdoc", "<p>replacement</p>");
        assert!(!state.activate_nested_fragment(9, &token, &fragment, &donnatella_render::PangoMetrics::new()));
    }

    #[test]
    fn child_fragments_update_the_retained_response_target_and_geometry() {
        let host = donnatella_html::parse("<iframe name=receipt></iframe>");
        let node = host.get_elements_by_tag_name("iframe")[0];
        let slot = FrameSlot { node, name: Some("receipt".into()), src: None, bounds: [0.0, 0.0, 200.0, 100.0] };
        let source = "<style>html,body{margin:0}section{height:30px} section:target{height:60px}</style>
                      <div style='height:180px'></div><section id='résumé'>end</section>
                      <div style='height:220px'><input name=kept></div>";
        let make_child = |url: &str| {
            crate::embedded::render_embedded_document(source, url, "text/html", 200, 100, &|_| None)
                .unwrap().into_frame(slot.clone())
        };
        let url = "https://example.test/receipt";
        let target_url = "https://example.test/receipt#r%C3%A9sum%C3%A9";
        let mut frame = make_child(url);
        let input = frame.document.get_elements_by_tag_name("input")[0];
        assert!(frame.forms.set_value(&frame.document, input, "kept".into()));
        let token = frame.document_token.clone();
        let mut state = FrameState {
            slots: vec![slot.clone()],
            content: vec![frame],
            scene: Some(crate::frame_scroll::Scene { width: 200, height: 100, page: None, dividers: Vec::new() }),
            ..Default::default()
        };
        state.inline_posts.update_targets(&host, std::slice::from_ref(&slot));
        let (ticket, _) = state.inline_posts.start(node).unwrap();
        assert!(state.inline_posts.finish(node, ticket, Some(EmbeddedResponse {
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: url.into(), content_type: "text/html".into(), body: source.as_bytes().to_vec(),
        })));
        assert!(!state.queue_fragment(node, url, crate::child_history::Update::Push));
        assert!(!state.queue_fragment(node, "https://example.test/other#end", crate::child_history::Update::Push));
        state.generation = 1;
        let (pending_post, _) = state.inline_posts.start(node).unwrap();
        assert!(state.queue_fragment(node, target_url, crate::child_history::Update::Push));
        assert!(!state.inline_posts.finish(node, pending_post, Some(EmbeddedResponse {
            status: 200,
            refresh_header: None, default_style: None, referrer_policy: None, image_preloads: Default::default(), url: "https://example.test/late".into(),
            content_type: "text/html".into(), body: Vec::new(),
        })));
        assert_eq!(state.inline_posts.snapshot().values().next().unwrap().url, url);
        assert!(crate::frame_scroll::repaint_fragments(&mut state, |_, _, _| {}).is_none());
        state.presented = 1;
        assert!(crate::frame_scroll::repaint_fragments(&mut state, |_, _, _| {}).is_some());
        let child = &state.content[0];
        let indicated = child.document.get_element_by_id("résumé").unwrap();
        assert_eq!(child.document.fragment_target(), Some(indicated));
        assert_eq!(child.offset[1], 180.0);
        assert_eq!(child.forms.current_value(&child.document, input), "kept");
        assert!(Arc::ptr_eq(&child.document_token, &token));
        assert_eq!(state.inline_posts.snapshot().values().next().unwrap().url, url);

        let metrics = donnatella_render::PangoMetrics::new();
        let mut recreated = make_child(url);
        recreated.restore_child_state(&state.child_snapshots(), &metrics);
        crate::frame_scroll::restore(&mut recreated, &state.scroll_offsets(), &metrics);
        assert_eq!(recreated.document.url.as_deref(), Some(target_url));
        assert_eq!(recreated.document.fragment_target(), Some(indicated));
        assert_eq!(recreated.offset[1], 180.0);

        assert!(state.queue_fragment(node, "https://example.test/receipt#missing", crate::child_history::Update::Push));
        assert!(crate::frame_scroll::repaint_fragments(&mut state, |_, _, _| {}).is_some());
        assert_eq!(state.content[0].document.fragment_target(), None);
        assert_eq!(state.content[0].offset[1], 180.0);
        assert!(state.queue_fragment(node, "https://example.test/receipt#", crate::child_history::Update::Push));
        assert!(crate::frame_scroll::repaint_fragments(&mut state, |_, _, _| {}).is_some());
        assert_eq!(state.content[0].offset, [0.0; 2]);
    }

    #[test]
    fn child_history_restores_painted_offsets_and_ignores_an_unpresented_replacement() {
        use crate::child_history::Update;
        use crate::frame_scroll::{Motion, repaint, repaint_fragments};

        let parent = donnatella_html::parse("<iframe id=child></iframe>");
        let node = parent.get_element_by_id("child").unwrap();
        let host = InlineTarget::from_document(&parent, node).unwrap();
        let slot = FrameSlot { node, name: None, src: None, bounds: [0., 0., 180., 120.] };
        let source = "<style>body{margin:0}</style><div style='width:700px;height:900px'></div>";
        let parent_url = "https://example.test/container";
        let mut children = crate::child_runtime::ChildDocuments::default();
        let render = |children: &mut crate::child_runtime::ChildDocuments, epoch| children.render(
            node, epoch, crate::child_runtime::Source::Inline { markup: source, inherited_base: parent_url },
            parent_url, None, crate::child_runtime::ScriptSettings::for_frame(true, None),
            [180, 120], (None, None), &|_| None, &|_| None,
        ).unwrap();
        let initial = render(&mut children, 0);
        let first_entry = initial.history_entry.as_ref().unwrap().clone();
        let mut state = FrameState {
            content: vec![initial.into_frame(slot.clone())],
            scene: Some(crate::frame_scroll::Scene { width: 180, height: 120, page: None, dividers: Vec::new() }),
            ..Default::default()
        };
        state.history.publish_entry(node, host, &first_entry);
        state.present(0);
        assert!(repaint(&mut state, node, Motion::To([24., 500.])).is_some());
        assert!(state.queue_fragment(node, "about:srcdoc#other", Update::Push));
        assert!(repaint_fragments(&mut state, |_, _, _| {}).is_some());
        assert!(repaint(&mut state, node, Motion::To([33., 700.])).is_some());

        assert!(state.queue_fragment(node, "about:srcdoc", Update::Traverse(0)));
        assert!(repaint_fragments(&mut state, |_, _, change| assert!(change.traversal)).is_some());
        assert_eq!(state.child(node).unwrap().offset, [24., 500.]);
        assert_eq!(state.history.entry_at(node, 1).unwrap().viewport_offset, Some([33., 700.]));

        let unpresented = render(&mut children, 1).into_frame(slot.clone());
        state.content[0] = unpresented;
        state.save_presented_scroll(node);
        assert_eq!(state.history.entry_at(node, 0).unwrap().viewport_offset, Some([24., 500.]));

        let (_, restored, _) = state.history.traversal(node, 0).unwrap();
        state.restore_history(node, restored, 0);
        children.set_history(state.history.render_snapshot(), &parent);
        let restored = render(&mut children, state.child_epochs[&node] + 1);
        assert_eq!(restored.viewport_offset(), [24., 500.]);
    }

    #[test]
    fn child_manual_scroll_mode_does_not_restore_a_saved_viewport() {
        use crate::child_history::Update;
        use crate::frame_scroll::{Motion, repaint, repaint_fragments};
        use donnatella_js::HistoryScrollRestoration::{Auto, Manual};

        let parent = donnatella_html::parse("<iframe id=child></iframe>");
        let node = parent.get_element_by_id("child").unwrap();
        let host = InlineTarget::from_document(&parent, node).unwrap();
        let slot = FrameSlot { node, name: None, src: None, bounds: [0., 0., 180., 120.] };
        let source = "<style>body{margin:0}</style><div style='width:700px;height:900px'></div>";
        let parent_url = "https://example.test/container";
        let mut children = crate::child_runtime::ChildDocuments::default();
        let render = |children: &mut crate::child_runtime::ChildDocuments, epoch| children.render(
            node, epoch, crate::child_runtime::Source::Inline { markup: source, inherited_base: parent_url },
            parent_url, None, crate::child_runtime::ScriptSettings::for_frame(true, None),
            [180, 120], (None, None), &|_| None, &|_| None,
        ).unwrap();
        let initial = render(&mut children, 0);
        let first = initial.history_entry.as_ref().unwrap().clone();
        let mut state = FrameState {
            content: vec![initial.into_frame(slot)],
            scene: Some(crate::frame_scroll::Scene { width: 180, height: 120, page: None, dividers: Vec::new() }),
            ..Default::default()
        };
        state.history.publish_entry(node, host, &first);
        state.present(0);
        assert_eq!(state.history.position(node).scroll_restoration, Auto);
        state.history.update_scroll_restoration(node, 0, Manual);
        assert!(repaint(&mut state, node, Motion::To([20., 200.])).is_some());
        assert!(state.queue_fragment(node, "about:srcdoc#new", Update::Push));
        assert!(repaint_fragments(&mut state, |_, _, _| {}).is_some());
        assert_eq!(state.history.position(node).scroll_restoration, Manual);

        state.history.update_scroll_restoration(node, 1, Auto);
        assert!(repaint(&mut state, node, Motion::To([30., 450.])).is_some());
        assert!(state.queue_fragment(node, "about:srcdoc", Update::Traverse(0)));
        assert!(repaint_fragments(&mut state, |_, _, change| {
            assert_eq!(change.position.scroll_restoration, Manual);
        }).is_some());
        assert_eq!(state.child(node).unwrap().offset, [30., 450.]);
        assert_eq!(state.history.entry_at(node, 0).unwrap().viewport_offset, Some([20., 200.]));

        let (_, entry, _) = state.history.traversal(node, 0).unwrap();
        state.commit_reload(node, entry);
        children.set_history(state.history.render_snapshot(), &parent);
        let reloaded = render(&mut children, state.child_epochs[&node]);
        assert_eq!(reloaded.viewport_offset(), [0., 0.]);
    }

    #[test]
    fn child_chooser_identity_survives_resize_and_expires_on_navigation() {
        let url = "https://example.test/upload";
        let frame = |html: &str, width: u32| {
            let slot = FrameSlot { node: 1, name: None, src: None, bounds: [0.0, 0.0, f64::from(width), 100.0] };
            crate::embedded::render_embedded_document(html, url, "text/html", width, 100, &|_| None)
                .unwrap().into_frame(slot)
        };
        let html = "<form><input type=file name=upload></form>";
        let original = frame(html, 200);
        let token = original.document_token.clone();
        let mut state = FrameState { content: vec![original], ..Default::default() };
        state.present(0);
        assert!(state.child_was_presented(&state.content[0]));
        assert!(state.child_document_is_current(1, &token));
        assert!(state.advance_element_focus(1, false).is_some());
        assert!(state.focused_control(1).is_some());

        state.generation = 1;
        assert!(state.child_was_presented(&state.content[0]));
        let snapshots = state.child_snapshots();
        let metrics = donnatella_render::PangoMetrics::new();
        let mut resized = frame(html, 320);
        resized.restore_child_state(&snapshots, &metrics);
        state.content = vec![resized];
        assert!(state.child_was_presented(&state.content[0]));
        state.present(1);
        assert!(state.child_document_is_current(1, &token));

        state.navigate_get(1, url.into(), crate::child_history::Update::Push, None);
        assert!(!state.child_document_is_current(1, &token));
        let mut navigated = frame(html, 320);
        navigated.restore_child_state(&state.child_snapshots(), &metrics);
        state.content = vec![navigated];
        state.reset_on_render.clear();
        assert!(!state.child_was_presented(&state.content[0]));
        assert!(!state.child_document_is_current(1, &token));

        let token = state.content[0].document_token.clone();
        let mut replaced = frame("<input type=file name=other>", 320);
        replaced.restore_child_state(&state.child_snapshots(), &metrics);
        state.content = vec![replaced];
        assert!(!state.child_document_is_current(1, &token));
    }

    #[test]
    fn child_control_values_survive_layout_for_the_same_response() {
        let html = "<form action='/submit'><input name='query'><button>Go</button></form>";
        let make_frame = |html: &str| {
            let slot = FrameSlot { node: 1, name: None, src: None, bounds: [0.0, 0.0, 240.0, 100.0] };
            crate::embedded::render_embedded_document(
                html, "https://example.test/form", "text/html", 240, 100, &|_| None,
            ).unwrap().into_frame(slot)
        };
        let mut frame = make_frame(html);
        let field = frame.document.get_elements_by_tag_name("input")[0];
        assert!(frame.forms.set_value(&frame.document, field, "a b".into()));
        let mut state = FrameState { content: vec![frame], ..Default::default() };
        assert!(state.advance_element_focus(1, false).is_some());
        assert_eq!(state.focused_control(1), Some(field));
        let snapshots = state.child_snapshots();
        let metrics = donnatella_render::PangoMetrics::new();
        let mut same = make_frame(html);
        same.restore_child_state(&snapshots, &metrics);
        let mut filled = same.document.clone();
        same.forms.apply(&mut filled);
        let form = filled.get_elements_by_tag_name("form")[0];
        assert_eq!(
            crate::forms::build_submission(&filled, form, None),
            Some(crate::forms::Submission::Get { url: "https://example.test/submit?query=a+b".into() }),
        );
        let mut changed = make_frame("<form><input name='other'></form>");
        changed.restore_child_state(&snapshots, &metrics);
        assert!(changed.forms.is_empty());
        state.navigate_get(1, "https://example.test/form".into(), crate::child_history::Update::Push, None);
        assert!(state.child_snapshots().is_empty());
    }

    #[test]
    fn child_link_focus_uses_tabindex_and_clears_on_navigation() {
        let slot = FrameSlot { node: 1, name: None, src: None, bounds: [20.0, 30.0, 200.0, 100.0] };
        let child = crate::embedded::render_embedded_document(
            "<base href='/base/'><a href='normal'>Normal</a>
             <a href='skip' tabindex='-1'>Skip</a>
             <a href='first' tabindex='1'>First</a>
             <a href='hidden' style='visibility:hidden'>Hidden</a>",
            "https://example.test/source", "text/html", 100, 50, &|_| None,
        ).unwrap().into_frame(slot.clone());
        let mut state = FrameState { slots: vec![slot], content: vec![child], ..Default::default() };
        state.advance_element_focus(1, false).unwrap();
        assert_eq!(state.focused_link_action(1), Some(FrameLink { target: Target::Frame(1), url: "https://example.test/base/first".into(), download: None }));
        let (_, before) = state.focus_rects(1).unwrap();
        state.content[0].offset = [5.0, 10.0];
        let (_, after) = state.focus_rects(1).unwrap();
        assert_eq!(after[0][0], before[0][0] - 10.0);
        assert_eq!(after[0][1], before[0][1] - 20.0);
        state.advance_element_focus(1, false).unwrap();
        assert_eq!(state.focused_link_action(1), Some(FrameLink { target: Target::Frame(1), url: "https://example.test/base/normal".into(), download: None }));
        assert!(state.advance_element_focus(1, false).is_none());
        state.advance_element_focus(1, true).unwrap();
        assert!(state.advance_element_focus(1, true).is_none());
        state.reset_scroll(1);
        assert!(state.focused_link_action(1).is_none());
    }

    #[test]
    fn child_select_is_a_focusable_control_with_a_frame_anchor() {
        let slot = FrameSlot { node: 1, name: None, src: None, bounds: [20.0, 30.0, 200.0, 100.0] };
        let child = crate::embedded::render_embedded_document(
            "<form><select name=choice><option>one</option><option value=two>two</option></select></form>",
            "https://example.test/select", "text/html", 100, 50, &|_| None,
        ).unwrap().into_frame(slot);
        let select = child.document.get_elements_by_tag_name("select")[0];
        assert!(form_control(&child.document, select));
        let [x, y, width, height] = child.control_anchor(select).expect("select has a visible box");
        assert!(x >= 20.0 && y >= 30.0);
        assert!(width > 0.0 && height > 0.0);

        let mut child = child;
        let choices = crate::forms::options(&child.document, select);
        child.forms.select(&mut child.document, select, choices[1].node, true);
        let mut submitted = child.document.clone();
        child.forms.apply(&mut submitted);
        let form = submitted.get_elements_by_tag_name("form")[0];
        assert_eq!(
            crate::forms::build_submission(&submitted, form, None),
            Some(crate::forms::Submission::Get {
                url: "https://example.test/select?choice=two".into(),
            }),
        );
    }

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
        assert_eq!(link_at(&slots, &content, 10., 10.), Some(FrameLink { target: Target::Frame(slots[1].node), url: "https://example.test/assets/next.html".into(), download: None }));
        assert_eq!(link_at(&slots, &content, 410., 10.), None);
    }
}

#[cfg(test)]
mod inline_post_tests {
    use super::*;

    #[test]
    fn changing_an_inline_source_expires_saved_navigation() {
        let mut doc = donnatella_html::parse(
            "<iframe id=child src=first srcdoc='<p>inline</p>'></iframe>
             <object id=object data=first type='text/html'></object>",
        );
        let iframe = doc.get_element_by_id("child").unwrap();
        let object = doc.get_element_by_id("object").unwrap();
        let slots = [iframe, object].map(|node| FrameSlot {
            node,
            name: None,
            src: None,
            bounds: [0.0, 0.0, 100.0, 100.0],
        });
        let mut state = FrameState::default();
        state.update_inline_sources(&doc, &slots);
        state.navigate_get(iframe, "https://example.test/child-target".into(), crate::child_history::Update::Push, None);
        state.navigate_get(object, "https://example.test/object-target".into(), crate::child_history::Update::Push, None);

        doc.set_attribute(iframe, "src", "second");
        doc.set_attribute(iframe, "name", "renamed");
        assert!(state.inline_sources[&iframe].matches(&doc, iframe));
        state.update_inline_sources(&doc, &slots);
        assert_eq!(state.urls.len(), 2);

        doc.set_attribute(iframe, "srcdoc", "<p>replacement</p>");
        doc.set_attribute(object, "data", "second");
        assert!(!state.inline_sources[&iframe].matches(&doc, iframe));
        assert!(!state.inline_sources[&object].matches(&doc, object));
        state.update_inline_sources(&doc, &slots);
        assert!(state.urls.is_empty());
    }

    #[test]
    fn connected_named_iframe_can_receive_get_and_post_before_layout() {
        let mut doc = donnatella_html::parse("<!doctype html><body></body>");
        let body = doc.get_elements_by_tag_name("body")[0];
        let iframe = doc.create_element("iframe", donnatella_dom::Namespace::Html);
        doc.set_attribute(iframe, "name", "receipt");
        doc.set_attribute(iframe, "srcdoc", "Initial");
        let mut state = FrameState::default();
        assert_eq!(state.form_target(&doc, Some("receipt")), Target::New(Some("receipt".into())));
        doc.append_child(body, iframe);

        assert_eq!(state.form_target(&doc, Some("_SELF")), Target::Top);
        assert_eq!(state.form_target(&doc, Some("receipt")), Target::Frame(iframe));
        assert!(state.slots.is_empty());
        let url = "https://example.test/receipt";
        state.navigate_get(iframe, url.into(), crate::child_history::Update::Push, None);
        state.update_inline_sources(&doc, &[]);
        assert_eq!(state.urls.get(&iframe).map(String::as_str), Some(url));
        assert!(state.inline_sources[&iframe].matches(&doc, iframe));

        let (ticket, is_object) = state.start_post(iframe).unwrap();
        assert!(!is_object);
        state.inline_posts.update_targets(&doc, &[]);
        assert!(state.inline_posts.finish(iframe, ticket, None));

        let (ticket, _) = state.start_post(iframe).unwrap();
        doc.detach(iframe);
        doc.append_child(body, iframe);
        state.inline_posts.update_targets(&doc, &[]);
        state.update_inline_sources(&doc, &[]);
        assert!(!state.inline_posts.finish(iframe, ticket, None));
        assert!(!state.urls.contains_key(&iframe));
        assert_eq!(state.start_post(iframe), None);
        assert_eq!(state.form_target(&doc, Some("receipt")), Target::Frame(iframe));
        assert!(state.start_post(iframe).is_some());
    }

    #[test]
    fn live_form_lookup_uses_the_rendered_window_name_for_the_same_connection() {
        let mut doc = donnatella_html::parse("<iframe name=attribute></iframe>");
        let iframe = doc.get_elements_by_tag_name("iframe")[0];
        let mut state = FrameState::default();
        state.slots.push(FrameSlot {
            node: iframe, name: Some("scripted".into()), src: None, bounds: [0.0; 4],
        });
        state.inline_posts.update_targets(&doc, &state.slots);

        assert_eq!(state.form_target(&doc, Some("scripted")), Target::Frame(iframe));
        assert_eq!(state.form_target(&doc, Some("attribute")), Target::New(Some("attribute".into())));

        doc.set_attribute(iframe, "src", "updated.html");
        assert_eq!(state.form_target(&doc, Some("scripted")), Target::Frame(iframe));

        doc.set_attribute(iframe, "name", "new-attribute");
        assert_eq!(state.form_target(&doc, Some("scripted")), Target::New(Some("scripted".into())));
        assert_eq!(state.form_target(&doc, Some("new-attribute")), Target::Frame(iframe));
        assert_eq!(state.form_target(&doc, Some("scripted")), Target::New(Some("scripted".into())));
    }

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
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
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
        state.navigate_get(node, "https://example.test/elsewhere".into(), crate::child_history::Update::Push, None);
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

    #[test]
    fn redeclaring_an_object_discards_its_post_response() {
        let mut doc = donnatella_html::parse_with_mode(
            "<object id=receipt data='/original' type='text/html'></object>",
            donnatella_html::ParserMode::Html4,
        );
        let node = doc.get_element_by_id("receipt").unwrap();
        let slots = [FrameSlot { node, name: None, src: None, bounds: [0., 0., 120., 100.] }];
        let mut state = FrameState::default();
        state.inline_posts.update_targets(&doc, &slots);
        let (ticket, _) = state.inline_posts.start(node).unwrap();
        state.inline_posts.finish(node, ticket, Some(EmbeddedResponse {
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: "https://example.test/thanks".into(),
            content_type: "text/html".into(),
            body: b"<p>Submitted</p>".to_vec(),
        }));
        assert_eq!(state.inline_posts.snapshot().len(), 1);

        doc.set_attribute(node, "declare", "");
        state.inline_posts.update_targets(&doc, &[]);
        assert!(doc.activate_object_declaration(node));
        state.restart_inline_object(&doc, node);
        state.inline_posts.update_targets(&doc, &slots);
        assert!(state.inline_posts.snapshot().is_empty());

        let (ticket, _) = state.inline_posts.start(node).unwrap();
        state.inline_posts.finish(node, ticket, Some(EmbeddedResponse {
            status: 200,
            refresh_header: None,
            default_style: None, referrer_policy: None, image_preloads: Default::default(),
            url: "https://example.test/another-receipt".into(),
            content_type: "text/html".into(), body: b"<p>Submitted again</p>".to_vec(),
        }));
        state.inline_posts.update_targets(&doc, &[]);
        assert_eq!(state.inline_posts.snapshot().len(), 1);
        state.restart_inline_object(&doc, node);
        state.inline_posts.update_targets(&doc, &slots);
        assert!(state.inline_posts.snapshot().is_empty());
    }
}
