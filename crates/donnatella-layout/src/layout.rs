//! Block + inline layout. Positions every box in the tree (absolute
//! coordinates, origin at the viewport top-left).
//!
//! Phase-3 scope: block layout with width/margin/padding/border, height
//! auto, simple greedy line breaking for inline content, text-align,
//! replaced boxes, floats with `clear`, and `position`
//! static/relative/absolute/fixed. No margin collapsing or table layout
//! yet (documented deviations).

use crate::box_tree::{BoxKind, BoxNode, BoxTree, ClearSide, Display, FloatSide, LineHeight, Position, ResolvedProps, TextAlign};
use donnatella_css::{FontSpec, Length};
use donnatella_dom::NodeId;
use std::cell::Cell;

/// A placed float rectangle (absolute coords).
#[derive(Clone, Copy, Debug)]
pub struct FloatRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub side: FloatSide,
}

impl FloatRect {
    /// Does this float intrude into the vertical band [y0, y1)?
    fn intrudes(&self, y0: f64, y1: f64) -> bool {
        self.y < y1 && self.y + self.h > y0
    }
}

/// Width of all left/right floats intruding into [y0, y1).
fn float_intrusion(floats: &[FloatRect], y0: f64, y1: f64, side: FloatSide) -> f64 {
    floats
        .iter()
        .filter(|f| f.side == side && f.intrudes(y0, y1))
        .map(|f| f.w)
        .sum()
}

/// Text measurement, supplied by the renderer (pango in `donnatella-render`, a
/// mock in tests) so this crate stays toolkit-independent.
pub trait FontMetrics {
    /// width of `text` in px at the given font
    fn text_width(&self, text: &str, font: &FontSpec) -> f64;
    /// natural line height in px for the font
    fn natural_line_height(&self, font: &FontSpec) -> f64;
}

pub struct Layout<'a> {
    pub metrics: &'a dyn FontMetrics,
    pub root_font_size: f64,
    /// viewport width, set by [`Layout::run`]; used for `position: fixed`
    pub viewport_width: Cell<f64>,
    /// viewport height, set by [`Layout::run_with_viewport`]; percentage
    /// heights (`height: 50%`) resolve against this. `None` means the
    /// containing block's height depends on content (CSS 2.1 §10.5), in
    /// which case percentage heights behave as `auto`.
    pub viewport_height: Cell<Option<f64>>,
}

impl<'a> Layout<'a> {
    pub fn new(metrics: &'a dyn FontMetrics) -> Self {
        Layout {
            metrics,
            root_font_size: 16.0,
            viewport_width: Cell::new(0.0),
            viewport_height: Cell::new(None),
        }
    }

    pub fn run(&self, tree: &mut BoxTree, viewport_width: f64) {
        self.run_with_viewport(tree, viewport_width, None);
    }

    /// Like [`Layout::run`], but also sets the viewport height used to
    /// resolve percentage heights.
    pub fn run_with_viewport(&self, tree: &mut BoxTree, viewport_width: f64, viewport_height: Option<f64>) {
        self.viewport_width.set(viewport_width);
        self.viewport_height.set(viewport_height);
        let mut floats = Vec::new();
        layout_block_f(
            &mut tree.root,
            0.0,
            0.0,
            viewport_width,
            self,
            &mut floats,
            (0.0, 0.0, viewport_width, viewport_height.unwrap_or(f64::INFINITY)),
        );
    }

    fn em_base(&self, props: &ResolvedProps) -> f64 {
        props.font.size_px
    }

    fn resolve_len(&self, l: &Length, props: &ResolvedProps, pct_base: Option<f64>) -> f64 {
        l.to_px(self.em_base(props), self.root_font_size, pct_base)
    }

    /// Resolve a `height` value. Percentages resolve against the viewport
    /// height when known; when it is not (height depends on content),
    /// CSS 2.1 §10.5 says treat the percentage as `auto`, so we return None.
    fn resolve_height(&self, l: &Length, props: &ResolvedProps, containing_width: f64) -> Option<f64> {
        match l {
            Length::Percent(_) => self
                .viewport_height
                .get()
                .map(|vh| l.to_px(self.em_base(props), self.root_font_size, Some(vh))),
            _ => Some(self.resolve_len(l, props, Some(containing_width))),
        }
    }

    fn line_height_px(&self, props: &ResolvedProps) -> f64 {
        match props.line_height {
            LineHeight::Normal => self.metrics.natural_line_height(&props.font),
            LineHeight::Number(n) => n * props.font.size_px,
            LineHeight::Length(ref l) => self.resolve_len(l, props, None),
        }
    }

    /// CSS 10.4/10.7: clamp a used width by max-width then min-width
    /// (min wins when min > max).
    fn clamp_width(&self, w: f64, props: &ResolvedProps, pct_base: f64) -> f64 {
        let mut w = w;
        if let Some(mx) = props.max_width {
            w = w.min(self.resolve_len(&mx, props, Some(pct_base)));
        }
        if let Some(mn) = props.min_width {
            w = w.max(self.resolve_len(&mn, props, Some(pct_base)));
        }
        w
    }

    fn clamp_height(&self, h: f64, props: &ResolvedProps, pct_base: Option<f64>) -> f64 {
        let mut h = h;
        if let Some(mx) = props.max_height {
            h = h.min(self.resolve_len(&mx, props, pct_base));
        }
        if let Some(mn) = props.min_height {
            h = h.max(self.resolve_len(&mn, props, pct_base));
        }
        h
    }
}

/// Containing block for absolutely positioned descendants:
/// (x, y, width, height) of the padding box of the nearest positioned
/// ancestor, or of the viewport.
type Cb = (f64, f64, f64, f64);

fn layout_block_f(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
) -> f64 {
    let props = b.props.clone();
    if props.display == Display::Table {
        return layout_table_f(b, x, y, containing_width, l, floats, cb);
    }
    let margin = [
        l.resolve_len(&props.margin[0], &props, Some(containing_width)),
        l.resolve_len(&props.margin[1], &props, Some(containing_width)),
        l.resolve_len(&props.margin[2], &props, Some(containing_width)),
        l.resolve_len(&props.margin[3], &props, Some(containing_width)),
    ];
    let padding = [
        l.resolve_len(&props.padding[0], &props, Some(containing_width)),
        l.resolve_len(&props.padding[1], &props, Some(containing_width)),
        l.resolve_len(&props.padding[2], &props, Some(containing_width)),
        l.resolve_len(&props.padding[3], &props, Some(containing_width)),
    ];
    let border = [
        l.resolve_len(&props.border_width[0], &props, None),
        l.resolve_len(&props.border_width[1], &props, None),
        l.resolve_len(&props.border_width[2], &props, None),
        l.resolve_len(&props.border_width[3], &props, None),
    ];

    // width
    let specified_width = props
        .width
        .map(|w| l.clamp_width(l.resolve_len(&w, &props, Some(containing_width)), &props, containing_width));
    let (width, ml, _mr) = match specified_width {
        Some(w) => {
            let total = containing_width - w;
            let (ml, mr) = if matches!(props.margin[3], Length::Auto) && matches!(props.margin[1], Length::Auto) {
                (total / 2.0, total / 2.0)
            } else if matches!(props.margin[3], Length::Auto) {
                (total - margin[1], margin[1])
            } else if matches!(props.margin[1], Length::Auto) {
                (margin[3], total - margin[3])
            } else {
                (margin[3], margin[1])
            };
            (w, ml, mr)
        }
        None => (
            containing_width - margin[1] - margin[3] - padding[1] - padding[3] - border[1] - border[3],
            margin[3],
            margin[1],
        ),
    };

    b.x = x + ml;
    b.y = y + margin[0];
    b.width = width;

    // `clear`: push this box's top edge below earlier floats
    if props.clear != ClearSide::None {
        let clear_y = floats
            .iter()
            .filter(|f| match (props.clear, f.side) {
                (ClearSide::Left, FloatSide::Left) => true,
                (ClearSide::Right, FloatSide::Right) => true,
                (ClearSide::Both, _) => true,
                _ => false,
            })
            .map(|f| f.y + f.h)
            .fold(0.0, f64::max);
        if clear_y > b.y {
            b.y = clear_y;
        }
    }

    let content_x = b.x + border[3] + padding[3];
    let content_y = b.y + border[0] + padding[0];
    let content_width = (width - padding[1] - padding[3] - border[1] - border[3]).max(0.0);

    // absolutely/fixed positioned children are taken out of flow
    let mut abs: Vec<BoxNode> = Vec::new();
    let mut i = 0;
    while i < b.children.len() {
        if matches!(b.children[i].props.position, Position::Absolute | Position::Fixed) {
            abs.push(b.children.remove(i));
        } else {
            i += 1;
        }
    }

    // lay out children
    let mut cursor_y = content_y;
    let mut i = 0;
    while i < b.children.len() {
        if b.children[i].props.float != FloatSide::None
            && b.children[i].kind != BoxKind::Block
            && b.children[i].kind != BoxKind::AnonymousBlock
        {
            // floated inline-level/replaced box: place it and keep going
            layout_float(&mut b.children[i], content_x, cursor_y, content_width, l, floats, cb);
            i += 1;
        } else if b.children[i].props.float != FloatSide::None {
            // floated block box
            layout_float(&mut b.children[i], content_x, cursor_y, content_width, l, floats, cb);
            i += 1;
        } else if matches!(
            b.children[i].kind,
            BoxKind::Block | BoxKind::AnonymousBlock | BoxKind::Table | BoxKind::TableRow | BoxKind::TableCell
        ) {
            let h = layout_block_f(&mut b.children[i], content_x, cursor_y, content_width, l, floats, cb);
            if b.children[i].props.position == Position::Relative {
                let (dx, dy) = relative_offset(&b.children[i].props, l, content_width);
                translate(&mut b.children[i], dx, dy);
            }
            cursor_y += h;
            i += 1;
        } else {
            // gather inline run
            let start = i;
            while i < b.children.len()
                && !matches!(b.children[i].kind, BoxKind::Block | BoxKind::AnonymousBlock)
                && b.children[i].props.float == FloatSide::None
            {
                i += 1;
            }
            let run: Vec<BoxNode> = b.children[start..i].to_vec();
            b.children.splice(start..i, Vec::new());
            let (lines, run_height) = layout_inline_run_f(
                run,
                content_x,
                cursor_y,
                content_width,
                l,
                b.props.text_align,
                floats,
            );
            let line_count = lines.len();
            b.children.splice(start..start, lines);
            i = start + line_count;
            cursor_y += run_height;
        }
    }

    let content_height = cursor_y - content_y;
    let specified_height = props
        .height
        .and_then(|h| l.resolve_height(&h, &props, containing_width));
    let used_height = l.clamp_height(
        specified_height.unwrap_or(content_height),
        &props,
        l.viewport_height.get(),
    );
    b.height = used_height + padding[0] + padding[2] + border[0] + border[2];

    // place the out-of-flow children: against this block's padding box when
    // it is itself positioned, otherwise against the inherited containing block
    if !abs.is_empty() {
        let child_cb: Cb = if props.position != Position::Static {
            (
                b.x + border[3],
                b.y + border[0],
                (b.width - border[1] - border[3]).max(0.0),
                (b.height - border[0] - border[2]).max(0.0),
            )
        } else {
            cb
        };
        for mut child in abs {
            layout_abs(&mut child, child_cb, l, floats);
            b.children.push(child);
        }
    }
    // height of the margin box relative to y; `clear` may have pushed b.y down
    (b.y - y) + b.height + margin[2]
}

/// Minimum content width: the widest unbreakable word (plus padding/border).
fn min_content_width(b: &BoxNode, l: &Layout) -> f64 {
    let pad_border = |p: &ResolvedProps| -> f64 {
        let em = p.font.size_px;
        let s = |x: &Length| x.to_px(em, l.root_font_size, None);
        s(&p.padding[1]) + s(&p.padding[3]) + s(&p.border_width[1]) + s(&p.border_width[3])
    };
    match b.kind {
        BoxKind::TextRun => {
            let longest = b
                .text
                .split_whitespace()
                .map(|w| l.metrics.text_width(w, &b.props.font))
                .fold(0.0, f64::max);
            longest + pad_border(&b.props)
        }
        BoxKind::Replaced => {
            let (w, _) = replaced_size(b, l);
            w + pad_border(&b.props)
        }
        _ => {
            let inner = b.children.iter().map(|c| min_content_width(c, l)).fold(0.0, f64::max);
            inner + pad_border(&b.props)
        }
    }
}

/// Lay out a `display: table` box (CSS 2.1 §17.5 automatic table layout,
/// simplified: border-spacing 0, no border-collapse merging, `colspan`
/// supported for cell widths). Returns the margin-box height like
/// [`layout_block_f`].
fn layout_table_f(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
) -> f64 {
    let props = b.props.clone();
    let margin = [
        l.resolve_len(&props.margin[0], &props, Some(containing_width)),
        l.resolve_len(&props.margin[1], &props, Some(containing_width)),
        l.resolve_len(&props.margin[2], &props, Some(containing_width)),
        l.resolve_len(&props.margin[3], &props, Some(containing_width)),
    ];
    let padding = [
        l.resolve_len(&props.padding[0], &props, Some(containing_width)),
        l.resolve_len(&props.padding[1], &props, Some(containing_width)),
        l.resolve_len(&props.padding[2], &props, Some(containing_width)),
        l.resolve_len(&props.padding[3], &props, Some(containing_width)),
    ];
    let border = [
        l.resolve_len(&props.border_width[0], &props, None),
        l.resolve_len(&props.border_width[1], &props, None),
        l.resolve_len(&props.border_width[2], &props, None),
        l.resolve_len(&props.border_width[3], &props, None),
    ];
    let collapse = props.border_collapse;
    let (hs, vs) = if collapse {
        (0.0, 0.0)
    } else {
        (
            l.resolve_len(&props.border_spacing[0], &props, Some(containing_width)),
            l.resolve_len(&props.border_spacing[1], &props, Some(containing_width)),
        )
    };

    let avail = (containing_width - margin[1] - margin[3] - padding[1] - padding[3] - border[1] - border[3]).max(0.0);
    let specified = props
        .width
        .map(|w| l.clamp_width(l.resolve_len(&w, &props, Some(containing_width)), &props, containing_width));

    // collect rows, flattening row groups; stray children become one-cell rows
    let mut rows: Vec<BoxNode> = Vec::new();
    for child in std::mem::take(&mut b.children) {
        match child.props.display {
            Display::TableRow => rows.push(child),
            Display::TableRowGroup => {
                for c in child.children {
                    if c.props.display == Display::TableRow {
                        rows.push(c);
                    }
                }
            }
            _ => {
                let mut cell = BoxNode::new(
                    BoxKind::TableCell,
                    None,
                    ResolvedProps {
                        display: Display::TableCell,
                        ..Default::default()
                    },
                );
                cell.children = vec![child];
                let mut row = BoxNode::new(
                    BoxKind::TableRow,
                    None,
                    ResolvedProps {
                        display: Display::TableRow,
                        ..Default::default()
                    },
                );
                row.children = vec![cell];
                rows.push(row);
            }
        }
    }
    let nrows = rows.len();
    if nrows == 0 {
        b.x = x + margin[3];
        b.y = y + margin[0];
        b.width = specified.unwrap_or(0.0);
        b.height = padding[0] + padding[2] + border[0] + border[2];
        return (b.y - y) + b.height + margin[2];
    }

    // pass 1: grid placement with colspan/rowspan -> (col, colspan, rowspan) per cell
    let mut placements: Vec<Vec<(usize, usize, usize)>> = Vec::with_capacity(nrows);
    let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); nrows];
    let mut ncols = 1usize;
    for r in 0..nrows {
        let mut cursor = 0usize;
        let mut pl = Vec::new();
        for cell in &rows[r].children {
            let cs = cell.colspan.max(1);
            let rs = cell.rowspan.max(1);
            while cursor < occupied[r].len() && occupied[r][cursor] {
                cursor += 1;
            }
            while occupied[r].len() < cursor + cs {
                occupied[r].push(false);
            }
            for rr in r..(r + rs).min(nrows) {
                while occupied[rr].len() < cursor + cs {
                    occupied[rr].push(false);
                }
                for c in cursor..cursor + cs {
                    occupied[rr][c] = true;
                }
            }
            pl.push((cursor, cs, rs));
            ncols = ncols.max(cursor + cs);
            cursor += cs;
        }
        placements.push(pl);
    }

    // pass 2: column widths — <col> widths first, then preferred/min content widths
    let mut pref = vec![0.0f64; ncols];
    let mut minw = vec![0.0f64; ncols];
    for r in 0..nrows {
        for (i, &(col, cs, _rs)) in placements[r].iter().enumerate() {
            if cs == 1 && col < ncols {
                let cell = &rows[r].children[i];
                pref[col] = pref[col].max(max_content_width(cell, l));
                minw[col] = minw[col].max(min_content_width(cell, l));
            }
        }
    }
    let spacing_total = (ncols + 1) as f64 * hs;
    let content_w = match specified {
        Some(w) => (w - padding[1] - padding[3] - border[1] - border[3]).max(0.0),
        None => pref.iter().sum::<f64>().min(avail),
    };
    // space available for the columns themselves (border-spacing eats the rest);
    // an auto-width table grows to fit content + spacing
    let col_space = match specified {
        Some(_) => (content_w - spacing_total).max(0.0),
        None => content_w.min((avail - spacing_total).max(0.0)),
    };
    // resolve <col> widths (% against col_space)
    let mut col_w = vec![None::<f64>; ncols];
    for (c, wl) in b.col_widths.iter().enumerate().take(ncols) {
        if !matches!(wl, Length::Auto) {
            col_w[c] = Some(l.resolve_len(wl, &props, Some(col_space)).min(col_space));
        }
    }
    let mut cols = vec![0.0f64; ncols];
    let free: Vec<usize> = (0..ncols).filter(|&c| col_w[c].is_none()).collect();
    let fixed: f64 = (0..ncols).filter(|&c| col_w[c].is_some()).map(|c| col_w[c].unwrap()).sum();
    let remaining = (col_space - fixed).max(0.0);
    let sum_pref_free: f64 = free.iter().map(|&c| pref[c]).sum();
    let sum_min_free: f64 = free.iter().map(|&c| minw[c]).sum();
    if free.is_empty() {
        // all columns specified: distribute any leftover table width evenly
        let extra = remaining / ncols as f64;
        for c in 0..ncols {
            cols[c] = col_w[c].unwrap_or(0.0) + extra;
        }
    } else {
        for &c in &free {
            if sum_pref_free <= remaining {
                let extra = remaining - sum_pref_free;
                cols[c] = pref[c] + if sum_pref_free > 0.0 { extra * pref[c] / sum_pref_free } else { extra / free.len() as f64 };
            } else if sum_min_free > 0.0 && sum_min_free <= remaining {
                let extra = remaining - sum_min_free;
                let total_diff: f64 = free.iter().map(|&c| (pref[c] - minw[c]).max(0.0)).sum();
                let d = (pref[c] - minw[c]).max(0.0);
                cols[c] = minw[c] + if total_diff > 0.0 { extra * d / total_diff } else { extra / free.len() as f64 };
            } else if sum_min_free > 0.0 {
                cols[c] = minw[c] * remaining / sum_min_free;
            } else {
                cols[c] = remaining / free.len().max(1) as f64;
            }
        }
        for c in 0..ncols {
            if let Some(w) = col_w[c] {
                cols[c] = w;
            }
        }
    }

    // pass 3: border-collapse — resolve shared grid lines, halve internal
    // borders onto the adjacent cells, outer lines onto the table box
    if collapse {
        let mut vert = vec![0.0f64; ncols + 1];
        let mut horiz = vec![0.0f64; nrows + 1];
        vert[0] = border[3];
        vert[ncols] = border[1];
        horiz[0] = border[0];
        horiz[nrows] = border[2];
        for r in 0..nrows {
            for (i, &(col, cs, _rs)) in placements[r].iter().enumerate() {
                let cell = &rows[r].children[i];
                let bw = cell.props.border_width;
                let px = |x: &Length| l.resolve_len(x, &cell.props, None);
                vert[col] = vert[col].max(px(&bw[3]));
                vert[col + cs] = vert[col + cs].max(px(&bw[1]));
                horiz[r] = horiz[r].max(px(&bw[0]));
                horiz[r + 1] = horiz[r + 1].max(px(&bw[2]));
            }
        }
        b.props.border_width = [
            Length::Px(horiz[0]),
            Length::Px(vert[ncols]),
            Length::Px(horiz[nrows]),
            Length::Px(vert[0]),
        ];
        for r in 0..nrows {
            for (i, &(col, cs, _rs)) in placements[r].iter().enumerate() {
                let cell = &mut rows[r].children[i];
                cell.props.border_width = [
                    Length::Px(if r == 0 { 0.0 } else { horiz[r] / 2.0 }),
                    Length::Px(if col + cs == ncols { 0.0 } else { vert[col + cs] / 2.0 }),
                    Length::Px(if r + 1 == nrows { 0.0 } else { horiz[r + 1] / 2.0 }),
                    Length::Px(if col == 0 { 0.0 } else { vert[col] / 2.0 }),
                ];
            }
        }
    }

    // pass 4: lay out each cell at its final column width (at y=0), measure
    let content_x = x + margin[3] + border[3] + padding[3] + hs;
    let table_inner_w = cols.iter().sum::<f64>() + (ncols + 1) as f64 * hs;
    let cell_w_of = |col: usize, cs: usize| -> f64 {
        cols[col..(col + cs).min(ncols)].iter().sum::<f64>() + (cs.saturating_sub(1)) as f64 * hs
    };
    let cell_x_of = |col: usize| -> f64 { content_x + cols[..col].iter().sum::<f64>() + col as f64 * hs };
    let mut cell_h: Vec<Vec<f64>> = Vec::with_capacity(nrows);
    for r in 0..nrows {
        let mut hs_row = Vec::new();
        for (i, cell) in rows[r].children.iter_mut().enumerate() {
            let (col, cs, _rs) = placements[r][i];
            let cw = cell_w_of(col, cs);
            let cp = cell.props.clone();
            let cml = l.resolve_len(&cp.margin[3], &cp, Some(cw));
            let cmr = l.resolve_len(&cp.margin[1], &cp, Some(cw));
            let cpl = l.resolve_len(&cp.padding[3], &cp, Some(cw));
            let cpr = l.resolve_len(&cp.padding[1], &cp, Some(cw));
            let cbl = l.resolve_len(&cp.border_width[3], &cp, None);
            let cbr = l.resolve_len(&cp.border_width[1], &cp, None);
            let containing = cw + cml + cmr + cpl + cpr + cbl + cbr;
            let h = layout_block_f(cell, cell_x_of(col), 0.0, containing, l, floats, cb);
            cell.width = cw;
            hs_row.push(h);
        }
        cell_h.push(hs_row);
    }
    // row heights: rowspan==1 cells set them; rowspan>1 cells stretch rows
    let mut row_h = vec![0.0f64; nrows];
    for r in 0..nrows {
        for (i, &(_col, _cs, rs)) in placements[r].iter().enumerate() {
            if rs == 1 {
                row_h[r] = row_h[r].max(cell_h[r][i]);
            }
        }
    }
    for r in 0..nrows {
        for (i, &(_col, _cs, rs)) in placements[r].iter().enumerate() {
            if rs > 1 {
                let end = (r + rs).min(nrows);
                let spanned: f64 = (r..end).map(|x| row_h[x]).sum();
                if cell_h[r][i] > spanned {
                    let deficit = (cell_h[r][i] - spanned) / (end - r) as f64;
                    for rr in r..end {
                        row_h[rr] += deficit;
                    }
                }
            }
        }
    }
    // pass 5: final positions
    b.x = x + margin[3];
    b.y = y + margin[0];
    if props.clear != ClearSide::None {
        let clear_y = floats
            .iter()
            .filter(|f| match (props.clear, f.side) {
                (ClearSide::Left, FloatSide::Left) => true,
                (ClearSide::Right, FloatSide::Right) => true,
                (ClearSide::Both, _) => true,
                _ => false,
            })
            .map(|f| f.y + f.h)
            .fold(0.0, f64::max);
        if clear_y > b.y {
            b.y = clear_y;
        }
    }
    let content_x = b.x + border[3] + padding[3] + hs;
    b.width = table_inner_w + padding[1] + padding[3] + border[1] + border[3];
    let mut cursor_y = b.y + border[0] + padding[0] + vs;
    for r in 0..nrows {
        let row_y = cursor_y;
        for (i, cell) in rows[r].children.iter_mut().enumerate() {
            let (col, _cs, rs) = placements[r][i];
            let cx = cell_x_of(col);
            translate(cell, cx - cell.x, row_y - cell.y);
            if rs > 1 {
                let end = (r + rs).min(nrows);
                cell.height = (r..end).map(|x| row_h[x]).sum();
            }
        }
        rows[r].x = content_x;
        rows[r].y = row_y;
        rows[r].width = table_inner_w;
        rows[r].height = row_h[r];
        cursor_y += row_h[r] + vs;
    }
    b.children = rows;
    b.height = (cursor_y - vs - b.y) + padding[2] + border[2];
    (b.y - y) + b.height + margin[2]
}

/// Compute the (w, h) of a replaced box: CSS width/height > HTML width/height
/// attrs > intrinsic size > 300x150, preserving aspect ratio when only one
/// dimension is specified.
fn replaced_size(b: &BoxNode, l: &Layout) -> (f64, f64) {
    let css_w = b.props.width.map(|w| l.resolve_len(&w, &b.props, None));
    let css_h = b.props.height.map(|h| l.resolve_len(&h, &b.props, l.viewport_height.get()));
    let (attr_w, attr_h) = b.attr_size.unwrap_or((0.0, 0.0));
    let (nat_w, nat_h) = b.natural_size.unwrap_or((0.0, 0.0));
    let has_attr_w = b.attr_size.map(|(w, _)| w > 0.0).unwrap_or(false);
    let has_attr_h = b.attr_size.map(|(_, h)| h > 0.0).unwrap_or(false);
    let aspect = if nat_w > 0.0 && nat_h > 0.0 {
        Some(nat_h / nat_w)
    } else {
        None
    };
    let mut w = css_w
        .or(if has_attr_w { Some(attr_w) } else { None })
        .or(if nat_w > 0.0 { Some(nat_w) } else { None })
        .unwrap_or(300.0);
    let mut h = css_h
        .or(if has_attr_h { Some(attr_h) } else { None })
        .or(if nat_h > 0.0 { Some(nat_h) } else { None })
        .unwrap_or(150.0);
    if css_w.is_some() && css_h.is_none() && !has_attr_h {
        if let Some(a) = aspect {
            h = w * a;
        }
    }
    if css_h.is_some() && css_w.is_none() && !has_attr_w {
        if let Some(a) = aspect {
            w = h / a;
        }
    }
    (w, h)
}

/// Place a floated box at (content_x, y) and record its float rect.
fn layout_float(
    b: &mut BoxNode,
    content_x: f64,
    y: f64,
    content_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
) {
    let side = b.props.float;
    // `clear` on a float pushes it below earlier floats
    let mut y = y;
    if b.props.clear != ClearSide::None {
        let clear_y = floats
            .iter()
            .filter(|f| match (b.props.clear, f.side) {
                (ClearSide::Left, FloatSide::Left) => true,
                (ClearSide::Right, FloatSide::Right) => true,
                (ClearSide::Both, _) => true,
                _ => false,
            })
            .map(|f| f.y + f.h)
            .fold(0.0, f64::max);
        if clear_y > y {
            y = clear_y;
        }
    }
    if b.kind == BoxKind::Replaced {
        let (w, h) = replaced_size(b, l);
        let intr = float_intrusion(floats, y, y + h, side);
        let x = match side {
            FloatSide::Left => content_x + intr,
            FloatSide::Right => content_x + content_width - intr - w,
            FloatSide::None => content_x,
        };
        b.x = x;
        b.y = y;
        b.width = w;
        b.height = h;
        floats.push(FloatRect { x, y, w, h, side });
        return;
    }
    // block-level float; pin the resolved width so layout_block_f does not
    // re-resolve the percentage against the float's own width
    let w = b
        .props
        .width
        .map(|w| l.resolve_len(&w, &b.props, Some(content_width)))
        .unwrap_or(content_width);
    b.props.width = Some(Length::Px(w));
    let intr = float_intrusion(floats, y, y + 1.0, side);
    let x = match side {
        FloatSide::Left => content_x + intr,
        FloatSide::Right => content_x + content_width - intr - w,
        FloatSide::None => content_x,
    };
    let h = layout_block_f(b, x, y, w, l, floats, cb);
    floats.push(FloatRect {
        x: b.x,
        y: b.y,
        w: b.width,
        h,
        side,
    });
}

/// Shift a box and its whole subtree (used for `position: relative`).
fn translate(b: &mut BoxNode, dx: f64, dy: f64) {
    b.x += dx;
    b.y += dy;
    for c in &mut b.children {
        translate(c, dx, dy);
    }
}

/// Offset for `position: relative`: left wins over right, top over bottom.
/// Relative offsets shift the box visually without affecting the flow.
fn relative_offset(props: &ResolvedProps, l: &Layout, pct_base: f64) -> (f64, f64) {
    let resolve = |v: Option<Length>, base: Option<f64>| v.map(|v| l.resolve_len(&v, props, base)).unwrap_or(0.0);
    let dx = resolve(props.offset[3], Some(pct_base)) - resolve(props.offset[1], Some(pct_base));
    let dy = resolve(props.offset[0], None) - resolve(props.offset[2], None);
    (dx, dy)
}

/// Approximate max-content (preferred) width of a box, used for
/// shrink-to-fit sizing of absolutely positioned boxes with `width: auto`.
/// Inline-level children sum; block children take the max.
fn max_content_width(b: &BoxNode, l: &Layout) -> f64 {
    if let Some(w) = b.props.width {
        return l.resolve_len(&w, &b.props, None);
    }
    let pad_border = |p: &ResolvedProps| -> f64 {
        let em = p.font.size_px;
        let s = |x: &Length| x.to_px(em, l.root_font_size, None);
        s(&p.padding[1]) + s(&p.padding[3]) + s(&p.border_width[1]) + s(&p.border_width[3])
    };
    match b.kind {
        BoxKind::TextRun => {
            let t = if b.props.white_space_pre {
                b.text.clone()
            } else {
                collapse_ws(&b.text)
            };
            l.metrics.text_width(&t, &b.props.font) + pad_border(&b.props)
        }
        BoxKind::Replaced => {
            let (w, _) = replaced_size(b, l);
            w + pad_border(&b.props)
        }
        _ => {
            let inline = !b.children.is_empty()
                && b.children
                    .iter()
                    .all(|c| matches!(c.kind, BoxKind::Inline | BoxKind::TextRun | BoxKind::Replaced)
                        && c.props.float == FloatSide::None);
            let inner = if inline {
                b.children.iter().map(|c| max_content_width(c, l)).sum()
            } else {
                b.children.iter().map(|c| max_content_width(c, l)).fold(0.0, f64::max)
            };
            inner + pad_border(&b.props)
        }
    }
}

/// Position and lay out an absolutely/fixed positioned box. `cb` is the
/// containing block: the padding box of the nearest positioned ancestor,
/// or the viewport for `fixed` (and for boxes with no positioned ancestor).
fn layout_abs(b: &mut BoxNode, cb: Cb, l: &Layout, floats: &mut Vec<FloatRect>) {
    let fixed = b.props.position == Position::Fixed;
    let (cbx, cby, cbw, cbh) = if fixed {
        (
            0.0,
            0.0,
            l.viewport_width.get(),
            l.viewport_height.get().unwrap_or(f64::INFINITY),
        )
    } else {
        cb
    };
    let props = b.props.clone();
    let ml = l.resolve_len(&props.margin[3], &props, Some(cbw));
    let mr = l.resolve_len(&props.margin[1], &props, Some(cbw));
    let mt = l.resolve_len(&props.margin[0], &props, Some(cbw));
    let mb = l.resolve_len(&props.margin[2], &props, Some(cbw));
    let off = |i: usize, base: Option<f64>| props.offset[i].map(|v| l.resolve_len(&v, &props, base));
    let left = off(3, Some(cbw));
    let right = off(1, Some(cbw));
    let h_base = if cbh.is_infinite() { None } else { Some(cbh) };
    let top = off(0, h_base);
    let bottom = off(2, h_base);

    if b.kind == BoxKind::Replaced {
        let (rw, rh) = replaced_size(b, l);
        let w = props.width.map(|w| l.resolve_len(&w, &props, Some(cbw))).unwrap_or(rw);
        let h = props.height.map(|h| l.resolve_len(&h, &props, h_base)).unwrap_or(rh);
        let x = if let Some(lo) = left {
            cbx + ml + lo
        } else if let Some(ro) = right {
            cbx + cbw - mr - ro - w
        } else {
            cbx + ml
        };
        let y = if let Some(to) = top {
            cby + mt + to
        } else if let Some(bo) = bottom {
            cby + cbh - mb - bo - h
        } else {
            cby + mt
        };
        b.x = x;
        b.y = y;
        b.width = w;
        b.height = h;
        return;
    }

    let avail = (cbw - left.unwrap_or(0.0) - right.unwrap_or(0.0) - ml - mr).max(0.0);
    let x0 = if let Some(lo) = left {
        cbx + ml + lo
    } else {
        cbx + ml
    };
    let width = match props.width {
        Some(w) => l.clamp_width(l.resolve_len(&w, &props, Some(cbw)), &props, cbw),
        None => {
            // shrink-to-fit (CSS 10.3.7): min(max-content, available)
            let preferred = max_content_width(b, l);
            l.clamp_width(preferred.min(avail).max(0.0), &props, cbw)
        }
    };
    let x = if let Some(lo) = left {
        cbx + ml + lo
    } else if let Some(ro) = right {
        cbx + cbw - mr - ro - width
    } else {
        x0
    };
    let specified_h = props
        .height
        .map(|h| l.clamp_height(l.resolve_len(&h, &props, h_base), &props, h_base.or(l.viewport_height.get())));
    let y = if let Some(to) = top {
        cby + mt + to
    } else if let Some(bo) = bottom {
        cby + cbh - mb - bo - specified_h.unwrap_or(0.0)
    } else {
        cby + mt
    };
    layout_block_f(b, x, y, width, l, floats, cb);
}

/// One inline item: a text run or a replaced box.
struct InlineItem {
    text: Option<String>,
    replaced: Option<(f64, f64)>, // (w, h)
    element: Option<NodeId>,
    alt_text: Option<String>,
    font: FontSpec,
    color: donnatella_css::Color,
    line_height: f64,
    force_break: bool, // <br>
}

impl InlineItem {
    fn width(&self, l: &Layout) -> f64 {
        match &self.text {
            Some(t) => l.metrics.text_width(t, &self.font),
            None => self.replaced.map(|(w, _)| w).unwrap_or(0.0),
        }
    }
}

/// Flatten inline-level boxes into measurable items.
fn flatten_inline(boxes: &[BoxNode], l: &Layout, out: &mut Vec<InlineItem>) {
    for b in boxes {
        match b.kind {
            BoxKind::TextRun => {
                if b.text == "\n" {
                    out.push(InlineItem {
                        text: None,
                        replaced: None,
                        element: None,
                        alt_text: None,
                        font: b.props.font.clone(),
                        color: b.props.color,
                        line_height: l.line_height_px(&b.props),
                        force_break: true,
                    });
                    continue;
                }
                let text = if b.props.white_space_pre {
                    b.text.clone()
                } else {
                    collapse_ws(&b.text)
                };
                if text.is_empty() {
                    continue;
                }
                out.push(InlineItem {
                    text: Some(text),
                    replaced: None,
                    element: None,
                    alt_text: None,
                    font: b.props.font.clone(),
                    color: b.props.color,
                    line_height: l.line_height_px(&b.props),
                    force_break: false,
                });
            }
            BoxKind::Replaced => {
                let (w, h) = replaced_size(b, l);
                out.push(InlineItem {
                    text: None,
                    replaced: Some((w, h)),
                    element: b.element,
                    alt_text: b.alt_text.clone(),
                    font: b.props.font.clone(),
                    color: b.props.color,
                    line_height: l.line_height_px(&b.props).max(h),
                    force_break: false,
                });
            }
            BoxKind::Inline => {
                flatten_inline(&b.children, l, out);
            }
            _ => {}
        }
    }
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::new();
    let mut in_ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            in_ws = true;
        } else {
            if in_ws && !out.is_empty() {
                out.push(' ');
            }
            in_ws = false;
            out.push(c);
        }
    }
    out
}

struct LineBuilder<'f> {
    lines: Vec<BoxNode>,
    cur: Vec<(InlineItem, f64)>,
    cur_width: f64,
    cur_height: f64,
    line_y: f64,
    x: f64,
    width: f64,
    align: TextAlign,
    floats: &'f [FloatRect],
}

impl<'f> LineBuilder<'f> {
    fn new(x: f64, y: f64, width: f64, align: TextAlign, floats: &'f [FloatRect]) -> Self {
        LineBuilder {
            lines: Vec::new(),
            cur: Vec::new(),
            cur_width: 0.0,
            cur_height: 0.0,
            line_y: y,
            x,
            width,
            align,
            floats,
        }
    }

    fn push(&mut self, item: InlineItem, l: &Layout) {
        let w = item.width(l);
        self.cur.push((item, w));
        self.cur_width += w;
    }

    fn fits(&self, w: f64) -> bool {
        self.cur_width + w <= self.width || self.cur_width == 0.0
    }

    fn flush(&mut self) {
        if self.cur.is_empty() {
            return;
        }
        let h = self.cur_height;
        // shrink the line box around floats intruding into this line's band
        let left_intr = float_intrusion(self.floats, self.line_y, self.line_y + h, FloatSide::Left);
        let right_intr = float_intrusion(self.floats, self.line_y, self.line_y + h, FloatSide::Right);
        let line_x = self.x + left_intr;
        let line_w = (self.width - left_intr - right_intr).max(0.0);
        let mut line = BoxNode::new(BoxKind::Line, None, ResolvedProps::default());
        line.x = line_x;
        line.y = self.line_y;
        line.width = line_w;
        line.height = h;
        let offset = match self.align {
            TextAlign::Center => (line_w - self.cur_width) / 2.0,
            TextAlign::Right => line_w - self.cur_width,
            _ => 0.0,
        };
        let mut cx = line_x + offset.max(0.0);
        for (item, w) in self.cur.drain(..) {
            let kind = if item.replaced.is_some() {
                BoxKind::Replaced
            } else {
                BoxKind::TextRun
            };
            let mut b = BoxNode::new(
                kind,
                item.element,
                ResolvedProps {
                    font: item.font,
                    color: item.color,
                    ..Default::default()
                },
            );
            b.x = cx;
            b.y = self.line_y;
            b.width = w;
            b.height = h;
            b.text = item.text.unwrap_or_default();
            b.alt_text = item.alt_text;
            if let Some((rw, rh)) = item.replaced {
                b.width = rw;
                b.height = rh;
            }
            cx += w;
            line.children.push(b);
        }
        self.lines.push(line);
        self.line_y += h;
        self.cur_width = 0.0;
        self.cur_height = 0.0;
    }

    fn total_height(&self, y0: f64) -> f64 {
        self.line_y - y0
    }
}

/// Greedy line breaking. Returns line boxes (positioned absolutely) and the
/// total height of the run.
pub fn layout_inline_run(
    run: Vec<BoxNode>,
    x: f64,
    y: f64,
    width: f64,
    l: &Layout,
    align: TextAlign,
) -> (Vec<BoxNode>, f64) {
    layout_inline_run_f(run, x, y, width, l, align, &[])
}

fn layout_inline_run_f(
    run: Vec<BoxNode>,
    x: f64,
    y: f64,
    width: f64,
    l: &Layout,
    align: TextAlign,
    floats: &[FloatRect],
) -> (Vec<BoxNode>, f64) {
    let mut items = Vec::new();
    flatten_inline(&run, l, &mut items);
    let mut lb = LineBuilder::new(x, y, width, align, floats);

    for item in items {
        if item.force_break {
            lb.flush();
            continue;
        }
        match item.text.clone() {
            Some(t) => {
                // split into word pieces, keeping the leading space on all but
                // the first piece so widths add up naturally
                let mut first = true;
                for word in t.split(' ') {
                    let piece = if first {
                        word.to_string()
                    } else {
                        format!(" {}", word)
                    };
                    first = false;
                    if piece.is_empty() {
                        continue;
                    }
                    let pw = l.metrics.text_width(&piece, &item.font);
                    if !lb.fits(pw) {
                        lb.flush();
                    }
                    if lb.cur_width == 0.0 && pw > width {
                        // single piece wider than the line: hard-break by chars
                        let mut acc = String::new();
                        for c in piece.chars() {
                            let cand = format!("{}{}", acc, c);
                            if l.metrics.text_width(&cand, &item.font) > width && !acc.is_empty() {
                                let w = l.metrics.text_width(&acc, &item.font);
                                lb.cur.push((
                                    InlineItem {
                                        text: Some(acc.clone()),
                                        replaced: None,
                                        element: None,
                                        alt_text: None,
                                        font: item.font.clone(),
                                        color: item.color,
                                        line_height: item.line_height,
                                        force_break: false,
                                    },
                                    w,
                                ));
                                lb.cur_width += w;
                                lb.cur_height = lb.cur_height.max(item.line_height);
                                lb.flush();
                                acc.clear();
                            }
                            acc.push(c);
                        }
                        if !acc.is_empty() {
                            lb.push(
                                InlineItem {
                                    text: Some(acc),
                                    replaced: None,
                                    element: None,
                                    alt_text: None,
                                    font: item.font.clone(),
                                    color: item.color,
                                    line_height: item.line_height,
                                    force_break: false,
                                },
                                l,
                            );
                            lb.cur_height = lb.cur_height.max(item.line_height);
                        }
                    } else {
                        lb.push(
                            InlineItem {
                                text: Some(piece),
                                replaced: None,
                                element: None,
                                alt_text: None,
                                font: item.font.clone(),
                                color: item.color,
                                line_height: item.line_height,
                                force_break: false,
                            },
                            l,
                        );
                        lb.cur_height = lb.cur_height.max(item.line_height);
                    }
                }
            }
            None => {
                let w = item.width(l);
                if !lb.fits(w) {
                    lb.flush();
                }
                lb.cur_height = lb.cur_height.max(item.line_height);
                lb.push(item, l);
            }
        }
    }
    lb.flush();
    let total = lb.total_height(y);
    (lb.lines, total)
}
