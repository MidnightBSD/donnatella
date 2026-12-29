//! Resolve collapsed borders on individual grid edges. The sparse lines hold
//! only edges that have an explicit border candidate.

use crate::box_tree::{
    BorderStyle, BoxNode, CollapsedBorderSegment, ResolvedProps, TableBorderStyle,
};
use donnatella_css::{Color, Length};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    Table,
    ColumnGroup,
    Column,
    RowGroup,
    Row,
    Cell,
}

#[derive(Clone, Copy)]
struct Candidate {
    width: f64,
    style: BorderStyle,
    color: Color,
    origin: Origin,
    row: usize,
    logical_col: usize,
}

impl Candidate {
    fn strength(&self, other: &Self) -> Ordering {
        (self.style == BorderStyle::Hidden)
            .cmp(&(other.style == BorderStyle::Hidden))
            .then(self.width.total_cmp(&other.width))
            .then(self.style.rank().cmp(&other.style.rank()))
            .then(self.origin.cmp(&other.origin))
    }

    fn compare(&self, other: &Self, horizontal: bool) -> Ordering {
        self.strength(other).then_with(|| {
            if horizontal {
                (other.row, other.logical_col).cmp(&(self.row, self.logical_col))
            } else {
                (other.logical_col, other.row).cmp(&(self.logical_col, self.row))
            }
        })
    }

    fn paint_width(&self) -> f64 {
        if self.style == BorderStyle::Hidden {
            0.0
        } else {
            self.width
        }
    }
}

type Line = BTreeMap<usize, Candidate>;

pub(crate) struct CollapsedGrid {
    horizontal: Vec<Line>,
    vertical: Vec<Line>,
    rtl: bool,
    reverse_rows: bool,
}

impl CollapsedGrid {
    pub(crate) fn new(rows: usize, cols: usize, rtl: bool) -> Self {
        Self::new_with_row_direction(rows, cols, rtl, false)
    }

    pub(crate) fn new_with_row_direction(rows: usize, cols: usize, rtl: bool, reverse_rows: bool) -> Self {
        Self {
            horizontal: vec![Line::new(); rows + 1],
            vertical: vec![Line::new(); cols + 1],
            rtl,
            reverse_rows,
        }
    }

    pub(crate) fn offer(
        &mut self,
        rows: Range<usize>,
        cols: Range<usize>,
        origin: Origin,
        props: &ResolvedProps,
        resolve: impl Fn(&Length, &ResolvedProps) -> f64,
    ) {
        let logical_col = if self.rtl {
            self.vertical.len() - 1 - cols.end
        } else {
            cols.start
        };
        let logical_row = if self.reverse_rows {
            self.horizontal.len() - 1 - rows.end
        } else {
            rows.start
        };
        let candidate = |side: usize| Candidate {
            width: resolve(&props.border_width[side], props).max(0.0),
            style: props.border_style[side],
            color: props.border_color[side],
            origin,
            row: logical_row,
            logical_col,
        };
        Self::offer_side(
            &mut self.horizontal[rows.start],
            cols.clone(),
            candidate(0),
            true,
        );
        Self::offer_side(
            &mut self.vertical[cols.end],
            rows.clone(),
            candidate(1),
            false,
        );
        Self::offer_side(
            &mut self.horizontal[rows.end],
            cols.clone(),
            candidate(2),
            true,
        );
        Self::offer_side(
            &mut self.vertical[cols.start],
            rows.clone(),
            candidate(3),
            false,
        );
    }

    fn offer_side(line: &mut Line, span: Range<usize>, candidate: Candidate, horizontal: bool) {
        if candidate.style == BorderStyle::None {
            return;
        }
        for segment in span {
            line.entry(segment)
                .and_modify(|winner| {
                    if candidate.compare(winner, horizontal).is_gt() {
                        *winner = candidate;
                    }
                })
                .or_insert(candidate);
        }
    }

    pub(crate) fn suppress_interior(&mut self, rows: Range<usize>, cols: Range<usize>) {
        fn remove(line: &mut Line, range: Range<usize>) {
            let keys: Vec<_> = line.range(range).map(|(&key, _)| key).collect();
            for key in keys {
                line.remove(&key);
            }
        }
        for line in &mut self.horizontal[rows.start + 1..rows.end] {
            remove(line, cols.clone());
        }
        for line in &mut self.vertical[cols.start + 1..cols.end] {
            remove(line, rows.clone());
        }
    }

    fn side_props(&self, rows: Range<usize>, cols: Range<usize>) -> [Option<Candidate>; 4] {
        fn widest(line: &Line, span: Range<usize>) -> Option<Candidate> {
            line.range(span).map(|(_, &winner)| winner).max_by(|a, b| {
                a.paint_width()
                    .total_cmp(&b.paint_width())
                    .then(a.strength(b))
            })
        }
        [
            widest(&self.horizontal[rows.start], cols.clone()),
            widest(&self.vertical[cols.end], rows.clone()),
            widest(&self.horizontal[rows.end], cols.clone()),
            widest(&self.vertical[cols.start], rows),
        ]
    }

    pub(crate) fn apply_table(&self, table: &mut BoxNode) {
        let winners = self.side_props(0..self.horizontal.len() - 1, 0..self.vertical.len() - 1);
        // The grid edge is the border center: the table reserves its outer
        // half and a cell touching that edge reserves the inner half.
        Self::apply(table, winners, 0.5);
    }

    pub(crate) fn apply_cell(&self, cell: &mut BoxNode, rows: Range<usize>, cols: Range<usize>) {
        let winners = self.side_props(rows, cols);
        Self::apply(cell, winners, 0.5);
    }

    pub(crate) fn restore(b: &mut BoxNode) {
        if let Some(author) = b.table_border_style.take() {
            b.props.border_width = author.width;
            b.props.border_style = author.style;
            b.props.border_color = author.color;
        }
    }

    fn apply(b: &mut BoxNode, winners: [Option<Candidate>; 4], fraction: f64) {
        b.table_border_style = Some(Box::new(TableBorderStyle {
            width: b.props.border_width,
            style: b.props.border_style,
            color: b.props.border_color,
        }));
        b.suppress_border_paint = true;
        for (side, winner) in winners.into_iter().enumerate() {
            b.props.border_width[side] =
                Length::Px(winner.map_or(0.0, |w| w.paint_width() * fraction));
            b.props.border_style[side] = winner.map_or(BorderStyle::None, |w| w.style);
            if let Some(winner) = winner {
                b.props.border_color[side] = winner.color;
            }
        }
    }

    pub(crate) fn paint_compacted_segments(
        &self,
        columns: (&[f64], &[bool]),
        rows: (&[f64], &[bool]),
        origin: [f64; 2],
    ) -> Vec<CollapsedBorderSegment> {
        let (widths, removed_columns) = columns;
        let (heights, removed_rows) = rows;
        let [x, y] = origin;
        if !removed_columns.iter().chain(removed_rows).any(|removed| *removed) {
            return self.paint_segments(widths, heights, x, y);
        }

        // Multiple grid lines can meet at the same edge after collapse.
        // Resolve conflicts at that edge once, skipping segments in removed tracks.
        fn lines(source: &[Line], across: &[bool], along: &[bool], horizontal: bool) -> Vec<Line> {
            let mut next = 0;
            let mut tracks = Vec::with_capacity(along.len());
            for &removed in along {
                let index = (!removed).then_some(next);
                next += usize::from(!removed);
                tracks.push(index);
            }
            let mut out = vec![Line::new()];
            let all_removed = across.iter().all(|removed| *removed);
            for (index, line) in source.iter().enumerate() {
                let merged = out.last_mut().unwrap();
                for (&segment, &candidate) in line {
                    let Some(segment) = tracks[segment] else { continue };
                    merged.entry(segment).and_modify(|winner| {
                        if candidate.compare(winner, horizontal).is_gt() {
                            *winner = candidate;
                        }
                    }).or_insert(candidate);
                }
                // Keep distinct outer edges even when the entire grid
                // between them is removed.
                if across.get(index) == Some(&false) || (all_removed && index == 0) {
                    out.push(Line::new());
                }
            }
            out
        }

        let visible_sizes = |sizes: &[f64], removed: &[bool]| {
            sizes.iter().copied().zip(removed)
                .filter_map(|(size, &removed)| (!removed).then_some(size))
                .collect::<Vec<_>>()
        };
        let mut widths = visible_sizes(widths, removed_columns);
        let mut heights = visible_sizes(heights, removed_rows);
        if widths.is_empty() {
            widths.push(0.0);
        }
        if heights.is_empty() {
            heights.push(0.0);
        }
        let compacted = Self {
            horizontal: lines(&self.horizontal, removed_rows, removed_columns, true),
            vertical: lines(&self.vertical, removed_columns, removed_rows, false),
            rtl: self.rtl,
            reverse_rows: self.reverse_rows,
        };
        compacted.paint_segments(&widths, &heights, x, y)
    }

    pub(crate) fn paint_segments(
        &self,
        cols: &[f64],
        rows: &[f64],
        x: f64,
        y: f64,
    ) -> Vec<CollapsedBorderSegment> {
        fn edges(start: f64, sizes: &[f64]) -> Vec<f64> {
            let mut positions = Vec::with_capacity(sizes.len() + 1);
            positions.push(start);
            let mut position = start;
            for size in sizes {
                position += size;
                positions.push(position);
            }
            positions
        }
        let xs = edges(x, cols);
        let ys = edges(y, rows);
        let mut segments = Vec::new();
        for (lines, along, across, horizontal) in [
            (&self.horizontal, &xs, &ys, true),
            (&self.vertical, &ys, &xs, false),
        ] {
            for (line_index, line) in lines.iter().enumerate() {
                let center = across[line_index];
                let mut entries = line.iter().peekable();
                while let Some((&start, &winner)) = entries.next() {
                    if winner.paint_width() == 0.0 {
                        continue;
                    }
                    let mut end = start + 1;
                    while let Some(&(&next, successor)) = entries.peek() {
                        if next != end
                            || winner.strength(successor) != Ordering::Equal
                            || winner.color != successor.color
                        {
                            break;
                        }
                        entries.next();
                        end += 1;
                    }
                    let (start, start_join) =
                        self.segment_end(along, line_index, start, true, horizontal, winner);
                    let (end, end_join) =
                        self.segment_end(along, line_index, end, false, horizontal, winner);
                    segments.push((
                        winner,
                        CollapsedBorderSegment {
                            horizontal,
                            center,
                            start,
                            end,
                            start_join,
                            end_join,
                            width: winner.width,
                            style: winner.style,
                            color: winner.color,
                        },
                    ));
                }
            }
        }
        // At intersections paint weaker edges first so the stronger edge
        // owns their overlap.
        segments.sort_by(|(a, _), (b, _)| a.strength(b));
        segments.into_iter().map(|(_, segment)| segment).collect()
    }

    fn segment_end(
        &self,
        along: &[f64],
        line: usize,
        endpoint: usize,
        start: bool,
        horizontal: bool,
        border: Candidate,
    ) -> (f64, f64) {
        let center = along[endpoint];
        let (parallel, perpendicular) = if horizontal {
            (&self.horizontal, &self.vertical)
        } else {
            (&self.vertical, &self.horizontal)
        };
        let painted = |candidate: &&Candidate| candidate.paint_width() > 0.0;
        let opposite = if start {
            endpoint.checked_sub(1)
        } else {
            Some(endpoint)
        };
        if opposite
            .and_then(|index| parallel[line].get(&index))
            .filter(painted)
            .is_some()
        {
            return (center, 0.0);
        }
        let before = line
            .checked_sub(1)
            .and_then(|index| perpendicular[endpoint].get(&index));
        let after = perpendicular[endpoint].get(&line);
        let (neighbor, far) = match (before.filter(painted), after.filter(painted)) {
            (Some(border), None) => (border, true),
            (None, Some(border)) => (border, false),
            (Some(before), Some(after)) => {
                let across_width = before.width.max(after.width);
                if border.style == BorderStyle::Solid && border.color.a == 1.0
                    && before.style == BorderStyle::Solid && after.style == BorderStyle::Solid
                    && border.width > across_width
                {
                    // The stronger stem owns the full width of the weaker
                    // through border at a T-junction.
                    let extension = across_width / 2.0;
                    return (if start { center - extension } else { center + extension }, 0.0);
                }
                return (center, 0.0);
            }
            (None, None) => return (center, 0.0),
        };
        let half = neighbor.paint_width() / 2.0;
        if border.style == BorderStyle::Solid
            && neighbor.style == BorderStyle::Solid
            && border.color == neighbor.color
            && border.color.a == 1.0
        {
            // Identical solid colors can cover the corner with one
            // rectangular extension, also avoiding an antialias seam.
            let extra = if horizontal { half } else { 0.0 };
            return (
                if start {
                    center - extra
                } else {
                    center + extra
                },
                0.0,
            );
        }
        (center, if start == far { half } else { -half })
    }
}
