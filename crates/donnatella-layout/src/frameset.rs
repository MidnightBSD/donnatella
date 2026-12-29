//! Viewport track geometry for legacy HTML framesets.

use std::collections::HashMap;
use std::sync::Arc;

use donnatella_css::Color;
use donnatella_dom::{Document, Namespace, NodeId, parse_html_integer};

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
    /// Center of the gutter, in parent viewport coordinates.
    pub coordinate: f64,
    track_sizes: Arc<[f64]>,
    pub container: [f64; 4],
    pub resizable: bool,
    pub bounds: [f64; 4],
    preceding_track_start: f64,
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
        let mut tracks = self.track_sizes.to_vec();
        let size = tracks[previous] + tracks[self.boundary];
        // Keep distant boundaries fixed and prevent either pane collapsing.
        const MIN_TRACK_SIZE: f64 = 8.0;
        if size < 2.0 * MIN_TRACK_SIZE {
            return false;
        }
        let before = (coordinate - self.bounds[axis + 2] / 2.0 - self.preceding_track_start)
            .clamp(MIN_TRACK_SIZE, size - MIN_TRACK_SIZE);
        tracks[previous] = before;
        tracks[self.boundary] = size - before;
        let entry = overrides.entry(self.frameset).or_default();
        match self.axis {
            DividerAxis::Columns => entry.columns = Some(tracks),
            DividerAxis::Rows => entry.rows = Some(tracks),
        }
        true
    }

    pub fn paint_strips(&self) -> impl Iterator<Item = ([f64; 4], Color)> + '_ {
        self.border_segments.iter().flat_map(|&[x, y, width, height]| {
            let strips = match self.axis {
                DividerAxis::Columns => [[x, y, width / 2.0, height], [x + width / 2.0, y, width / 2.0, height]],
                DividerAxis::Rows => [[x, y, width, height / 2.0], [x, y + height / 2.0, width, height / 2.0]],
            };
            let colors = [Color { r: 219, g: 222, b: 224, a: 1.0 }, Color { r: 140, g: 145, b: 153, a: 1.0 }];
            strips.into_iter().zip(colors)
        })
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
struct GutterStyle { enabled: bool, width: f64 }

impl GutterStyle {
    fn for_frameset(self, doc: &Document, node: NodeId) -> Self {
        let width = doc.get_attribute(node, "border").and_then(parse_html_integer).filter(|&width| width >= 0)
            .map_or(self.width, f64::from);
        let enabled = self.enabled && explicit_frameborder(doc, node) != Some(false);
        Self { enabled, width }
    }

    fn width(self) -> f64 {
        if self.enabled { self.width } else { 0.0 }
    }
}

#[derive(Clone, Copy)]
enum FrameEdge { Left, Right, Top, Bottom }

struct GridAxis {
    starts: Vec<f64>,
    sizes: Arc<[f64]>,
    gutter: f64,
}

impl GridAxis {
    fn new(spec: Option<&str>, start: f64, extent: f64, gutter: f64, overrides: Option<&[f64]>) -> Self {
        let spec = tracks(spec);
        let splits = spec.len().saturating_sub(1);
        let gutter = if splits == 0 { 0.0 } else { gutter.min(extent / splits as f64) };
        let sizes = track_sizes_overridden(&spec, extent - gutter * splits as f64, overrides);
        let mut position = start;
        let starts = sizes.iter().map(|size| {
            let track_start = position;
            position += size + gutter;
            track_start
        }).collect();
        Self { starts, sizes: sizes.into(), gutter }
    }

    fn len(&self) -> usize { self.sizes.len() }

    fn crosses_gutter(&self, before: f64, after: f64) -> bool {
        if self.gutter <= 0.0 { return false; }
        let Ok(index) = self.starts.binary_search_by(|start| start.total_cmp(&after)) else {
            return false;
        };
        index > 0 && before == self.starts[index - 1] + self.sizes[index - 1]
    }
}

struct FrameGrid { cols: GridAxis, rows: GridAxis }

impl FrameGrid {
    fn new(doc: &Document, node: NodeId, [x, y, width, height]: [f64; 4],
        gutter: GutterStyle, overrides: &HashMap<NodeId, TrackOverride>,
    ) -> Self {
        let custom = overrides.get(&node);
        let cols = GridAxis::new(doc.get_attribute(node, "cols"), x, width, gutter.width(),
            custom.and_then(|override_| override_.columns.as_deref()));
        let rows = GridAxis::new(doc.get_attribute(node, "rows"), y, height, gutter.width(),
            custom.and_then(|override_| override_.rows.as_deref()));
        Self { cols, rows }
    }

    fn cell(&self, index: usize) -> [f64; 4] {
        let column = index % self.cols.len();
        let row = index / self.cols.len();
        [self.cols.starts[column], self.rows.starts[row], self.cols.sizes[column], self.rows.sizes[row]]
    }

    fn children(&self, doc: &Document, node: NodeId) -> Vec<NodeId> {
        doc.children(node).iter().copied().filter(|&id| {
            doc.is_html_element(id, "frame") || doc.is_html_element(id, "frameset")
        }).take(self.cols.len().saturating_mul(self.rows.len())).collect()
    }
}

#[derive(Default)]
struct FrameEdgeState {
    spans: Vec<(f64, f64)>,
    resize_locked: bool,
}

impl FrameEdgeState {
    fn into_divider(
        mut self, frameset: NodeId, axis: DividerAxis, boundary: usize,
        tracks: &GridAxis, cross_tracks: &GridAxis, container: [f64; 4],
    ) -> FrameDivider {
        let start = tracks.starts[boundary] - tracks.gutter;
        let coordinate = start + tracks.gutter / 2.0;
        let bounds = match axis {
            DividerAxis::Columns => [start, container[1], tracks.gutter, container[3]],
            DividerAxis::Rows => [container[0], start, container[2], tracks.gutter],
        };
        let mut border_segments: Vec<[f64; 4]> = Vec::new();
        if tracks.gutter > 0.0 {
            self.spans.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
            let cross = usize::from(axis == DividerAxis::Columns);
            for (start, end) in self.spans {
                if end <= start { continue; }
                if let Some(last) = border_segments.last_mut() {
                    let last_end = last[cross] + last[cross + 2];
                    if start <= last_end || cross_tracks.crosses_gutter(last_end, start) {
                        last[cross + 2] = last[cross + 2].max(end - last[cross]);
                        continue;
                    }
                }
                let mut segment = bounds;
                segment[cross] = start;
                segment[cross + 2] = end - start;
                border_segments.push(segment);
            }
        }
        FrameDivider {
            frameset, axis, boundary, coordinate, track_sizes: tracks.sizes.clone(), container,
            resizable: tracks.gutter > 0.0 && !self.resize_locked,
            bounds, preceding_track_start: tracks.starts[boundary - 1], border_segments,
        }
    }
}

fn collect_frame_edge(
    doc: &Document,
    node: NodeId,
    gutter: GutterStyle,
    bounds: [f64; 4],
    edge: FrameEdge,
    overrides: &HashMap<NodeId, TrackOverride>,
    state: &mut FrameEdgeState,
) {
    if doc.is_html_element(node, "frame") {
        state.resize_locked |= doc.has_attribute(node, "noresize");
        if gutter.enabled && explicit_frameborder(doc, node) != Some(false) {
            let cross = usize::from(matches!(edge, FrameEdge::Left | FrameEdge::Right));
            state.spans.push((bounds[cross], bounds[cross] + bounds[cross + 2]));
        }
        return;
    }
    if !doc.is_html_element(node, "frameset") { return; }
    let gutter = gutter.for_frameset(doc, node);
    let grid = FrameGrid::new(doc, node, bounds, gutter, overrides);
    let children = grid.children(doc, node);
    match edge {
        FrameEdge::Left | FrameEdge::Right => {
            let column = if matches!(edge, FrameEdge::Left) { 0 } else { grid.cols.len() - 1 };
            for row in 0..grid.rows.len() {
                let index = row * grid.cols.len() + column;
                if let Some(&child) = children.get(index) {
                    collect_frame_edge(doc, child, gutter, grid.cell(index), edge, overrides, state);
                }
            }
        }
        FrameEdge::Top | FrameEdge::Bottom => {
            let row = if matches!(edge, FrameEdge::Top) { 0 } else { grid.rows.len() - 1 };
            for column in 0..grid.cols.len() {
                let index = row * grid.cols.len() + column;
                if let Some(&child) = children.get(index) {
                    collect_frame_edge(doc, child, gutter, grid.cell(index), edge, overrides, state);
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
        doc: &Document, set: NodeId, bounds: [f64; 4],
        gutter: GutterStyle, overrides: &HashMap<NodeId, TrackOverride>,
        out: &mut Vec<FrameSlot>, dividers: &mut Vec<FrameDivider>,
        container: &mut dyn FnMut(NodeId, [f64; 4]),
    ) {
        container(set, bounds);
        let gutter = gutter.for_frameset(doc, set);
        let grid = FrameGrid::new(doc, set, bounds, gutter, overrides);
        let children = grid.children(doc, set);
        let columns = grid.cols.len();
        let rows = grid.rows.len();
        for boundary in 1..columns {
            let mut edge = FrameEdgeState::default();
            for row in 0..rows {
                let left_index = row * columns + boundary - 1;
                let right_index = left_index + 1;
                let (Some(&left), Some(&right)) = (children.get(left_index), children.get(right_index)) else { continue };
                collect_frame_edge(doc, left, gutter,
                    grid.cell(left_index), FrameEdge::Right, overrides, &mut edge);
                collect_frame_edge(doc, right, gutter,
                    grid.cell(right_index), FrameEdge::Left, overrides, &mut edge);
            }
            dividers.push(edge.into_divider(set, DividerAxis::Columns, boundary, &grid.cols, &grid.rows, bounds));
        }
        for boundary in 1..rows {
            let mut edge = FrameEdgeState::default();
            for column in 0..columns {
                let above_index = (boundary - 1) * columns + column;
                let below_index = above_index + columns;
                let (Some(&above), Some(&below)) = (children.get(above_index), children.get(below_index)) else { continue };
                collect_frame_edge(doc, above, gutter,
                    grid.cell(above_index), FrameEdge::Bottom, overrides, &mut edge);
                collect_frame_edge(doc, below, gutter,
                    grid.cell(below_index), FrameEdge::Top, overrides, &mut edge);
            }
            dividers.push(edge.into_divider(set, DividerAxis::Rows, boundary, &grid.rows, &grid.cols, bounds));
        }
        for (index, child) in children.into_iter().enumerate() {
            let cell = grid.cell(index);
            if doc.is_html_element(child, "frameset") {
                visit(doc, child, cell, gutter, overrides, out, dividers, container);
            } else {
                out.push(FrameSlot { node: child, name: doc.frame_target_name(child).filter(|name| !name.is_empty()).map(str::to_owned), src: doc.get_attribute(child, "src").map(str::to_owned), bounds: cell });
            }
        }
    }
    let mut out = Vec::new();
    let mut dividers = Vec::new();
    visit(doc, root, [0.0, 0.0, width.max(0.0), height.max(0.0)],
        GutterStyle { enabled: true, width: 6.0 },
        overrides, &mut out, &mut dividers, container);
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
        for ([x, y, width, height], background) in divider.paint_strips() {
            let mut props = ResolvedProps::default();
            props.background = Some(background);
            let mut strip = BoxNode::new(BoxKind::Block, None, props);
            (strip.x, strip.y, strip.width, strip.height) = (x, y, width, height);
            root.children.push(strip);
        }
    }
    Some((BoxTree { root }, dividers))
}
