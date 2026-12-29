//! Viewport track geometry for legacy HTML framesets.

use std::collections::HashMap;

use donnatella_dom::{Document, Namespace, NodeId};

pub fn frameset(doc: &Document) -> Option<NodeId> {
    let root = doc.document_element()?;
    doc.children(root).iter().copied().find(|&child| {
        doc.element_name(child) == Some("frameset")
            && doc.element_namespace(child) == Some(&Namespace::Html)
    })
}

/// A frame's rectangle in its containing document's viewport coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameSlot {
    pub node: NodeId,
    pub name: Option<String>,
    pub src: Option<String>,
    pub bounds: [f64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DividerAxis { Columns, Rows }

#[derive(Clone, Debug, PartialEq)]
pub struct FrameDivider {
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

impl FrameDivider {
    pub fn contains(&self, [x, y]: [f64; 2]) -> bool {
        let [left, top, width, height] = self.bounds;
        x >= left && x <= left + width && y >= top && y <= top + height
    }

    pub fn resize_tracks(&self, coordinate: f64, overrides: &mut HashMap<NodeId, TrackOverride>) -> bool {
        if !self.resizable || self.boundary == 0 || self.boundary >= self.track_sizes.len() || !coordinate.is_finite() {
            return false;
        }
        let axis = usize::from(self.axis == DividerAxis::Rows);
        let previous = self.boundary - 1;
        let mut tracks = self.track_sizes.clone();
        let start = self.container[axis] + tracks[..previous].iter().sum::<f64>();
        let size = tracks[previous] + tracks[self.boundary];
        // Keep distant boundaries fixed and prevent either pane collapsing.
        const MIN_TRACK_SIZE: f64 = 8.0;
        if size < 2.0 * MIN_TRACK_SIZE {
            return false;
        }
        let before = (coordinate - start).clamp(MIN_TRACK_SIZE, size - MIN_TRACK_SIZE);
        tracks[previous] = before;
        tracks[self.boundary] = size - before;
        let entry = overrides.entry(self.frameset).or_default();
        match self.axis {
            DividerAxis::Columns => entry.columns = Some(tracks),
            DividerAxis::Rows => entry.rows = Some(tracks),
        }
        true
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackOverride {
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
pub fn frame_layout(
    doc: &Document,
    width: f64,
    height: f64,
    overrides: &HashMap<NodeId, TrackOverride>,
) -> Option<(Vec<FrameSlot>, Vec<FrameDivider>)> {
    let root = frameset(doc)?;
    Some(frame_layout_with_containers(doc, root, width, height, overrides, &mut |_, _| {}))
}

fn frame_layout_with_containers(
    doc: &Document,
    root: NodeId,
    width: f64,
    height: f64,
    overrides: &HashMap<NodeId, TrackOverride>,
    container: &mut dyn FnMut(NodeId, [f64; 4]),
) -> (Vec<FrameSlot>, Vec<FrameDivider>) {
    fn visit(
        doc: &Document, set: NodeId, bounds: [f64; 4], inherited_border: FrameBorderMode, overrides: &HashMap<NodeId, TrackOverride>,
        out: &mut Vec<FrameSlot>, dividers: &mut Vec<FrameDivider>,
        container: &mut dyn FnMut(NodeId, [f64; 4]),
    ) {
        container(set, bounds);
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
                visit(doc, child, cell, inherited_border, overrides, out, dividers, container);
            } else {
                out.push(FrameSlot { node: child, name: doc.frame_target_name(child).filter(|name| !name.is_empty()).map(str::to_owned), src: doc.get_attribute(child, "src").map(str::to_owned), bounds: cell });
            }
        }
    }
    let mut out = Vec::new();
    let mut dividers = Vec::new();
    visit(doc, root, [0.0, 0.0, width.max(0.0), height.max(0.0)],
        FrameBorderMode { value: true, frameset_override: false }, overrides, &mut out, &mut dividers, container);
    (out, dividers)
}

/// Convenience wrapper for callers that only need child rectangles.
pub fn frame_slots(doc: &Document, width: f64, height: f64) -> Option<Vec<FrameSlot>> {
    frame_layout(doc, width, height, &HashMap::new()).map(|(slots, _)| slots)
}

/// Use the same viewport boxes for painting, input and CSSOM geometry.
pub fn frame_box_tree(
    doc: &Document, width: f64, height: f64, overrides: &HashMap<NodeId, TrackOverride>,
) -> Option<crate::BoxTree> {
    frame_box_tree_with_dividers(doc, width, height, overrides).map(|(tree, _)| tree)
}

pub fn frame_box_tree_with_dividers(
    doc: &Document, width: f64, height: f64, overrides: &HashMap<NodeId, TrackOverride>,
) -> Option<(crate::BoxTree, Vec<FrameDivider>)> {
    use donnatella_css::Color;
    use crate::{BoxKind, BoxNode, BoxTree, Display, ResolvedProps};

    let frameset_root = frameset(doc)?;
    let mut props = ResolvedProps::default();
    props.display = Display::Block;
    let mut root = BoxNode::new(BoxKind::Block, doc.document_element(), props.clone());
    root.width = width.max(0.0);
    root.height = height.max(0.0);
    let (slots, dividers) = frame_layout_with_containers(doc, frameset_root, width, height, overrides, &mut |set, [x, y, width, height]| {
        let mut child = BoxNode::new(BoxKind::Block, Some(set), props.clone());
        (child.x, child.y, child.width, child.height) = (x, y, width, height);
        root.children.push(child);
    });
    for slot in slots {
        let [x, y, width, height] = slot.bounds;
        let mut child = BoxNode::new(BoxKind::Replaced, Some(slot.node), props.clone());
        (child.x, child.y, child.width, child.height) = (x, y, width, height);
        root.children.push(child);
    }
    for divider in &dividers {
        for &[x, y, width, height] in &divider.border_segments {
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
    Some((BoxTree { root }, dividers))
}
