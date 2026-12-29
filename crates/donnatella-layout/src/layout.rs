//! Block + inline layout. Positions every box in the tree (absolute
//! coordinates, origin at the viewport top-left).
//!
//! Phase-3 scope: block layout with width/margin/padding/border, height
//! auto, simple greedy line breaking for inline content, text-align,
//! replaced boxes, floats with `clear`, and `position`
//! static/relative/absolute/fixed, table layout, and partial adjoining block
//! margin collapse (remaining deviations are documented in COMPLIANCE.md).

use crate::box_tree::IntrinsicSize::{FitContent, MaxContent, MinContent};
use crate::box_tree::DialogBox;
use crate::box_tree::{
    is_collapsible_space,
    AlignContent, AlignItems, AlignSelf, BoxKind, BoxNode, BoxSizing, BoxTree, CaptionSide,
    ClearSide, ControlAppearance, ControlKind, ControlPlaceholderStyle, Display, FlexBasis, FlexDirection, FlexStaticAlign, FlexWrap, FloatSide, JustifyContent, LineHeight, Overflow, Position,
    ResolvedProps, RubyOverhang, RubySpacing, RubyTrackRow, StaticEdge, TableCellBackground, TableLayout, TableRowGroupKind,
    TableBackgroundImage, TableBackgroundLayer, TableBackgroundSource, TableTrackStyle, TextAlign, VAlign, Visibility, WritingMode,
};
use crate::inline_text::{
    self, LineSegment, TextMeasurement, TextShaping, WordSeparators,
};
use crate::table_border::{CollapsedGrid, Origin as BorderOrigin};
use crate::table_axes::TableAxes;
use donnatella_css::{FontSpec, Length};
use donnatella_dom::NodeId;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

mod vertical_block;
mod vertical_grid;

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

/// How far the floats on one side reach into the span [left, right] within
/// the vertical band [y0, y1).
fn float_intrusion(
    floats: &[FloatRect],
    y0: f64,
    y1: f64,
    side: FloatSide,
    left: f64,
    right: f64,
) -> f64 {
    floats
        .iter()
        // A float with an empty margin box pushes nothing aside.
        .filter(|f| f.side == side && f.w > 0.0 && f.intrudes(y0, y1))
        .filter(|f| f.x < right && f.x + f.w > left)
        .map(|f| match side {
            FloatSide::Right => right - f.x,
            _ => f.x + f.w - left,
        })
        .fold(0.0, f64::max)
}

/// Text measurement, supplied by the renderer (pango in `donnatella-render`, a
/// mock in tests) so this crate stays toolkit-independent.
pub trait FontMetrics {
    /// width of `text` in px at the given font
    fn text_width(&self, text: &str, font: &FontSpec) -> f64;
    /// natural line height in px for the font
    fn natural_line_height(&self, font: &FontSpec) -> f64;
    /// Position of the painted text baseline relative to the top of the run.
    fn text_baseline(&self, _text: &str, font: &FontSpec) -> f64 {
        self.natural_line_height(font) * 0.8
    }
    /// width of `text` with `letter-spacing`/`word-spacing` (px) applied.
    /// Default: arithmetic on top of `text_width`.
    fn text_width_spacing(&self, text: &str, font: &FontSpec, letter_spacing: f64, word_spacing: f64) -> f64 {
        let base = self.text_width(text, font);
        let chars = text.chars().count() as f64;
        let spaces = text.matches(' ').count() as f64;
        base + letter_spacing * (chars - 1.0).max(0.0) + word_spacing * spaces
    }
    /// Horizontal position of a character in the shaped run, relative to its painted origin.
    /// The index is a UTF-8 byte boundary. Backends without shaped geometry
    /// use prefix measurement, matching the deterministic test metrics.
    fn character_position(&self, text: &str, index: usize, font: &FontSpec,
        letter: f64, word: f64, level: Option<u8>, direction: Option<crate::box_tree::Direction>, rtl: bool) -> f64 {
        let prefix = &text[..index];
        let width = match level {
            Some(level) => self.text_width_bidi_level(prefix, font, letter, word, level),
            None => self.text_width_override(prefix, font, letter, word, direction),
        };
        let rtl = direction.map_or_else(|| level.map_or(rtl, |level| level % 2 != 0),
            |direction| direction == crate::box_tree::Direction::Rtl);
        if rtl {
            let total = match level {
                Some(level) if direction.is_none() => self.text_width_bidi_level(text, font, letter, word, level),
                _ => self.text_width_override(text, font, letter, word, direction),
            };
            total - width
        } else { width }
    }
    /// Shape consecutive fragments together when each fragment can still be
    /// painted independently at its joined origin. Returns their advances in
    /// logical order; changed glyphs or interior positions require shared paint.
    fn joined_text_advances(&self, _fragments: &[&str], _font: &FontSpec) -> Option<Vec<f64>> {
        None
    }

    /// Whether text contains a right-to-left letter, mark, or Arabic number.
    fn text_has_rtl(&self, _text: &str) -> bool { false }

    /// Resolve logical UTF-8 byte ranges to Unicode bidi embedding levels.
    /// Ranges must be in logical byte order. Backends without a resolver return None.
    fn bidi_levels(&self, _text: &str, _base: crate::box_tree::Direction) -> Option<Vec<(usize, usize, u8)>> { None }
    /// Measure a resolved directional run using the same shaping as painting.
    fn text_width_bidi_level(&self, text: &str, font: &FontSpec, letter: f64, word: f64, _level: u8) -> f64 {
        self.text_width_spacing(text, font, letter, word)
    }
    /// Measure a run under a directional override. Deterministic metrics may
    /// ignore the override; shaping backends can apply Unicode bidi controls.
    fn text_width_override(&self, text: &str, font: &FontSpec, letter: f64, word: f64, _direction: Option<crate::box_tree::Direction>) -> f64 {
        self.text_width_spacing(text, font, letter, word)
    }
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
    /// The definite content height of the in-flow containing block.
    containing_height: Option<f64>,
    /// The content width of the in-flow containing block, for percentage
    /// sizes on replaced boxes.
    containing_width: Option<f64>,
    inside_table_cell: bool,
    inside_fieldset: bool,
    inside_absolute: bool,
    omit_inline_strut: bool,
    measured: Rc<RefCell<HashMap<TrialKey, Trial>>>,
}

/// What the outcome of a trial layout depends on: the box, the lengths that
/// a parent may have overridden, the space it gets and its context.
type TrialKey = (usize, [u64; 10], [bool; 4]);

/// The size given to a flex item for a trial. Its margins do not count, and
/// a missing width is `auto`.
#[derive(Clone, Copy)]
struct TrialSize {
    width: Option<f64>,
    height: Option<f64>,
}

#[derive(Clone, Copy)]
struct Trial {
    width: f64,
    height: f64,
    outer_height: f64,
}

fn prepare_boxes(node: &mut BoxNode, count: &mut usize, layout: &Layout) {
    use crate::box_tree::BaseSelectSizing;
    if let Some(sizing) = node.base_select_sizing {
        let line = layout.line_height_px(&node.props);
        let props = &mut node.props;
        match sizing {
            BaseSelectSizing::Listbox { rows, horizontal } => {
                let (size, auto) = if horizontal {
                    (&mut props.height, props.height_auto)
                } else {
                    (&mut props.width, props.width_auto)
                };
                if !auto {
                    size.get_or_insert(Length::Px(line.max(24.0) * rows.min(u32::MAX as usize) as f64));
                }
            }
            BaseSelectSizing::Option { horizontal } | BaseSelectSizing::Legend { horizontal } => {
                let minimum = if horizontal { &mut props.min_height } else { &mut props.min_width };
                let pixels = if matches!(sizing, BaseSelectSizing::Legend { .. }) { line } else { line.max(24.0) };
                minimum.get_or_insert(Length::Px(pixels));
            }
        }
    }
    *count += 1;
    node.measure_id = *count;
    node.legend_paint_parent_width = None;
    for child in &mut node.children {
        prepare_boxes(child, count, layout);
    }
}

impl<'a> Layout<'a> {
    pub fn new(metrics: &'a dyn FontMetrics) -> Self {
        Layout {
            metrics,
            root_font_size: 16.0,
            viewport_width: Cell::new(0.0),
            viewport_height: Cell::new(None),
            containing_height: None,
            containing_width: None,
            inside_table_cell: false,
            inside_fieldset: false,
            inside_absolute: false,
            omit_inline_strut: false,
            measured: Rc::default(),
        }
    }

    /// Lay out a copy of `item` to measure it. Containers measure their items
    /// before placing them, so without a memory the work doubles with each
    /// level of nesting.
    fn measure_trial(&self, item: &BoxNode, width: f64, cb: Cb, size: Option<TrialSize>) -> Trial {
        let length = |length: Option<Length>| length.map_or(u64::MAX, |length| {
            self.resolve_len(&length, &item.props, Some(1.0)).to_bits()
        });
        let pixels = |pixels: Option<f64>| pixels.map_or(u64::MAX, f64::to_bits);
        let key = (item.measure_id, [
            width.to_bits(), length(item.props.width), length(item.props.height),
            length(item.props.min_height), length(item.props.max_height),
            pixels(self.containing_height), pixels(self.containing_width), pixels(self.viewport_height.get()),
            pixels(size.and_then(|size| size.width)), pixels(size.and_then(|size| size.height)),
        ], [size.is_some(), self.inside_table_cell, self.inside_fieldset, self.inside_absolute]);
        if let Some(&trial) = self.measured.borrow().get(&key).filter(|_| item.measure_id != 0) {
            return trial;
        }
        // On a copy: layout turns inline children into line boxes, which a
        // second pass over the same box would lose.
        let mut copy = item.clone();
        if let Some(size) = size {
            copy.props.margin = [Length::Px(0.0); 4];
            copy.props.width = size.width.map(Length::Px);
            if let Some(height) = size.height {
                copy.props.height = Some(Length::Px(height));
            }
        }
        let outer_height = layout_block_f(&mut copy, 0.0, 0.0, width, self, &mut Vec::new(), cb);
        let trial = Trial { width: copy.width, height: copy.height, outer_height };
        if item.measure_id != 0 {
            self.measured.borrow_mut().insert(key, trial);
        }
        trial
    }

    pub fn run(&self, tree: &mut BoxTree, viewport_width: f64) {
        self.run_with_viewport(tree, viewport_width, None);
    }

    /// Like [`Layout::run`], but also sets the viewport height used to
    /// resolve percentage heights.
    pub fn run_with_viewport(&self, tree: &mut BoxTree, viewport_width: f64, viewport_height: Option<f64>) {
        self.viewport_width.set(viewport_width);
        self.viewport_height.set(viewport_height);
        self.measured.borrow_mut().clear();
        prepare_boxes(&mut tree.root, &mut 0, self);
        let top_layer_start = tree.root.children.iter()
            .position(|child| matches!(child.dialog_box, Some(DialogBox::Modal | DialogBox::Popover | DialogBox::SelectPicker | DialogBox::Backdrop)))
            .unwrap_or(tree.root.children.len());
        let mut top_layer = tree.root.children.split_off(top_layer_start);
        let mut floats = Vec::new();
        let mut context = self.with_containing_height(viewport_height);
        context.omit_inline_strut = tree.root.props.omit_inline_strut;
        layout_block_with_child_height(
            &mut tree.root,
            0.0,
            0.0,
            viewport_width,
            &context,
            &mut floats,
            (0.0, 0.0, viewport_width, viewport_height.unwrap_or(f64::INFINITY)),
            Some(viewport_height),
            None,
        );
        if !top_layer.is_empty() {
            let height = viewport_height.unwrap_or(tree.root.height);
            let mut extent = height;
            for dialog in top_layer.iter_mut().filter(|child| matches!(child.dialog_box, Some(DialogBox::Modal | DialogBox::Popover))) {
                layout_modal_dialog(dialog, viewport_width, height, &context);
                extent = extent.max(dialog.y + dialog.height);
            }
            for backdrop in top_layer.iter_mut().filter(|child| child.is_dialog_backdrop()) {
                layout_dialog_backdrop(backdrop, viewport_width, viewport_height.unwrap_or(extent), &context);
            }
            tree.root.height = tree.root.height.max(extent);
            tree.root.children.extend(top_layer);
        }
        // Out-of-flow boxes are placed after normal flow, when every
        // positioned ancestor's final padding-box geometry is known.
        let viewport = ((0.0, 0.0, viewport_width, viewport_height.unwrap_or(f64::INFINITY)), WritingMode::HorizontalTb);
        let picker = tree.root.children.iter().position(|child| child.select_picker_owner().is_some())
            .map(|index| (index, tree.root.children.remove(index)));
        finalize_positioned_descendants(&mut tree.root, viewport, viewport, &context);
        if let Some((index, mut picker)) = picker {
            if let Some(anchor) = picker.select_picker_owner().and_then(|owner| element_box_rect(&tree.root, owner)) {
                let height = viewport_height.unwrap_or(tree.root.height.max(600.0));
                layout_select_picker(&mut picker, anchor, viewport_width, height, &context);
                finalize_positioned_descendants(&mut picker, viewport, viewport, &context);
                tree.root.height = tree.root.height.max(picker.y + picker.height);
                tree.root.children.insert(index, picker);
            }
        }
    }

    fn with_containing_height(&self, height: Option<f64>) -> Self {
        Self {
            metrics: self.metrics,
            root_font_size: self.root_font_size,
            viewport_width: self.viewport_width.clone(),
            viewport_height: self.viewport_height.clone(),
            containing_height: height,
            containing_width: self.containing_width,
            inside_table_cell: self.inside_table_cell,
            inside_fieldset: self.inside_fieldset,
            inside_absolute: self.inside_absolute,
            omit_inline_strut: self.omit_inline_strut,
            measured: self.measured.clone(),
        }
    }

    fn percentage_height(&self) -> Option<f64> {
        self.containing_height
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
            l if l.has_percent() => self
                .percentage_height()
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
        self.clamp_width_with_fit(w, props, pct_base, [None, None])
    }

    fn clamp_width_with_fit(
        &self, width: f64, props: &ResolvedProps, pct_base: f64, [fit_min, fit_max]: [Option<f64>; 2],
    ) -> f64 {
        let resolve = |length| self.resolve_len(&length, props, Some(pct_base));
        let maximum = fit_max.or_else(|| props.max_width.map(resolve));
        let minimum = fit_min.or_else(|| props.min_width.map(resolve));
        let width = maximum.map_or(width, |bound| width.min(bound));
        minimum.map_or(width, |bound| width.max(bound))
    }

    fn clamp_box_width(&self, width: f64, b: &BoxNode, basis: f64) -> f64 {
        self.clamp_width_with_fit(width, &b.props, basis, fit_content_width_bounds(b, Some(basis), self, false))
    }

    fn clamp_height(&self, h: f64, props: &ResolvedProps, pct_base: Option<f64>) -> f64 {
        let mut h = h;
        if let Some(mx) = props.max_height.filter(|v| pct_base.is_some() || !v.has_percent()) {
            h = h.min(self.resolve_len(&mx, props, pct_base));
        }
        if let Some(mn) = props.min_height.filter(|v| pct_base.is_some() || !v.has_percent()) {
            h = h.max(self.resolve_len(&mn, props, pct_base));
        }
        h
    }

    /// Clamp a content height. Under `box-sizing: border-box`, `min-height`
    /// and `max-height` include `edges`, the vertical padding and borders.
    fn clamp_content_height(&self, h: f64, props: &ResolvedProps, pct_base: Option<f64>, edges: f64) -> f64 {
        if props.box_sizing == crate::box_tree::BoxSizing::BorderBox {
            (self.clamp_height(h + edges, props, pct_base) - edges).max(0.0)
        } else {
            self.clamp_height(h, props, pct_base)
        }
    }
}

/// Containing block for absolutely positioned descendants:
/// (x, y, width, height) of the padding box of the nearest positioned
/// ancestor, or of the viewport.
type Cb = (f64, f64, f64, f64);

struct BlockGeometry {
    margin: [f64; 4],
    padding: [f64; 4],
    border: [f64; 4],
    width: f64,
    margin_left: f64,
}

impl BlockGeometry {
    fn content_width(&self) -> f64 {
        (self.width - self.padding[1] - self.padding[3] - self.border[1] - self.border[3]).max(0.0)
    }
}

fn table_aligned_margin_left(b: &BoxNode, available: f64, margins: [f64; 4]) -> f64 {
    let surplus = (available - margins[3] - margins[1]).max(0.0);
    let alignment = b.table_block_align.filter(|_| b.kind == BoxKind::Block && participates_in_flow(b));
    margins[3] + match alignment {
        Some(TextAlign::Center) => surplus / 2.0,
        Some(TextAlign::Right) => surplus,
        _ => 0.0,
    }
}

fn block_geometry(b: &BoxNode, containing_width: f64, l: &Layout) -> BlockGeometry {
    let props = &b.props;
    let margin = [
        l.resolve_len(&props.margin[0], props, Some(containing_width)),
        l.resolve_len(&props.margin[1], props, Some(containing_width)),
        l.resolve_len(&props.margin[2], props, Some(containing_width)),
        l.resolve_len(&props.margin[3], props, Some(containing_width)),
    ];
    let padding = [
        l.resolve_len(&props.padding[0], props, Some(containing_width)),
        l.resolve_len(&props.padding[1], props, Some(containing_width)),
        l.resolve_len(&props.padding[2], props, Some(containing_width)),
        l.resolve_len(&props.padding[3], props, Some(containing_width)),
    ];
    let border = [
        l.resolve_len(&props.border_width[0], props, None),
        l.resolve_len(&props.border_width[1], props, None),
        l.resolve_len(&props.border_width[2], props, None),
        l.resolve_len(&props.border_width[3], props, None),
    ];

    // width. `b.width` is the border-box width: with `box-sizing: content-box`
    // (the default) a specified `width` is the content width and padding and
    // border are added on top; with `border-box` the specified width already
    // includes them.
    let width_floor = b.fieldset.as_ref().filter(|fieldset| fieldset.min_content && !props.writing_mode.is_vertical())
        .map(|_| min_content_width(b, l));
    let edges = padding[1] + padding[3] + border[1] + border[3];
    let content_box_insets = if props.box_sizing == BoxSizing::ContentBox { edges } else { 0.0 };
    let intrinsic_width = props.intrinsic_width.map(|keyword| {
        let available = fit_content_width_limit(props, Some(containing_width), l)
            .unwrap_or(containing_width) - margin[1] - margin[3];
        let border_box = match keyword {
            MinContent => min_content_width(b, l),
            MaxContent => max_content_width(b, l),
            FitContent => max_content_width(b, l).min(available).max(min_content_width(b, l)),
        };
        (border_box - inline_padding_and_border(props, l) + edges - content_box_insets).max(0.0)
    });
    let specified_width = props
        .width
        .filter(|width| b.fieldset.is_none() || *width != Length::Auto)
        .map(|w| l.resolve_len(&w, props, Some(containing_width)))
        .or(intrinsic_width)
        .map(|w| l.clamp_box_width(w, b, containing_width))
        .or_else(|| {
            if props.min_width.is_none() && props.max_width.is_none() && !has_fit_content_width_bounds(props) {
                return None;
            }
            let automatic = (containing_width - margin[1] - margin[3] - content_box_insets).max(0.0);
            let clamped = l.clamp_box_width(automatic, b, containing_width);
            (clamped != automatic).then_some(clamped)
        });
    let (width, ml, _mr) = match specified_width {
        Some(w) => {
            let bw = w + content_box_insets;
            let bw = bw.max(width_floor.unwrap_or(bw));
            let total = containing_width - bw;
            let (ml, mr) = if matches!(props.margin[3], Length::Auto) && matches!(props.margin[1], Length::Auto) {
                ((total / 2.0).max(0.0), (total / 2.0).max(0.0))
            } else if matches!(props.margin[3], Length::Auto) {
                ((total - margin[1]).max(0.0), margin[1])
            } else if matches!(props.margin[1], Length::Auto) {
                (margin[3], total - margin[3])
            } else {
                (table_aligned_margin_left(b, total, margin), margin[1])
            };
            (bw, ml, mr)
        }
        None => {
            let width = containing_width - margin[1] - margin[3];
            (width.max(width_floor.unwrap_or(width)), margin[3], margin[1])
        }
    };

    BlockGeometry { margin, padding, border, width, margin_left: ml }
}

#[derive(Clone, Copy)]
struct MarginStrut {
    positive: f64,
    negative: f64,
}

impl MarginStrut {
    fn from_value(value: f64) -> Self {
        Self { positive: value.max(0.0), negative: value.min(0.0) }
    }

    fn merge(self, other: Self) -> Self {
        Self { positive: self.positive.max(other.positive), negative: self.negative.min(other.negative) }
    }

    fn value(self) -> f64 {
        self.positive + self.negative
    }
}

#[derive(Clone, Copy)]
struct CollapsingMargins {
    top: MarginStrut,
    bottom: MarginStrut,
    joins_first: bool,
    joins_last: bool,
    through: Option<MarginStrut>,
}

fn is_in_flow_block(child: &BoxNode) -> bool {
    child.kind == BoxKind::Block && participates_in_flow(child)
}

fn participates_in_flow(child: &BoxNode) -> bool {
    child.props.float == FloatSide::None
        && !matches!(child.props.position, Position::Absolute | Position::Fixed)
}

fn can_join_child_margins(b: &BoxNode) -> bool {
    matches!(b.props.display, Display::Block | Display::ListItem)
        && b.fieldset.is_none()
        && !b.props.separate_margin_context
        && !aligns_block_contents(b)
        && participates_in_flow(b)
}

fn collapsing_margins(b: &BoxNode, containing_width: f64, l: &Layout) -> CollapsingMargins {
    let margin = |side| MarginStrut::from_value(l.resolve_len(&b.props.margin[side], &b.props, Some(containing_width)));
    let mut result = CollapsingMargins {
        top: margin(0), bottom: margin(2), joins_first: false, joins_last: false, through: None,
    };
    if !can_join_child_margins(b) {
        return result;
    }
    let geometry = block_geometry(b, containing_width, l);
    let width = geometry.content_width();
    let height = b.props.height.and_then(|height| l.resolve_height(&height, &b.props, containing_width));
    let min_height = b.props.min_height.and_then(|height| l.resolve_height(&height, &b.props, containing_width));
    let child_context = l.with_containing_height(height);
    let joins_edge = |side| geometry.padding[side] == 0.0 && geometry.border[side] == 0.0;
    let top_open = joins_edge(0);
    let no_min_height = min_height.unwrap_or(0.0) == 0.0;
    let bottom_open = joins_edge(2) && height.is_none() && no_min_height;

    // Measure from the first edge to the first box that stops collapse-through.
    // Keep that box's bottom strut for the reverse scan if the two scans meet.
    let mut through_children = MarginStrut::from_value(0.0);
    let mut stop = None;
    if top_open {
        for (index, child) in b.children.iter().enumerate().filter(|(_, child)| participates_in_flow(child)) {
            if !is_in_flow_block(child) || child.props.clear != ClearSide::None {
                stop = Some((index, None));
                break;
            }
            let margins = collapsing_margins(child, width, &child_context);
            result.joins_first = true;
            if let Some(through) = margins.through {
                through_children = through_children.merge(through);
            } else {
                result.top = result.top.merge(margins.top);
                stop = Some((index, Some(margins.bottom)));
                break;
            }
        }
        result.top = result.top.merge(through_children);
    }
    if bottom_open {
        if top_open && stop.is_none() {
            result.bottom = result.bottom.merge(through_children);
            result.joins_last = result.joins_first;
        } else {
            for (index, child) in b.children.iter().enumerate().rev().filter(|(_, child)| participates_in_flow(child)) {
                if let Some((_, margin)) = stop.filter(|(first_stop, _)| index == *first_stop) {
                    if let Some(margin) = margin {
                        result.bottom = result.bottom.merge(margin);
                        result.joins_last = true;
                    }
                    break;
                }
                if !is_in_flow_block(child) || child.props.clear != ClearSide::None {
                    break;
                }
                let margins = collapsing_margins(child, width, &child_context);
                result.joins_last = true;
                result.bottom = result.bottom.merge(margins.through.unwrap_or(margins.bottom));
                if margins.through.is_none() { break; }
            }
        }
    }
    if top_open && joins_edge(2) && stop.is_none() && height.unwrap_or(0.0) == 0.0 && no_min_height
        && b.props.clear == ClearSide::None
        && b.outside_marker.is_none() && b.props.aspect_ratio.is_none()
    {
        result.through = Some(result.top.merge(result.bottom));
    }
    result
}

fn layout_block_f(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
) -> f64 {
    layout_block_with_child_height(b, x, y, containing_width, l, floats, cb, None, None)
}

fn layout_block_with_child_height(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
    child_height: Option<Option<f64>>,
    collapsing: Option<CollapsingMargins>,
) -> f64 {
    layout_block_with_child_height_context(b, x, y, containing_width, l, floats, cb, child_height, collapsing, None)
}

/// Lay out a direct grid item with the parent-axis state needed by subgrid.
/// All measuring and recursive calls use the wrapper above and pass no state.
fn layout_block_f_with_subgrid(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
    subgrid: SubgridContext,
) -> f64 {
    layout_block_with_child_height_context(b, x, y, containing_width, l, floats, cb, None, None, Some(subgrid))
}

/// Whether a box contains its own floats and keeps clear of those outside: it
/// establishes a block formatting context, or its layout is not block layout.
pub(crate) fn has_own_floats(b: &BoxNode) -> bool {
    b.fieldset.is_some()
        || b.props.separate_margin_context
        || aligns_block_contents(b)
        || !participates_in_flow(b)
        || matches!(b.kind, BoxKind::TableCell | BoxKind::InlineBlock)
        || matches!(b.props.display, Display::Table | Display::InlineTable | Display::Flex
            | Display::InlineFlex | Display::Grid | Display::InlineGrid)
}

fn aligns_block_contents(b: &BoxNode) -> bool {
    matches!(b.kind, BoxKind::Block | BoxKind::InlineBlock)
        && !matches!(b.props.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
        && !b.props.writing_mode.is_vertical()
        && b.props.align_content != AlignContent::Normal
}

fn block_content_offset(props: &ResolvedProps, free_space: f64) -> f64 {
    use crate::box_tree::{AlignmentOverflow, Overflow};
    let safe = match props.align_content_overflow {
        AlignmentOverflow::Safe => true,
        AlignmentOverflow::Unsafe => false,
        AlignmentOverflow::Default => matches!(props.overflow[1], Overflow::Visible | Overflow::Clip),
    };
    let free = if safe { free_space.max(0.0) } else { free_space };
    match props.align_content {
        AlignContent::Center => free / 2.0,
        AlignContent::FlexEnd => free,
        AlignContent::SpaceAround | AlignContent::SpaceEvenly => free_space.max(0.0) / 2.0,
        AlignContent::LastBaseline => free_space.max(0.0),
        _ => 0.0,
    }
}

/// Where a box with its own formatting context goes beside floats: what they
/// take from the left and right of its containing block, and its top edge,
/// which moves down until there is enough room.
fn room_beside_floats(
    b: &BoxNode, x: f64, mut top: f64, containing_width: f64, l: &Layout, floats: &[FloatRect],
) -> (f64, f64, f64) {
    top = floats.iter()
        .filter(|float| matches!((b.props.clear, float.side),
            (ClearSide::Both, _) | (ClearSide::Left, FloatSide::Left) | (ClearSide::Right, FloatSide::Right)))
        .map(|float| float.y + float.h)
        .fold(top, f64::max);
    let margin = [1, 3].map(|side| l.resolve_len(&b.props.margin[side], &b.props, Some(containing_width)));
    let sized = b.props.intrinsic_width.is_some()
        || b.props.width.is_some_and(|width| width != Length::Auto);
    let mut needed = None;
    loop {
        let reach = |side| float_intrusion(floats, top, top + 1.0, side, x, x + containing_width);
        let (left, right) = (reach(FloatSide::Left), reach(FloatSide::Right));
        if left <= 0.0 && right <= 0.0 {
            return (0.0, 0.0, top);
        }
        // The box's margins may overlap the floats, its border box may not.
        let left = (left - margin[1]).max(0.0);
        let right = (right - margin[0]).max(0.0);
        let needed = *needed.get_or_insert_with(|| if sized {
            block_geometry(b, containing_width, l).width
        } else {
            min_content_width(b, l)
        });
        let next = floats.iter()
            .filter(|float| float.intrudes(top, top + 1.0))
            .map(|float| float.y + float.h)
            .fold(f64::INFINITY, f64::min);
        if needed <= containing_width - left - right - margin[0] - margin[1] + 0.01 || !next.is_finite() || next <= top {
            // A percentage width still refers to the whole containing block.
            return (left, if sized { -left } else { right }, top);
        }
        top = next;
    }
}

fn layout_block_with_child_height_context(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
    child_height: Option<Option<f64>>,
    collapsing: Option<CollapsingMargins>,
    subgrid: Option<SubgridContext>,
) -> f64 {
    let own_context = has_own_floats(b);
    if own_context && !floats.is_empty() && participates_in_flow(b) {
        let margin_top = collapsing.map_or_else(
            || l.resolve_len(&b.props.margin[0], &b.props, Some(containing_width)),
            |margins| margins.top.value(),
        );
        let (left, right, top) = room_beside_floats(b, x, y + margin_top, containing_width, l, floats);
        let shift = top - margin_top - y;
        let height = layout_block_with_child_height_context(
            b, x + left, y + shift, (containing_width - left - right).max(0.0), l, &mut Vec::new(), cb,
            child_height, collapsing, subgrid,
        );
        return shift + height;
    }
    resolve_replaced_edges(b, Some(containing_width), l);
    if b.button && b.props.width.is_none_or(|width| width == Length::Auto) {
        let available = (containing_width - horizontal_margins(b, l)).max(0.0);
        let width = max_content_width(b, l).min(available.max(min_content_width(b, l)));
        b.props.width = Some(Length::Px(width));
        if b.props.box_sizing == BoxSizing::ContentBox {
            let geometry = block_geometry(b, containing_width, l);
            b.props.width = Some(Length::Px((2.0 * width - geometry.width).max(0.0)));
        }
    }
    let props = b.props.clone();
    if matches!(props.display, Display::Table | Display::InlineTable) {
        return layout_table_f(b, x, y, containing_width, l, floats, cb);
    }
    if b.fieldset.is_none() && matches!(props.display, Display::Flex | Display::InlineFlex) {
        return layout_flex_f(b, x, y, containing_width, l, floats, cb, None);
    }
    if b.fieldset.is_none() && matches!(props.display, Display::Grid | Display::InlineGrid) {
        return layout_grid_f(b, x, y, containing_width, l, floats, cb, subgrid, None);
    }
    if floats.is_empty() && vertical_block::supported(b, l) {
        return vertical_block::layout(b, [x, y], containing_width,
            collapsing.map(|margins| margins.top.value()),
            collapsing.map(|margins| margins.bottom.value()), l, cb);
    }
    let geometry = block_geometry(b, containing_width, l);
    let BlockGeometry { margin, padding, border, width, margin_left } = geometry;
    let margin_top = collapsing.map_or(margin[0], |margins| margins.top.value());
    let margin_bottom = collapsing.map_or(margin[2], |margins| margins.bottom.value());
    b.x = x + margin_left;
    b.y = y + margin_top;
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

    if let Some(marker) = &mut b.outside_marker {
        let font = &marker.props.font;
        let letter = l.resolve_len(&marker.props.letter_spacing, &marker.props, None);
        let word = l.resolve_len(&marker.props.word_spacing, &marker.props, None);
        (marker.width, marker.height) = marker.natural_size.unwrap_or_else(|| {
            (l.metrics.text_width_spacing(&marker.text, font, letter, word),
             l.line_height_px(&marker.props))
        });
        marker.x = b.x - marker.width - font.size_px * 0.4;
        marker.y = b.y;
    }

    let mut content_x = b.x + border[3] + padding[3];
    let mut content_width = geometry.content_width();
    if b.horizontal_marquee {
        let natural = if has_only_inline_children(b) {
            measure_inline_width(&b.children, l, false)
        } else {
            block_max_content_width(b, l)
        };
        content_width = content_width.max(natural);
    }
    let mut legend = None;
    let mut legend_extra = 0.0;
    let mut legend_at_bottom = false;
    let mut side_legend_height: f64 = 0.0;
    if let Some(fieldset) = &mut b.fieldset {
        fieldset.border_offset = 0.0;
        fieldset.border_bottom_offset = 0.0;
        fieldset.border_left_offset = 0.0;
        fieldset.border_right_offset = 0.0;
        fieldset.legend_gap = None;
        fieldset.legend_reserve = [0.0; 4];
        fieldset.content_border = border;
        fieldset.content_end_padding = [padding[1], padding[2]];
        if let Some(align) = fieldset.legend_alignment {
            let mut child = b.children.remove(0);
            legend_at_bottom = fieldset.legend_at_bottom;
            if legend_at_bottom { child.props.margin.swap(0, 2); }
            let (extra, offset, gap) = layout_fieldset_legend(
                &mut child, align, (b.x, b.y), content_x, content_width,
                border[if legend_at_bottom { 2 } else { 0 }], l, cb,
            );
            if legend_at_bottom { child.props.margin.swap(0, 2); }
            if let Some(side) = fieldset.legend_side {
                use crate::box_tree::LegacyLegendSide;
                let margins = child.props.margin.map(|length| l.resolve_len(&length, &child.props, Some(content_width)));
                let side_border = border[if side == LegacyLegendSide::Left { 3 } else { 1 }];
                let reserve = (margins[3] + child.width + margins[1] - side_border)
                    .max(0.0).min(content_width);
                let outside_margin = if side == LegacyLegendSide::Left { margins[3] } else { margins[1] };
                let border_offset = (outside_margin + (child.width - side_border) / 2.0).clamp(0.0, reserve);
                let static_x = if side == LegacyLegendSide::Left {
                    fieldset.border_left_offset = border_offset;
                    content_x += reserve;
                    b.x + border_offset + side_border / 2.0 - child.width / 2.0
                } else {
                    fieldset.border_right_offset = border_offset;
                    b.x + b.width - border_offset - side_border / 2.0 - child.width / 2.0
                };
                let static_y = b.y + border[0] + padding[0] + margins[0];
                let (relative_x, relative_y) = if child.props.position == Position::Relative {
                    relative_offset(&child.props, l, [Some(content_width - reserve), None])
                } else { (0.0, 0.0) };
                let dx = static_x + relative_x - child.x;
                let dy = static_y + relative_y - child.y;
                translate(&mut child, dx, dy);
                fieldset.legend_gap = Some([static_x - b.x, static_y - b.y, child.width, child.height]);
                side_legend_height = (margins[0] + child.height + margins[2]).max(0.0);
                content_width -= reserve;
                fieldset.legend_reserve[if side == LegacyLegendSide::Left { 3 } else { 1 }] = reserve;
            } else {
                legend_extra = extra;
                fieldset.legend_reserve[if legend_at_bottom { 2 } else { 0 }] = extra;
                if legend_at_bottom { fieldset.border_bottom_offset = offset; }
                else { fieldset.border_offset = offset; }
                fieldset.legend_gap = Some(gap);
            }
            legend = Some(child);
        }
    }
    let content_y = b.y + border[0] + if legend_at_bottom { 0.0 } else { legend_extra } + padding[0];
    let mut own_floats = Vec::new();
    let floats = if own_context { &mut own_floats } else { floats };

    let content_box_height = |height: f64| {
        if props.box_sizing == crate::box_tree::BoxSizing::BorderBox {
            (height - padding[0] - padding[2] - border[0] - border[2]).max(0.0)
        } else {
            height
        }
    };
    // A preferred aspect ratio gives an automatic height a definite size.
    let ratio_height = props.aspect_ratio
        .filter(|_| b.kind == BoxKind::Block && props.height.is_none_or(|height| {
            height == Length::Auto || (height.has_percent() && l.percentage_height().is_none())
        }))
        .and_then(|ratio| ratio.height_over_width())
        .map(|ratio| content_box_height(ratio * if props.box_sizing == BoxSizing::BorderBox { width } else { content_width }));
    let child_height = child_height.or(ratio_height.map(Some)).unwrap_or_else(|| {
        if b.kind == BoxKind::AnonymousBlock {
            return l.containing_height;
        }
        table_height_value(props.height, &props, l.containing_height, l)
            .map(content_box_height)
            .map(|height| l.clamp_content_height(height, &props, l.containing_height, padding[0] + padding[2] + border[0] + border[2]))
    });
    let mut child_context = l.with_containing_height(child_height.map(|height| (height - legend_extra).max(0.0)));
    child_context.containing_width = Some(content_width);
    child_context.inside_fieldset |= b.fieldset.is_some();

    // lay out children
    let mut abs = Vec::new();
    let mut cursor_y = content_y;
    // The cursor includes the preceding block's bottom margin, which may
    // itself include the margin of one or more descendants.
    let mut previous_block_margin: Option<MarginStrut> = None;
    let mut adjoining_bottom = 0.0;
    let mut first_content = true;
    let mut at_collapsible_start = true;
    let mut i = 0;
    while i < b.children.len() {
        if matches!(b.children[i].props.position, Position::Absolute | Position::Fixed) {
            let mut child = b.children.remove(i);
            let block_child = matches!(child.props.display,
                Display::Block | Display::ListItem | Display::Table | Display::Flex | Display::Grid);
            if !props.writing_mode.is_vertical() && (block_child || b.kind == BoxKind::TableCell) {
                (child.x, child.static_edge) = if props.direction_rtl {
                    (content_x + content_width, Some(StaticEdge::Right))
                } else {
                    (content_x, Some(StaticEdge::Left))
                };
                child.y = cursor_y;
            }
            abs.push(child);
            continue;
        }
        if b.children[i].props.float != FloatSide::None
            && b.children[i].kind != BoxKind::Block
            && b.children[i].kind != BoxKind::AnonymousBlock
        {
            // floated inline-level/replaced box: place it and keep going
            layout_float(&mut b.children[i], content_x, cursor_y, content_width, &child_context, floats, cb);
            i += 1;
        } else if b.children[i].props.float != FloatSide::None {
            // floated block box
            layout_float(&mut b.children[i], content_x, cursor_y, content_width, &child_context, floats, cb);
            i += 1;
        } else if matches!(
            b.children[i].kind,
            BoxKind::Block | BoxKind::AnonymousBlock | BoxKind::Table | BoxKind::TableRow | BoxKind::TableCell
        ) {
            let child = &b.children[i];
            let margins = is_in_flow_block(child).then(|| collapsing_margins(child, content_width, &child_context));
            let through = margins.and_then(|margins| margins.through);
            let joins_parent_top = at_collapsible_start && collapsing.is_some_and(|margin| margin.joins_first);
            let joins_parent_bottom = collapsing.is_some_and(|margin| margin.joins_last)
                && b.children[i + 1..].iter().all(|child| !participates_in_flow(child));
            let mut child_y = cursor_y;
            if let Some(margins) = margins {
                if joins_parent_top {
                    // The child's top margin is already outside the parent.
                    child_y -= margins.top.value();
                } else if let Some(previous) = previous_block_margin {
                    let top = margins.top.value();
                    let adjustment = previous.value() + top - previous.merge(margins.top).value();
                    let border_top = cursor_y - adjustment + top;
                    let clearance = floats.iter().any(|float| {
                        matches!((child.props.clear, float.side),
                            (ClearSide::Both, _) | (ClearSide::Left, FloatSide::Left) | (ClearSide::Right, FloatSide::Right))
                            && float.y + float.h > border_top
                    });
                    if !clearance { child_y -= adjustment; }
                }
            }
            let h = layout_block_with_child_height(
                &mut b.children[i], content_x, child_y, content_width, &child_context, floats, cb, None, margins,
            );
            if let Some(through) = through {
                if !joins_parent_top {
                    let old = previous_block_margin;
                    let joined = old.map_or(through, |margin| margin.merge(through));
                    cursor_y += joined.value() - old.map_or(0.0, MarginStrut::value);
                    previous_block_margin = Some(joined);
                }
            } else {
                previous_block_margin = margins.map(|margins| margins.bottom);
                cursor_y = child_y + h;
                at_collapsible_start = false;
            }
            if joins_parent_bottom {
                adjoining_bottom = previous_block_margin.map_or(0.0, MarginStrut::value);
            }
            if b.children[i].props.position == Position::Relative {
                let (dx, dy) = relative_offset(&b.children[i].props, l, [Some(content_width), child_context.containing_height]);
                translate(&mut b.children[i], dx, dy);
            }
            first_content = false;
            i += 1;
        } else {
            // Inline content separates adjoining block margins.
            previous_block_margin = None;
            at_collapsible_start = false;
            // gather inline run
            let start = i;
            while i < b.children.len() {
                let child = &b.children[i];
                if matches!(child.kind, BoxKind::Block | BoxKind::AnonymousBlock) {
                    break;
                }
                if matches!(child.props.position, Position::Absolute | Position::Fixed) {
                    abs.push(b.children.remove(i));
                } else if child.props.float == FloatSide::None {
                    i += 1;
                } else {
                    break;
                }
            }
            let run: Vec<BoxNode> = b.children[start..i].to_vec();
            b.children.splice(start..i, Vec::new());
            // `text-indent` applies to the first line of the block only
            let indent = if first_content {
                l.resolve_len(&props.text_indent, &props, Some(containing_width))
            } else {
                0.0
            };
            let line_colors = if first_content {
                InitialLineColors::from_inline_run(b)
            } else {
                InitialLineColors::default()
            };
            first_content = false;
            let (lines, run_height, _) = layout_inline_run_f(
                run,
                content_x,
                cursor_y,
                content_width,
                &child_context,
                b.props.text_align,
                b.props.text_align_last,
                b.props.direction,
                b.props.word_break == crate::box_tree::WordBreak::BreakAll
                    || b.props.line_break == crate::box_tree::LineBreak::Anywhere,
                b.props.bidi_plaintext,
                b.props.white_space,
                floats,
                indent,
                cb,
                InlineFlow::Horizontal(Some(&b.props)),
                line_colors,
            );
            let line_count = lines.len();
            b.children.splice(start..start, lines);
            i = start + line_count;
            cursor_y += run_height;
        }
    }

    if own_context {
        for float in &*floats {
            cursor_y = cursor_y.max(float.y + float.h);
        }
    }
    // Keep a trailing float's flow position, but exclude the joined margin
    // from the parent's content height.
    let content_height = cursor_y - content_y - adjoining_bottom;
    let specified_height = props
        .height
        .filter(|height| b.fieldset.is_none() || *height != Length::Auto)
        .and_then(|h| l.resolve_height(&h, &props, containing_width))
        .map(content_box_height)
        .or_else(|| ratio_height.map(|height| {
            // The automatic minimum height keeps visible content inside.
            if props.overflow[1] == crate::box_tree::Overflow::Visible { height.max(content_height) } else { height }
        }));
    let used_height = l.clamp_content_height(
        specified_height.unwrap_or(content_height + legend_extra),
        &props,
        l.percentage_height(),
        padding[0] + padding[2] + border[0] + border[2],
    ).max(legend_extra);
    let used_height = if side_legend_height > 0.0 { used_height.max(side_legend_height) } else { used_height };
    b.height = used_height + padding[0] + padding[2] + border[0] + border[2];
    let offset = if aligns_block_contents(b) {
        block_content_offset(&props, used_height - legend_extra - content_height)
    } else if b.button {
        (used_height - content_height).max(0.0) / 2.0
    } else {
        0.0
    };
    if offset != 0.0 {
        for child in &mut b.children {
            translate(child, 0.0, offset);
        }
        for child in &mut abs {
            if child.static_edge.is_some() {
                child.y += offset;
            }
        }
    }

    if let Some(marker) = &mut b.outside_marker {
        if let Some(baseline) = b.children.iter().find_map(|child| first_in_flow_baseline(child, l)) {
            let ascent = if marker.natural_size.is_some() { marker.height }
                else { l.metrics.text_baseline(&marker.text, &marker.props.font) };
            marker.y = baseline - ascent;
        }
    }

    // Keep out-of-flow boxes unlaid until all ancestor geometry is final.
    b.children.extend(abs);
    if let Some(mut legend) = legend {
        if legend_at_bottom {
            let relative_y = if legend.props.position == Position::Relative {
                relative_offset(&legend.props, l, [Some(content_width), None]).1
            } else { 0.0 };
            let static_top = legend.y - b.y - relative_y;
            let distance = b.height - 2.0 * static_top - legend.height;
            translate(&mut legend, 0.0, distance);
            if let Some(gap) = b.fieldset.as_mut().and_then(|fieldset| fieldset.legend_gap.as_mut()) {
                gap[1] = b.height - gap[1] - gap[3];
            }
        }
        b.children.insert(0, legend);
    }
    // height of the margin box relative to y; `clear` may have pushed b.y down
    (b.y - y) + b.height + margin_bottom
}

struct LegendBlockPlacement {
    start: f64,
    reserve: f64,
    border_offset: f64,
    gap: [f64; 2],
}

fn legend_block_placement(border: f64, size: f64, leading: f64, trailing: f64) -> LegendBlockPlacement {
    // Center the legend on the border when its margins leave room. The
    // trailing margin limits that shift, while the leading margin sets the
    // earliest position the legend can occupy.
    let free_border_space = border - size;
    let centered = (free_border_space / 2.0).min(free_border_space - trailing);
    let start = leading.max(centered);
    let reserve = (leading + size + trailing - border).max(0.0);
    let border_offset = (leading + (size - border) / 2.0).clamp(0.0, reserve);
    let gap_start = (start - leading).min(border_offset);
    let gap_end = (start + size + trailing).max(border_offset + border);
    LegendBlockPlacement { start, reserve, border_offset, gap: [gap_start, gap_end - gap_start] }
}

fn layout_fieldset_legend(
    legend: &mut BoxNode,
    alignment: crate::box_tree::LegendAlignment,
    (fieldset_x, fieldset_y): (f64, f64),
    content_x: f64,
    content_width: f64,
    border_top: f64,
    l: &Layout,
    cb: Cb,
) -> (f64, f64, [f64; 4]) {
    use crate::box_tree::{BoxSizing, LegendAlignment};
    let margin = legend.props.margin.map(|length| l.resolve_len(&length, &legend.props, Some(content_width)));
    let original_width = legend.props.width;
    let original_height = legend.props.height;
    let box_sizing = legend.props.box_sizing;
    legend.props.width = original_width.filter(|width| *width != Length::Auto);
    legend.props.height = original_height.filter(|height| *height != Length::Auto);
    if legend.props.width.is_none() && !matches!(alignment, LegendAlignment::Stretch) {
        let min = min_content_width(legend, l);
        let max = max_content_width(legend, l).max(min);
        legend.props.width = Some(Length::Px((content_width - margin[1] - margin[3]).clamp(min, max)));
        legend.props.box_sizing = BoxSizing::BorderBox;
    }
    layout_block_f(legend, content_x, fieldset_y, content_width, &l.with_containing_height(None), &mut Vec::new(), cb);
    legend.props.width = original_width;
    legend.props.height = original_height;
    legend.props.box_sizing = box_sizing;

    let free = content_width - margin[3] - margin[1] - legend.width;
    let dx = if free > 0.0 && legend.props.margin[1] != Length::Auto && legend.props.margin[3] != Length::Auto {
        match alignment {
            LegendAlignment::Center => free / 2.0,
            LegendAlignment::Right => free,
            _ => 0.0,
        }
    } else {
        0.0
    };
    let placement = legend_block_placement(border_top, legend.height, margin[0], margin[2]);
    let gap = [legend.x - fieldset_x + dx, placement.gap[0], legend.width, placement.gap[1]];
    let (relative_x, relative_y) = if legend.props.position == Position::Relative {
        relative_offset(&legend.props, l, [Some(content_width), None])
    } else {
        (0.0, 0.0)
    };
    translate(legend, dx + relative_x, placement.start - margin[0] + relative_y);
    (placement.reserve, placement.border_offset, gap)
}

/// Per-item measurements for flex layout: margins and padding+border on
/// each axis, plus the hypothetical (border-box) main size.
struct FlexItemInfo {
    m_margin: f64,
    c_margin: f64,
    m_pb: f64,
    c_pb: f64,
    border_base_main: f64,
    hypothetical_main: f64,
    target_main: f64,
    outer_cross: f64,
}

/// Flex directions are described in logical axes. Item dimensions, margins,
/// and the containing block passed to child layout remain physical.
#[derive(Clone, Copy)]
struct FlexAxes {
    row: bool,
    main_is_x: bool,
    logical_reverse_main: bool,
    logical_reverse_cross: bool,
    reverse_main: bool,
    reverse_cross: bool,
}

impl FlexAxes {
    fn new(props: &ResolvedProps) -> Self {
        let row = matches!(props.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let main_is_x = row != props.writing_mode.is_vertical();
        let logical_reverse_main = Self::axis_reversed(props, main_is_x);
        let logical_reverse_cross = Self::axis_reversed(props, !main_is_x);
        Self {
            row,
            main_is_x,
            logical_reverse_main,
            logical_reverse_cross,
            reverse_main: logical_reverse_main ^ props.flex_direction.is_reverse(),
            reverse_cross: logical_reverse_cross ^ (props.flex_wrap == FlexWrap::WrapReverse),
        }
    }

    fn axis_reversed(props: &ResolvedProps, x_axis: bool) -> bool {
        if x_axis != props.writing_mode.is_vertical() {
            props.writing_mode.inline_reversed(props.direction_rtl)
        } else {
            props.writing_mode.block_reversed()
        }
    }

    fn logical_reverse(self, x_axis: bool) -> bool {
        if x_axis == self.main_is_x {
            self.logical_reverse_main
        } else {
            self.logical_reverse_cross
        }
    }
}

/// Flex base size expressed in border-box coordinates, before min/max constraints.
fn flex_border_base_main(
    it: &BoxNode,
    main_is_x: bool,
    content_width: f64,
    containing_width: f64,
    main_size: Option<f64>,
    l: &Layout,
    cb: Cb,
) -> f64 {
    let p = &it.props;
    let pb_main = if main_is_x {
        l.resolve_len(&p.padding[3], p, Some(content_width))
            + l.resolve_len(&p.padding[1], p, Some(content_width))
            + l.resolve_len(&p.border_width[3], p, None)
            + l.resolve_len(&p.border_width[1], p, None)
    } else {
        l.resolve_len(&p.padding[0], p, Some(content_width))
            + l.resolve_len(&p.padding[2], p, Some(content_width))
            + l.resolve_len(&p.border_width[0], p, None)
            + l.resolve_len(&p.border_width[2], p, None)
    };
    // What a specified size already includes.
    let inside = if p.box_sizing == BoxSizing::BorderBox { pb_main } else { 0.0 };
    // A percentage basis is resolved against the main size. If that size is
    // indefinite (notably an auto-height column), CSS uses the content-based
    // automatic basis instead of resolving the percentage to zero.
    let indefinite_percentage = main_size.is_none()
        && matches!(p.flex_basis, FlexBasis::Length(basis) if basis.has_percent());
    match p.flex_basis {
        FlexBasis::Length(len) if !indefinite_percentage => {
            let basis = if main_is_x { content_width } else { main_size.unwrap_or(containing_width) };
            l.resolve_len(&len, p, Some(basis)).max(inside) + pb_main - inside
        }
        _ => {
            if main_is_x {
                match p.width {
                    // The flex base uses the specified size before min/max
                    // constraints; those apply to the hypothetical and
                    // target sizes during flexible-length resolution.
                    Some(w) => l.resolve_len(&w, p, Some(containing_width)).max(inside) + pb_main - inside,
                    None => {
                        if it.kind == BoxKind::Replaced {
                            let (w, _) = replaced_size(it, l);
                            w + pb_main
                        } else {
                            max_content_width(it, l)
                        }
                    }
                }
            } else {
                match p.height.and_then(|h| l.resolve_height(&h, p, containing_width)) {
                    Some(h) => h.max(inside) + pb_main - inside,
                    None => {
                        if it.kind == BoxKind::Replaced {
                            let (_, h) = replaced_size(it, l);
                            h + pb_main
                        } else {
                            // dry-run at the available cross width to measure content height
                            let size = TrialSize { width: Some(content_width), height: None };
                            l.measure_trial(it, content_width, cb, Some(size)).height
                        }
                    }
                }
            }
        }
    }
}

fn is_vertical_flex(b: &BoxNode) -> bool {
    b.props.writing_mode.is_vertical()
        && matches!(b.props.display, Display::Flex | Display::InlineFlex)
}

/// Flex container layout (CSS Flexbox §9, phase 8 scope): row/column
/// (+reverse), nowrap/wrap (+wrap-reverse), flex grow/shrink, justify-content,
/// align-items/align-self/align-content, `order`. Anonymous block boxes (from
/// text runs) and replaced boxes work as flex items. Inline-flex containers
/// use the atomic inline-box path; floats on flex items are ignored (per spec).
fn layout_flex_f(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
    auto_height: Option<f64>,
) -> f64 {
    let props = b.props.clone();
    let BlockGeometry { margin, padding, border, width, margin_left } =
        block_geometry(b, containing_width, l);
    b.x = x + margin_left;
    b.y = y + margin[0];
    b.width = width;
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
    let width_edges = padding[1] + padding[3] + border[1] + border[3];
    let content_width = (width - width_edges).max(0.0);
    let shrink_width = is_vertical_flex(b)
        && props.width.is_none_or(|width| width == Length::Auto)
        && props.intrinsic_width.is_none();
    let specified_content_width = (!shrink_width).then_some(content_width);
    let fit_limits = fit_content_width_bounds(b, Some(containing_width), l, false);
    let clamp_content_width = |width| {
        let edges = if props.box_sizing == BoxSizing::BorderBox { width_edges } else { 0.0 };
        (l.clamp_width_with_fit(width + edges, &props, containing_width, fit_limits) - edges).max(0.0)
    };
    let specified_content_height = props
        .height
        .and_then(|h| l.resolve_height(&h, &props, containing_width))
        .map(|h| {
            if props.box_sizing == BoxSizing::BorderBox {
                (h - padding[0] - padding[2] - border[0] - border[2]).max(0.0)
            } else {
                h
            }
        })
        .map(|h| {
            let edges = padding[0] + padding[2] + border[0] + border[2];
            l.clamp_content_height(h, &props, l.viewport_height.get(), edges)
        });

    // An automatic fieldset inline size can give the anonymous flex box
    // room for alignment without making cyclic percentages definite.
    let available_content_height = specified_content_height.or(auto_height);

    // out-of-flow children
    let mut abs: Vec<BoxNode> = Vec::new();
    let mut i = 0;
    while i < b.children.len() {
        if matches!(b.children[i].props.position, Position::Absolute | Position::Fixed) {
            abs.push(b.children.remove(i));
        } else {
            i += 1;
        }
    }

    // Flex items are blockified. In particular, an inline-block span is an
    // item in its own right, not part of an anonymous inline run.
    let mut items: Vec<BoxNode> = std::mem::take(&mut b.children);
    for item in &mut items {
        if item.element.is_some() && matches!(item.kind, BoxKind::Inline | BoxKind::InlineBlock) {
            let display = match item.props.display {
                Display::InlineFlex => Display::Flex,
                Display::InlineGrid => Display::Grid,
                Display::InlineTable => Display::Table,
                _ => Display::Block,
            };
            item.kind = if display == Display::Table { BoxKind::Table } else { BoxKind::Block };
            item.props.display = display;
        }
    }
    // Percentage heights of items resolve against a definite height, and have
    // no effect without one.
    for item in items.iter_mut().filter(|item| item.kind != BoxKind::Replaced) {
        let props = item.props.clone();
        for height in [&mut item.props.height, &mut item.props.min_height, &mut item.props.max_height] {
            if let Some(length) = height.filter(Length::has_percent) {
                *height = specified_content_height
                    .map(|base| Length::Px(l.resolve_len(&length, &props, Some(base))));
            }
        }
    }
    // stable sort keeps DOM order within an `order` key
    items.sort_by_key(|bx| bx.props.order);

    let axes = FlexAxes::new(&props);
    let main_is_x = axes.main_is_x;
    let rev_main = axes.reverse_main;
    let rev_wrap = axes.reverse_cross;
    let vertical = props.writing_mode.is_vertical();
    let item_width_base = if vertical { content_width } else { containing_width };
    let margin_base = if vertical { specified_content_height } else { Some(containing_width) };

    // percentage heights of replaced items resolve against a definite height
    let item_layout = l.with_containing_height(specified_content_height);

    let (avail_main, basis_main) = if main_is_x {
        (specified_content_width, specified_content_width)
    } else {
        (available_content_height, specified_content_height)
    };
    // Row gaps use the logical block size and column gaps the inline size.
    // Percentages in an indefinite axis resolve to zero for flex layout.
    let (inline_size, block_size) = if vertical {
        (specified_content_height, specified_content_width)
    } else {
        (Some(content_width), specified_content_height)
    };
    let row_gap = l.resolve_len(&props.gap[0], &props, block_size).max(0.0);
    let column_gap = l.resolve_len(&props.gap[1], &props, inline_size).max(0.0);
    let (main_gap, cross_gap) = if axes.row { (column_gap, row_gap) } else { (row_gap, column_gap) };
    let main_gaps = |count: usize| main_gap * count.saturating_sub(1) as f64;

    let clamp_main = |target: f64, p: &ResolvedProps, m_pb: f64| {
        let outside = if p.box_sizing == BoxSizing::BorderBox { 0.0 } else { m_pb };
        let mut content = target - outside;
        if main_is_x {
            if let Some(min) = p.min_width {
                content = content.max(l.resolve_len(&min, p, Some(item_width_base)));
            }
            if let Some(max) = p.max_width {
                let max = l.resolve_len(&max, p, Some(item_width_base));
                let min = p.min_width.map_or(0.0, |min| {
                    l.resolve_len(&min, p, Some(item_width_base))
                });
                content = content.min(max.max(min));
            }
        } else {
            if let Some(min) = p.min_height {
                content = content.max(l.resolve_len(&min, p, Some(item_width_base)));
            }
            if let Some(max) = p.max_height {
                let max = l.resolve_len(&max, p, Some(item_width_base));
                let min = p.min_height.map_or(0.0, |min| {
                    l.resolve_len(&min, p, Some(item_width_base))
                });
                content = content.min(max.max(min));
            }
        }
        (content.max(0.0) + outside).max(m_pb)
    };

    // per-item measurements
    let mut info: Vec<FlexItemInfo> = Vec::with_capacity(items.len());
    for it in &items {
        let p = &it.props;
        let m_margin = if main_is_x {
            l.resolve_len(&p.margin[3], p, margin_base) + l.resolve_len(&p.margin[1], p, margin_base)
        } else {
            l.resolve_len(&p.margin[0], p, margin_base) + l.resolve_len(&p.margin[2], p, margin_base)
        };
        let c_margin = if main_is_x {
            l.resolve_len(&p.margin[0], p, margin_base) + l.resolve_len(&p.margin[2], p, margin_base)
        } else {
            l.resolve_len(&p.margin[3], p, margin_base) + l.resolve_len(&p.margin[1], p, margin_base)
        };
        let m_pb = if main_is_x {
            l.resolve_len(&p.padding[3], p, Some(content_width))
                + l.resolve_len(&p.padding[1], p, Some(content_width))
                + l.resolve_len(&p.border_width[3], p, None)
                + l.resolve_len(&p.border_width[1], p, None)
        } else {
            l.resolve_len(&p.padding[0], p, Some(content_width))
                + l.resolve_len(&p.padding[2], p, Some(content_width))
                + l.resolve_len(&p.border_width[0], p, None)
                + l.resolve_len(&p.border_width[2], p, None)
        };
        let c_pb = if main_is_x {
            l.resolve_len(&p.padding[0], p, Some(content_width))
                + l.resolve_len(&p.padding[2], p, Some(content_width))
                + l.resolve_len(&p.border_width[0], p, None)
                + l.resolve_len(&p.border_width[2], p, None)
        } else {
            l.resolve_len(&p.padding[3], p, Some(content_width))
                + l.resolve_len(&p.padding[1], p, Some(content_width))
                + l.resolve_len(&p.border_width[3], p, None)
                + l.resolve_len(&p.border_width[1], p, None)
        };
        let border_base_main = flex_border_base_main(
            it,
            main_is_x,
            content_width,
            item_width_base,
            basis_main,
            &item_layout,
            cb,
        );
        let hypothetical_main = clamp_main(border_base_main, p, m_pb);
        info.push(FlexItemInfo {
            m_margin,
            c_margin,
            m_pb,
            c_pb,
            border_base_main,
            hypothetical_main,
            target_main: if avail_main.is_some() { border_base_main } else { hypothetical_main },
            outer_cross: 0.0,
        });
    }

    // line breaking (wrap only with a definite main size)
    let mut lines: Vec<Vec<usize>> = Vec::new();
    if props.flex_wrap != FlexWrap::Nowrap && avail_main.is_some() {
        let am = avail_main.unwrap();
        let mut cur: Vec<usize> = Vec::new();
        let mut cur_sum = 0.0;
        for i in 0..items.len() {
            let outer = info[i].hypothetical_main + info[i].m_margin;
            if !cur.is_empty() && cur_sum + main_gap + outer > am {
                lines.push(std::mem::take(&mut cur));
                cur_sum = 0.0;
            }
            if !cur.is_empty() {
                cur_sum += main_gap;
            }
            cur.push(i);
            cur_sum += outer;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
    } else {
        lines.push((0..items.len()).collect());
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }

    // Resolve flexible lengths per line, freezing items at min/max sizes and
    // redistributing the remaining free space as required by Flexbox.
    for line in &lines {
        let Some(am) = avail_main else { continue };
        let hypothetical_outer: f64 = line.iter().map(|&i| {
            info[i].hypothetical_main + info[i].m_margin
        }).sum();
        let growing = hypothetical_outer < am - main_gaps(line.len());
        let mut frozen = vec![false; line.len()];
        for (position, &i) in line.iter().enumerate() {
            let base = info[i].border_base_main;
            let hypothetical_size = info[i].hypothetical_main;
            let p = &items[i].props;
            let inflexible = if growing {
                p.flex_grow == 0.0 || base > hypothetical_size
            } else {
                p.flex_shrink == 0.0 || base < hypothetical_size
            };
            if inflexible {
                frozen[position] = true;
                info[i].target_main = hypothetical_size;
            }
        }
        let initial_used: f64 = line.iter().enumerate().map(|(position, &i)| {
            (if frozen[position] { info[i].target_main } else { info[i].border_base_main })
                + info[i].m_margin
        }).sum();
        let initial_free = am - initial_used - main_gaps(line.len());
        for _ in 0..=line.len() {
            let used: f64 = line.iter().enumerate().map(|(position, &i)| {
                (if frozen[position] { info[i].target_main } else { info[i].border_base_main })
                    + info[i].m_margin
            }).sum();
            let mut free = am - used - main_gaps(line.len());
            let weights: Vec<f64> = line.iter().enumerate().map(|(position, &i)| {
                if frozen[position] {
                    0.0
                } else if growing {
                    items[i].props.flex_grow
                } else {
                    items[i].props.flex_shrink * (info[i].border_base_main - info[i].m_pb)
                }
            }).collect();
            let total: f64 = weights.iter().sum();
            if total <= 0.0 {
                break;
            }
            // CSS Flexbox scales a sub-unit sum of factors so it cannot
            // consume more free space than those factors represent.
            let factor_sum: f64 = line.iter().enumerate().filter(|(position, _)| !frozen[*position]).map(|(_, &i)| {
                if growing { items[i].props.flex_grow } else { items[i].props.flex_shrink }
            }).sum();
            if factor_sum < 1.0 {
                let scaled = initial_free * factor_sum;
                free = if growing { free.min(scaled) } else { free.max(scaled) };
            }
            let mut total_violation = 0.0;
            for (position, &i) in line.iter().enumerate() {
                if frozen[position] {
                    continue;
                }
                let target = info[i].border_base_main + free * weights[position] / total;
                let clamped = clamp_main(target, &items[i].props, info[i].m_pb);
                total_violation += clamped - target;
                info[i].target_main = clamped;
            }
            if total_violation.abs() <= 0.01 {
                break;
            }
            let mut froze_item = false;
            for (position, &i) in line.iter().enumerate() {
                if frozen[position] {
                    continue;
                }
                let delta = info[i].target_main
                    - (info[i].border_base_main + free * weights[position] / total);
                if (total_violation > 0.0 && delta > 0.01)
                    || (total_violation < 0.0 && delta < -0.01)
                {
                    frozen[position] = true;
                    froze_item = true;
                }
            }
            if !froze_item {
                break;
            }
        }
    }

    // hypothetical outer cross size per item + line cross sizes
    let mut line_cross: Vec<f64> = Vec::with_capacity(lines.len());
    for line in &lines {
        let mut lc = 0.0f64;
        for &i in line {
            let it = &items[i];
            let p = &it.props;
            let spec_cross = if main_is_x {
                p.height.and_then(|h| match specified_content_height {
                    Some(height) if it.kind == BoxKind::Replaced => Some(l.resolve_len(&h, &it.props, Some(height))),
                    _ => l.resolve_height(&h, &it.props, containing_width),
                })
            } else {
                p.width.map(|w| l.resolve_len(&w, &it.props, Some(item_width_base)))
            };
            let border_cross = match spec_cross {
                Some(v) if p.box_sizing == BoxSizing::BorderBox
                    && (it.kind != BoxKind::Replaced || matches!(it.control_appearance.kind, ControlKind::Textarea { .. })) =>
                    v.max(info[i].c_pb),
                Some(v) => v + info[i].c_pb,
                None => {
                    if it.kind == BoxKind::Replaced {
                        let (w, h) = replaced_size(it, &item_layout);
                        (if main_is_x { h } else { w }) + info[i].c_pb
                    } else {
                        // dry-run at the resolved main size to measure content cross
                        let target = (info[i].target_main - info[i].m_pb).max(0.0);
                        let trial = if main_is_x {
                            l.measure_trial(it, target, cb, Some(TrialSize { width: Some(target), height: None }))
                        } else {
                            // An auto cross size is content-based. Do not
                            // pre-fill it to the container width before the
                            // line's cross size and stretch are resolved.
                            let size = TrialSize { width: None, height: Some(target) };
                            let available = (content_width - info[i].c_margin).max(0.0);
                            let widest = max_content_width(it, l);
                            let width = if widest > available { min_content_width(it, l).max(available) } else { widest };
                            l.measure_trial(it, width, cb, Some(size))
                        };
                        // Trial dimensions already include the item's padding and borders.
                        if main_is_x { trial.height } else { trial.width.max(info[i].c_pb) }
                    }
                }
            };
            info[i].outer_cross = border_cross + info[i].c_margin;
            lc = lc.max(info[i].outer_cross);
        }
        line_cross.push(lc);
    }
    // The line of a single-line container fills a definite cross size.
    if props.flex_wrap == FlexWrap::Nowrap {
        if let Some(size) = if main_is_x { available_content_height } else { specified_content_width } {
            line_cross[0] = size;
        }
    }

    // Use the definite cross size when available, otherwise sum the lines.
    let n = lines.len();
    let sum_lines = line_cross.iter().sum::<f64>() + cross_gap * n.saturating_sub(1) as f64;
    let container_cross = if main_is_x {
        available_content_height.unwrap_or(sum_lines)
    } else {
        specified_content_width.unwrap_or_else(|| clamp_content_width(sum_lines))
    };
    // align-content: distribute leftover cross space between lines
    let extra = (container_cross - sum_lines).max(0.0);
    let (line_gap, line_start0) = match props.align_content {
        AlignContent::FlexStart | AlignContent::Baseline => (0.0, 0.0),
        AlignContent::FlexEnd | AlignContent::LastBaseline => (0.0, extra),
        AlignContent::Center => (0.0, extra / 2.0),
        AlignContent::SpaceBetween => (if n > 1 { extra / (n - 1) as f64 } else { 0.0 }, 0.0),
        AlignContent::SpaceAround => {
            let g = if n > 0 { extra / n as f64 } else { 0.0 };
            (g, g / 2.0)
        }
        AlignContent::SpaceEvenly => {
            let g = extra / (n + 1) as f64;
            (g, g)
        }
        AlignContent::Normal | AlignContent::Stretch => (0.0, 0.0),
    };
    let eff_line_cross: Vec<f64> = if matches!(props.align_content, AlignContent::Normal | AlignContent::Stretch)
        && extra > 0.0 && n > 0 {
        line_cross.iter().map(|lc| lc + extra / n as f64).collect()
    } else {
        line_cross.clone()
    };
    // line cross positions (mirrored for wrap-reverse)
    let mut line_cross_pos: Vec<f64> = Vec::with_capacity(n);
    {
        let mut acc = line_start0;
        for li in 0..n {
            let p = if rev_wrap {
                container_cross - acc - eff_line_cross[li]
            } else {
                acc
            };
            line_cross_pos.push(p);
            acc += eff_line_cross[li] + cross_gap + line_gap;
        }
    }

    // An indefinite main size follows the longest line. Each line sums its
    // items' outer main sizes and the gaps between them.
    let line_main_extent: Vec<f64> = lines
        .iter()
        .map(|line| line.iter().map(|&i| info[i].target_main + info[i].m_margin).sum::<f64>()
            + main_gaps(line.len()))
        .collect();
    let natural_main = || line_main_extent.iter().copied().fold(0.0, f64::max);
    let content_main_total = if main_is_x {
        specified_content_width.unwrap_or_else(|| clamp_content_width(natural_main()))
    } else {
        available_content_height.unwrap_or_else(natural_main)
    };
    let content_width = if main_is_x { content_main_total } else { container_cross };
    if shrink_width {
        b.width = content_width + width_edges;
    }

    // position and lay out each item
    for (li, line) in lines.iter().enumerate() {
        let sum_outer = line_main_extent[li];
        let free = avail_main.map(|am| (am - sum_outer).max(0.0)).unwrap_or(0.0);
        let (gap, start0) = match props.justify_content {
            JustifyContent::FlexStart => (0.0, 0.0),
            JustifyContent::FlexEnd => (0.0, free),
            JustifyContent::Center => (0.0, free / 2.0),
            JustifyContent::SpaceBetween => {
                let g = if line.len() > 1 { free / (line.len() - 1) as f64 } else { 0.0 };
                (g, 0.0)
            }
            JustifyContent::SpaceAround => {
                let g = if !line.is_empty() { free / line.len() as f64 } else { 0.0 };
                (g, g / 2.0)
            }
            JustifyContent::SpaceEvenly => {
                let g = if !line.is_empty() { free / (line.len() + 1) as f64 } else { 0.0 };
                (g, g)
            }
        };
        let line_main_total = if shrink_width && main_is_x {
            content_main_total
        } else {
            avail_main.unwrap_or(sum_outer)
        };
        let mut main_pos = start0;
        let line_c = eff_line_cross[li];
        let line_cp = line_cross_pos[li];
        for &i in line {
            let inf = &info[i];
            let outer_main = inf.target_main + inf.m_margin;
            let mpos = if rev_main {
                line_main_total - main_pos - outer_main
            } else {
                main_pos
            };
            main_pos += outer_main + main_gap + gap;

            let p = items[i].props.clone();
            let (align, alignment) = match p.align_self {
                AlignSelf::Auto => (props.align_items, props.static_align_items),
                AlignSelf::Items(a) => (a, p.static_align_self),
            };
            // Only an automatic size is stretched.
            let cross_size = if main_is_x { p.height } else { p.width };
            let automatic = match cross_size {
                None | Some(Length::Auto) => true,
                Some(size) => main_is_x && size.has_percent() && specified_content_height.is_none() && l.percentage_height().is_none(),
            };
            let (cross_off, stretch_cross) = match align {
                AlignItems::Stretch if !automatic => (0.0, None),
                AlignItems::Stretch => (0.0, Some((line_c - inf.c_pb - inf.c_margin).max(0.0))),
                AlignItems::FlexEnd => (line_c - inf.outer_cross, None),
                AlignItems::Center => ((line_c - inf.outer_cross) / 2.0, None),
                _ => (0.0, None), // flex-start, baseline
            };
            // Logical start and end do not flip with wrap-reverse. Flex
            // start and end, including the fallback for stretch, do.
            let cross_reversed = if vertical {
                match alignment.position {
                    FlexStaticAlign::Start | FlexStaticAlign::End => {
                        axes.logical_reverse(!main_is_x)
                    }
                    FlexStaticAlign::SelfStart | FlexStaticAlign::SelfEnd => {
                        FlexAxes::axis_reversed(&p, !main_is_x)
                    }
                    _ => rev_wrap,
                }
            } else {
                rev_wrap
            };
            let cpos = line_cp + if cross_reversed && stretch_cross.is_none() {
                line_c - inf.outer_cross - cross_off
            } else {
                cross_off
            };

            // (mpos, cpos) are margin-box origins on (main, cross); convert to
            // border-box (x, y) adding the leading margins
            let lead_m = if main_is_x {
                l.resolve_len(&p.margin[3], &p, margin_base)
            } else {
                l.resolve_len(&p.margin[0], &p, margin_base)
            };
            let lead_c = if main_is_x {
                l.resolve_len(&p.margin[0], &p, margin_base)
            } else {
                l.resolve_len(&p.margin[3], &p, margin_base)
            };
            let (bx, by) = if main_is_x {
                (content_x + mpos + lead_m, content_y + cpos + lead_c)
            } else {
                (content_x + cpos + lead_c, content_y + mpos + lead_m)
            };

            let it = &mut items[i];
            let definite_basis = matches!(it.props.flex_basis,
                crate::box_tree::FlexBasis::Length(basis) if !basis.has_percent() && basis != Length::Auto);
            // A pixel height assigned to position an automatic column item
            // does not make its block size definite for its contents.
            let indefinite_child_height = !main_is_x && specified_content_height.is_none()
                && it.props.height.is_none_or(|height| height == Length::Auto)
                && !definite_basis && it.props.aspect_ratio.is_none();
            if matches!(it.control_appearance.kind, ControlKind::Textarea { .. }) {
                resolve_replaced_edges(it, Some(content_width), &item_layout);
            }
            // force the resolved sizes; margins are applied manually above
            it.props.margin = [Length::Px(0.0); 4];
            it.props.clear = ClearSide::None;
            it.props.box_sizing = BoxSizing::ContentBox;
            let content_main = (inf.target_main - inf.m_pb).max(0.0);
            if main_is_x {
                it.props.width = Some(Length::Px(content_main));
                if let Some(ch) = stretch_cross {
                    it.props.height = Some(Length::Px(ch));
                } else if !automatic || it.kind == BoxKind::Replaced {
                    it.props.height = Some(Length::Px((inf.outer_cross - inf.c_margin - inf.c_pb).max(0.0)));
                }
            } else {
                it.props.height = Some(Length::Px(content_main));
                if let Some(cw) = stretch_cross {
                    it.props.width = Some(Length::Px(cw));
                } else {
                    it.props.width = Some(Length::Px((inf.outer_cross - inf.c_margin - inf.c_pb).max(0.0)));
                }
            }
            if main_is_x {
                layout_block_f(it, bx, by, content_main, &item_layout, &mut Vec::new(), cb);
            } else {
                layout_block_with_child_height(it, bx, by, content_width, &item_layout,
                    &mut Vec::new(), cb, indefinite_child_height.then_some(None), None);
            }
            if it.props.position == Position::Relative {
                let (dx, dy) = relative_offset(&it.props, l,
                    [specified_content_width, specified_content_height]);
                translate(it, dx, dy);
            }
        }
    }
    b.children = items;

    // Position out-of-flow children after the container's final height exists.
    b.flex_static_insets = (!abs.is_empty()).then(|| {
        Box::new(std::array::from_fn(|side| border[side] + padding[side]))
    });
    b.children.extend(abs);

    let content_height = if main_is_x { container_cross.max(sum_lines.min(container_cross)) } else { content_main_total };
    let used_height = l.clamp_content_height(
        available_content_height.unwrap_or(content_height),
        &props,
        l.viewport_height.get(),
        padding[0] + padding[2] + border[0] + border[2],
    );
    b.height = used_height + padding[0] + padding[2] + border[0] + border[2];
    (b.y - y) + b.height + margin[2]
}

// ---------------------------------------------------------------- phase 9: CSS grid

use crate::box_tree::{GridAutoFlow, GridLine, GridTemplate, GridTrack, JustifyItems};

/// A placed grid item: track-index rectangle (0-based) + box.
struct GridItem {
    col: usize,
    row: usize,
    col_span: usize,
    row_span: usize,
    b: BoxNode,
}

/// Resolve a [`GridLine`] to a 1-based line number given the explicit track
/// count `n` (grid has n+1 lines; negative lines count from the end).
pub fn resolve_grid_line(line: GridLine, n: usize) -> Option<i64> {
    match line {
        GridLine::Auto | GridLine::Span(_) | GridLine::Named(_) | GridLine::NamedOccurrence(..) | GridLine::SpanNamed(..) => None,
        GridLine::Line(l) => {
            let l = if l < 0 { l + (n as i64 + 2) } else { l };
            Some(l.clamp(1, n as i64 + 1))
        }
    }
}

/// Compute (start_offset, extra_gap) for `justify-content`/`align-content`
/// over `n` tracks with `leftover` free space.
fn grid_align(justify: JustifyContent, align: AlignContent, is_content: bool, leftover: f64, n: usize) -> (f64, f64) {
    let flexish = if is_content {
        match align {
            AlignContent::FlexStart | AlignContent::Stretch | AlignContent::Normal | AlignContent::Baseline => JustifyContent::FlexStart,
            AlignContent::FlexEnd | AlignContent::LastBaseline => JustifyContent::FlexEnd,
            AlignContent::Center => JustifyContent::Center,
            AlignContent::SpaceBetween => JustifyContent::SpaceBetween,
            AlignContent::SpaceAround => JustifyContent::SpaceAround,
            AlignContent::SpaceEvenly => JustifyContent::SpaceEvenly,
        }
    } else {
        justify
    };
    match flexish {
        JustifyContent::FlexStart => (0.0, 0.0),
        JustifyContent::FlexEnd => (leftover.max(0.0), 0.0),
        JustifyContent::Center => (leftover.max(0.0) / 2.0, 0.0),
        JustifyContent::SpaceBetween if n > 1 => (0.0, leftover.max(0.0) / (n - 1) as f64),
        JustifyContent::SpaceAround if n > 0 => {
            let g = leftover.max(0.0) / n as f64;
            (g / 2.0, g)
        }
        JustifyContent::SpaceEvenly if n > 0 => {
            let g = leftover.max(0.0) / (n + 1) as f64;
            (g, g)
        }
        _ => (0.0, 0.0),
    }
}

#[derive(Clone, Default)]
struct ExpandedGridTemplate {
    tracks: Vec<GridTrack>,
    /// Explicit names at each line; there are tracks + 1 entries.
    line_names: Vec<Vec<String>>,
    subgrid: bool,
}

type AreaLines = Vec<(String, usize, usize)>;

#[derive(Clone)]
struct SubgridAxis {
    template: ExpandedGridTemplate,
    area_lines: AreaLines,
    sizes: Vec<f64>,
    /// Track offsets relative to the subgrid's content box.
    offsets: Vec<f64>,
    /// The subgrid's own gap, or that of the parent if it is `normal`.
    gap: f64,
}

/// Asks [`layout_grid_f`] to stop once it knows what the items need in the
/// tracks of one axis.
struct GridProbe {
    rows: bool,
    /// Include the outer item contribution for a fieldset content grid.
    fieldset_min_width: bool,
    /// The (min, max) content size for each track.
    content: Vec<(f64, f64)>,
    tracks: Vec<GridTrack>,
    gap: f64,
}

impl GridProbe {
    fn new(rows: bool) -> Self {
        GridProbe { rows, fieldset_min_width: false, content: Vec::new(), tracks: Vec::new(), gap: 0.0 }
    }
}

/// What a subgrid adds around its tracks on one axis.
#[derive(Clone, Copy)]
struct SubgridEdges {
    gap: f64,
    /// Half of how much its gap is larger than the parent's. Its tracks give
    /// up that much on each side that is next to another of its tracks.
    half: f64,
    /// Margin, border and padding before and after the tracks.
    outside: [f64; 2],
}

impl SubgridEdges {
    fn new(item: &BoxNode, rows: bool, parent_gap: f64, area_width: Option<f64>, l: &Layout) -> Self {
        let p = &item.props;
        let gap = if p.gap_normal[usize::from(!rows)] {
            parent_gap
        } else {
            l.resolve_len(&p.gap[usize::from(!rows)], p, area_width)
        };
        let outside = if rows { [0, 2] } else { [3, 1] }.map(|side| {
            l.resolve_len(&p.margin[side], p, area_width)
                + l.resolve_len(&p.padding[side], p, area_width)
                + l.resolve_len(&p.border_width[side], p, None)
        });
        SubgridEdges { gap, half: (gap - parent_gap) / 2.0, outside }
    }

    /// The space that `content` in track `index` of `count` needs in the
    /// parent's track.
    fn contribution(&self, content: f64, index: usize, count: usize) -> f64 {
        let first = if index == 0 { self.outside[0] } else { self.half };
        let last = if index + 1 == count { self.outside[1] } else { self.half };
        (content + first + last).max(0.0)
    }
}

fn is_subgrid_on(item: &BoxNode, parent: &ResolvedProps, rows: bool) -> bool {
    let p = &item.props;
    matches!(p.display, Display::Grid | Display::InlineGrid)
        && !parent.writing_mode.is_vertical()
        && !p.writing_mode.is_vertical()
        && if rows { &p.grid_template_rows } else { &p.grid_template_columns }.is_subgrid()
}

#[derive(Clone, Default)]
struct SubgridContext {
    column: Option<SubgridAxis>,
    row: Option<SubgridAxis>,
}

/// Append an expanded repeated section, merging names on their shared line.
fn append_template(out: &mut ExpandedGridTemplate, inner: &ExpandedGridTemplate) {
    if let (Some(dst), Some(src)) = (out.line_names.last_mut(), inner.line_names.first()) {
        dst.extend(src.iter().cloned());
    }
    for (index, track) in inner.tracks.iter().enumerate() {
        out.tracks.push(track.clone());
        out.line_names.push(inner.line_names.get(index + 1).cloned().unwrap_or_default());
    }
}

/// Expand repeats while preserving line names. A syntactic subgrid without a
/// ready parent context has used value `none`, not a fabricated auto track.
fn expand_template_entries(
    entries: &[GridTrack],
    avail: Option<f64>,
    gap: f64,
    l: &Layout,
    props: &ResolvedProps,
) -> ExpandedGridTemplate {
    let mut out = ExpandedGridTemplate { line_names: vec![Vec::new()], ..Default::default() };
    for entry in entries {
        match entry {
            GridTrack::LineNames(names) => {
                if let Some(line) = out.line_names.last_mut() {
                    line.extend(names.iter().cloned());
                }
            }
            GridTrack::Subgrid => out.subgrid = true,
            GridTrack::Repeat(count, inner) => {
                let expanded = expand_template_entries(inner, avail, gap, l, props);
                for _ in 0..*count {
                    append_template(&mut out, &expanded);
                }
            }
            GridTrack::RepeatAuto(is_fit, inner) => {
                let expanded = expand_template_entries(inner, avail, gap, l, props);
                // One repetition with the gap after it.
                let pattern: f64 = expanded.tracks.iter()
                    .map(|track| track_min_size(track, avail, l, props).max(0.0) + gap)
                    .sum();
                let count = if expanded.tracks.is_empty() {
                    0
                } else if pattern > 0.0 {
                    avail.map_or(1, |avail| (((avail + gap) / pattern + 1e-6).floor() as u32).clamp(1, 10_000))
                } else {
                    1
                };
                let _ = is_fit;
                for _ in 0..count {
                    append_template(&mut out, &expanded);
                }
            }
            track => {
                out.tracks.push(track.clone());
                out.line_names.push(Vec::new());
            }
        }
    }
    if out.subgrid {
        ExpandedGridTemplate { line_names: vec![Vec::new()], subgrid: true, ..Default::default() }
    } else {
        out
    }
}

fn expand_grid_template(
    template: &GridTemplate,
    avail: Option<f64>,
    gap: f64,
    l: &Layout,
    props: &ResolvedProps,
) -> ExpandedGridTemplate {
    expand_template_entries(&template.entries, avail, gap, l, props)
}

/// Number of line-name sets in a subgrid local name list. Auto-fill contributes
/// `auto_count` repetitions; fixed integer repeats are always expanded.
fn subgrid_name_list_len(entries: &[GridTrack], auto_count: usize) -> usize {
    entries.iter().fold(0usize, |total, entry| total.saturating_add(match entry {
        GridTrack::LineNames(_) => 1,
        GridTrack::Repeat(count, inner) => (*count as usize).saturating_mul(subgrid_name_list_len(inner, auto_count)),
        GridTrack::RepeatAuto(is_fit, inner) => {
            if *is_fit { 0 } else { auto_count.saturating_mul(subgrid_name_list_len(inner, 0)) }
        }
        _ => 0,
    }))
}

fn append_subgrid_names(entries: &[GridTrack], auto_count: usize, out: &mut Vec<Vec<String>>) {
    for entry in entries {
        match entry {
            GridTrack::LineNames(names) => out.push(names.clone()),
            GridTrack::Repeat(count, inner) => {
                for _ in 0..*count {
                    append_subgrid_names(inner, auto_count, out);
                }
            }
            GridTrack::RepeatAuto(is_fit, inner) if !is_fit => {
                for _ in 0..auto_count {
                    append_subgrid_names(inner, 0, out);
                }
            }
            _ => {}
        }
    }
}

/// Resolve local subgrid names against the used span supplied by parent
/// placement. Auto-fill uses complete patterns only; excess sets are truncated
/// and any unfilled trailing lines receive empty local name sets.
fn resolve_subgrid_line_names(template: &GridTemplate, span: usize) -> Vec<Vec<String>> {
    let entries = template.entries.iter()
        .skip_while(|entry| !matches!(entry, GridTrack::Subgrid))
        .skip(1)
        .cloned()
        .collect::<Vec<_>>();
    let fixed = subgrid_name_list_len(&entries, 0);
    let pattern = entries.iter().find_map(|entry| match entry {
        GridTrack::RepeatAuto(is_fit, inner) if !is_fit => Some(subgrid_name_list_len(inner, 0)),
        _ => None,
    }).unwrap_or(0);
    let target = span.saturating_add(1);
    let auto_count = if pattern > 0 {
        target.saturating_sub(fixed) / pattern
    } else {
        0
    };
    let mut names = Vec::new();
    append_subgrid_names(&entries, auto_count, &mut names);
    names.truncate(target);
    names.resize_with(target, Vec::new);
    names
}

fn merge_local_line_names(template: &mut ExpandedGridTemplate, local: &[Vec<String>]) {
    for (index, names) in local.iter().enumerate() {
        let Some(line) = template.line_names.get_mut(index) else { break };
        for name in names {
            if !line.contains(name) {
                line.push(name.clone());
            }
        }
    }
}

/// Resolve the fixed/minimum size of a track (fr/auto → 0 without content).
fn track_min_size(t: &GridTrack, pct_base: Option<f64>, l: &Layout, props: &ResolvedProps) -> f64 {
    match t {
        GridTrack::Length(len) => l.resolve_len(len, props, pct_base),
        GridTrack::Fr(_) => 0.0,
        GridTrack::Auto | GridTrack::MinContent | GridTrack::MaxContent => 0.0,
        GridTrack::MinMax(lo, _) => track_min_size(lo, pct_base, l, props),
        GridTrack::Repeat(..) | GridTrack::RepeatAuto(..) | GridTrack::LineNames(_) | GridTrack::Subgrid => 0.0,
    }
}

/// Grow the tracks under items that span several of them, shortest spans
/// first, until the items fit. Only tracks sized by their content grow.
fn spread_spanning_items(
    content: &mut [(f64, f64)],
    tracks: &[GridTrack],
    mut items: Vec<(usize, usize, (f64, f64))>,
    gap: f64,
    avail: Option<f64>,
    l: &Layout,
    props: &ResolvedProps,
) {
    fn flexible(track: &GridTrack) -> bool {
        match track {
            GridTrack::Fr(_) => true,
            GridTrack::MinMax(_, max) => matches!(**max, GridTrack::Fr(_)),
            _ => false,
        }
    }
    items.sort_by_key(|item| item.1);
    for (start, span, wanted) in items {
        let range = start..(start + span).min(tracks.len());
        if tracks[range.clone()].iter().any(flexible) {
            continue;
        }
        let growing: Vec<usize> = range.clone().filter(|&i| !matches!(tracks[i], GridTrack::Length(_))).collect();
        if growing.is_empty() {
            continue;
        }
        let gaps = gap * range.len().saturating_sub(1) as f64;
        let mut used = (gaps, gaps);
        for i in range {
            let least = track_min_size(&tracks[i], avail, l, props);
            used.0 += content[i].0.max(least);
            used.1 += content[i].1.max(least);
        }
        let share = |wanted: f64, used: f64| (wanted - used).max(0.0) / growing.len() as f64;
        let (min, max) = (share(wanted.0, used.0), share(wanted.1, used.1));
        for i in growing {
            content[i].0 += min;
            content[i].1 += max;
        }
    }
}

fn grid_container(b: &BoxNode) -> bool {
    matches!(b.props.display, Display::Grid | Display::InlineGrid)
        && b.fieldset.is_none()
        && matches!(b.kind, BoxKind::Block | BoxKind::InlineBlock)
}

fn is_vertical_grid(b: &BoxNode) -> bool {
    b.props.writing_mode.is_vertical()
        && matches!(b.props.display, Display::Grid | Display::InlineGrid)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GridIntrinsicWidth {
    MinContent,
    MaxContent,
    FieldsetMinContent,
}

/// The min-content or max-content width of a grid's tracks and gaps.
fn grid_intrinsic_width(b: &BoxNode, l: &Layout, mode: GridIntrinsicWidth) -> f64 {
    let min = mode != GridIntrinsicWidth::MaxContent;
    let vertical_width = b.props.writing_mode.is_vertical() && mode != GridIntrinsicWidth::FieldsetMinContent;
    let mut probe = GridProbe::new(vertical_width);
    probe.fieldset_min_width = mode == GridIntrinsicWidth::FieldsetMinContent;
    layout_grid_f(
        &mut b.clone(), 0.0, 0.0, 0.0, l, &mut Vec::new(), (0.0, 0.0, 0.0, 0.0), None, Some(&mut probe),
    );
    fn size(track: &GridTrack, (least, most): (f64, f64), min: bool, l: &Layout, props: &ResolvedProps) -> f64 {
        match track {
            GridTrack::Length(length) if !length.has_percent() => l.resolve_len(length, props, None),
            GridTrack::MinContent => least,
            GridTrack::MaxContent => most,
            GridTrack::MinMax(low, high) => {
                let low = size(low, (least, most), true, l, props);
                if min || matches!(**high, GridTrack::Fr(_)) && low > most {
                    low
                } else {
                    low.max(size(high, (least, most), false, l, props))
                }
            }
            _ => if min { least } else { most },
        }
    }
    let gaps = probe.gap * probe.tracks.len().saturating_sub(1) as f64;
    probe.tracks.iter().zip(&probe.content)
        .map(|(track, content)| size(track, *content, min, l, &b.props))
        .sum::<f64>() + gaps
}

/// Size one axis's tracks. `avail` = definite content size of the container
/// along this axis (columns: always; rows: only when height is specified).
/// `content` = per-track (min, max) content contributions measured from items.
/// Returns the track sizes.
fn size_axis_tracks(
    tracks: Vec<GridTrack>,
    avail: Option<f64>,
    gap: f64,
    content: &[(f64, f64)],
    l: &Layout,
    props: &ResolvedProps,
) -> Vec<f64> {
    // 1. compute base sizes
    let mut sizes: Vec<f64> = Vec::with_capacity(tracks.len());
    let mut fr_total = 0.0f64;
    for (i, t) in tracks.iter().enumerate() {
        let (cmn, cmx) = content.get(i).copied().unwrap_or((0.0, 0.0));
        let (base, fr) = match t {
            GridTrack::Length(len) => (l.resolve_len(len, props, avail), 0.0),
            GridTrack::Auto => (cmn.max(0.0), 0.0),
            GridTrack::MinContent => (cmn, 0.0),
            GridTrack::MaxContent => (cmx, 0.0),
            GridTrack::Fr(f) => (0.0, *f),
            GridTrack::MinMax(lo, hi) => {
                let lo_v = match &**lo {
                    GridTrack::Auto => cmn,
                    GridTrack::MinContent => cmn,
                    GridTrack::MaxContent => cmx,
                    GridTrack::Fr(_) => 0.0,
                    other => track_min_size(other, avail, l, props),
                };
                // a fr max participates in flexible sizing (leftover share);
                // auto/max-content max grows the base to the content size
                let (hi_v, fr) = match &**hi {
                    GridTrack::Fr(f) => (f64::INFINITY, *f),
                    GridTrack::Auto | GridTrack::MaxContent => (cmx, 0.0),
                    GridTrack::MinContent => (cmn, 0.0),
                    other => (track_min_size(other, avail, l, props), 0.0),
                };
                (lo_v.max(0.0).min(hi_v.max(0.0)), fr)
            }
            GridTrack::Repeat(..) | GridTrack::RepeatAuto(..) | GridTrack::LineNames(_) | GridTrack::Subgrid => (0.0, 0.0),
        };
        fr_total += fr;
        sizes.push(base);
    }
    // 2. distribute leftover to flexible tracks (only with definite avail);
    // gaps are not part of track sizes, so subtract them from the leftover
    fn fr_of(t: &GridTrack) -> f64 {
        match t {
            GridTrack::Fr(f) => *f,
            GridTrack::MinMax(_, hi) => match &**hi {
                GridTrack::Fr(f) => *f,
                _ => 0.0,
            },
            _ => 0.0,
        }
    }
    if let Some(av) = avail {
        if fr_total > 0.0 {
            let gaps = gap * tracks.len().saturating_sub(1) as f64;
            let leftover = (av - sizes.iter().sum::<f64>() - gaps).max(0.0);
            for (i, t) in tracks.iter().enumerate() {
                let f = fr_of(t);
                if f > 0.0 {
                    sizes[i] = sizes[i].max(leftover * f / fr_total);
                }
            }
        }
    } else {
        // indefinite container size: fr behaves like max-content
        for (i, t) in tracks.iter().enumerate() {
            if fr_of(t) > 0.0 {
                sizes[i] = content.get(i).map(|c| c.1).unwrap_or(0.0);
            }
        }
    }
    sizes
}

/// Grow `auto` tracks into free space, first towards max-content and then by
/// equal shares (CSS Grid §11.6 and §11.8).
fn stretch_auto_tracks(tracks: &[GridTrack], sizes: &mut [f64], content: &[(f64, f64)], avail: f64, gap: f64) {
    let auto: Vec<usize> = tracks.iter().enumerate()
        .filter(|(_, t)| match t {
            GridTrack::Auto => true,
            GridTrack::MinMax(_, hi) => matches!(**hi, GridTrack::Auto),
            _ => false,
        })
        .map(|(i, _)| i)
        .collect();
    if auto.is_empty() {
        return;
    }
    let free = |sizes: &[f64]| (avail - sizes.iter().sum::<f64>() - gap * sizes.len().saturating_sub(1) as f64).max(0.0);
    let wanted: f64 = auto.iter().map(|&i| (content.get(i).map_or(0.0, |c| c.1) - sizes[i]).max(0.0)).sum();
    if wanted > 0.0 {
        let fraction = (free(sizes) / wanted).min(1.0);
        for &i in &auto {
            sizes[i] += (content.get(i).map_or(0.0, |c| c.1) - sizes[i]).max(0.0) * fraction;
        }
    }
    let share = free(sizes) / auto.len() as f64;
    for &i in &auto {
        sizes[i] += share;
    }
}

/// Lay out a `display: grid` box (phase 9): explicit/implicit tracks, item
/// placement (sparse auto-placement), track sizing, alignment. Returns the
/// margin-box height like [`layout_block_f`].
fn layout_grid_f(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
    subgrid: Option<SubgridContext>,
    probe: Option<&mut GridProbe>,
) -> f64 {
    layout_grid_f_with_inline_size(b, x, y, containing_width, l, floats, cb, subgrid, probe, None)
}

fn layout_grid_f_with_inline_size(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
    subgrid: Option<SubgridContext>,
    mut probe: Option<&mut GridProbe>,
    used_inline_size: Option<f64>,
) -> f64 {
    use crate::box_tree::AlignItems;
    let props = b.props.clone();
    let vertical = props.writing_mode.is_vertical();
    let inherited_column = if props.grid_template_columns.is_subgrid() {
        subgrid.as_ref().and_then(|context| context.column.clone())
    } else {
        None
    };
    let inherited_row = if props.grid_template_rows.is_subgrid() {
        subgrid.as_ref().and_then(|context| context.row.clone())
    } else {
        None
    };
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
    let specified_width = if inherited_column.is_some() {
        None
    } else {
        props.width.filter(|width| !vertical || *width != Length::Auto)
            .map(|w| l.clamp_width(l.resolve_len(&w, &props, Some(containing_width)), &props, containing_width))
    };
    let (width, ml, _mr) = match specified_width {
        Some(w) => {
            let bw = if props.box_sizing == BoxSizing::BorderBox {
                w
            } else {
                w + padding[1] + padding[3] + border[1] + border[3]
            };
            let total = containing_width - bw;
            let (ml, mr) = if matches!(props.margin[3], Length::Auto) && matches!(props.margin[1], Length::Auto) {
                ((total / 2.0).max(0.0), (total / 2.0).max(0.0))
            } else if matches!(props.margin[3], Length::Auto) {
                ((total - margin[1]).max(0.0), margin[1])
            } else if matches!(props.margin[1], Length::Auto) {
                (margin[3], total - margin[3])
            } else {
                (table_aligned_margin_left(b, total, margin), margin[1])
            };
            (bw, ml, mr)
        }
        None => (containing_width - margin[1] - margin[3], margin[3], margin[1]),
    };
    b.x = x + ml;
    b.y = y + margin[0];
    b.width = width;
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
    let specified_content_height = if inherited_row.is_some() {
        None
    } else {
        props.height.and_then(|h| l.resolve_height(&h, &props, containing_width)).map(|h| {
            if props.box_sizing == BoxSizing::BorderBox {
                (h - padding[0] - padding[2] - border[0] - border[2]).max(0.0)
            } else {
                h
            }
        })
    };
    // Columns follow the inline axis and rows the block axis. An
    // orthogonal grid's automatic physical width depends on its rows.
    let (inline_available, block_available) = if vertical {
        (specified_content_height.or(used_inline_size), specified_width.map(|_| content_width))
    } else {
        (Some(content_width), specified_content_height)
    };
    let gap_c = inherited_column.as_ref()
        .map_or_else(|| l.resolve_len(&props.gap[1], &props, inline_available), |axis| axis.gap);
    let gap_r = inherited_row.as_ref()
        .map_or_else(|| l.resolve_len(&props.gap[0], &props, if vertical { block_available } else { Some(content_width) }), |axis| axis.gap);
    let probing_rows = probe.as_ref().is_some_and(|probe| probe.rows);
    let probing_columns = probe.as_ref().is_some_and(|probe| !probe.rows);
    let fieldset_min_width = probe.as_ref().is_some_and(|probe| probe.fieldset_min_width);

    // out-of-flow children
    let mut abs: Vec<BoxNode> = Vec::new();
    let mut i = 0;
    while i < b.children.len() {
        if matches!(b.children[i].props.position, Position::Absolute | Position::Fixed) {
            abs.push(b.children.remove(i));
        } else {
            i += 1;
        }
    }

    // items: consecutive inline-level children are wrapped in anonymous blocks
    // (anonymous grid items); block-level children are items themselves
    let mut items: Vec<GridItem> = Vec::new();
    let raw: Vec<BoxNode> = std::mem::take(&mut b.children);
    let mut pending_inline: Vec<BoxNode> = Vec::new();
    for mut child in raw {
        // In-flow elements and generated pseudo-elements each form their own
        // item. Runs of text share an anonymous item.
        if (child.element.is_some() || child.generated_pseudo().is_some())
            && matches!(child.kind, BoxKind::Inline | BoxKind::InlineBlock)
        {
            child.kind = BoxKind::Block;
            child.props.display = Display::Block;
        }
        let blockish = matches!(
            child.kind,
            BoxKind::Block | BoxKind::AnonymousBlock | BoxKind::Table | BoxKind::TableRow | BoxKind::TableCell
        );
        if blockish || child.kind == BoxKind::Replaced {
            push_text_grid_item(&mut items, std::mem::take(&mut pending_inline), &props);
            items.push(if blockish {
                let mut item = GridItem { col: 0, row: 0, col_span: 1, row_span: 1, b: child };
                // a block-level image or control arrives already wrapped
                if item.b.kind == BoxKind::AnonymousBlock {
                    if let [only] = item.b.children.as_slice() {
                        if only.kind == BoxKind::Replaced {
                            let only = only.props.clone();
                            copy_grid_placement(&mut item.b.props, &only);
                        }
                    }
                }
                item
            } else {
                let placement = child.props.clone();
                let mut item = make_anonymous_grid_item(vec![child], &props);
                copy_grid_placement(&mut item.b.props, &placement);
                item
            });
        } else {
            pending_inline.push(child);
        }
    }
    push_text_grid_item(&mut items, pending_inline, &props);
    // `order` applies to grid items too
    items.sort_by_key(|it| it.b.props.order);

    // Expand independent templates, or adopt the parent's resolved tracks and
    // names. Local subgrid names are resolved only after the used span is known.
    let col_template = if let Some(axis) = &inherited_column {
        let mut template = axis.template.clone();
        let local = resolve_subgrid_line_names(&props.grid_template_columns, axis.sizes.len());
        merge_local_line_names(&mut template, &local);
        template
    } else {
        expand_grid_template(&props.grid_template_columns, inline_available, gap_c, l, &props)
    };
    let row_template = if let Some(axis) = &inherited_row {
        let mut template = axis.template.clone();
        let local = resolve_subgrid_line_names(&props.grid_template_rows, axis.sizes.len());
        merge_local_line_names(&mut template, &local);
        template
    } else {
        expand_grid_template(&props.grid_template_rows, block_available, gap_r, l, &props)
    };
    let mut col_area_lines = inherited_column.as_ref().map(|axis| axis.area_lines.clone()).unwrap_or_default();
    let mut row_area_lines = inherited_row.as_ref().map(|axis| axis.area_lines.clone()).unwrap_or_default();
    let local_col_areas = area_lines_from_areas(&props.grid_template_areas, true);
    let local_row_areas = area_lines_from_areas(&props.grid_template_areas, false);
    col_area_lines.extend(if inherited_column.is_some() {
        clamp_area_lines(local_col_areas, col_template.tracks.len())
    } else {
        local_col_areas
    });
    row_area_lines.extend(if inherited_row.is_some() {
        clamp_area_lines(local_row_areas, row_template.tracks.len())
    } else {
        local_row_areas
    });
    let n_cols_explicit = col_template.tracks.len().max(if inherited_column.is_some() {
        0
    } else {
        props.grid_template_areas.first().map_or(0, Vec::len)
    });
    let n_rows_explicit = row_template.tracks.len().max(if inherited_row.is_some() {
        0
    } else {
        props.grid_template_areas.len()
    });
    let column_flow = matches!(props.grid_auto_flow, GridAutoFlow::Column | GridAutoFlow::ColumnDense);

    // ---- placement ----
    // resolve each item's (col, row, col_span, row_span); None = auto.
    // spec order: both-definite, then one-axis-definite, then auto (sparse
    // cursor); for `grid-auto-flow: column` the axes are swapped.
    let mut occupied: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    let mut max_col = n_cols_explicit.max(1);
    let mut max_row = n_rows_explicit.max(1);
    let mut resolved: Vec<(Option<usize>, Option<usize>, usize, usize)> = Vec::with_capacity(items.len());
    for it in &items {
        let p = &it.b.props;
        let column_subgrid = p.grid_template_columns.is_subgrid();
        let row_subgrid = p.grid_template_rows.is_subgrid();
        let (c, cs) = resolve_signed_axis(
            &p.grid_column_start,
            &p.grid_column_end,
            n_cols_explicit,
            &col_template.line_names,
            &col_area_lines,
            if column_subgrid { p.grid_template_columns.automatic_span() } else { 1 },
            inherited_column.is_some(),
        );
        let (r, rs) = resolve_signed_axis(
            &p.grid_row_start,
            &p.grid_row_end,
            n_rows_explicit,
            &row_template.line_names,
            &row_area_lines,
            if row_subgrid { p.grid_template_rows.automatic_span() } else { 1 },
            inherited_row.is_some(),
        );
        resolved.push((c, r, cs, rs));
    }
    let mut cursor: (usize, usize) = (0, 0); // 0-based track indices
    let place = |resolved: &mut Vec<(Option<usize>, Option<usize>, usize, usize)>,
                 occupied: &mut std::collections::HashSet<(usize, usize)>,
                 cursor: &mut (usize, usize),
                 max_col: &mut usize,
                 max_row: &mut usize,
                 pred: &dyn Fn(&(Option<usize>, Option<usize>, usize, usize)) -> bool| {
        for i in 0..resolved.len() {
            if !pred(&resolved[i]) {
                continue;
            }
            let (col_opt, row_opt, mut col_span, mut row_span) = resolved[i];
            let (mut col, mut row) = (col_opt, row_opt);
            if col.is_none() && row.is_none() {
                // both auto: advance the sparse cursor
                loop {
                    if fits(occupied, cursor.0, cursor.1, col_span, row_span) {
                        break;
                    }
                    if column_flow {
                        cursor.1 += 1;
                        if cursor.1 >= *max_row {
                            cursor.1 = 0;
                            cursor.0 += 1;
                        }
                    } else {
                        cursor.0 += 1;
                        if cursor.0 >= *max_col {
                            cursor.0 = 0;
                            cursor.1 += 1;
                        }
                    }
                }
                col = Some(cursor.0);
                row = Some(cursor.1);
                if column_flow {
                    cursor.1 += row_span;
                    if cursor.1 >= *max_row {
                        cursor.1 = 0;
                        cursor.0 += 1;
                    }
                } else {
                    cursor.0 += col_span;
                    if cursor.0 >= *max_col {
                        cursor.0 = 0;
                        cursor.1 += 1;
                    }
                }
            } else if col.is_none() {
                // definite row, auto col: first free col in that row
                let r0 = row.unwrap();
                let mut c = 0;
                while !fits(occupied, c, r0, col_span, row_span) {
                    c += 1;
                }
                col = Some(c);
            } else if row.is_none() {
                // definite col, auto row: first free row in that col
                let c0 = col.unwrap();
                let mut r = 0;
                while !fits(occupied, c0, r, col_span, row_span) {
                    r += 1;
                }
                row = Some(r);
            }
            // Subgridded axes have no implicit tracks. Clamp each candidate
            // before recording occupancy or extending the implicit grid.
            if inherited_column.is_some() && n_cols_explicit > 0 {
                col_span = col_span.max(1).min(n_cols_explicit);
                if let Some(start) = col {
                    if start >= n_cols_explicit {
                        col = Some(n_cols_explicit - 1);
                        col_span = 1;
                    } else {
                        col_span = col_span.min(n_cols_explicit - start).max(1);
                    }
                }
            }
            if inherited_row.is_some() && n_rows_explicit > 0 {
                row_span = row_span.max(1).min(n_rows_explicit);
                if let Some(start) = row {
                    if start >= n_rows_explicit {
                        row = Some(n_rows_explicit - 1);
                        row_span = 1;
                    } else {
                        row_span = row_span.min(n_rows_explicit - start).max(1);
                    }
                }
            }
            let col = col.unwrap_or(0);
            let row = row.unwrap_or(0);
            resolved[i] = (Some(col), Some(row), col_span, row_span);
            for dc in 0..col_span {
                for dr in 0..row_span {
                    occupied.insert((col + dc, row + dr));
                }
            }
            *max_col = (*max_col).max(col + col_span);
            *max_row = (*max_row).max(row + row_span);
        }
    };
    // spec §8.5 order: both-definite, then row-locked, then the rest in
    // document order with the sparse cursor (definite-col items scan rows)
    place(&mut resolved, &mut occupied, &mut cursor, &mut max_col, &mut max_row, &|r| r.0.is_some() && r.1.is_some());
    place(&mut resolved, &mut occupied, &mut cursor, &mut max_col, &mut max_row, &|r| r.1.is_some() && r.0.is_none());
    place(&mut resolved, &mut occupied, &mut cursor, &mut max_col, &mut max_row, &|r| !(r.0.is_some() && r.1.is_some()) && !(r.1.is_some() && r.0.is_none()));
    for (it, &(c, r, cs, rs)) in items.iter_mut().zip(resolved.iter()) {
        it.col = c.unwrap_or(0);
        it.row = r.unwrap_or(0);
        it.col_span = cs;
        it.row_span = rs;
    }

    // implicit track templates (explicit tracks already expanded above)
    let auto_col = props.grid_auto_columns.first().cloned().unwrap_or(GridTrack::Auto);
    let auto_row = props.grid_auto_rows.first().cloned().unwrap_or(GridTrack::Auto);
    let mut col_tracks = col_template.tracks.clone();
    if inherited_column.is_none() {
        while col_tracks.len() < max_col {
            col_tracks.push(auto_col.clone());
        }
    }
    let mut row_tracks = row_template.tracks.clone();
    if inherited_row.is_none() {
        while row_tracks.len() < max_row {
            row_tracks.push(auto_row.clone());
        }
    }

    // ---- track sizing ----
    let mut context_col_template = col_template.clone();
    context_col_template.tracks = col_tracks.clone();
    context_col_template.line_names.resize(col_tracks.len() + 1, Vec::new());
    let mut context_row_template = row_template.clone();
    context_row_template.tracks = row_tracks.clone();
    context_row_template.line_names.resize(row_tracks.len() + 1, Vec::new());
    // The part of an axis that a subgrid takes over, before and after the
    // tracks have their sizes.
    let column_axis = |it: &GridItem, tracks: Option<(&[f64], &[f64])>, gap: f64, area_w: Option<f64>| {
        let unsized_tracks = vec![0.0; col_tracks.len()];
        let (sizes, offsets) = tracks.unwrap_or((&unsized_tracks, &unsized_tracks));
        let edges = SubgridEdges::new(&it.b, false, gap, area_w, l);
        inherit_axis(&context_col_template, &col_area_lines, sizes, offsets, it.col, it.col_span, edges)
    };
    let row_axis = |it: &GridItem, tracks: Option<(&[f64], &[f64])>, gap: f64, area_w: f64| {
        let unsized_tracks = vec![0.0; row_tracks.len()];
        let (sizes, offsets) = tracks.unwrap_or((&unsized_tracks, &unsized_tracks));
        let edges = SubgridEdges::new(&it.b, true, gap, Some(area_w), l);
        inherit_axis(&context_row_template, &row_area_lines, sizes, offsets, it.row, it.row_span, edges)
    };
    // Inherited axes already have used sizes and offsets from the parent.
    let col_content: Vec<(f64, f64)> = if inherited_column.is_some() && !probing_columns {
        Vec::new()
    } else {
        let mut content = vec![(0.0f64, 0.0f64); col_tracks.len()];
        let mut spanning = Vec::new();
        for it in &items {
            if is_subgrid_on(&it.b, &props, false) {
                if let Some(axis) = column_axis(it, None, gap_c, None) {
                    let mut inner = GridProbe::new(false);
                    inner.fieldset_min_width = fieldset_min_width;
                    let context = SubgridContext { column: Some(axis), row: None };
                    layout_grid_f(
                        &mut it.b.clone(), 0.0, 0.0, 0.0, l, &mut Vec::new(), cb, Some(context), Some(&mut inner),
                    );
                    let edges = SubgridEdges::new(&it.b, false, gap_c, None, l);
                    for (index, (min, max)) in inner.content.iter().enumerate() {
                        let track = &mut content[it.col + index];
                        track.0 = track.0.max(edges.contribution(*min, index, inner.content.len()));
                        track.1 = track.1.max(edges.contribution(*max, index, inner.content.len()));
                    }
                    continue;
                }
            }
            let size = if vertical {
                vertical_grid::inline_contribution(&it.b, content_width, l, cb)
            } else if fieldset_min_width {
                let definite_width = fixed_width(&it.b.props).filter(|width| *width != Length::Auto);
                let min = outer_min_content_width_with_width(&it.b, l, definite_width);
                let max = if definite_width.is_some() { min } else { outer_max_content_width(&it.b, l).max(min) };
                (min, max)
            } else {
                let margins: f64 = [1, 3].iter()
                    .map(|&side| l.resolve_len(&it.b.props.margin[side], &it.b.props, Some(content_width)))
                    .sum();
                (min_content_width(&it.b, l) + margins, max_content_width(&it.b, l) + margins)
            };
            if it.col_span > 1 {
                spanning.push((it.col, it.col_span, size));
            } else {
                content[it.col] = (content[it.col].0.max(size.0), content[it.col].1.max(size.1));
            }
        }
        let avail = inline_available.filter(|_| !probing_columns);
        spread_spanning_items(&mut content, &col_tracks, spanning, gap_c, avail, l, &props);
        content
    };
    if let Some(probe) = probe.as_deref_mut().filter(|_| probing_columns) {
        probe.content = col_content;
        probe.tracks = col_tracks.clone();
        probe.gap = gap_c;
        b.children = items.into_iter().map(|it| it.b).collect();
        return 0.0;
    }
    let mut col_sizes = inherited_column.as_ref().map_or_else(
        || size_axis_tracks(col_tracks.clone(), inline_available, gap_c, &col_content, l, &props),
        |axis| axis.sizes.clone(),
    );
    if inherited_column.is_none() && props.justify_content == JustifyContent::FlexStart
        && (!vertical || props.static_justify_content.position == FlexStaticAlign::Flex)
    {
        if let Some(inline) = inline_available {
            stretch_auto_tracks(&col_tracks, &mut col_sizes, &col_content, inline, gap_c);
        }
    }
    let col_offsets = inherited_column.as_ref().map_or_else(
        || track_offsets(&col_sizes, gap_c),
        |axis| axis.offsets.clone(),
    );

    let justify_items = props.justify_items;
    // Rows on a standalone axis are measured at their final area widths.
    let (row_sizes, row_offsets) = if let Some(axis) = inherited_row.as_ref().filter(|_| !probing_rows) {
        (axis.sizes.clone(), axis.offsets.clone())
    } else {
        let mut row_content: Vec<(f64, f64)> = vec![(0.0, 0.0); row_tracks.len()];
        let mut spanning = Vec::new();
        // No parent context leaks into this measuring pass. The row has no
        // height yet that percentages could refer to.
        let unsized_row = l.with_containing_height(None);
        for it in items.iter() {
            let area_w = area_size(&col_sizes, &col_offsets, it.col, it.col_span, gap_c);
            let column = is_subgrid_on(&it.b, &props, false)
                .then(|| column_axis(it, Some((&col_sizes, &col_offsets)), gap_c, Some(area_w)))
                .flatten();
            let row = is_subgrid_on(&it.b, &props, true).then(|| row_axis(it, None, gap_r, area_w)).flatten();
            let height = if row.is_some() {
                let mut inner = GridProbe::new(true);
                layout_grid_f(
                    &mut it.b.clone(), 0.0, 0.0, area_w, &unsized_row, &mut Vec::new(), cb,
                    Some(SubgridContext { column, row }), Some(&mut inner),
                );
                let edges = SubgridEdges::new(&it.b, true, gap_r, Some(area_w), l);
                for (index, (height, _)) in inner.content.iter().enumerate() {
                    let track = &mut row_content[it.row + index];
                    track.0 = track.0.max(edges.contribution(*height, index, inner.content.len()));
                    track.1 = track.0;
                }
                continue;
            } else if column.is_some() {
                layout_block_f_with_subgrid(
                    &mut it.b.clone(), 0.0, 0.0, area_w, &unsized_row, &mut Vec::new(), cb,
                    SubgridContext { column, row: None },
                )
            } else if vertical {
                vertical_grid::block_contribution(&it.b, &props, area_w, content_width, l, cb)
            } else {
                let width = grid_item_width(&it.b, area_w, justify_items, l);
                unsized_row.measure_trial(&it.b, width, cb, None).outer_height
            };
            if it.row_span > 1 {
                spanning.push((it.row, it.row_span, (height, height)));
            } else if let Some(track) = row_content.get_mut(it.row) {
                *track = (track.0.max(height), track.1.max(height));
            }
        }
        spread_spanning_items(&mut row_content, &row_tracks, spanning, gap_r, block_available, l, &props);
        if let Some(probe) = probe.filter(|_| probing_rows) {
            probe.content = row_content;
            probe.tracks = row_tracks.clone();
            probe.gap = gap_r;
            b.children = items.into_iter().map(|it| it.b).collect();
            return 0.0;
        }
        let mut sizes = size_axis_tracks(row_tracks.clone(), block_available, gap_r, &row_content, l, &props);
        if matches!(props.align_content, AlignContent::Normal | AlignContent::Stretch) {
            if let Some(block) = block_available {
                stretch_auto_tracks(&row_tracks, &mut sizes, &row_content, block, gap_r);
            }
        }
        let offsets = track_offsets(&sizes, gap_r);
        (sizes, offsets)
    };

    // justify-content / align-content distribution
    let total_col: f64 = col_sizes.iter().sum::<f64>() + gap_c * col_sizes.len().saturating_sub(1) as f64;
    let rtl_inline = !props.writing_mode.is_vertical() && props.direction_rtl;
    let grid_justify = match props.static_justify_content.position {
        FlexStaticAlign::Start => JustifyContent::FlexStart,
        FlexStaticAlign::End => JustifyContent::FlexEnd,
        // Line-left and line-right are independent of paragraph direction.
        // The writing-mode mapping sets which physical edge they represent.
        FlexStaticAlign::Left => if props.direction_rtl { JustifyContent::FlexEnd } else { JustifyContent::FlexStart },
        FlexStaticAlign::Right => if props.direction_rtl { JustifyContent::FlexStart } else { JustifyContent::FlexEnd },
        _ => props.justify_content,
    };
    let (jc_off, jc_gap) = if inherited_column.is_some() {
        (0.0, 0.0)
    } else if let Some(inline) = inline_available {
        grid_align(grid_justify, props.align_content, false, inline - total_col, col_sizes.len())
    } else {
        (0.0, 0.0)
    };
    let total_row: f64 = row_sizes.iter().sum::<f64>() + gap_r * row_sizes.len().saturating_sub(1) as f64;
    let (ac_off, ac_gap) = if inherited_row.is_some() {
        (0.0, 0.0)
    } else if let Some(block) = block_available {
        grid_align(props.justify_content, props.align_content, true, block - total_row, row_sizes.len())
    } else {
        (0.0, 0.0)
    };

    let width_edges = padding[1] + padding[3] + border[1] + border[3];
    let height_edges = padding[0] + padding[2] + border[0] + border[2];
    let inline_size = inline_available.unwrap_or(total_col);
    let block_size = block_available.unwrap_or_else(|| {
        let outside = if props.box_sizing == BoxSizing::BorderBox { width_edges } else { 0.0 };
        (l.clamp_width(total_row + outside, &props, containing_width) - outside).max(0.0)
    });
    let axes = TableAxes::new(props.writing_mode, props.direction_rtl);

    // ---- final placement of items ----
    let align_items = props.align_items;
    // Subgrids see the tracks where alignment has put them.
    let spread = |offsets: &[f64], gap: f64| -> Vec<f64> {
        offsets.iter().enumerate().map(|(index, offset)| offset + gap * index as f64).collect()
    };
    let used_col_offsets = spread(&col_offsets, jc_gap);
    let used_row_offsets = spread(&row_offsets, ac_gap);
    for it in items.iter_mut() {
        let inline_offset = jc_off + col_offsets[it.col] + jc_gap * it.col as f64;
        let ay = content_y + ac_off + row_offsets[it.row] + ac_gap * it.row as f64;
        let area_w = area_size(&col_sizes, &col_offsets, it.col, it.col_span, gap_c + jc_gap);
        let area_h = area_size(&row_sizes, &row_offsets, it.row, it.row_span, gap_r + ac_gap);
        let area_w = if jc_gap > 0.0 { area_size(&col_sizes, &used_col_offsets, it.col, it.col_span, 0.0) } else { area_w };
        let area_h = if ac_gap > 0.0 { area_size(&row_sizes, &used_row_offsets, it.row, it.row_span, 0.0) } else { area_h };
        if vertical {
            let area = axes.rect(
                [content_x, content_y], [inline_size, block_size],
                [inline_offset, ay - content_y, area_w, area_h],
            );
            vertical_grid::place_item(&mut it.b, &props, area, l, cb);
            continue;
        }
        let ax = content_x + if rtl_inline { content_width - inline_offset - area_w } else { inline_offset };
        // Only a direct item receives parent-axis state.
        let item_context = SubgridContext {
            column: is_subgrid_on(&it.b, &props, false)
                .then(|| column_axis(it, Some((&col_sizes, &used_col_offsets)), gap_c + jc_gap, Some(area_w)))
                .flatten(),
            row: is_subgrid_on(&it.b, &props, true)
                .then(|| row_axis(it, Some((&row_sizes, &used_row_offsets)), gap_r + ac_gap, area_w))
                .flatten(),
        };
        let item_subgrid_column = item_context.column.is_some();
        let item_subgrid_row = item_context.row.is_some();
        let width = grid_item_width(&it.b, area_w, justify_items, l);
        // Lay out at the area origin; then apply justify/align offsets.
        // Percentage heights refer to the area, and those of an item's
        // children to the height the item is stretched to.
        let item_layout = l.with_containing_height(Some(area_h));
        let l = &item_layout;
        let stretches = match it.b.props.align_self {
            crate::box_tree::AlignSelf::Auto => align_items,
            crate::box_tree::AlignSelf::Items(align) => align,
        } == AlignItems::Stretch;
        let original_height = it.b.props.height;
        let original_width = it.b.props.width;
        let table_grid_item = it.b.kind == BoxKind::Table
            && !it.b.props.writing_mode.is_vertical()
            && !it.b.children.iter().any(|child| child.props.display == Display::TableCaption);
        if table_grid_item {
            // Give table layout the stretched size so it can apply min/max
            // in its own box-sizing mode and distribute height to its rows.
            let p = &it.b.props;
            let size = |extent: f64, sides: [usize; 2]| {
                let outside: f64 = sides.iter().map(|&side| {
                    let margin = l.resolve_len(&p.margin[side], p, Some(area_w));
                    if p.box_sizing == BoxSizing::BorderBox {
                        return margin;
                    }
                    let padding = if p.border_collapse { 0.0 }
                        else { l.resolve_len(&p.padding[side], p, Some(area_w)) };
                    margin + padding + l.resolve_len(&p.border_width[side], p, None)
                }).sum();
                Length::Px((extent - outside).max(0.0))
            };
            let no_auto_margin = |sides: [usize; 2]| sides.iter().all(|&side| p.margin[side] != Length::Auto);
            let stretch_width = p.justify_self.unwrap_or(justify_items) == JustifyItems::Stretch
                && original_width.is_none_or(|width| width == Length::Auto)
                && p.intrinsic_width.is_none() && no_auto_margin([1, 3]);
            let stretch_height = stretches && original_height.is_none_or(|height| height == Length::Auto)
                && no_auto_margin([0, 2]);
            let new_width = stretch_width.then(|| size(area_w, [1, 3]));
            let new_height = stretch_height.then(|| size(area_h, [0, 2]));
            it.b.props.width = new_width.or(original_width);
            it.b.props.height = new_height.or(original_height);
        }
        if stretches
            && original_height.is_none()
            && it.b.props.aspect_ratio.is_none()
            && !item_subgrid_row
            && it.b.kind == BoxKind::Block
            && it.b.children.iter().any(|child| child.props.height.is_some_and(|height| height.has_percent()))
        {
            let p = &it.b.props;
            let side = |length: &Length| l.resolve_len(length, p, Some(area_w));
            let mut outside = side(&p.margin[0]) + side(&p.margin[2]);
            if p.box_sizing == BoxSizing::ContentBox {
                outside += [&p.padding[0], &p.padding[2], &p.border_width[0], &p.border_width[2]].map(side).iter().sum::<f64>();
            }
            it.b.props.height = Some(Length::Px((area_h - outside).max(0.0)));
        }
        if item_subgrid_column || item_subgrid_row {
            layout_block_f_with_subgrid(&mut it.b, ax, ay, area_w, l, &mut Vec::new(), cb, item_context);
        } else {
            layout_block_f(&mut it.b, ax, ay, width, l, &mut Vec::new(), cb);
        }
        it.b.props.width = original_width;
        it.b.props.height = original_height;
        let p = it.b.props.clone();
        let ml = l.resolve_len(&p.margin[3], &p, Some(area_w));
        let mr = l.resolve_len(&p.margin[1], &p, Some(area_w));
        let mt = l.resolve_len(&p.margin[0], &p, Some(area_w));
        let mb = l.resolve_len(&p.margin[2], &p, Some(area_w));
        let outer_w = it.b.width + ml + mr;
        let outer_h = it.b.height + mt + mb;
        let self_justify = p.justify_self.unwrap_or(justify_items);
        // Auto margins take the free space before any alignment does.
        let auto = p.margin.map(|margin| margin == Length::Auto);
        let sized = p.width.is_some_and(|width| width != Length::Auto);
        let share = |free: f64, start: bool, end: bool| match (start, end) {
            (true, true) => free.max(0.0) / 2.0,
            (true, false) => free.max(0.0),
            _ => 0.0,
        };
        let dx = if item_subgrid_column || (sized && (auto[1] || auto[3])) {
            // block layout has placed an item with a width of its own
            0.0
        } else if auto[1] || auto[3] {
            share(area_w - outer_w, auto[3], auto[1])
        } else {
            let free = area_w - outer_w;
            let safe = p.justify_self.map_or(props.justify_items_safe, |_| p.justify_self_safe);
            let alignment = if safe && free < 0.0 { JustifyItems::Start } else { self_justify };
            let item_starts_right = if p.writing_mode.is_vertical() {
                p.writing_mode.block_reversed()
            } else {
                p.direction_rtl
            };
            let starts_at_right = match alignment {
                JustifyItems::Start | JustifyItems::Stretch => rtl_inline,
                JustifyItems::End => !rtl_inline,
                JustifyItems::Left => false,
                JustifyItems::Right => true,
                JustifyItems::SelfStart => item_starts_right,
                JustifyItems::SelfEnd => !item_starts_right,
                JustifyItems::Center => false,
            };
            if alignment == JustifyItems::Center { free / 2.0 } else if starts_at_right { free } else { 0.0 }
        };
        let self_align = match p.align_self {
            crate::box_tree::AlignSelf::Auto => align_items,
            crate::box_tree::AlignSelf::Items(v) => v,
        };
        let (dy, stretch_h) = if item_subgrid_row {
            (0.0, None)
        } else if auto[0] || auto[2] {
            (share(area_h - outer_h, auto[0], auto[2]), None)
        } else {
            match self_align {
                AlignItems::Stretch => {
                    if p.height.is_none() && !table_grid_item {
                        (0.0, Some((area_h - mt - mb).max(0.0)))
                    } else {
                        (0.0, None)
                    }
                }
                AlignItems::FlexStart => (0.0, None),
                AlignItems::FlexEnd => ((area_h - outer_h).max(0.0), None),
                AlignItems::Center => ((area_h - outer_h).max(0.0) / 2.0, None),
                AlignItems::Baseline => (0.0, None),
            }
        };
        if dx != 0.0 || dy != 0.0 {
            translate(&mut it.b, dx, dy);
        }
        if let Some(h) = stretch_h {
            let edges: f64 = [0, 2].iter().map(|&side| {
                l.resolve_len(&p.padding[side], &p, Some(area_w))
                    + l.resolve_len(&p.border_width[side], &p, None)
            }).sum();
            it.b.height = l.clamp_content_height((h - edges).max(0.0), &p, Some(area_h), edges) + edges;
        }
        if it.b.props.position == Position::Relative {
            let (rdx, rdy) = relative_offset(&it.b.props, l, [Some(area_w), Some(area_h)]);
            translate(&mut it.b, rdx, rdy);
        }
    }
    b.children = items.into_iter().map(|it| it.b).collect();

    // Position out-of-flow children after the container's final height exists.
    b.children.extend(abs);

    if vertical {
        b.width = block_size + width_edges;
        b.height = l.clamp_content_height(inline_size, &props, l.percentage_height(), height_edges) + height_edges;
        return (b.y - y) + b.height + margin[2];
    }
    let content_height = if specified_content_height.is_some() {
        specified_content_height.unwrap()
    } else {
        total_row + ac_off + ac_gap * row_sizes.len().saturating_sub(1) as f64
    };
    let used_height = if inherited_row.is_some() {
        content_height
    } else {
        l.clamp_content_height(
            specified_content_height.unwrap_or(content_height),
            &props,
            l.viewport_height.get(),
            padding[0] + padding[2] + border[0] + border[2],
        )
    };
    b.height = used_height + padding[0] + padding[2] + border[0] + border[2];
    (b.y - y) + b.height + margin[2]
}

/// Horizontal padding and borders.
fn horizontal_edges(b: &BoxNode, base: Option<f64>, l: &Layout) -> f64 {
    [1, 3].iter().map(|&side| {
        l.resolve_len(&b.props.padding[side], &b.props, base) + l.resolve_len(&b.props.border_width[side], &b.props, None)
    }).sum()
}

/// The width a grid item is laid out in: its area, unless it has an automatic
/// width and is not stretched. It then shrinks to fit.
fn grid_item_width(item: &BoxNode, area: f64, justify_items: JustifyItems, l: &Layout) -> f64 {
    let props = &item.props;
    let auto_margin = props.margin[1] == Length::Auto || props.margin[3] == Length::Auto;
    if (props.justify_self.unwrap_or(justify_items) == JustifyItems::Stretch && !auto_margin)
        || item.kind == BoxKind::Replaced
        || props.width.is_some_and(|width| width != Length::Auto)
    {
        return area;
    }
    let margins: f64 = [1, 3].iter().map(|&side| l.resolve_len(&props.margin[side], props, Some(area))).sum();
    let widest = max_content_width(item, l) + margins;
    if widest > area { area.max(min_content_width(item, l) + margins) } else { widest }
}

/// Wrap consecutive inline-level children into an anonymous grid item.
fn make_anonymous_grid_item(children: Vec<BoxNode>, parent: &ResolvedProps) -> GridItem {
    // inheritable properties only: a copy of the container's `display: grid`
    // would lay the item out as another grid and lose its contents
    GridItem {
        col: 0,
        row: 0,
        col_span: 1,
        row_span: 1,
        b: crate::box_tree::make_anonymous_block(children, parent),
    }
}

/// Wrap a run of text in an anonymous item; white space alone makes none.
fn push_text_grid_item(items: &mut Vec<GridItem>, run: Vec<BoxNode>, parent: &ResolvedProps) {
    let blank = |b: &BoxNode| {
        b.kind == BoxKind::TextRun && !b.forced_break && b.text.chars().all(|c| c.is_ascii_whitespace())
    };
    if !run.iter().all(blank) {
        items.push(make_anonymous_grid_item(run, parent));
    }
}

fn copy_grid_placement(to: &mut ResolvedProps, from: &ResolvedProps) {
    to.grid_column_start = from.grid_column_start.clone();
    to.grid_column_end = from.grid_column_end.clone();
    to.grid_row_start = from.grid_row_start.clone();
    to.grid_row_end = from.grid_row_end.clone();
    to.align_self = from.align_self;
    to.justify_self = from.justify_self;
    to.justify_self_safe = from.justify_self_safe;
    to.order = from.order;
}

/// Find the bounds of a named area as (row start, column start, row end,
/// column end), with end positions exclusive.
fn area_bounds(areas: &[Vec<Option<String>>], name: &str) -> Option<(usize, usize, usize, usize)> {
    let mut bounds: Option<(usize, usize, usize, usize)> = None;
    for (row_index, row) in areas.iter().enumerate() {
        for (col_index, cell) in row.iter().enumerate() {
            if cell.as_deref() != Some(name) {
                continue;
            }
            bounds = Some(match bounds {
                None => (row_index, col_index, row_index + 1, col_index + 1),
                Some((r0, c0, r1, c1)) => (
                    r0.min(row_index),
                    c0.min(col_index),
                    r1.max(row_index + 1),
                    c1.max(col_index + 1),
                ),
            });
        }
    }
    bounds
}

fn area_lines_from_areas(areas: &[Vec<Option<String>>], axis_col: bool) -> AreaLines {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for row in areas {
        for cell in row {
            let Some(name) = cell else { continue };
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(bounds) = area_bounds(areas, name) {
                let (start, end) = if axis_col { (bounds.1, bounds.3) } else { (bounds.0, bounds.2) };
                out.push((name.clone(), start, end));
            }
        }
    }
    out
}

fn clamp_area_lines(lines: AreaLines, n_explicit: usize) -> AreaLines {
    lines.into_iter().filter_map(|(name, start, end)| {
        let start = start.min(n_explicit);
        let end = end.min(n_explicit);
        (start < end).then_some((name, start, end))
    }).collect()
}

fn explicit_line_has(line_names: &[Vec<String>], index: usize, name: &str) -> bool {
    line_names.get(index).is_some_and(|names| names.iter().any(|candidate| candidate == name))
}

fn area_line_has(area_lines: &AreaLines, index: usize, name: &str) -> bool {
    area_lines.iter().any(|(area, start, end)| {
        (index == *start && name == format!("{area}-start"))
            || (index == *end && name == format!("{area}-end"))
    })
}

fn any_line_has(line_names: &[Vec<String>], area_lines: &AreaLines, index: usize, name: &str) -> bool {
    explicit_line_has(line_names, index, name) || area_line_has(area_lines, index, name)
}

/// Resolve a named occurrence to a signed zero-based line. Explicit lines are
/// `0..=n`; hypothetical implicit lines before and after that range carry every
/// requested name, as required by CSS Grid §8.3.
fn named_occurrence_line(
    name: &str,
    occurrence: i64,
    n_explicit: usize,
    line_names: &[Vec<String>],
    area_lines: &AreaLines,
) -> i64 {
    let matching: Vec<i64> = (0..=n_explicit)
        .filter(|&index| any_line_has(line_names, area_lines, index, name))
        .map(|index| index as i64)
        .collect();
    if occurrence > 0 {
        let occurrence = occurrence as usize;
        if let Some(&line) = matching.get(occurrence - 1) {
            return line;
        }
        let missing = occurrence - matching.len();
        n_explicit as i64 + missing as i64
    } else {
        let occurrence = occurrence.unsigned_abs() as usize;
        if occurrence <= matching.len() {
            return matching[matching.len() - occurrence];
        }
        let missing = occurrence - matching.len();
        -(missing as i64)
    }
}

fn resolve_named_line(
    name: &str,
    occurrence: Option<i64>,
    is_end: bool,
    n_explicit: usize,
    line_names: &[Vec<String>],
    area_lines: &AreaLines,
) -> i64 {
    if occurrence.is_none() {
        // A bare ident first prefers an explicit <name>-start/-end line, then
        // the corresponding named-area edge, then occurrence +1 of itself.
        let suffix = if is_end { "end" } else { "start" };
        let target = format!("{name}-{suffix}");
        if let Some(line) = (0..line_names.len()).find(|&index| explicit_line_has(line_names, index, &target)) {
            return line as i64;
        }
        if let Some(line) = (0..=n_explicit).find(|&index| area_line_has(area_lines, index, &target)) {
            return line as i64;
        }
    }
    named_occurrence_line(name, occurrence.unwrap_or(1), n_explicit, line_names, area_lines)
}

fn resolve_signed_line(
    line: &GridLine,
    is_end: bool,
    n_explicit: usize,
    line_names: &[Vec<String>],
    area_lines: &AreaLines,
) -> Option<i64> {
    match line {
        GridLine::Auto | GridLine::Span(_) | GridLine::SpanNamed(..) => None,
        GridLine::Line(line) if *line > 0 => Some(*line - 1),
        GridLine::Line(line) if *line < 0 => Some(n_explicit as i64 + 1 + *line),
        GridLine::Line(_) => None,
        GridLine::Named(name) => Some(resolve_named_line(name, None, is_end, n_explicit, line_names, area_lines)),
        GridLine::NamedOccurrence(name, occurrence) => {
            Some(resolve_named_line(name, Some(*occurrence), is_end, n_explicit, line_names, area_lines))
        }
    }
}

/// Resolve the moving edge of a span. Numeric spans simply move by N lines;
/// named spans count only matching lines in the search direction. Hypothetical
/// lines are assumed to carry the name only on that side of the explicit grid.
fn resolve_span_line(
    origin: i64,
    name: Option<&str>,
    count: i64,
    n_explicit: usize,
    line_names: &[Vec<String>],
    area_lines: &AreaLines,
    endward: bool,
) -> i64 {
    let count = count.max(1);
    let Some(name) = name else {
        return if endward { origin + count } else { origin - count };
    };
    if endward {
        let matching: Vec<i64> = (0..=n_explicit)
            .filter(|&index| index as i64 > origin && any_line_has(line_names, area_lines, index, name))
            .map(|index| index as i64)
            .collect();
        if count as usize <= matching.len() {
            return matching[count as usize - 1];
        }
        let missing = count as usize - matching.len();
        let next = (origin + 1).max(n_explicit as i64 + 1);
        next + missing as i64 - 1
    } else {
        let matching: Vec<i64> = (0..=n_explicit)
            .filter(|&index| (index as i64) < origin && any_line_has(line_names, area_lines, index, name))
            .map(|index| index as i64)
            .rev()
            .collect();
        if count as usize <= matching.len() {
            return matching[count as usize - 1];
        }
        let missing = count as usize - matching.len();
        let next = (origin - 1).min(-1);
        next - missing as i64 + 1
    }
}

fn grid_span(line: &GridLine) -> Option<(Option<&str>, i64)> {
    match line {
        GridLine::Span(count) => Some((None, *count)),
        GridLine::SpanNamed(name, count) => Some((Some(name), *count)),
        _ => None,
    }
}

/// Convert a signed placement to track indices, clamping to the explicit grid
/// only on a ready subgridded axis. Independent grids retain positive implicit
/// lines; negative implicit-line geometry remains a separate limitation.
fn finish_signed_axis(
    start: Option<i64>,
    span: i64,
    n_explicit: usize,
    clamp: bool,
) -> (Option<usize>, usize) {
    let span = span.max(1);
    if !clamp {
        return (start.map(|line| line.max(0) as usize), span as usize);
    }
    if n_explicit == 0 {
        return (None, 1);
    }
    let n = n_explicit as i64;
    let Some(start) = start else {
        return (None, (span as usize).min(n_explicit).max(1));
    };
    let end = start.saturating_add(span);
    if end <= 0 {
        return (Some(0), 1);
    }
    if start >= n {
        return (Some(n_explicit - 1), 1);
    }
    let clamped_start = start.max(0);
    let clamped_end = end.min(n).max(clamped_start + 1);
    (Some(clamped_start as usize), (clamped_end - clamped_start) as usize)
}

/// Signed, end-aware placement for grid items and subgrids.
fn resolve_signed_axis(
    start: &GridLine,
    end: &GridLine,
    n_explicit: usize,
    line_names: &[Vec<String>],
    area_lines: &AreaLines,
    automatic_span: usize,
    clamp: bool,
) -> (Option<usize>, usize) {
    let automatic = automatic_span.max(1) as i64;
    let start_span = grid_span(start);
    // Two spans conflict: the end span is ignored.
    let end_span = if start_span.is_some() { None } else { grid_span(end) };
    let resolve = |line: &GridLine, is_end: bool| {
        resolve_signed_line(line, is_end, n_explicit, line_names, area_lines)
    };
    let (signed_start, signed_span) = match (start_span, end_span) {
        (Some((name, count)), _) => {
            if let Some(end_line) = resolve(end, true) {
                let start_line = resolve_span_line(end_line, name, count, n_explicit, line_names, area_lines, false);
                (Some(start_line), end_line - start_line)
            } else if name.is_some() {
                // A placement containing only a named span becomes span 1.
                (None, 1)
            } else {
                (None, count.max(1))
            }
        }
        (None, Some((name, count))) => {
            if let Some(start_line) = resolve(start, false) {
                let end_line = resolve_span_line(start_line, name, count, n_explicit, line_names, area_lines, true);
                (Some(start_line), end_line - start_line)
            } else if name.is_some() {
                (None, 1)
            } else {
                (None, count.max(1))
            }
        }
        (None, None) => {
            let start_line = resolve(start, false);
            let end_line = resolve(end, true);
            match (start_line, end_line) {
                (Some(mut start_line), Some(mut end_line)) => {
                    if start_line > end_line {
                        std::mem::swap(&mut start_line, &mut end_line);
                    }
                    if start_line == end_line {
                        (Some(start_line), automatic)
                    } else {
                        (Some(start_line), end_line - start_line)
                    }
                }
                (Some(start_line), None) => (Some(start_line), automatic),
                (None, Some(end_line)) => (Some(end_line - automatic), automatic),
                (None, None) => (None, automatic),
            }
        }
    };
    finish_signed_axis(signed_start, signed_span, n_explicit, clamp)
}

/// Slice a parent's axis for a direct subgrid item. Named-area intervals are
/// recomputed from the actual overlap, so nested subgrids get a local area
/// representing any partial overlap rather than stale parent lines.
fn inherit_axis(
    template: &ExpandedGridTemplate,
    area_lines: &AreaLines,
    sizes: &[f64],
    offsets: &[f64],
    start: usize,
    span: usize,
    edges: SubgridEdges,
) -> Option<SubgridAxis> {
    let end = start.checked_add(span.max(1))?;
    if end > sizes.len() || end > offsets.len() || end >= template.line_names.len() {
        return None;
    }
    let tracks = template.tracks.get(start..end)?;
    let base = offsets[start];
    let inherited_areas = area_lines.iter().filter_map(|(name, area_start, area_end)| {
        let overlap_start = (*area_start).max(start);
        let overlap_end = (*area_end).min(end);
        (overlap_start < overlap_end).then(|| {
            (name.clone(), overlap_start - start, overlap_end - start)
        })
    }).collect();
    let inner: Vec<[f64; 2]> = (start..end).map(|track| {
        let from = offsets[track] - base;
        [
            from + if track == start { edges.outside[0] } else { edges.half },
            from + sizes[track] - if track + 1 == end { edges.outside[1] } else { edges.half },
        ]
    }).collect();
    Some(SubgridAxis {
        template: ExpandedGridTemplate {
            tracks: tracks.to_vec(),
            line_names: template.line_names.get(start..=end)?.to_vec(),
            subgrid: true,
        },
        area_lines: inherited_areas,
        sizes: inner.iter().map(|[from, to]| (to - from).max(0.0)).collect(),
        offsets: inner.iter().map(|[from, _]| from - edges.outside[0]).collect(),
        gap: edges.gap,
    })
}

/// Does the rectangle (col,row,col_span,row_span) fit without overlapping
/// occupied cells?
fn fits(
    occupied: &std::collections::HashSet<(usize, usize)>,
    col: usize,
    row: usize,
    col_span: usize,
    row_span: usize,
) -> bool {
    for dc in 0..col_span {
        for dr in 0..row_span {
            if occupied.contains(&(col + dc, row + dr)) {
                return false;
            }
        }
    }
    true
}

/// Cumulative offsets of tracks given sizes and gap.
fn track_offsets(sizes: &[f64], gap: f64) -> Vec<f64> {
    let mut off = Vec::with_capacity(sizes.len());
    let mut acc = 0.0;
    for &s in sizes {
        off.push(acc);
        acc += s + gap;
    }
    off
}

/// Size of an area spanning `span` tracks starting at `start` (incl. gaps).
fn area_size(sizes: &[f64], offsets: &[f64], start: usize, span: usize, gap: f64) -> f64 {
    if start >= sizes.len() {
        return 0.0;
    }
    let end = (start + span).min(sizes.len());
    offsets[end - 1] + sizes[end - 1] - offsets[start] + gap * 0.0
}

fn flex_row_container(b: &BoxNode) -> bool {
    b.fieldset.is_none()
        && !b.props.writing_mode.is_vertical()
        && matches!(b.props.display, Display::Flex | Display::InlineFlex)
        && matches!(b.props.flex_direction, FlexDirection::Row | FlexDirection::RowReverse)
}

/// Intrinsic main-axis width of a row flex container. Absolutely positioned
/// children are out of flow and contribute neither an item nor a gap.
fn flex_intrinsic_width(b: &BoxNode, l: &Layout, minimum: bool) -> f64 {
    let wrapping_minimum = minimum && b.props.flex_wrap != FlexWrap::Nowrap;
    let gap = l.resolve_len(&b.props.gap[1], &b.props, None).max(0.0);
    let mut total: f64 = 0.0;
    let mut count = 0usize;
    for child in &b.children {
        if matches!(child.props.position, Position::Absolute | Position::Fixed) {
            continue;
        }
        let width = if minimum {
            outer_min_content_width(child, l)
        } else {
            outer_max_content_width(child, l)
        };
        if wrapping_minimum {
            total = total.max(width);
        } else {
            if count > 0 {
                total += gap;
            }
            total += width;
            count += 1;
        }
    }
    total
}

fn side_caption_intrinsic_width(table: &BoxNode, l: &Layout, minimum: bool) -> f64 {
    table.children.iter().filter(|child| child.props.display == Display::TableCaption
        && matches!(child.props.caption_side, CaptionSide::Left | CaptionSide::Right))
        .map(|child| {
            if minimum && child.props.width.is_none_or(|width| width == Length::Auto) {
                min_content_width(child, l) + side_caption_margins(child, None, l)
            } else {
                let mut measure = child.clone();
                if measure.props.width == Some(Length::Auto) { measure.props.width = None; }
                outer_max_content_width(&measure, l)
            }
        }).sum::<f64>().max(0.0)
}

/// Minimum content width: the widest unbreakable word (plus padding/border).
fn min_content_width(b: &BoxNode, l: &Layout) -> f64 {
    if let Some(width) = inter_character_intrinsic_width(b, l) {
        return width;
    }
    // A marquee can clip all of its moving contents. Its text sets a
    // preferred size for shrink-to-fit ancestors, but no minimum size.
    if b.props.marquee_viewport {
        return inline_padding_and_border(&b.props, l);
    }
    if matches!(b.props.display, Display::Table | Display::InlineTable) {
        let side = side_caption_intrinsic_width(b, l, true);
        if side > 0.0 {
            let grid = b.children.iter().filter(|child| !(child.props.display == Display::TableCaption
                && matches!(child.props.caption_side, CaptionSide::Left | CaptionSide::Right)))
                .map(|child| min_content_width(child, l)).fold(0.0, f64::max);
            return grid + side + inline_padding_and_border(&b.props, l);
        }
    }
    if let Some((_, width)) = ruby_segment_widths(b, l) {
        return width;
    }
    if flex_row_container(b) && !b.props.inline_size_containment {
        return flex_intrinsic_width(b, l, true) + inline_padding_and_border(&b.props, l);
    }
    if grid_container(b) && !b.props.inline_size_containment {
        return grid_intrinsic_width(b, l, GridIntrinsicWidth::MinContent) + inline_padding_and_border(&b.props, l);
    }
    match b.kind {
        BoxKind::Marker => {
            let ls = l.resolve_len(&b.props.letter_spacing, &b.props, None);
            let ws = l.resolve_len(&b.props.word_spacing, &b.props, None);
            match b.natural_size {
                Some((width, _)) => width,
                None => l.metrics.text_width_spacing(&b.text, &b.props.font, ls, ws),
            }
        }
        BoxKind::TextRun => {
            measure_inline_width(std::slice::from_ref(b), l, true)
                + inline_padding_and_border(&b.props, l)
        }
        BoxKind::Replaced => {
            // A replaced descendant's inline percentages depend on the
            // width we are measuring. Resolve the cyclic part against zero.
            let (w, _) = replaced_size_with_width_base(b, l, Some(0.0));
            w + inline_padding_and_border(&b.props, l)
        }
        _ => {
            let inner = if b.props.inline_size_containment {
                0.0
            } else if has_only_inline_children(b) {
                measure_inline_width(&b.children, l, true)
            } else {
                let grid_fieldset = b.fieldset.is_some()
                    && matches!(b.props.display, Display::Grid | Display::InlineGrid);
                b.children.iter()
                    .filter(|child| !matches!(child.props.position, Position::Absolute | Position::Fixed))
                    .map(|child| {
                        if grid_fieldset && !child.rendered_legend && grid_container(child) {
                            grid_intrinsic_width(child, l, GridIntrinsicWidth::FieldsetMinContent)
                        } else {
                            outer_min_content_width(child, l)
                        }
                    })
                    .fold(0.0, f64::max)
            };
            inner + inline_padding_and_border(&b.props, l)
        }
    }
}

struct TableRows {
    rows: Vec<BoxNode>,
    groups: Vec<std::ops::Range<usize>>,
    captions: Vec<BoxNode>,
}

fn collect_table_rows(children: Vec<BoxNode>) -> TableRows {
    let mut header = None;
    let mut footer = None;
    let mut bodies = Vec::new();
    let mut anonymous = Vec::new();
    let mut captions = Vec::new();
    for child in children {
        match child.props.display {
            Display::TableCaption => captions.push(child),
            Display::TableRow => {
                if child.table_row_group_start && !anonymous.is_empty() {
                    bodies.push(std::mem::take(&mut anonymous));
                }
                anonymous.push(child);
            }
            Display::TableRowGroup => {
                if !anonymous.is_empty() {
                    bodies.push(std::mem::take(&mut anonymous));
                }
                let mut rows: Vec<_> = child
                    .children
                    .into_iter()
                    .filter(|row| row.props.display == Display::TableRow)
                    .collect();
                if let Some(first) = rows.first_mut() {
                    first.table_row_group_style = Some(std::sync::Arc::new(TableTrackStyle {
                        node: child.element,
                        props: child.props,
                    }));
                }
                match child.table_row_group_kind {
                    TableRowGroupKind::Header if header.is_none() => header = Some(rows),
                    TableRowGroupKind::Footer if footer.is_none() => footer = Some(rows),
                    _ => bodies.push(rows),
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
                anonymous.push(row);
            }
        }
    }
    if !anonymous.is_empty() {
        bodies.push(anonymous);
    }

    // Only the first header and footer groups are moved. The remaining
    // groups and direct rows keep their relative order.
    let mut rows = Vec::new();
    let mut groups = Vec::new();
    for mut group in header.into_iter().chain(bodies).chain(footer) {
        if let Some(first) = group.first_mut() {
            // Layout flattens groups for painting. Keep the boundary for re-layout.
            first.table_row_group_start = true;
            let start = rows.len();
            rows.extend(group);
            groups.push(start..rows.len());
        }
    }
    TableRows { rows, groups, captions }
}

/// Reserve one cell in its row group and return its logical grid span.
fn table_grid_slot(
    occupied: &mut [Vec<bool>], row: usize, group_end: usize,
    cursor: &mut usize, colspan: usize, rowspan: usize,
) -> (usize, usize, usize) {
    let cs = colspan.max(1);
    let remaining = group_end - row;
    let rs = if rowspan == 0 { remaining } else { rowspan.min(remaining) };
    while *cursor < occupied[row].len() && occupied[row][*cursor] {
        *cursor += 1;
    }
    let column = *cursor;
    for slots in &mut occupied[row..row + rs] {
        if slots.len() < column + cs { slots.resize(column + cs, false); }
        slots[column..column + cs].fill(true);
    }
    *cursor += cs;
    (column, cs, rs)
}

fn table_height_value(
    value: Option<Length>,
    props: &ResolvedProps,
    percentage_base: Option<f64>,
    l: &Layout,
) -> Option<f64> {
    match value? {
        Length::Auto => None,
        value if value.has_percent() && percentage_base.is_none() => None,
        value => Some(l.resolve_len(&value, props, percentage_base).max(0.0)),
    }
}

enum FixedTrackAxis {
    Horizontal,
    HorizontalFitContent,
    Vertical,
}

/// Mixed length-percentage hints depend on the table's own intrinsic width.
fn fixed_fit_cell_width(cell: &BoxNode) -> Option<Length> {
    let width = cell.props.width.filter(|width| *width != Length::Auto)?;
    if !width.has_percent() {
        return Some(width);
    }
    match width {
        Length::Percent(_) => {}
        Length::Linear(linear) if [linear.px, linear.em, linear.rem] == [0.0; 3] => {}
        _ => return None,
    }
    Some(Length::Percent(100.0 * table_percentage_hint(Some(width), cell.props.max_width)))
}

/// Measure the first-row fixed-track hints before choosing the table width.
/// Only unconstrained or percentage tracks use their cells' max-content
/// contributions. The final fixed allocator can shrink that content to fit.
fn fixed_fit_content_preferred(
    ncols: usize, spacing: f64, props: &ResolvedProps, column_widths: &[Length],
    minimums: &[f64], first_row: &[BoxNode], placements: &[(usize, usize, usize)], l: &Layout,
) -> f64 {
    // Percentage, outer preferred size, and size to fit within the percentage.
    let mut measures = vec![(0.0, 0.0, 0.0); ncols];
    for (measure, &hint) in measures.iter_mut().zip(column_widths) {
        if hint != Length::Auto && !hint.has_percent() {
            let width = l.resolve_len(&hint, props, None).max(0.0);
            *measure = (0.0, width, width);
        }
    }
    for (cell, &(col, span, _)) in first_row.iter().zip(placements) {
        if (col..col + span).all(|index| column_widths.get(index).is_some_and(|width| {
            *width != Length::Auto && !width.has_percent()
        })) {
            continue;
        }
        let hint = fixed_fit_cell_width(cell);
        let edges = horizontal_edges(cell, None, l);
        let content = if let Some(width) = hint.filter(|width| !width.has_percent()) {
            let size = l.clamp_width(l.resolve_len(&width, &cell.props, None), &cell.props, 0.0);
            if cell.props.box_sizing == BoxSizing::BorderBox { size.max(edges) } else { size + edges }
        } else {
            let size = max_content_width(cell, l);
            // For a cyclic mixed hint, use the same max-content contribution
            // as an automatic cell. Its definite max-width can still limit it.
            let maximum = cell.props.max_width.filter(|width| *width != Length::Auto && !width.has_percent())
                .map_or(f64::INFINITY, |width| l.resolve_len(&width, &cell.props, None));
            size.min(if cell.props.box_sizing == BoxSizing::BorderBox { maximum } else { maximum + edges }).max(edges)
        };
        let spanning_gaps = (span - 1) as f64 * spacing;
        let share = (content - spanning_gaps).max(0.0) / span as f64;
        let content_share = (content - spanning_gaps - edges).max(0.0) / span as f64;
        for (index, measure) in measures.iter_mut().enumerate().skip(col).take(span) {
            let column = column_widths.get(index).copied().unwrap_or(Length::Auto);
            if column != Length::Auto && !column.has_percent() {
                continue;
            }
            let percent = if column == Length::Auto {
                table_percentage_hint(hint, None) / span as f64
            } else {
                table_percentage_hint(Some(column), None)
            };
            *measure = (percent, share, content_share);
        }
    }
    for ((percentage, preferred, fitting), &minimum) in measures.iter_mut().zip(minimums) {
        *preferred = preferred.max(minimum);
        if *percentage > 0.0 {
            *fitting = fitting.max(minimum);
        }
    }
    percentage_table_preferred_width(measures)
}

fn fixed_table_track_hints<'a>(
    ncols: usize,
    col_space: f64,
    spacing: f64,
    props: &ResolvedProps,
    column_widths: &[Length],
    first_row: impl Iterator<Item = (&'a BoxNode, &'a (usize, usize, usize))>,
    axis: &FixedTrackAxis,
    l: &Layout,
) -> Vec<Option<(f64, f64, f64)>> {
    // Keep the resolved length and percentage contributions separate:
    // percentage widths yield to length widths if the budget is tight.
    let hint = |width: Length, style: &ResolvedProps, resolved: f64| {
        let absolute = if width.has_percent() {
            l.resolve_len(&width, style, Some(0.0)).clamp(0.0, resolved)
        } else {
            resolved
        };
        (absolute, resolved - absolute)
    };
    let mut widths = vec![None; ncols];
    for (track, &width) in widths.iter_mut().zip(column_widths) {
        if width != Length::Auto {
            let resolved = l.resolve_len(&width, props, Some(col_space)).max(0.0);
            let (absolute, percentage) = hint(width, props, resolved);
            *track = Some((absolute, percentage, absolute));
        }
    }
    for (cell, &(col, span, _)) in first_row {
        let dimension = match axis {
            FixedTrackAxis::Horizontal => cell.props.width,
            FixedTrackAxis::HorizontalFitContent => fixed_fit_cell_width(cell),
            FixedTrackAxis::Vertical => cell.props.height,
        };
        let Some(width) = dimension.filter(|width| *width != Length::Auto) else { continue };
        let specified = l.resolve_len(&width, &cell.props, Some(col_space));
        if matches!(axis, FixedTrackAxis::HorizontalFitContent) && width.has_percent() {
            // A percentage cell's edges grow with the percentage request.
            // They can yield to the other tracks when shrink-to-fit is tight.
            let edges = if cell.props.box_sizing == BoxSizing::BorderBox {
                0.0
            } else {
                horizontal_edges(cell, Some(col_space), l)
            };
            let share = (specified + edges).max(0.0) / span as f64;
            for track in &mut widths[col..col + span] {
                track.get_or_insert((0.0, share, 0.0));
            }
            continue;
        }
        let resolved = match axis {
            FixedTrackAxis::Horizontal | FixedTrackAxis::HorizontalFitContent => l.clamp_width(specified, &cell.props, col_space),
            FixedTrackAxis::Vertical => l.clamp_height(specified, &cell.props, Some(col_space)),
        }.max(0.0);
        let (mut absolute, percentage) = hint(width, &cell.props, resolved);
        let original_absolute = absolute;
        if !width.has_percent() || cell.props.box_sizing != BoxSizing::BorderBox {
            let edges = match axis {
                FixedTrackAxis::Horizontal | FixedTrackAxis::HorizontalFitContent => horizontal_edges(cell, Some(col_space), l),
                FixedTrackAxis::Vertical => cell_vertical_edges(cell, l),
            };
            absolute = if cell.props.box_sizing == BoxSizing::BorderBox {
                absolute.max(edges)
            } else {
                absolute + edges
            };
        }
        // Length hints describe a cell box that includes the gaps inside
        // its span. Percentage hints already use the size of the tracks.
        absolute = (absolute - (span - 1) as f64 * spacing).max(0.0);
        // Edges added to a percentage hint consume space but do not turn
        // that column into an absolute-width recipient for extra space.
        let growth_weight = if width.has_percent() {
            (original_absolute - (span - 1) as f64 * spacing).max(0.0)
        } else {
            absolute
        };
        let share = (absolute / span as f64, percentage / span as f64, growth_weight / span as f64);
        for track in &mut widths[col..col + span] {
            track.get_or_insert(share);
        }
    }
    widths
}

fn fixed_table_tracks<'a>(
    ncols: usize,
    col_space: f64,
    spacing: f64,
    props: &ResolvedProps,
    column_widths: &[Length],
    minimums: &[f64],
    first_row: impl Iterator<Item = (&'a BoxNode, &'a (usize, usize, usize))> + Clone,
    axis: FixedTrackAxis,
    l: &Layout,
) -> Vec<f64> {
    let hints = |space| fixed_table_track_hints(ncols, space, spacing, props, column_widths,
        first_row.clone(), &axis, l);
    // Definite column minimums can grow the grid. A minimum-only column
    // remains automatic during distribution, so it still shares excess
    // width equally with other automatic columns.
    let col_space = if minimums.iter().any(|&minimum| minimum > 0.0) {
        let required = hints(0.0).iter().enumerate().map(|(index, hint)| {
            hint.map_or(0.0, |hint| hint.0).max(minimums.get(index).copied().unwrap_or(0.0))
        }).sum::<f64>();
        col_space.max(required)
    } else {
        col_space
    };
    let mut widths = hints(col_space);
    for (hint, &minimum) in widths.iter_mut().zip(minimums) {
        let Some((absolute, percentage, weight)) = hint else { continue };
        if minimum > *absolute {
            let added = minimum - *absolute;
            let length_hint = *percentage == 0.0;
            *absolute = minimum;
            *percentage = (*percentage - added).max(0.0);
            if length_hint {
                *weight = weight.max(minimum);
            }
        }
    }
    let (absolute_total, percentage_total, growth_total) = widths.iter().flatten().fold((0.0, 0.0, 0.0),
        |(absolute, percentage, growth), &(a, p, g)| (absolute + a, percentage + p, growth + g));
    let auto_count = widths.iter().filter(|width| width.is_none()).count();
    let percentage_budget = (col_space - absolute_total).max(0.0);
    let percentage_scale = if percentage_total > percentage_budget {
        percentage_budget / percentage_total
    } else {
        1.0
    };
    let extra = (percentage_budget - percentage_total).max(0.0);
    widths.into_iter().map(|width| {
        let Some((absolute, percentage, growth_weight)) = width else { return extra / auto_count as f64 };
        let growth = if auto_count > 0 {
            0.0
        } else if growth_total > 0.0 {
            extra * growth_weight / growth_total
        } else if percentage_total > 0.0 {
            extra * percentage / percentage_total
        } else {
            extra / ncols as f64
        };
        absolute + percentage * percentage_scale + growth
    }).collect()
}

fn cell_vertical_edges(cell: &BoxNode, l: &Layout) -> f64 {
    [0, 2].into_iter().map(|side| {
        l.resolve_len(&cell.props.padding[side], &cell.props, Some(cell.width))
            + l.resolve_len(&cell.props.border_width[side], &cell.props, None)
    }).sum()
}

fn has_percentage_height(node: &BoxNode) -> bool {
    [node.props.height, node.props.min_height, node.props.max_height]
        .into_iter()
        .any(|height| height.is_some_and(|height| height.has_percent()))
        || node.children.iter().any(has_percentage_height)
}

fn has_relative_percentage_block_inset(node: &BoxNode) -> bool {
    (node.props.position == Position::Relative
        && [node.props.offset[0], node.props.offset[2]].into_iter()
            .flatten().any(|inset| inset.has_percent()))
        || (node.kind == BoxKind::AnonymousBlock
            && node.children.iter().any(has_relative_percentage_block_inset))
}

fn measure_table_cell_child_heights(children: &mut [BoxNode]) {
    for child in children {
        if child.kind == BoxKind::AnonymousBlock {
            measure_table_cell_child_heights(&mut child.children);
        } else if child.kind != BoxKind::Replaced
            && !matches!(child.props.position, Position::Absolute | Position::Fixed)
            && matches!(child.props.overflow[1], Overflow::Auto | Overflow::Scroll)
            && child.props.height.is_some_and(|height| height.has_percent())
        {
            child.props.height = Some(Length::Px(0.0));
        }
    }
}

#[derive(Clone, Copy)]
enum HtmlTableAlignment { Text(TextAlign), Character }

fn html_table_alignment(props: &ResolvedProps) -> Option<HtmlTableAlignment> {
    if props.html_align_char { Some(HtmlTableAlignment::Character) }
    else { props.html_align_hint.map(HtmlTableAlignment::Text) }
}

fn set_character_text_alignment(children: &mut [BoxNode], alignment: TextAlign) {
    for child in children {
        if child.kind == BoxKind::Table || child.props.display == Display::InlineTable
            || child.props.text_align_declared || child.props.html_align_hint.is_some() { continue; }
        child.props.text_align = alignment;
        set_character_text_alignment(&mut child.children, alignment);
    }
}

fn align_table_descendants(children: &mut [BoxNode], alignment: TextAlign, text: Option<TextAlign>) {
    for child in children {
        let own_alignment = child.props.html_align_hint;
        child.table_block_align = own_alignment.is_none().then_some(alignment);
        if child.kind == BoxKind::Table || child.props.display == Display::InlineTable {
            continue;
        }
        let inherited_text = text.filter(|_| !child.props.text_align_declared);
        if let Some(text) = inherited_text {
            child.props.text_align = text;
        }
        align_table_descendants(&mut child.children, own_alignment.unwrap_or(alignment), inherited_text);
    }
}

// Avoid recursively probing nested tables: their own character-aligned
// cells are sized by their layout, and duplicating both layouts at every
// nesting level would make an author-controlled table tree exponential.
fn character_probe_has_nested_table(node: &BoxNode) -> bool {
    node.children.iter().any(|child| child.kind == BoxKind::Table
        || child.props.display == Display::InlineTable || character_probe_has_nested_table(child))
}

/// Visit text lines participating in a cell's legacy character alignment.
/// Nested tables and descendants with their own alignment form boundaries.
fn character_lines(node: &BoxNode, visit: &mut impl FnMut(&BoxNode)) {
    if node.kind == BoxKind::Table || node.props.display == Display::InlineTable
        || (node.element.is_some() && (node.props.text_align_declared || node.props.html_align_hint.is_some())) {
        return;
    }
    if node.kind == BoxKind::Line { visit(node); return; }
    for child in &node.children { character_lines(child, visit); }
}

fn character_lines_mut(node: &mut BoxNode, visit: &mut impl FnMut(&mut BoxNode)) {
    if node.kind == BoxKind::Table || node.props.display == Display::InlineTable
        || (node.element.is_some() && (node.props.text_align_declared || node.props.html_align_hint.is_some())) {
        return;
    }
    if node.kind == BoxKind::Line { visit(node); return; }
    for child in &mut node.children { character_lines_mut(child, visit); }
}

fn character_line_marker(line: &BoxNode, character: char, rtl: bool, l: &Layout) -> Option<f64> {
    let mut fallback: Option<f64> = None;
    for run in &line.children {
        if run.kind != BoxKind::TextRun || run.text.is_empty() { continue; }
        let edge = if rtl { run.x } else { run.x + run.width };
        fallback = Some(fallback.map_or(edge, |old| if rtl { old.min(edge) } else { old.max(edge) }));
        if let Some(index) = run.text.find(character) {
            let letter = l.resolve_len(&run.props.letter_spacing, &run.props, None);
            let word = l.resolve_len(&run.props.word_spacing, &run.props, None);
            let direction = run.props.bidi_overrides.last().map(|scope| scope.1);
            let position = l.metrics.character_position(&run.text, index, &run.props.font,
                letter, word, run.props.resolved_bidi_level, direction, rtl);
            return Some(run.x + position);
        }
    }
    fallback
}

fn character_cell_insets(cell: &BoxNode, width: Option<f64>, rtl: bool, l: &Layout) -> [f64; 2] {
    let inset = |side| l.resolve_len(&cell.props.padding[side], &cell.props, width)
        + l.resolve_len(&cell.props.border_width[side], &cell.props, None);
    if rtl { [inset(1), inset(3)] } else { [inset(3), inset(1)] }
}

fn align_table_characters(rows: &mut [BoxNode], placements: &[Vec<(usize, usize, usize)>],
    ncols: usize, table_rtl: bool, l: &Layout) {
    let mut axes = vec![0.0_f64; ncols];
    let inline_start = |cell: &BoxNode, rtl: bool| if rtl { cell.x + cell.width } else { cell.x };
    for (row, placement) in rows.iter().zip(placements) {
        for (cell, &(col, span, _)) in row.children.iter().zip(placement) {
            if cell.table_cell_fully_collapsed { continue; }
            let Some(alignment) = cell.props.table_char_alignment.filter(|alignment| alignment.offset.is_none()) else { continue };
            let column = if table_rtl { col + span - 1 } else { col };
            let start = inline_start(cell, table_rtl);
            for child in &cell.children {
                character_lines(child, &mut |line| {
                    if let Some(marker) = character_line_marker(line, alignment.character, cell.props.direction_rtl, l) {
                        let distance = if table_rtl { start - marker } else { marker - start };
                        axes[column] = axes[column].max(distance);
                    }
                });
            }
        }
    }
    for (row, placement) in rows.iter_mut().zip(placements) {
        for (cell, &(col, span, _)) in row.children.iter_mut().zip(placement) {
            if cell.table_cell_fully_collapsed { continue; }
            let Some(alignment) = cell.props.table_char_alignment else { continue };
            let column = if table_rtl { col + span - 1 } else { col };
            let rtl = cell.props.direction_rtl;
            let (axis_rtl, distance) = if let Some(offset) = alignment.offset {
                let [before, after] = character_cell_insets(cell, Some(cell.width), rtl, l);
                let content_width = (cell.width - before - after).max(0.0);
                (rtl, before + l.resolve_len(&offset, &cell.props, Some(content_width)))
            } else {
                // The implicit axis is shared by the whole column and
                // therefore starts at the grid edge, independent of padding.
                (table_rtl, axes[column])
            };
            let start = inline_start(cell, axis_rtl);
            let target = if axis_rtl { start - distance } else { start + distance };
            for child in &mut cell.children {
                character_lines_mut(child, &mut |line| {
                    if let Some(marker) = character_line_marker(line, alignment.character, rtl, l) {
                        let dx = target - marker;
                        for item in &mut line.children { translate(item, dx, 0.0); }
                    }
                });
            }
        }
    }
}

fn layout_cell_content(
    cell: &mut BoxNode,
    x: f64,
    y: f64,
    width: f64,
    l: &Layout,
    cb: Cb,
) {
    // Cell height constrains the grid, while alignment measures the content.
    let specified_width = cell.props.width.take();
    let margin = std::mem::replace(&mut cell.props.margin, [Length::Px(0.0); 4]);
    let height = cell.props.height.take();
    let min_height = cell.props.min_height.take();
    let max_height = cell.props.max_height.take();
    layout_block_with_child_height(
        cell, x, y, width, l, &mut Vec::new(), cb, Some(l.containing_height), None,
    );
    cell.props.width = specified_width;
    cell.props.margin = margin;
    cell.props.height = height;
    cell.props.min_height = min_height;
    cell.props.max_height = max_height;
    cell.width = width;
}

fn first_in_flow_baseline(node: &BoxNode, l: &Layout) -> Option<f64> {
    if matches!(node.props.position, Position::Absolute | Position::Fixed)
        || node.props.float != FloatSide::None
    {
        return None;
    }
    if node.kind == BoxKind::Line {
        let baseline = node.children.iter().filter_map(|child| match child.kind {
            BoxKind::TextRun | BoxKind::Marker if !child.text.is_empty() => {
                Some(child.y + l.metrics.text_baseline(&child.text, &child.props.font))
            }
            BoxKind::Replaced if child.props.vertical_align == VAlign::Baseline => {
                Some(child.y + child.height)
            }
            BoxKind::InlineBlock if child.props.vertical_align == VAlign::Baseline => {
                Some(last_inline_baseline(child, l).unwrap_or(child.y + child.height))
            }
            _ => None,
        }).reduce(f64::max);
        return baseline.or(Some(node.y + node.height));
    }
    if node.kind == BoxKind::TableRow {
        return node.children.iter().filter_map(|cell| first_in_flow_baseline(cell, l)).reduce(f64::max)
            .or(Some(node.y + node.height));
    }
    node.children.iter().find_map(|child| first_in_flow_baseline(child, l))
}

fn last_inline_baseline(node: &BoxNode, l: &Layout) -> Option<f64> {
    if matches!(node.props.position, Position::Absolute | Position::Fixed)
        || node.props.float != FloatSide::None
    {
        return None;
    }
    if let Some(index) = node.ruby_base_row {
        return node.children.get(index).and_then(|base| last_inline_baseline(base, l));
    }
    if node.kind == BoxKind::Line || node.props.display == Display::InlineTable {
        return first_in_flow_baseline(node, l);
    }
    node.children.iter().rev().find_map(|child| last_inline_baseline(child, l))
}

/// The baseline of an inline table comes from its first row, not its
/// caption. An empty table falls back to its bottom border edge.
fn inline_table_first_baseline(table: &BoxNode, l: &Layout) -> f64 {
    let Some(row) = table.children.iter().find(|child| child.kind == BoxKind::TableRow) else {
        return table.y + table.height;
    };
    let baseline = row.children.iter().filter(|cell| cell.props.vertical_align == VAlign::Baseline)
        .filter_map(|cell| first_in_flow_baseline(cell, l)).reduce(f64::max);
    baseline.or_else(|| row.children.iter().map(|cell| {
        cell.y + cell.height - l.resolve_len(&cell.props.padding[2], &cell.props, Some(cell.width))
            - l.resolve_len(&cell.props.border_width[2], &cell.props, None)
    }).reduce(f64::max)).unwrap_or(row.y + row.height / 2.0)
}

/// Find the last in-flow line of an inline block. A block-level table does
/// not itself establish an inline-block baseline, but an inline table does.
fn inline_block_last_baseline(node: &BoxNode, l: &Layout) -> Option<f64> {
    if node.props.writing_mode.is_vertical() && node.props.display != Display::InlineTable {
        return None;
    }
    if matches!(node.props.position, Position::Absolute | Position::Fixed)
        || node.props.float != FloatSide::None || node.props.display == Display::Table {
        return None;
    }
    if node.props.display == Display::InlineTable { return Some(inline_table_first_baseline(node, l)); }
    if node.kind == BoxKind::Line {
        return node.children.iter().filter_map(|child| {
            if child.props.display == Display::InlineTable { Some(inline_table_first_baseline(child, l)) }
            else {
                match child.kind {
                    BoxKind::TextRun | BoxKind::Marker if !child.text.is_empty() =>
                        Some(child.y + l.metrics.text_baseline(&child.text, &child.props.font)),
                    BoxKind::Replaced => Some(child.y + child.height),
                    BoxKind::InlineBlock => inline_block_last_baseline(child, l).or(Some(child.y + child.height)),
                    _ => None,
                }
            }
        }).reduce(f64::max).or(Some(node.y + node.height));
    }
    node.children.iter().rev().find_map(|child| inline_block_last_baseline(child, l))
}

/// Align static inline tables with their neighbors, and ordinary inline
/// blocks in lines with no other visible inline content.
fn align_atomic_inline_baselines(
    items: &mut [BoxNode], heights: &[f64], margins: &[(f64, f64)], line_y: f64, l: &Layout,
) -> Option<f64> {
    let has_inline_table = items.iter().any(|item| item.props.display == Display::InlineTable);
    let inline_block_line = || {
        items.iter().filter(|item| item.props.display == Display::InlineBlock).take(2).count() == 2
            && items.iter().all(|item| item.props.display == Display::InlineBlock
                || item.kind == BoxKind::TextRun && item.text.trim().is_empty())
    };
    if (!has_inline_table && !inline_block_line())
        || items.iter().any(|item| {
            item.props.position != Position::Static || item.props.vertical_align != VAlign::Baseline
                || !matches!(item.kind, BoxKind::TextRun | BoxKind::Marker | BoxKind::Replaced | BoxKind::InlineBlock)
                || item.ruby_base_row.is_some()
        }) { return None; }
    let baseline = |item: &BoxNode, bottom: f64| {
        if item.props.display == Display::InlineTable { inline_table_first_baseline(item, l) }
        else if item.kind == BoxKind::InlineBlock {
            if item.props.overflow.iter().all(|mode| *mode == Overflow::Visible) {
                inline_block_last_baseline(item, l).unwrap_or(item.y + item.height + bottom)
            } else { item.y + item.height + bottom }
        } else if item.kind == BoxKind::Replaced || item.natural_size.is_some() {
            item.y + item.height + bottom
        } else { item.y + l.metrics.text_baseline(&item.text, &item.props.font) }
    };
    let target = items.iter().zip(heights).zip(margins).map(|((item, height), &(top, bottom))| {
        if matches!(item.kind, BoxKind::TextRun | BoxKind::Marker) && item.natural_size.is_none() {
            let leading = (height - l.metrics.natural_line_height(&item.props.font)) / 2.0;
            item.y + leading + l.metrics.text_baseline(&item.text, &item.props.font)
                .max(l.metrics.text_baseline("", &item.props.font))
        } else {
            baseline(item, bottom).max(line_y + top + baseline(item, bottom) - item.y)
        }
    }).fold(line_y, f64::max);
    for (item, &(_, bottom)) in items.iter_mut().zip(margins) {
        let dy = target - baseline(item, bottom);
        translate(item, 0.0, dy);
    }
    Some(items.iter().zip(heights).zip(margins).map(|((item, height), &(_, bottom))| {
        if matches!(item.kind, BoxKind::TextRun | BoxKind::Marker) && item.natural_size.is_none() {
            let leading = (height - l.metrics.natural_line_height(&item.props.font)) / 2.0;
            item.y + height - leading - line_y
        } else { item.y + item.height + bottom - line_y }
    }).fold(0.0, f64::max))
}

/// Shared track widths for a segment with at least one spanning annotation.
fn ruby_segment_widths(node: &BoxNode, l: &Layout) -> Option<(Vec<f64>, f64)> {
    let base = node.children.get(node.ruby_base_row?)?;
    if matches!(base.ruby_track_row, RubyTrackRow::None) { return None; }
    let mut widths = vec![0.0f64; base.children.len()];
    let mut span_width = 0.0f64;
    let mut spans = Vec::new();
    for row in &node.children {
        if matches!(row.ruby_track_row, RubyTrackRow::None) {
            span_width = span_width.max(max_content_width(row, l));
            continue;
        }
        for (index, cell) in row.children.iter().enumerate() {
            let range = row.ruby_track_row.tracks(index);
            let preferred = max_content_width(cell, l);
            if range.len() == 1 {
                widths[range.start] = widths[range.start].max(preferred);
            } else {
                spans.push((range, preferred));
            }
        }
    }
    // A long annotation expands the base columns it covers, leaving the
    // separator tracks unchanged. Resolve shorter constraints first.
    spans.sort_by_key(|(range, _)| range.len());
    for (range, preferred) in spans {
        let tracks = &mut widths[range];
        let occupied: f64 = tracks.iter().sum();
        let extra = (preferred - occupied).max(0.0) / tracks.len().div_ceil(2) as f64;
        for width in tracks.iter_mut().step_by(2) {
            *width += extra;
        }
    }
    let column_width: f64 = widths.iter().sum();
    let extra = (span_width - column_width).max(0.0) / widths.len().div_ceil(2) as f64;
    for width in widths.iter_mut().step_by(2) {
        *width += extra;
    }
    Some((widths, span_width.max(column_width)))
}

/// Lay out separate annotation rows and base rows with their shared column widths.
fn layout_ruby_segment(
    node: &mut BoxNode, x: f64, y: f64, width: f64, tracks: &[f64], l: &Layout, cb: Cb,
) {
    let mut top = y;
    let mut edges = Vec::with_capacity(tracks.len() + 1);
    edges.push(0.0);
    for width in tracks {
        edges.push(edges.last().copied().unwrap() + width);
    }
    for row in &mut node.children {
        if matches!(row.ruby_track_row, RubyTrackRow::None) {
            top += layout_block_f(row, x, top, width, l, &mut Vec::new(), cb);
            continue;
        }
        for (index, cell) in row.children.iter_mut().enumerate() {
            let range = row.ruby_track_row.tracks(index);
            let left = edges[range.start];
            let width = edges[range.end] - left;
            layout_block_f(cell, x + left, top, width, l, &mut Vec::new(), cb);
        }
        let baseline = row.children.iter().filter_map(|cell| last_inline_baseline(cell, l))
            .reduce(f64::max);
        if let Some(baseline) = baseline {
            for cell in &mut row.children {
                if let Some(current) = last_inline_baseline(cell, l) {
                    translate(cell, 0.0, baseline - current);
                }
            }
        }
        row.x = x;
        row.y = top;
        row.width = width;
        row.height = row.children.iter().map(|cell| cell.y + cell.height - top)
            .fold(0.0, f64::max);
        top += row.height;
    }
    node.width = width;
    node.height = top - y;
}

/// Align each ruby column by its base and leave space for both annotation sides.
fn align_ruby_line(items: &mut [BoxNode], top: f64, l: &Layout) -> f64 {
    let baseline = |item: &BoxNode| match item.kind {
        BoxKind::TextRun | BoxKind::Marker if !item.text.is_empty() => {
            Some(item.y + l.metrics.text_baseline(&item.text, &item.props.font))
        }
        BoxKind::InlineBlock => last_inline_baseline(item, l),
        BoxKind::Replaced => Some(item.y + item.height),
        _ => None,
    };
    let target = items.iter().filter_map(baseline).reduce(f64::max).unwrap_or(top);
    let mut height: f64 = 0.0;
    for item in items {
        if let Some(current) = baseline(item) {
            translate(item, 0.0, target - current);
        }
        height = height.max(item.y + item.height - top);
    }
    height
}

/// Used grid positions after removing collapsed tracks and their gutters.
/// Intrinsic sizing still uses the original track sizes.
struct TableTracks {
    sizes: Vec<f64>,
    offsets: Vec<f64>,
    removed: Vec<bool>,
    spacing: f64,
    end: f64,
}

impl TableTracks {
    fn new(sizes: &[f64], removed: Vec<bool>, spacing: f64) -> Self {
        let mut end = 0.0;
        let mut offsets = Vec::with_capacity(sizes.len());
        let mut visible_sizes = Vec::with_capacity(sizes.len());
        for (&size, &removed) in sizes.iter().zip(&removed) {
            offsets.push(end);
            visible_sizes.push(if removed { 0.0 } else { size });
            if !removed {
                end += size + spacing;
            }
        }
        Self { sizes: visible_sizes, offsets, removed, spacing, end }
    }

    fn leading_spacing(&self) -> f64 {
        if self.removed.iter().all(|removed| *removed) { 0.0 } else { self.spacing }
    }

    /// A fully removed range has a zero-sized box at the previous
    /// surviving track's end, before the spacing to the next track.
    fn compacted_span(&self, range: std::ops::Range<usize>) -> (f64, f64, bool) {
        let offset = self.offsets[range.start];
        if self.removed[range.clone()].iter().all(|&removed| removed) {
            ((offset - self.spacing).max(0.0), 0.0, true)
        } else {
            (offset, self.extent(range), false)
        }
    }

    fn extent(&self, range: std::ops::Range<usize>) -> f64 {
        let start = range.start;
        self.removed[range].iter().rposition(|removed| !removed).map_or(0.0, |last| {
            let last = start + last;
            self.offsets[last] - self.offsets[start] + self.sizes[last]
        })
    }
}

#[derive(Clone, Copy)]
enum EmptySpanTracks {
    Even,
    Last,
}

/// Satisfy a spanning minimum, weighting additional space by existing track
/// sizes. Empty tracks use the axis-specific CSS table distribution rule.
fn grow_table_span(tracks: &mut [f64], minimum: f64, spacing: f64, empty: EmptySpanTracks) {
    let total = tracks.iter().sum::<f64>();
    let spanned = total + spacing * tracks.len().saturating_sub(1) as f64;
    let extra = (minimum - spanned).max(0.0);
    if total > 0.0 {
        for track in tracks { *track += extra * *track / total; }
    } else if let EmptySpanTracks::Last = empty {
        if let Some(last) = tracks.last_mut() { *last += extra; }
    } else if !tracks.is_empty() {
        let share = extra / tracks.len() as f64;
        for track in tracks { *track += share; }
    }
}

fn grow_table_column_span(tracks: &mut [f64], constrained: &[bool], width: f64, spacing: f64) {
    let free_count = constrained.iter().filter(|&&fixed| !fixed).count();
    if free_count == 0 || free_count == tracks.len() {
        grow_table_span(tracks, width, spacing, EmptySpanTracks::Even);
        return;
    }
    let internal_spacing = (tracks.len() - 1) as f64 * spacing;
    let extra = (width - internal_spacing - tracks.iter().sum::<f64>()).max(0.0);
    let free_width: f64 = tracks.iter().zip(constrained)
        .filter(|&(_, &fixed)| !fixed).map(|(&width, _)| width).sum();
    for (track, &fixed) in tracks.iter_mut().zip(constrained) {
        if !fixed {
            let share = if free_width > 0.0 { *track / free_width } else { 1.0 / free_count as f64 };
            *track += extra * share;
        }
    }
}

fn grow_table_column_minimums(
    minimums: &mut [f64], preferred: &[f64], constrained: &[bool], width: f64, spacing: f64,
) {
    let internal_spacing = (minimums.len() - 1) as f64 * spacing;
    let deficit = width - internal_spacing - minimums.iter().sum::<f64>();
    if deficit <= 0.0 {
        return;
    }
    // Begin with the min-content guess and advance constrained columns
    // toward their preferred widths. Auto tracks keep their minimums
    // until the span needs more than this constrained-width guess.
    let room = |minimum: f64, preferred: f64, constrained: bool| {
        if constrained { (preferred - minimum).max(0.0) } else { 0.0 }
    };
    let available: f64 = minimums.iter().zip(preferred).zip(constrained)
        .map(|((&minimum, &preferred), &constrained)| room(minimum, preferred, constrained)).sum();
    if available > 0.0 {
        let fraction = (deficit / available).min(1.0);
        for ((minimum, &preferred), &constrained) in minimums.iter_mut().zip(preferred).zip(constrained) {
            *minimum += fraction * room(*minimum, preferred, constrained);
        }
    }
    if deficit > available {
        grow_table_column_span(minimums, constrained, width, spacing);
    }
}

struct SideCaption {
    box_node: BoxNode,
    outer_width: f64,
    used_margin: [Length; 4],
    used_padding: [Length; 4],
}

#[derive(Clone, Copy, Default)]
struct AutoTableTrack {
    percentage: f64,
    has_origin: bool,
    spanning_only: bool,
    length_preferred: f64,
}

fn table_percentage(length: Option<Length>) -> Option<f64> {
    match length {
        Some(Length::Percent(value)) => Some(value),
        Some(Length::Linear(linear)) if [linear.px, linear.em, linear.rem] == [0.0; 3] => Some(linear.percent),
        _ => None,
    }
}

fn table_percentage_hint(width: Option<Length>, maximum: Option<Length>) -> f64 {
    let Some(width) = table_percentage(width) else { return 0.0 };
    width.min(table_percentage(maximum).unwrap_or(100.0)).clamp(0.0, 100.0) / 100.0
}

/// The percentages need enough total width to fit their own preferred
/// widths, while the ordinary columns fit in the unclaimed fraction.
fn percentage_table_preferred_width(tracks: impl IntoIterator<Item = (f64, f64, f64)>) -> f64 {
    let mut percent = 0.0;
    let mut ordinary = 0.0;
    let mut total = 0.0;
    let mut percentage_floor = 0.0_f64;
    for (percentage, outer_width, fitting_width) in tracks {
        total += outer_width;
        if percentage > 0.0 {
            percent += percentage;
            percentage_floor = percentage_floor.max(fitting_width / percentage);
        } else {
            ordinary += outer_width;
        }
    }
    let ordinary_floor = if ordinary > 0.0 {
        ordinary / (1.0 - percent).max(0.0)
    } else {
        0.0
    };
    total.max(percentage_floor).max(ordinary_floor)
}

fn percentage_table_used_tracks(
    tracks: &[AutoTableTrack], minimum: &[f64], preferred: &[f64], constrained: &[bool], available: f64,
) -> Vec<f64> {
    let mut widths = minimum.to_vec();
    let mut remaining = (available - widths.iter().sum::<f64>()).max(0.0);

    // Interpolate from the min-content guess, first toward percentage
    // targets, then toward definite lengths, then ordinary preferred sizes.
    let mut grow = |room: &dyn Fn(usize) -> f64| {
        let total: f64 = (0..widths.len()).map(room).sum();
        if total > 0.0 && remaining > 0.0 {
            let growth = remaining.min(total);
            for (index, width) in widths.iter_mut().enumerate() {
                *width += growth * room(index) / total;
            }
            remaining -= growth;
        }
    };
    grow(&|index| (available * tracks[index].percentage - minimum[index]).max(0.0));
    for length_hint in [true, false] {
        grow(&|index| {
            if tracks[index].percentage == 0.0 && constrained[index] == length_hint {
                (preferred[index] - minimum[index]).max(0.0)
            } else {
                0.0
            }
        });
    }

    if remaining > 0.0 {
        // Use the first applicable class for excess table width. In
        // particular, an empty zero-width constrained track has no weight.
        let weight = |index: usize| {
            let track = tracks[index];
            let preferred = preferred[index];
            if track.spanning_only {
                // Tracks covered only by spans keep their distributed
                // preferred sizes when independent cells can take excess.
                return (6, preferred.max(1.0));
            }
            match (track.has_origin, track.percentage > 0.0, constrained[index], preferred > 0.0) {
                (true, false, false, true) => (0, preferred),
                (true, false, false, false) => (1, 1.0),
                (_, false, true, true) => (2, preferred),
                (_, true, _, _) => (3, track.percentage),
                (true, _, _, _) => (4, 1.0),
                _ => (5, 1.0),
            }
        };
        let priority = (0..widths.len()).map(|index| weight(index).0).min().unwrap_or(5);
        let share = |index| {
            let (rank, weight) = weight(index);
            if rank == priority { weight } else { 0.0 }
        };
        let total: f64 = (0..widths.len()).map(share).sum();
        for (index, width) in widths.iter_mut().enumerate() {
            *width += remaining * share(index) / total;
        }
    }
    widths
}

fn side_caption_margins(caption: &BoxNode, base: Option<f64>, l: &Layout) -> f64 {
    [1, 3].into_iter().map(|side| l.resolve_len(&caption.props.margin[side], &caption.props, base)).sum()
}

fn side_caption_width(caption: &BoxNode, available: f64, budget: f64, l: &Layout) -> f64 {
    let margins = side_caption_margins(caption, Some(available), l);
    if caption.props.width.is_some_and(|width| width != Length::Auto) {
        return (block_geometry(caption, available, l).width + margins).max(0.0);
    }
    // A side caption should leave room for the grid, while unbreakable text
    // is allowed to overflow rather than be clipped.
    let mut measure = caption.clone();
    measure.props.width = None;
    let edges = inline_padding_and_border(&measure.props, l);
    let clamp_outer = |width: f64| {
        let content_box = measure.props.box_sizing == BoxSizing::ContentBox;
        let sized = if content_box { (width - edges).max(0.0) } else { width };
        let clamped = l.clamp_box_width(sized, &measure, available);
        (if content_box { clamped + edges } else { clamped.max(edges) }) + margins
    };
    let minimum = clamp_outer(min_content_width(&measure, l)).max(0.0);
    let preferred = clamp_outer(max_content_width(&measure, l)).max(minimum);
    preferred.min(budget.max(minimum))
}

fn layout_side_captions(
    captions: Vec<SideCaption>, wrapper_x: f64, grid_x: f64, grid_width: f64,
    y: f64, containing_width: f64, l: &Layout, cb: Cb,
) -> (Vec<BoxNode>, f64) {
    // The captions and grid share the wrapper as their containing block.
    // Relative inset percentages use its width, not the individual caption's.
    let wrapper_width = grid_width + captions.iter().map(|caption| caption.outer_width).sum::<f64>();
    let mut left = wrapper_x;
    let mut right = grid_x + grid_width;
    let mut end = y;
    let mut result = Vec::with_capacity(captions.len());
    for SideCaption { mut box_node, outer_width, used_margin, used_padding } in captions {
        let x = if box_node.props.caption_side == CaptionSide::Left {
            let start = left;
            left += outer_width;
            start
        } else {
            let start = right;
            right += outer_width;
            start
        };
        let original_margin = box_node.props.margin;
        let original_padding = box_node.props.padding;
        box_node.props.margin = used_margin;
        box_node.props.padding = used_padding;
        let margins = side_caption_margins(&box_node, Some(containing_width), l);
        let original_width = box_node.props.width;
        let original_sizing = box_node.props.box_sizing;
        let original_min = box_node.props.min_width;
        let original_max = box_node.props.max_width;
        let original_fit = box_node.props.fit_content_widths.take();
        box_node.props.width = Some(Length::Px((outer_width - margins).max(0.0)));
        box_node.props.box_sizing = BoxSizing::BorderBox;
        box_node.props.min_width = None;
        box_node.props.max_width = None;
        let h = layout_block_f(&mut box_node, x, y, outer_width, l, &mut Vec::new(), cb);
        box_node.props.width = original_width;
        box_node.props.box_sizing = original_sizing;
        box_node.props.min_width = original_min;
        box_node.props.max_width = original_max;
        box_node.props.fit_content_widths = original_fit;
        box_node.props.margin = original_margin;
        box_node.props.padding = original_padding;
        if box_node.props.position == Position::Relative {
            let (dx, dy) = relative_offset(&box_node.props, l, [Some(wrapper_width), None]);
            translate(&mut box_node, dx, dy);
        }
        end = end.max(y + h);
        result.push(box_node);
    }
    (result, end)
}

fn offset_table_caption(caption: &mut BoxNode, basis: [Option<f64>; 2], l: &Layout) {
    if caption.props.position == Position::Relative {
        let (dx, dy) = relative_offset(&caption.props, l, basis);
        translate(caption, dx, dy);
    }
}

/// Lay out a `display: table` box (CSS 2.1 §17.5): automatic or fixed table
/// layout, `colspan`/`rowspan`, `border-collapse` with full conflict
/// resolution (§17.6.2.1), `border-spacing`, `caption-side`, and the HTML
/// `cellpadding`/`rules` attributes. Returns the margin-box height like
/// [`layout_block_f`].
fn horizontal_caption_minimum(caption: &BoxNode, l: &Layout, cb: Cb) -> f64 {
    if !vertical_block::supported(caption, l) {
        return outer_min_content_width(caption, l);
    }
    let props = &caption.props;
    let width = fixed_width(props).map(|width| l.resolve_len(&width, props, None));
    let measure = l.with_containing_height(None);
    let trial = measure.measure_trial(caption, 0.0, cb, Some(TrialSize { width, height: None }));
    trial.width + l.resolve_len(&props.margin[1], props, None)
        + l.resolve_len(&props.margin[3], props, None)
}

fn layout_horizontal_caption(
    caption: &mut BoxNode, x: f64, y: f64, grid_width: f64, l: &Layout,
    floats: &mut Vec<FloatRect>, cb: Cb,
) -> f64 {
    if !vertical_block::supported(caption, l) || !floats.is_empty() {
        return layout_block_f(caption, x, y, grid_width, l, floats, cb);
    }
    let geometry = block_geometry(caption, grid_width, l);
    let props = &mut caption.props;
    let width = if props.box_sizing == BoxSizing::BorderBox {
        geometry.width
    } else {
        geometry.content_width()
    };
    let authored_width = props.width.replace(Length::Px(width));
    let context = l.with_containing_height(None);
    let outer_height = vertical_block::layout(
        caption, [x + geometry.margin_left - geometry.margin[3], y], grid_width,
        None, None, &context, cb,
    );
    caption.props.width = authored_width;
    outer_height
}

fn layout_table_f(
    b: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    cb: Cb,
) -> f64 {
    b.table_cell_backgrounds.clear();
    b.table_group_outlines = None;
    b.table_grid_rect = None;
    b.collapsed_borders.clear();
    CollapsedGrid::restore(b);
    if let Some(height) = layout_vertical_measured_grid(b, x, y, containing_width, l, cb) {
        return height;
    }
    let props = b.props.clone();
    let margin = [
        l.resolve_len(&props.margin[0], &props, Some(containing_width)),
        l.resolve_len(&props.margin[1], &props, Some(containing_width)),
        l.resolve_len(&props.margin[2], &props, Some(containing_width)),
        l.resolve_len(&props.margin[3], &props, Some(containing_width)),
    ];
    // Collapsed tables have no used padding; retain the computed value.
    let padding = if props.border_collapse {
        [0.0; 4]
    } else {
        std::array::from_fn(|side| l.resolve_len(&props.padding[side], &props, Some(containing_width)))
    };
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

    let intrinsic_width = props.intrinsic_width;
    let fit_limits = fit_content_width_bounds(b, Some(containing_width), l, false);
    let clamp = |width| l.clamp_width_with_fit(width, &props, containing_width, fit_limits);
    let specified = props.width.filter(|width| *width != Length::Auto)
        .map(|w| clamp(l.resolve_len(&w, &props, Some(containing_width))));
    let fixed = props.table_layout == TableLayout::Fixed
        && (specified.is_some() || matches!(intrinsic_width, Some(MinContent | FitContent)));
    let fixed_fit_content = fixed && intrinsic_width == Some(FitContent);

    let TableRows { mut rows, groups, captions } =
        collect_table_rows(std::mem::take(&mut b.children));
    let mut ordinary_captions = Vec::new();
    let mut side_captions = Vec::new();
    let mut side_left = 0.0;
    let mut side_right = 0.0;
    let available_wrapper = (containing_width - margin[1] - margin[3]).max(0.0);
    let side_budget = specified.map_or(available_wrapper / 2.0, |width| (available_wrapper - width).max(0.0));
    for caption in captions {
        if matches!(caption.props.caption_side, CaptionSide::Left | CaptionSide::Right) {
            // Freeze percentage margins and padding against the available
            // containing width for both measurement and placement. The
            // wrapper's percentage-dependent intrinsic size is approximate.
            let mut measure = caption.clone();
            for side in 0..4 {
                for is_margin in [true, false] {
                    let value = if is_margin { measure.props.margin[side] } else { measure.props.padding[side] };
                    if value.has_percent() {
                        let used = Length::Px(l.resolve_len(&value, &measure.props, Some(containing_width)));
                        if is_margin { measure.props.margin[side] = used; } else { measure.props.padding[side] = used; }
                    }
                }
            }
            let outer_width = side_caption_width(&measure, containing_width, side_budget, l);
            if caption.props.caption_side == CaptionSide::Left { side_left += outer_width; }
            else { side_right += outer_width; }
            side_captions.push(SideCaption { box_node: caption, outer_width,
                used_margin: measure.props.margin, used_padding: measure.props.padding });
        } else {
            ordinary_captions.push(caption);
        }
    }
    let captions = ordinary_captions;
    let caption_min = captions.iter().map(|caption| horizontal_caption_minimum(caption, l, cb))
        .fold(0.0, f64::max);
    let group_starts: Vec<_> = groups.iter().map(|group| group.start).collect();
    if collapse {
        for cell in rows.iter_mut().flat_map(|row| &mut row.children) {
            CollapsedGrid::restore(cell);
        }
    }
    for cell in rows.iter_mut().flat_map(|row| &mut row.children) {
        cell.suppress_empty_cell_paint = !collapse && cell.table_cell_empty;
    }
    let resolve_table_height = |value| table_height_value(value, &props, l.containing_height, l);
    let mut table_min_height = resolve_table_height(props.height).unwrap_or(0.0);
    if let Some(maximum) = resolve_table_height(props.max_height) {
        table_min_height = table_min_height.min(maximum);
    }
    if let Some(minimum) = resolve_table_height(props.min_height) {
        table_min_height = table_min_height.max(minimum);
    }
    let nrows = rows.len();
    if nrows == 0 {
        b.y = y + margin[0];
        let edge_width = border[1] + border[3] + padding[1] + padding[3];
        let grid_width = match specified {
            Some(width) if props.box_sizing == BoxSizing::BorderBox => width.max(edge_width),
            None if fixed_fit_content => {
                // A rowless table can still have explicit column tracks and
                // their spacing. The usual caption floor applies afterwards.
                let mut columns = 1;
                let mut tracks = 0.0;
                for (index, width) in b.col_widths.iter().enumerate() {
                    if width.has_percent() || *width == Length::Auto { continue; }
                    let width = l.resolve_len(width, &props, None).max(0.0);
                    if width > 0.0 {
                        columns = index + 1;
                        tracks += width;
                    }
                }
                let minimum = tracks + (columns + 1) as f64 * hs;
                let content_box_edges = if props.box_sizing == BoxSizing::ContentBox { edge_width } else { 0.0 };
                let border_box_minimum = minimum + edge_width;
                (clamp(border_box_minimum - content_box_edges)
                    + content_box_edges).max(border_box_minimum)
            }
            None if has_fit_content_width_bounds(&props) => {
                let edges = if props.box_sizing == BoxSizing::ContentBox { edge_width } else { 0.0 };
                (clamp(edge_width - edges) + edges).max(edge_width)
            }
            _ => specified.unwrap_or(0.0) + edge_width,
        }.max(caption_min);
        b.width = grid_width + side_left + side_right;
        b.x = x + margin[3];
        if !side_captions.is_empty() {
            if props.margin[3] == Length::Auto && props.margin[1] == Length::Auto {
                b.x = x + ((containing_width - b.width) / 2.0).max(0.0);
            } else if props.margin[3] == Length::Auto {
                b.x = x + (containing_width - b.width - margin[1]).max(0.0);
            }
        }
        let grid_x = b.x + side_left;
        let has_captions = !captions.is_empty() || !side_captions.is_empty();
        let mut cursor_y = b.y;
        let mut top = Vec::new();
        let mut bottom = Vec::new();
        for mut cap in captions {
            if cap.props.caption_side == CaptionSide::Bottom {
                bottom.push(cap);
            } else {
                cursor_y += layout_horizontal_caption(&mut cap, grid_x, cursor_y, grid_width, l, floats, cb);
                top.push(cap);
            }
        }
        let grid_y = cursor_y;
        let edge_height = border[0] + border[2] + padding[0] + padding[2];
        let grid_height = if props.box_sizing == BoxSizing::ContentBox && !collapse {
            table_min_height + edge_height
        } else {
            table_min_height.max(edge_height)
        };
        let (side, side_end) = layout_side_captions(side_captions, b.x, grid_x, grid_width, grid_y, containing_width, l, cb);
        cursor_y = (cursor_y + grid_height).max(side_end);
        for cap in &mut bottom {
            cursor_y += layout_horizontal_caption(cap, grid_x, cursor_y, grid_width, l, floats, cb);
        }
        b.height = cursor_y - b.y;
        let basis = [Some(b.width), resolve_table_height(props.height).map(|_| b.height)];
        for caption in top.iter_mut().chain(&mut bottom) {
            offset_table_caption(caption, basis, l);
        }
        b.children = top;
        b.children.extend(side);
        b.children.extend(bottom);
        if has_captions { b.table_grid_rect = Some([side_left, grid_y - b.y, grid_width, grid_height]); }
        return (b.y - y) + b.height + margin[2];
    }

    // pass 1: grid placement with colspan/rowspan -> (col, colspan, rowspan) per cell
    let mut placements: Vec<Vec<(usize, usize, usize)>> = Vec::with_capacity(nrows);
    let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); nrows];
    let mut ncols = 1usize;
    for group in &groups {
        let group_style = rows[group.start].table_row_group_style.clone();
        for r in group.clone() {
            let mut cursor = 0usize;
            let mut pl = Vec::new();
            let row_vertical_align = rows[r].props.table_vertical_align
                .or_else(|| group_style.as_ref()?.props.table_vertical_align);
            let row_horizontal_align = rows[r].props.html_align_hint
                .or_else(|| group_style.as_ref()?.props.html_align_hint);
            let row_props = rows[r].props.clone();
            for cell in &mut rows[r].children {
                cell.props.table_char_alignment = None;
                let (column_index, cs, rs) = table_grid_slot(
                    &mut occupied, r, group.end, &mut cursor, cell.colspan, cell.rowspan,
                );
                let column_vertical_align = || {
                    let column = b.table_columns.get(column_index)?;
                    column.column.as_ref().and_then(|style| style.props.table_vertical_align)
                        .or_else(|| column.group.as_ref().and_then(|style| style.props.table_vertical_align))
                };
                cell.props.vertical_align = cell.props.table_vertical_align
                    .or(row_vertical_align)
                    .or_else(column_vertical_align)
                    .or(props.table_vertical_align)
                    .unwrap_or(cell.props.vertical_align);
                let column = b.table_columns.get(column_index);
                let column_props = column.and_then(|column| column.column.as_ref().map(|style| &style.props));
                let column_group_props = column.and_then(|column| column.group.as_ref().map(|style| &style.props));
                let group_props = group_style.as_ref().map(|style| &style.props);
                let sources = [Some(&cell.props), column_props, column_group_props,
                    Some(&row_props), group_props, Some(&props)];
                let selected = sources.iter().flatten().find_map(|source| {
                    html_table_alignment(source).map(|alignment| (alignment, source.text_align_declared))
                });
                let char_alignment = matches!(selected, Some((HtmlTableAlignment::Character, false)))
                    && !cell.props.text_align_declared;
                if char_alignment {
                    let character = sources.iter().flatten().find_map(|source| source.html_char)
                        .unwrap_or(cell.props.html_default_char);
                    let offset = sources.iter().flatten().find_map(|source| source.html_charoff);
                    cell.props.table_char_alignment = Some(crate::box_tree::TableCharAlignment { character, offset });
                    let start = if cell.props.direction_rtl { TextAlign::Right } else { TextAlign::Left };
                    cell.props.text_align = start;
                    set_character_text_alignment(&mut cell.children, start);
                } else if let Some((HtmlTableAlignment::Text(alignment), _)) = selected {
                    let column_horizontal_align = column_props.and_then(|source| source.html_align_hint)
                        .or_else(|| column_group_props.and_then(|source| source.html_align_hint));
                    let table_fallback = props.html_align_hint
                        .filter(|_| row_horizontal_align.is_none() && !props.text_align_declared);
                    let text_override = column_horizontal_align.or(table_fallback)
                        .filter(|_| !cell.props.text_align_declared);
                    if let Some(text) = text_override {
                        cell.props.text_align = text;
                    }
                    align_table_descendants(&mut cell.children, alignment, text_override);
                }
                pl.push((column_index, cs, rs));
                ncols = ncols.max(column_index + cs);
            }
            placements.push(pl);
        }
    }

    // Resolve definite track limits before finding the grid extent. Keep
    // minimums separate from preferred widths in definite auto layout so
    // they can grow the table without making every track with a minimum fixed.
    let (column_widths, column_minimums): (Vec<_>, Vec<_>) = b.col_widths.iter().enumerate().map(|(index, &width)| {
        let Some(column) = b.table_columns.get(index) else { return (width, 0.0) };
        let width = if fixed { width } else { column.auto_width_fallback.unwrap_or(width) };
        let Some(style) = column.column.as_ref().or(column.group.as_ref()).map(|style| &style.props) else {
            return (width, 0.0);
        };
        let definite = |length: Option<Length>| length.filter(|value| *value != Length::Auto && !value.has_percent())
            .map(|value| l.resolve_len(&value, style, None).max(0.0));
        let minimum = definite(style.min_width).unwrap_or(0.0);
        if fixed {
            // Fixed percentage hints accept an authored percentage cap.
            // A length cap does not replace an explicit fixed track hint.
            let preferred = match (table_percentage(Some(width)), table_percentage(style.max_width)) {
                (Some(width), Some(cap)) => Length::Percent(width.min(cap)),
                _ => width,
            };
            return (preferred, minimum);
        }
        if specified.is_some() {
            let preferred = match (width, style.max_width) {
                (Length::Percent(width), Some(Length::Percent(maximum))) => Length::Percent(width.min(maximum)),
                (value, limit) => match (definite(Some(value)), definite(limit)) {
                    (Some(preferred), Some(maximum)) => Length::Px(preferred.min(maximum)),
                    _ => value,
                },
            };
            return (preferred, minimum);
        }
        if width.has_percent() || (style.min_width.is_none() && style.max_width.is_none()) {
            return (width, 0.0);
        }
        let maximum = definite(style.max_width).unwrap_or(f64::INFINITY);
        let preferred = if width == Length::Auto { 0.0 } else { l.resolve_len(&width, style, None).max(0.0) };
        let constrained = preferred.min(maximum).max(minimum);
        (if constrained > 0.0 { Length::Px(constrained) } else { Length::Auto }, 0.0)
    }).unzip();

    // Positive width hints can extend the grid beyond the originating
    // cells. A fixed table with a specified width also has space against
    // which to resolve an explicitly sized percentage column.
    for (index, (width, minimum)) in column_widths.iter().zip(&column_minimums).enumerate() {
        let style = b.table_columns.get(index).and_then(|column| {
            column.column.as_ref().or(column.group.as_ref())
        }).map_or(&props, |style| &style.props);
        let basis = if fixed { specified } else { None };
        if *minimum > 0.0 || (!width.has_percent() || basis.is_some())
            && l.resolve_len(width, style, basis) > 0.0
        {
            ncols = ncols.max(index + 1);
        }
    }

    // Resolve collapsed edges before measuring cell widths. Only winning
    // borders contribute to the cells' intrinsic sizes.
    let collapsed_grid = if collapse {
        let mut grid = CollapsedGrid::new(nrows, ncols, props.direction_rtl);
        let resolve = |width: &Length, style: &ResolvedProps| l.resolve_len(width, style, None);
        grid.offer(0..nrows, 0..ncols, BorderOrigin::Table, &props, resolve);
        let column_range = |start, end| {
            if props.direction_rtl { ncols - end..ncols - start } else { start..end }
        };
        visit_table_column_styles(&b.table_columns[..b.table_columns.len().min(ncols)], |range, origin, style| {
            grid.offer(0..nrows, column_range(range.start, range.end), origin, &style.props, resolve);
        });
        for (index, &start) in group_starts.iter().enumerate() {
            if let Some(group) = &rows[start].table_row_group_style {
                let end = group_starts.get(index + 1).copied().unwrap_or(nrows);
                grid.offer(start..end, 0..ncols, BorderOrigin::RowGroup, &group.props, resolve);
            }
        }
        for (r, (row, placement)) in rows.iter().zip(&placements).enumerate() {
            grid.offer(r..r + 1, 0..ncols, BorderOrigin::Row, &row.props, resolve);
            for (cell, &(col, cs, rs)) in row.children.iter().zip(placement) {
                grid.offer(r..r + rs, column_range(col, col + cs), BorderOrigin::Cell, &cell.props, resolve);
            }
        }
        for (r, placement) in placements.iter().enumerate() {
            for &(col, cs, rs) in placement {
                grid.suppress_interior(r..r + rs, column_range(col, col + cs));
            }
        }
        grid.apply_table(b);
        for (r, (row, placement)) in rows.iter_mut().zip(&placements).enumerate() {
            row.suppress_border_paint = true;
            for (cell, &(col, cs, rs)) in row.children.iter_mut().zip(placement) {
                grid.apply_cell(cell, r..r + rs, column_range(col, col + cs));
            }
        }
        Some(grid)
    } else {
        None
    };

    // Conflict resolution determines the used collapsed outer edges. Track
    // budgets must use those edges too, not the table's authored candidates.
    let border = if collapse {
        std::array::from_fn(|side| l.resolve_len(&b.props.border_width[side], &b.props, None))
    } else {
        border
    };
    let available_width = fit_content_width_limit(&props, Some(containing_width), l)
        .unwrap_or(containing_width);
    let avail = (available_width - margin[1] - margin[3] - padding[1] - padding[3]
        - border[1] - border[3] - side_left - side_right).max(0.0);

    // pass 2: column widths
    let spacing_total = (ncols + 1) as f64 * hs;
    let table_edges = spacing_total + padding[1] + padding[3] + border[1] + border[3];
    let caption_track_minimum = (caption_min - table_edges).max(0.0);
    let size_edges = if props.box_sizing == BoxSizing::BorderBox { table_edges } else { spacing_total };
    let mut cols: Vec<f64> = 'table_tracks: {
        if fixed {
            let width = specified.unwrap_or_else(|| {
                // A min-content table starts with no extra track space. At
                // fit-content, shrink the preferred width to the space left
                // after the table edges. Fixed length hints and the caption
                // floor still establish the minimum when space is tight.
                let tracks = if fixed_fit_content {
                    fixed_fit_content_preferred(ncols, hs, &props, &column_widths,
                        &column_minimums, &rows[0].children, &placements[0], l)
                        .min((avail - spacing_total).max(0.0))
                } else {
                    0.0
                };
                clamp(tracks + size_edges)
            });
            let col_space = (width - size_edges).max(caption_track_minimum);
            let axis = if fixed_fit_content { FixedTrackAxis::HorizontalFitContent } else { FixedTrackAxis::Horizontal };
            break 'table_tracks fixed_table_tracks(ncols, col_space, hs, &props, &column_widths,
                &column_minimums, rows[0].children.iter().zip(&placements[0]), axis, l);
        }
        // Automatic layout uses column hints and the cells' intrinsic widths.
        let mut minw = vec![0.0f64; ncols];
        for (minimum, &column_minimum) in minw.iter_mut().zip(&column_minimums) {
            *minimum = column_minimum;
        }
        let mut pref = minw.clone();
        let mut constrained = vec![false; ncols];
        let mut auto_tracks = vec![AutoTableTrack::default(); ncols];
        for ((constrained, track), &width) in constrained.iter_mut().zip(&mut auto_tracks).zip(&column_widths) {
            *constrained = width != Length::Auto && !width.has_percent();
            track.percentage = table_percentage_hint(Some(width), None);
            if *constrained {
                track.length_preferred = l.resolve_len(&width, &props, None).max(0.0);
            }
        }
        let mut spanning_cells = Vec::new();
        for (row, placement) in rows.iter().zip(&placements) {
            for (cell, &(col, span, _)) in row.children.iter().zip(placement) {
                auto_tracks[col].has_origin = true;
                if span != 1 {
                    spanning_cells.push((span, col, cell));
                    continue;
                }
                let maximum = max_content_width(cell, l);
                let definite = fixed_width(&cell.props).is_some();
                constrained[col] |= definite;
                auto_tracks[col].percentage = auto_tracks[col].percentage
                    .max(table_percentage_hint(cell.props.width, cell.props.max_width));
                // A definite content width contributes the cell's outer width,
                // including padding and any resolved border edges.
                let maximum = if definite && cell.props.box_sizing == BoxSizing::ContentBox {
                    maximum + inline_padding_and_border(&cell.props, l)
                } else {
                    maximum
                };
                // The track must fit the cell's min-content width and
                // any definite minimum, including its content-box edges.
                let declared_minimum = cell.props.min_width
                    .filter(|width| *width != Length::Auto && !width.has_percent())
                    .map_or(0.0, |width| {
                        let width = l.resolve_len(&width, &cell.props, None);
                        let edges = inline_padding_and_border(&cell.props, l);
                        if cell.props.box_sizing == BoxSizing::BorderBox {
                            width.max(edges)
                        } else {
                            width + edges
                        }
                    });
                let [fit_min, fit_max] = fit_content_width_bounds(cell, None, l, true);
                let minimum = min_content_width(cell, l).max(declared_minimum).max(fit_min.unwrap_or(0.0));
                let maximum = maximum.min(fit_max.unwrap_or(f64::INFINITY)).max(minimum);
                pref[col] = pref[col].max(maximum);
                minw[col] = minw[col].max(minimum);
            }
        }
        let mut available_percent = 1.0_f64;
        for track in &mut auto_tracks {
            track.percentage = track.percentage.min(available_percent);
            available_percent -= track.percentage;
        }
        let percentage_sizing = available_percent < 1.0;
        if percentage_sizing {
            for (preferred, track) in pref.iter_mut().zip(&auto_tracks) {
                *preferred = preferred.max(track.length_preferred);
            }
        }
        // Character-aligned cells share an axis: the widest prefix and the
        // widest suffix may belong to different cells. Measure complete lines
        // at max-content width using the same shaping as final layout.
        let mut char_before = vec![0.0_f64; ncols];
        let mut char_after = vec![0.0_f64; ncols];
        let mut char_offset_width = vec![0.0_f64; ncols];
        let mut char_unbreakable = vec![true; ncols];
        // Each span imposes a minimum on the sum of its tracks, rather than
        // forcing the entire suffix into its first track.
        let mut char_spans: Vec<(usize, usize, f64, Option<f64>, bool)> = Vec::new();
        for (row, placement) in rows.iter().zip(&placements) {
            if row.props.visibility == Visibility::Collapse || row.table_row_group_style.as_ref()
                .is_some_and(|style| style.props.visibility == Visibility::Collapse) { continue; }
            for (cell, &(col, span, _)) in row.children.iter().zip(placement) {
                let Some(alignment) = cell.props.table_char_alignment else { continue };
                if alignment.offset.is_some_and(|offset| offset.has_percent())
                    || character_probe_has_nested_table(cell) { continue; }
                let max = max_content_width(cell, l).max(1.0);
                let unbreakable = min_content_width(cell, l) + 0.01 >= max;
                char_unbreakable[col] &= unbreakable;
                let mut probe = cell.clone();
                let mut context = l.with_containing_height(None);
                context.inside_table_cell = true;
                layout_cell_content(&mut probe, 0.0, 0.0, max, &context, cb);
                let rtl = cell.props.direction_rtl;
                let axis_rtl = if alignment.offset.is_some() { rtl } else { props.direction_rtl };
                let [start_inset, end_inset] = character_cell_insets(cell, None, axis_rtl, l);
                let offset = alignment.offset.map(|offset| {
                    start_inset + l.resolve_len(&offset, &cell.props, None).max(0.0)
                });
                for child in &probe.children {
                    character_lines(child, &mut |line| {
                        let Some(marker) = character_line_marker(line, alignment.character, rtl, l) else { return };
                        let mut left = f64::INFINITY;
                        let mut right = f64::NEG_INFINITY;
                        for run in &line.children {
                            if run.kind == BoxKind::TextRun && !run.text.is_empty() {
                                left = left.min(run.x);
                                right = right.max(run.x + run.width);
                            }
                        }
                        if left.is_finite() && right.is_finite() {
                            let (before, after) = if axis_rtl { (right - marker, marker - left) }
                                else { (marker - left, right - marker) };
                            let before = before.max(0.0) + start_inset;
                            let after = after.max(0.0) + end_inset;
                            if offset.is_none() {
                                char_before[col] = char_before[col].max(before);
                            }
                            if span > 1 {
                                char_spans.push((col, span, after, offset, unbreakable));
                            } else if let Some(offset) = offset {
                                char_offset_width[col] = char_offset_width[col].max(offset + after);
                            } else {
                                char_after[col] = char_after[col].max(after);
                            }
                        }
                    });
                }
            }
        }
        for col in 0..ncols {
            let required = (char_before[col] + char_after[col]).max(char_offset_width[col]);
            pref[col] = pref[col].max(required);
            if char_unbreakable[col] { minw[col] = minw[col].max(required); }
        }
        // Satisfy shorter spans first. Their constraints may also satisfy a
        // longer span, so only distribute the remaining deficit to its tracks.
        let has_char_spans = !char_spans.is_empty();
        char_spans.sort_by_key(|&(_, span, _, _, _)| span);
        for (col, span, after, offset, unbreakable) in char_spans {
            let before = offset.unwrap_or(char_before[col]);
            let required = (before + after - (span - 1) as f64 * hs).max(0.0);
            let tracks = &mut pref[col..col + span];
            let extra = (required - tracks.iter().sum::<f64>()).max(0.0) / span as f64;
            for width in tracks { *width += extra; }
            if unbreakable && (offset.is_some() || char_unbreakable[col]) {
                let tracks = &mut minw[col..col + span];
                let extra = (required - tracks.iter().sum::<f64>()).max(0.0) / span as f64;
                for width in tracks { *width += extra; }
            }
        }
        // Overlapping constraints can distribute their minimum and preferred
        // deficits differently; a track's preferred size must still contain
        // its computed minimum.
        if has_char_spans {
            for (preferred, minimum) in pref.iter_mut().zip(&minw) {
                *preferred = preferred.max(*minimum);
            }
        }
        if specified.is_none() {
            for ((preferred, minimum), &width) in pref.iter_mut().zip(&mut minw).zip(&column_widths) {
                if width != Length::Auto && !width.has_percent() {
                    let width = l.resolve_len(&width, &props, None);
                    *preferred = preferred.max(width);
                    *minimum = minimum.max(width);
                }
            }
        }
        // A spanning cell contributes its outer intrinsic widths to the
        // combined tracks, including the gutters within its own span.
        spanning_cells.sort_by_key(|&(span, _, _)| span);
        for (span, col, cell) in spanning_cells {
            let margins: f64 = [1, 3].into_iter()
                .map(|side| l.resolve_len(&cell.props.margin[side], &cell.props, None)).sum();
            let minimum = outer_min_content_width(cell, l) - margins;
            let preferred = (outer_max_content_width(cell, l) - margins).max(minimum);
            let range = col..col + span;
            let constrained = &constrained[range.clone()];
            grow_table_column_minimums(&mut minw[range.clone()], &pref[range.clone()], constrained, minimum, hs);
            grow_table_column_span(&mut pref[range.clone()], constrained, preferred, hs);
            for (preferred, &minimum) in pref[range.clone()].iter_mut().zip(&minw[range]) {
                *preferred = preferred.max(minimum);
            }
        }
        let preferred = if percentage_sizing && intrinsic_width.is_none() {
            percentage_table_preferred_width(auto_tracks.iter().zip(&pref)
                .map(|(track, &width)| (track.percentage, width, width)))
        } else {
            pref.iter().sum()
        };
        let minimum: f64 = minw.iter().sum();
        let available = (avail - spacing_total).max(0.0);
        let tracks = match intrinsic_width {
            Some(MinContent) => minimum,
            Some(MaxContent) => preferred,
            Some(FitContent) | None => preferred.min(available),
        };
        let width = specified.unwrap_or_else(|| {
            clamp(tracks + size_edges)
        });
        let col_space = (width - size_edges).max(minimum).max(caption_track_minimum);
        if percentage_sizing {
            break 'table_tracks percentage_table_used_tracks(&auto_tracks, &minw, &pref, &constrained, col_space);
        }
        let mut col_w = vec![None; ncols];
        for (index, (track, &width)) in col_w.iter_mut().zip(&column_widths).enumerate() {
            if width != Length::Auto {
                let mut used = l.resolve_len(&width, &props, Some(col_space)).min(col_space);
                used = used.max(minw[index]);
                *track = Some(used);
            }
        }
        // In a definite-width auto table, single-column length hints are
        // constraints before the remaining space is given to auto columns.
        // Preserve the existing intrinsic fallback when they cannot fit.
        if specified.is_some() {
            let mut cell_hints = vec![None::<f64>; ncols];
            for (row, placement) in rows.iter().zip(&placements) {
                for (cell, &(col, span, _)) in row.children.iter().zip(placement) {
                    if span != 1 || col_w[col].is_some() { continue; }
                    let Some(width) = cell.props.width.filter(|width| *width != Length::Auto && !width.has_percent()) else { continue };
                    let mut used = l.resolve_len(&width, &cell.props, Some(col_space)).max(0.0);
                    if cell.props.box_sizing != BoxSizing::BorderBox {
                        used += horizontal_edges(cell, Some(col_space), l);
                    }
                    used = used.max(minw[col]);
                    cell_hints[col] = Some(cell_hints[col].unwrap_or(0.0).max(used));
                }
            }
            let has_auto = (0..ncols).any(|col| col_w[col].is_none() && cell_hints[col].is_none());
            let required: f64 = (0..ncols).map(|col| {
                col_w[col].or(cell_hints[col]).unwrap_or(minw[col])
            }).sum();
            if has_auto && required <= col_space {
                for (track, hint) in col_w.iter_mut().zip(cell_hints) {
                    if track.is_none() { *track = hint; }
                }
            }
        }
        let mut cols = vec![0.0f64; ncols];
        let free: Vec<usize> = (0..ncols).filter(|&c| col_w[c].is_none()).collect();
        let fixed_sum: f64 = (0..ncols).filter(|&c| col_w[c].is_some()).map(|c| col_w[c].unwrap()).sum();
        let remaining = (col_space - fixed_sum).max(0.0);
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
        cols
    };

    // Width hints and cell spans are resolved in logical column order.
    // From here on, grid indices describe physical edges from left to right.
    if props.direction_rtl {
        cols.reverse();
        for (column, span, _) in placements.iter_mut().flatten() {
            *column = ncols - *column - *span;
        }
    }

    // table box geometry, now that borders are resolved (collapse may have
    // rewritten them): width, and x with align="center" (margin auto) applied
    let border = [
        l.resolve_len(&b.props.border_width[0], &b.props, None),
        l.resolve_len(&b.props.border_width[1], &b.props, None),
        l.resolve_len(&b.props.border_width[2], &b.props, None),
        l.resolve_len(&b.props.border_width[3], &b.props, None),
    ];
    let collapsed_columns = (0..ncols).map(|col| {
        let logical = if props.direction_rtl { ncols - col - 1 } else { col };
        b.table_columns.get(logical).is_some_and(|track| {
            [&track.column, &track.group].into_iter().flatten()
                .any(|part| part.props.visibility == Visibility::Collapse)
        })
    }).collect();
    let column_tracks = TableTracks::new(&cols, collapsed_columns, hs);
    let table_inner_w = column_tracks.end + column_tracks.leading_spacing();
    let grid_width = table_inner_w + padding[1] + padding[3] + border[1] + border[3];
    b.width = grid_width + side_left + side_right;
    b.x = x + margin[3];
    if matches!(props.margin[1], Length::Auto) && matches!(props.margin[3], Length::Auto) {
        b.x = x + ((containing_width - b.width) / 2.0).max(0.0);
    } else if !side_captions.is_empty() && props.margin[3] == Length::Auto {
        b.x = x + (containing_width - b.width - margin[1]).max(0.0);
    }
    let grid_x = b.x + side_left;

    // pass 4: lay out each cell at its final column width (at y=0), measure
    let content_x = grid_x + border[3] + padding[3] + column_tracks.leading_spacing();
    let cell_w_of = |col: usize, cs: usize| -> f64 {
        cols[col..(col + cs).min(ncols)].iter().sum::<f64>() + (cs.saturating_sub(1)) as f64 * hs
    };
    let cell_x_of = |col: usize| -> f64 { content_x + cols[..col].iter().sum::<f64>() + col as f64 * hs };
    let mut cell_baselines = Vec::with_capacity(nrows);
    let mut row_baselines = Vec::with_capacity(nrows);
    let table_height_specified = props.height.is_some_and(|height| height != Length::Auto);
    let table_height_definite = resolve_table_height(props.height).is_some();
    let resolves_cell_percentages = |cell: &BoxNode| {
        // An unresolvable table percentage does not make an
        // anonymous cell's block-size definite.
        table_height_definite || (table_height_specified && cell.element.is_some())
            || table_height_value(cell.props.height, &cell.props, None, l).is_some()
    };
    let mut intrinsic_context = l.with_containing_height(None);
    intrinsic_context.inside_table_cell = true;
    for (row, placement) in rows.iter_mut().zip(&placements) {
        let mut baselines = Vec::with_capacity(placement.len());
        for (cell, &(col, cs, _)) in row.children.iter_mut().zip(placement) {
            let cw = cell_w_of(col, cs);
            if let Some(content) = &cell.table_part_source_content {
                cell.children = content.to_vec();
            } else if cell.children.iter().any(has_percentage_height)
                || (resolves_cell_percentages(cell)
                    && cell.children.iter().any(has_relative_percentage_block_inset))
            {
                cell.table_part_source_content = Some(cell.children.clone().into());
            }
            // A scroll container whose percentage depends on the cell must
            // contribute its minimum rather than its overflowing content.
            // The final pass uses the original heights against the used cell.
            if cell.table_part_source_content.is_some() && resolves_cell_percentages(cell) {
                measure_table_cell_child_heights(&mut cell.children);
            }
            layout_cell_content(cell, cell_x_of(col), 0.0, cw, &intrinsic_context, cb);
            let baseline = if cell.props.align_content == AlignContent::Baseline
                || (cell.props.align_content == AlignContent::Normal && cell.props.vertical_align == VAlign::Baseline)
            {
                let baseline = first_in_flow_baseline(cell, l).map(|baseline| baseline - cell.y);
                baseline.or_else(|| {
                    cell.children.iter().any(|child| {
                        child.props.float == FloatSide::None
                            && !matches!(child.props.position, Position::Absolute | Position::Fixed)
                    }).then(|| cell.height
                        - l.resolve_len(&cell.props.padding[2], &cell.props, Some(cell.width))
                        - l.resolve_len(&cell.props.border_width[2], &cell.props, None))
                })
            } else {
                None
            };
            baselines.push(baseline);
        }
        row_baselines.push(baselines.iter().flatten().copied().fold(0.0, f64::max));
        cell_baselines.push(baselines);
    }
    let baseline_offset = |row: usize, cell: usize| {
        cell_baselines[row][cell].map_or(0.0, |baseline| (row_baselines[row] - baseline).max(0.0))
    };

    // Spacing occupies the content box. Padding and resolved outer borders
    // reduce the row budget only when the table height sizes the border box.
    let grid_spacing = vs * (nrows + 1) as f64;
    let border_box_edges = if props.box_sizing == BoxSizing::BorderBox {
        border[0] + border[2] + padding[0] + padding[2]
    } else {
        0.0
    };
    let row_budget = (table_min_height - grid_spacing - border_box_edges).max(0.0);
    let definite_height = resolve_table_height(props.height).map(|_| row_budget);
    let measure_rows = |percentage_base| {
        let mut heights: Vec<_> = rows.iter().map(|row| {
            table_height_value(row.props.height, &row.props, percentage_base, l).unwrap_or(0.0)
        }).collect();
        let mut spans = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            for (i, cell) in row.children.iter().enumerate() {
                let (_, _, rs) = placements[r][i];
                let extra = cell_vertical_edges(cell, l);
                let height = |value| table_height_value(value, &cell.props, percentage_base, l)
                    .map(|h| match cell.props.box_sizing {
                        crate::box_tree::BoxSizing::BorderBox => h.max(extra),
                        _ => h + extra,
                    });
                let mut specified = height(cell.props.height).unwrap_or(0.0);
                if let Some(maximum) = height(cell.props.max_height) {
                    specified = specified.min(maximum);
                }
                specified = specified.max(height(cell.props.min_height).unwrap_or(0.0));
                let minimum = specified.max(cell.height + baseline_offset(r, i));
                if rs == 1 {
                    heights[r] = heights[r].max(minimum);
                } else {
                    spans.push((r, rs, minimum));
                }
            }
        }
        for (start, span, minimum) in spans {
            // In the interoperable unconstrained case, grow nonempty rows
            // proportionally to their existing measures. Keep the existing
            // fallback for empty or constrained rows, whose distribution is
            // more involved and differs among engines.
            let constrained = |props: &ResolvedProps| {
                [props.height, props.min_height, props.max_height].into_iter()
                    .any(|value| table_height_value(value, props, percentage_base, l).is_some())
            };
            let group_constrained = groups.iter().find(|group| group.contains(&start))
                .and_then(|group| rows[group.start].table_row_group_style.as_ref())
                .is_some_and(|group| constrained(&group.props));
            let simple = !group_constrained && (start..start + span).all(|r| {
                heights[r] > 0.0 && !constrained(&rows[r].props)
                    && rows[r].children.iter().zip(&placements[r]).all(|(cell, &(_, _, rs))| {
                        rs > 1 || !constrained(&cell.props)
                    })
            });
            let covered = &mut heights[start..start + span];
            if simple {
                grow_table_span(covered, minimum, vs, EmptySpanTracks::Even);
            } else {
                let total = covered.iter().sum::<f64>();
                let spanned = total + vs * (span - 1) as f64;
                let extra = (minimum - spanned).max(0.0);
                for height in covered { *height += extra / span as f64; }
            }
        }
        for group in &groups {
            let Some(style) = &rows[group.start].table_row_group_style else { continue };
            let Some(minimum) = table_height_value(style.props.height, &style.props, percentage_base, l) else { continue };
            let current = heights[group.clone()].iter().sum::<f64>() + vs * (group.len() - 1) as f64;
            if current < minimum {
                let extra = (minimum - current) / group.len() as f64;
                for height in &mut heights[group.clone()] {
                    *height += extra;
                }
            }
        }
        heights
    };
    let mut row_h = measure_rows(None);
    let base_total = row_h.iter().sum::<f64>();
    if let Some(base) = definite_height {
        let reference = measure_rows(Some(base));
        let growth = reference.iter().zip(&row_h).map(|(target, old)| (target - old).max(0.0)).sum::<f64>();
        if growth > 0.0 {
            let fraction = ((row_budget - base_total) / growth).clamp(0.0, 1.0);
            for (old, target) in row_h.iter_mut().zip(reference) {
                *old += (target - *old).max(0.0) * fraction;
            }
        }
    }
    let extra = row_budget - row_h.iter().sum::<f64>();
    if extra > 0.0 {
        let has_height = |props: &ResolvedProps| {
            table_height_value(props.height, props, definite_height, l).is_some()
        };
        let auto_rows: Vec<_> = groups.iter()
            .filter(|group| !rows[group.start].table_row_group_style.as_ref().is_some_and(|group| has_height(&group.props)))
            .flat_map(|group| group.clone())
            .filter(|&index| {
                let row = &rows[index];
                !has_height(&row.props) && !row.children.iter().any(|cell| has_height(&cell.props))
            })
            .collect();
        if auto_rows.is_empty() {
            // Weight the extra space by the existing row heights when every
            // row has a height. Empty rows split it equally if all are empty.
            let total = row_budget - extra;
            for height in &mut row_h {
                let share = if total > 0.0 { *height / total } else { 1.0 / nrows as f64 };
                *height += extra * share;
            }
        } else {
            let share = extra / auto_rows.len() as f64;
            for index in auto_rows {
                row_h[index] += share;
            }
        }
    }
    let mut collapsed_rows = vec![false; nrows];
    for group in &groups {
        let group_collapsed = rows[group.start].table_row_group_style.as_ref()
            .is_some_and(|style| style.props.visibility == Visibility::Collapse);
        for index in group.clone() {
            collapsed_rows[index] = group_collapsed || rows[index].props.visibility == Visibility::Collapse;
        }
    }
    let row_tracks = TableTracks::new(&row_h, collapsed_rows, vs);
    // pass 5: final positions — captions above/below, rows top-to-bottom, and
    // each cell stretched over its spanned rows with `vertical-align`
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
    let content_x = grid_x + border[3] + padding[3] + column_tracks.leading_spacing();
    // Captions above and below use the grid width; side captions share its row.
    let has_captions = !captions.is_empty() || !side_captions.is_empty();
    let mut cap_top: Vec<BoxNode> = Vec::new();
    let mut cap_bottom: Vec<BoxNode> = Vec::new();
    let mut cursor_y = b.y;
    for cap in captions {
        let mut cap = cap;
        if cap.props.caption_side == CaptionSide::Bottom {
            cap_bottom.push(cap);
        } else {
            let h = layout_horizontal_caption(&mut cap, grid_x, cursor_y, grid_width, l, floats, cb);
            cursor_y += h;
            cap_top.push(cap);
        }
    }
    let grid_y = cursor_y;
    let content_y = grid_y + border[0] + padding[0] + row_tracks.leading_spacing();
    for r in 0..nrows {
        let row_y = content_y + row_tracks.offsets[r];
        for (i, cell) in rows[r].children.iter_mut().enumerate() {
            let (col, cs, rs) = placements[r][i];
            let cx = content_x + column_tracks.offsets[col];
            let end = (r + rs).min(nrows);
            let spanned = row_h[r..end].iter().sum::<f64>() + vs * (end - r - 1) as f64;
            let row_range = r..end;
            let col_range = col..col + cs;
            let removed_rows = &row_tracks.removed[row_range.clone()];
            let removed_columns = &column_tracks.removed[col_range.clone()];
            cell.table_cell_fully_collapsed = removed_rows.iter().all(|removed| *removed)
                || removed_columns.iter().all(|removed| *removed);
            cell.table_cell_clip = removed_rows.iter().chain(removed_columns).any(|removed| *removed);
            if resolves_cell_percentages(cell) {
                if let Some(children) = &cell.table_part_source_content {
                    let height = (spanned - cell_vertical_edges(cell, l)).max(0.0);
                    let final_context = intrinsic_context.with_containing_height(Some(height));
                    cell.children = children.to_vec();
                    layout_cell_content(cell, cx, row_y, cell.width, &final_context, cb);
                }
            }
            // The spanned row height is the alignment container. Explicit
            // align-content takes precedence over the legacy vertical-align.
            let free = spanned - cell.height;
            let dy = match cell.props.align_content {
                AlignContent::Normal => match cell.props.vertical_align {
                    VAlign::Top => 0.0,
                    VAlign::Baseline | VAlign::Sub | VAlign::Super | VAlign::TextTop | VAlign::BaselineMiddle => baseline_offset(r, i),
                    VAlign::Middle => free.max(0.0) / 2.0,
                    VAlign::Bottom => free.max(0.0),
                },
                AlignContent::Baseline => baseline_offset(r, i),
                _ => block_content_offset(&cell.props, free),
            };
            translate(cell, cx - cell.x, row_y - cell.y);
            if dy != 0.0 {
                for child in &mut cell.children {
                    if !matches!(child.props.position, Position::Absolute | Position::Fixed) {
                        translate(child, 0.0, dy);
                    }
                }
            }
            let visible_width = column_tracks.extent(col_range);
            if props.direction_rtl && removed_columns.iter().any(|removed| *removed) {
                for child in &mut cell.children {
                    translate(child, visible_width - cell.width, 0.0);
                }
            }
            cell.width = visible_width;
            cell.height = row_tracks.extent(row_range);
        }
        rows[r].x = content_x;
        rows[r].y = row_y;
        rows[r].width = table_inner_w;
        rows[r].height = row_tracks.sizes[r];
        // Only cells and the table itself paint borders in separate mode;
        // collapsed row borders are painted by the resolved grid instead.
        rows[r].suppress_border_paint = true;
    }
    align_table_characters(&mut rows, &placements, ncols, props.direction_rtl, l);
    if let Some(grid) = collapsed_grid {
        b.collapsed_borders = grid.paint_compacted_segments(
            (&column_tracks.sizes, &column_tracks.removed),
            (&row_tracks.sizes, &row_tracks.removed),
            [content_x - b.x, content_y - b.y],
        );
    }
    // bottom captions below the grid
    let grid_bottom = content_y + row_tracks.end + padding[2] + border[2];
    let (side, side_end) = layout_side_captions(side_captions, b.x, grid_x, grid_width, grid_y, containing_width, l, cb);
    let mut cap_end = grid_bottom.max(side_end);
    for cap in &mut cap_bottom {
        let h = layout_horizontal_caption(cap, grid_x, cap_end, grid_width, l, floats, cb);
        cap_end += h;
    }
    b.table_cell_backgrounds = table_cell_backgrounds(
        b, &mut rows, &placements, &column_tracks, &row_tracks, content_x,
    );
    b.table_group_outlines = table_group_outlines(&rows, &groups, |group| {
        if row_tracks.removed[group.clone()].iter().all(|&removed| removed)
            || column_tracks.removed.iter().all(|&removed| removed)
        {
            return None;
        }
        Some([
            content_x - b.x, rows[group.start].y - b.y,
            column_tracks.extent(0..ncols), row_tracks.extent(group.clone()),
        ])
    });
    b.height = cap_end - b.y;
    let basis = [Some(b.width), table_height_definite.then_some(b.height)];
    for caption in cap_top.iter_mut().chain(&mut cap_bottom) {
        offset_table_caption(caption, basis, l);
    }
    b.children = cap_top;
    b.children.extend(rows);
    b.children.extend(side);
    b.children.extend(cap_bottom);
    if has_captions { b.table_grid_rect = Some([side_left, grid_y - b.y, grid_width, grid_bottom - grid_y]); }
    (b.y - y) + b.height + margin[2]
}

fn vertical_cell_baseline_alignment(cell: &BoxNode) -> bool {
    cell.props.align_content == AlignContent::Baseline
        || (cell.props.align_content == AlignContent::Normal
            && cell.props.table_vertical_align == Some(VAlign::Baseline))
}

/// Intrinsic sizes of an empty cell or a single unstyled empty block.
fn vertical_simple_intrinsic(cell: &BoxNode) -> Option<[f64; 2]> {
    let child = match cell.children.as_slice() {
        [] => return Some([0.0, 0.0]),
        [child] => child,
        _ => return None,
    };
    let p = &child.props;
    let zero = |lengths: &[Length]| lengths.iter().all(|v| *v == Length::Px(0.0));
    if (cell.props.vertical_align != VAlign::Middle && cell.element.is_some()
        && !vertical_cell_baseline_alignment(cell))
        || child.kind != BoxKind::Block || p.display != Display::Block
        || child.outside_marker.is_some() || !child.children.is_empty()
        || p.position != Position::Static || p.float != FloatSide::None
        || !p.transform.is_empty() || p.min_width.is_some() || p.max_width.is_some()
        || p.min_height.is_some() || p.max_height.is_some()
        || !zero(&p.margin) || !zero(&p.padding) || !zero(&p.border_width)
    { return None; }
    // An empty block contributes zero intrinsic size in an automatic
    // dimension, even though its used inline size may later fill the cell.
    let intrinsic = |length| match length {
        Some(Length::Px(value)) => Some(value.max(0.0)),
        None | Some(Length::Auto) => Some(0.0),
        _ => None,
    };
    Some([intrinsic(p.width)?, intrinsic(p.height)?])
}

#[derive(Clone, Copy)]
struct VerticalIntrinsic {
    size: [f64; 2],
    content: VerticalCellContent,
}

#[derive(Clone, Copy)]
enum VerticalCellContent {
    Block,
    Image(NodeId),
    Inline { min_inline: f64, first_baseline: f64 },
    BlockFlow { min_inline: f64, first_baseline: Option<f64> },
}

impl VerticalIntrinsic {
    fn needs_vertical_layout(self) -> bool {
        matches!(self.content, VerticalCellContent::Inline { .. } | VerticalCellContent::BlockFlow { .. })
    }
}

fn supports_parallel_vertical_block(child: &BoxNode, mode: WritingMode) -> bool {
    let p = &child.props;
    let simple = |length: Option<Length>| {
        length.is_none_or(|length| matches!(length, Length::Px(_) | Length::Auto))
    };
    child.kind == BoxKind::Block && p.display == Display::Block
        && child.fieldset.is_none() && child.outside_marker.is_none()
        && p.writing_mode == mode
        && p.position == Position::Static && p.float == FloatSide::None && p.clear == ClearSide::None
        && p.transform.is_empty() && p.aspect_ratio.is_none() && p.intrinsic_width.is_none()
        && [p.width, p.height, p.min_width, p.max_width, p.min_height, p.max_height].into_iter().all(simple)
        && !p.margin.iter().chain(&p.padding).chain(&p.border_width).any(Length::has_percent)
        && supports_vertical_inline(p)
}

/// Definite content dimensions and eligibility for the vertical atomic path.
fn vertical_atomic_dimensions(p: &ResolvedProps) -> Option<[f64; 2]> {
    let pixel_or_auto = |size: Option<Length>| match size {
        None | Some(Length::Auto) => Some(0.0),
        Some(Length::Px(px)) => Some(px.max(0.0)),
        _ => None,
    };
    let content_width = pixel_or_auto(p.width)?;
    let content_height = pixel_or_auto(p.height)?;
    if p.position != Position::Static || p.float != FloatSide::None || !p.transform.is_empty()
        || p.vertical_align != VAlign::Baseline
        || p.min_width.is_some() || p.max_width.is_some() || p.min_height.is_some() || p.max_height.is_some()
        || p.margin.iter().any(|margin| !matches!(margin, Length::Px(0.0) | Length::Auto))
        || p.padding.iter().chain(&p.border_width).any(|edge| !matches!(edge, Length::Px(_)))
        || !p.bidi_overrides.is_empty()
    {
        return None;
    }
    Some([content_width, content_height])
}

fn is_vertical_ruby_atom(node: &BoxNode) -> bool {
    node.kind == BoxKind::InlineBlock && (node.ruby_base_row.is_some() || node.ruby_inter_character)
        && node.props.display == Display::InlineBlock && node.props.writing_mode.is_vertical()
}

/// Physical border-box dimensions for supported atoms in vertical lines.
fn vertical_atomic_size(node: &BoxNode, l: &Layout) -> Option<[f64; 2]> {
    let p = &node.props;
    let [content_width, content_height] = vertical_atomic_dimensions(p)?;
    match node.kind {
        BoxKind::Replaced if p.is_html_image && p.display == Display::Inline && node.children.is_empty()
            && node.natural_size.is_some_and(|(width, height)| width > 0.0 && height > 0.0) =>
        {
            let (width, height) = replaced_size_with_width_base(node, l, None);
            let [top, right, bottom, left] = crate::box_tree::replaced_box_insets(p, None, l.root_font_size);
            Some([width + left + right, height + top + bottom])
        }
        BoxKind::InlineBlock if p.display == Display::InlineBlock && !node.button
            && node.outside_marker.is_none() && node.ruby_base_row.is_none() && !p.marquee_viewport
            && p.aspect_ratio.is_none() && p.intrinsic_width.is_none() => {
            if !node.children.is_empty() {
                if p.writing_mode.is_vertical() {
                    let mut context = l.with_containing_height(None);
                    context.inside_table_cell = false;
                    context.containing_width = None;
                    if !vertical_block::supported(node, &context) {
                        return None;
                    }
                    let trial = context.measure_trial(node, l.viewport_width.get(), (0.0, 0.0, 0.0, 0.0), None);
                    return Some([trial.width, trial.height]);
                }
                if !matches!(p.width, Some(Length::Px(_))) || !matches!(p.height, Some(Length::Px(_))) {
                    return None;
                }
            }
            let insets = |sides: [usize; 2]| sides.into_iter()
                .map(|side| l.resolve_len(&p.padding[side], p, None) + l.resolve_len(&p.border_width[side], p, None))
                .sum::<f64>();
            let width_insets = insets([1, 3]);
            let height_insets = insets([0, 2]);
            Some(if p.box_sizing == BoxSizing::BorderBox {
                [content_width.max(width_insets), content_height.max(height_insets)]
            } else {
                [content_width + width_insets, content_height + height_insets]
            })
        }
        _ => None,
    }
}

fn vertical_ruby_edges(row: &BoxNode, l: &Layout) -> ([f64; 4], [f64; 4]) {
    let p = &row.props;
    let basis = l.containing_width.or(Some(l.viewport_width.get()));
    let margin = p.margin.map(|length| l.resolve_len(&length, p, basis));
    let inset = std::array::from_fn(|side| {
        l.resolve_len(&p.padding[side], p, basis) + l.resolve_len(&p.border_width[side], p, None)
    });
    (margin, inset)
}

fn vertical_ruby_inline_extent(ruby: &BoxNode, l: &Layout) -> f64 {
    ruby.ruby_source_rows.as_deref().unwrap_or(&ruby.children)
        .iter()
        .map(|row| {
            let (margin, inset) = vertical_ruby_edges(row, l);
            measure_inline_width_on_axis(&row.children, l, false, true)
                + margin[0] + margin[2] + inset[0] + inset[2]
        })
        .fold(0.0, f64::max)
}

/// Lay out the generated rows of a vertical Ruby inline atom. Ruby rows are
/// independent vertical inline formatting contexts; measuring them as generic
/// block children loses their inline-axis height and can collapse the atom.
fn vertical_ruby_layout(
    ruby: &mut BoxNode, l: &Layout, cb: Cb,
) -> Option<[f64; 2]> {
    if (ruby.ruby_base_row.is_none() && !ruby.ruby_inter_character)
        || !ruby.props.writing_mode.is_vertical()
    {
        return None;
    }
    let mode = ruby.props.writing_mode;
    let source_rows = ruby.ruby_source_rows.as_deref().unwrap_or(&ruby.children);
    let inline = vertical_ruby_inline_extent(ruby, l);
    let mut rows = Vec::with_capacity(source_rows.len());
    let mut block_extent = 0.0;
    for mut row in source_rows.iter().cloned() {
        let (margin, inset) = vertical_ruby_edges(&row, l);
        let row_inline = (inline - margin[0] - margin[2] - inset[0] - inset[2]).max(0.0);
        let props = row.props.clone();
        let (row_block, _) = measure_vertical_inline(&mut row, &props, row_inline, l, cb);
        place_vertical_inline_lines(
            &mut row, mode, [inset[3], margin[0] + inset[0]], row_inline, row_block,
        );
        row.width = row_block + inset[1] + inset[3];
        row.height = row_inline + inset[0] + inset[2];
        row.x = margin[3];
        row.y = margin[0];
        block_extent += margin[1] + row.width + margin[3];
        rows.push(row);
    }
    let block_extent = block_extent.max(0.0);
    let mut cursor = 0.0;
    for row in &mut rows {
        let (margin, _) = vertical_ruby_edges(row, l);
        let row_x = if mode.block_reversed() {
            block_extent - cursor - margin[1] - row.width
        } else {
            cursor + margin[3]
        };
        translate(row, row_x - row.x, 0.0);
        cursor += margin[3] + row.width + margin[1];
    }
    ruby.children = rows;
    ruby.x = 0.0;
    ruby.y = 0.0;
    ruby.width = block_extent;
    ruby.height = inline;
    Some([block_extent, inline])
}

fn vertical_inline_children(
    nodes: &[BoxNode], mode: WritingMode, l: &Layout, ascii_punctuation: bool,
) -> Option<bool> {
    use crate::box_tree::{LineBreak, WhiteSpace, WordBreak};
    nodes.iter().try_fold(false, |has_inline, node| {
        let p = &node.props;
        let content = match node.kind {
            BoxKind::TextRun if matches!(p.white_space, WhiteSpace::Normal | WhiteSpace::Nowrap)
                && p.word_break != WordBreak::BreakAll && p.line_break != LineBreak::Anywhere
                && p.bidi_overrides.is_empty()
                && node.text.chars().all(|ch| ch.is_ascii_alphanumeric() || is_collapsible_space(ch)
                    || ch == '\u{a0}' || (ascii_punctuation && ch.is_ascii_punctuation())) =>
            {
                node.forced_break || !node.text.chars().all(is_collapsible_space)
            }
            BoxKind::Inline if p.writing_mode == mode
                && (p.mixed_vertical_text || mode.is_sideways())
                && p.position == Position::Static && p.float == FloatSide::None
                && p.opacity == 1.0 && p.transform.is_empty()
                && p.margin.iter().chain(&p.padding).chain(&p.border_width).all(|edge| *edge == Length::Px(0.0))
                && p.background_image.is_none() && p.background_gradient.is_none()
                && p.box_shadows.is_none()
                && matches!(p.vertical_align, VAlign::Baseline | VAlign::Sub | VAlign::Super) =>
            {
                vertical_inline_children(&node.children, mode, l, ascii_punctuation)?
            }
            BoxKind::AnonymousBlock => vertical_inline_children(&node.children, mode, l, ascii_punctuation)?,
            BoxKind::InlineBlock if is_vertical_ruby_atom(node) && vertical_atomic_dimensions(p).is_some() => true,
            BoxKind::Replaced | BoxKind::InlineBlock if vertical_atomic_size(node, l).is_some() => true,
            _ => return None,
        };
        Some(has_inline || content)
    })
}

fn supports_vertical_inline(p: &ResolvedProps) -> bool {
    use crate::box_tree::{LineBreak, WhiteSpace, WordBreak};
    (p.mixed_vertical_text || p.writing_mode.is_sideways()) && !p.bidi_plaintext
        && p.word_break != WordBreak::BreakAll && p.line_break != LineBreak::Anywhere
        && matches!(p.white_space, WhiteSpace::Normal | WhiteSpace::Nowrap)
        && p.text_indent == Length::Px(0.0)
}

fn vertical_cell_inline_intrinsic(cell: &BoxNode, l: &Layout) -> Option<VerticalIntrinsic> {
    if !supports_vertical_inline(&cell.props) {
        return None;
    }
    let [wrapper] = cell.table_part_source_content.as_deref().unwrap_or(&cell.children) else { return None };
    if wrapper.kind != BoxKind::AnonymousBlock || !vertical_inline_children(&wrapper.children, cell.props.writing_mode, l, false)? {
        return None;
    }
    let preferred = measure_inline_width_on_axis(&wrapper.children, l, false, true);
    let minimum = measure_inline_width_on_axis(&wrapper.children, l, true, true).min(preferred);
    let first_line = l.line_height_px(&cell.props);
    Some(VerticalIntrinsic {
        size: [first_line, preferred],
        content: VerticalCellContent::Inline { min_inline: minimum, first_baseline: first_line / 2.0 },
    })
}

/// Intrinsic inline contributions of a cell with ordinary parallel block
/// children. Their used block extent depends on the assigned column size.
fn vertical_cell_block_intrinsic(cell: &BoxNode, l: &Layout) -> Option<VerticalIntrinsic> {
    let baseline = vertical_cell_baseline_alignment(cell);
    if !baseline && (cell.props.vertical_align != VAlign::Middle
        || cell.props.align_content != AlignContent::Normal)
    {
        return None;
    }
    let children = cell.table_part_source_content.as_deref().unwrap_or(&cell.children);
    if children.is_empty() {
        return None;
    }
    let mut inline: [f64; 2] = [0.0; 2];
    for child in children {
        let p = &child.props;
        if !supports_parallel_vertical_block(child, cell.props.writing_mode) {
            return None;
        }
        let content = match child.children.as_slice() {
            [wrapper] if wrapper.kind == BoxKind::AnonymousBlock => wrapper.children.as_slice(),
            contents => contents,
        };
        vertical_inline_children(content, p.writing_mode, l, true)?;
        let edge = |side: usize| l.resolve_len(&p.padding[side], p, None)
            + l.resolve_len(&p.border_width[side], p, None);
        let outside = l.resolve_len(&p.margin[0], p, None) + l.resolve_len(&p.margin[2], p, None);
        let edges = edge(0) + edge(2);
        let inset = if p.box_sizing == BoxSizing::BorderBox { 0.0 } else { edges };
        let size = |length: Option<Length>| match length {
            Some(Length::Px(size)) => Some((size + inset).max(edges)),
            _ => None,
        };
        let clamp = |value: f64| value.min(size(p.max_height).unwrap_or(f64::INFINITY))
            .max(size(p.min_height).unwrap_or(edges)) + outside;
        for (index, contribution) in inline.iter_mut().enumerate() {
            let natural = || measure_inline_width_on_axis(content, l, index == 0, true) + edges;
            *contribution = contribution.max(clamp(size(p.height).unwrap_or_else(natural)));
        }
    }
    Some(VerticalIntrinsic {
        size: [0.0, inline[1]],
        content: VerticalCellContent::BlockFlow { min_inline: inline[0], first_baseline: None },
    })
}

/// The physical-size fallback also handles loaded block images and sole
/// inline images in a zero-height strut outside the inline formatter's scope.
fn vertical_cell_intrinsic(cell: &BoxNode, l: &Layout) -> Option<VerticalIntrinsic> {
    if let Some(inline) = vertical_cell_inline_intrinsic(cell, l) {
        return Some(inline);
    }
    if let Some(size) = vertical_simple_intrinsic(cell) {
        return Some(VerticalIntrinsic { size, content: VerticalCellContent::Block });
    }
    if let Some(flow) = vertical_cell_block_intrinsic(cell, l) {
        return Some(flow);
    }
    if cell.props.vertical_align != VAlign::Middle { return None; }
    let children = cell.table_part_source_content.as_deref().unwrap_or(&cell.children);
    let [wrapper] = children else { return None };
    if wrapper.kind != BoxKind::AnonymousBlock { return None; }
    let [image] = wrapper.children.as_slice() else { return None };
    let p = &image.props;
    let zero = |lengths: &[Length]| lengths.iter().all(|v| *v == Length::Px(0.0));
    let simple_dimension = |value: Option<Length>| {
        value.is_none_or(|v| v == Length::Auto || matches!(v, Length::Px(_)))
    };
    let zero_strut_inline = p.display == Display::Inline
        && p.vertical_align == VAlign::Baseline && p.table_vertical_align.is_none()
        && l.line_height_px(&cell.props) == 0.0 && l.line_height_px(p) == 0.0;
    if image.kind != BoxKind::Replaced || !p.is_html_image
        || !(p.display == Display::Block || zero_strut_inline)
        || image.natural_size.is_none_or(|(width, height)| width <= 0.0 || height <= 0.0)
        || image.outside_marker.is_some() || !image.children.is_empty()
        || p.position != Position::Static || p.float != FloatSide::None || !p.transform.is_empty()
        || p.min_width.is_some() || p.max_width.is_some() || p.min_height.is_some() || p.max_height.is_some()
        || !simple_dimension(p.width) || !simple_dimension(p.height)
        || !zero(&p.margin) || !zero(&p.padding) || !zero(&p.border_width)
    { return None; }
    let (width, height) = replaced_border_size(image, l);
    Some(VerticalIntrinsic { size: [width, height], content: VerticalCellContent::Image(image.element?) })
}

fn measure_vertical_inline(
    wrapper: &mut BoxNode, p: &ResolvedProps, inline: f64, l: &Layout, cb: Cb,
) -> (f64, Option<f64>) {
    let line_colors = InitialLineColors::from_inline_run(wrapper);
    let (lines, block_size, first_baseline) = layout_inline_run_f(
        std::mem::take(&mut wrapper.children),
        0.0, 0.0, inline, l, p.text_align, p.text_align_last, p.direction,
        false, false, p.white_space, &[], 0.0, cb, InlineFlow::Vertical(p),
        line_colors,
    );
    wrapper.children = lines;
    (block_size, first_baseline)
}

fn measure_vertical_table_inline(cell: &mut BoxNode, inline: f64, l: &Layout, cb: Cb) -> (f64, f64) {
    let inline = (inline - cell_vertical_edges(cell, l)).max(0.0);
    let (size, first_baseline) = measure_vertical_inline(&mut cell.children[0], &cell.props, inline, l, cb);
    (size, first_baseline.unwrap_or_default())
}

fn place_vertical_table_inline(
    cell: &mut BoxNode,
    block_offset: f64,
    block_extent: f64,
    l: &Layout,
) {
    let p = &cell.props;
    let edge = |side: usize| l.resolve_len(&p.padding[side], p, Some(cell.width))
        + l.resolve_len(&p.border_width[side], p, None);
    let left = cell.x + edge(3) + block_offset;
    let top = cell.y + edge(0);
    let inline = (cell.height - edge(0) - edge(2)).max(0.0);
    place_vertical_inline_lines(&mut cell.children[0], p.writing_mode, [left, top], inline, block_extent);
}

fn place_vertical_inline_lines(
    wrapper: &mut BoxNode, mode: WritingMode, [left, top]: [f64; 2], inline: f64, block_extent: f64,
) {
    let reverse_block = mode.block_reversed();
    for line in &mut wrapper.children {
        let x = left + if reverse_block { block_extent - line.y - line.height } else { line.y };
        for run in &mut line.children {
            let run_block = run.y - line.y;
            let (physical_x, physical_y) = if mode == WritingMode::SidewaysLr {
                (x + run_block, top + inline - run.x - run.width)
            } else {
                (x + line.height - run_block - run.height, top + run.x)
            };
            (run.x, run.y, run.width, run.height) = (physical_x, physical_y, run.height, run.width);
            if run.kind == BoxKind::TextRun {
                run.props.writing_mode = mode;
                run.vertical_text = true;
            } else {
                // Orthogonal inline-block contents were laid out locally in
                // physical coordinates and move with the unrotated border box.
                for child in &mut run.children {
                    translate(child, physical_x, physical_y);
                }
            }
        }
        (line.x, line.y, line.width, line.height) = (x, top, line.height, inline);
    }
    (wrapper.x, wrapper.y, wrapper.width, wrapper.height) = (left, top, block_extent, inline);
}

fn vertical_find_image(node: &BoxNode, id: NodeId) -> Option<&BoxNode> {
    if node.element == Some(id) && node.kind == BoxKind::Replaced { return Some(node); }
    node.children.iter().find_map(|child| vertical_find_image(child, id))
}

fn vertical_find_image_mut(node: &mut BoxNode, id: NodeId) -> Option<&mut BoxNode> {
    if node.element == Some(id) && node.kind == BoxKind::Replaced { return Some(node); }
    node.children.iter_mut().find_map(|child| vertical_find_image_mut(child, id))
}

struct VerticalCaption {
    node: BoxNode,
    margin: [f64; 4],
    edges: [f64; 4],
    min_inline: f64,
    orthogonal_width: Option<f64>,
}

impl VerticalCaption {
    fn measure(mut node: BoxNode, l: &Layout, cb: Cb) -> Option<Self> {
        let p = &node.props;
        if !matches!(p.caption_side, CaptionSide::Top | CaptionSide::Bottom)
            || !matches!(p.position, Position::Static | Position::Relative)
            || p.margin.iter().chain(&p.padding).any(Length::has_percent)
            || [p.width, p.min_width, p.max_width].into_iter().flatten()
                .any(|length| !matches!(length, Length::Auto | Length::Px(_)))
            || p.intrinsic_width.is_some()
        {
            return None;
        }
        let margin = p.margin.map(|margin| l.resolve_len(&margin, p, None));
        let edges = std::array::from_fn(|side| l.resolve_len(&p.padding[side], p, None)
            + l.resolve_len(&p.border_width[side], p, None));
        if let Some(source) = &node.table_part_source_content {
            node.children = source.to_vec();
        } else {
            node.table_part_source_content = Some(node.children.clone().into());
        }
        let p = &node.props;
        let (min_content, orthogonal_width) = if p.writing_mode.is_vertical() {
            let min_content = match node.children.as_slice() {
                [] => 0.0,
                [wrapper] if wrapper.kind == BoxKind::AnonymousBlock
                    && supports_vertical_inline(p)
                    && vertical_inline_children(&wrapper.children, p.writing_mode, l, false).is_some() =>
                {
                    measure_inline_width_on_axis(&wrapper.children, l, true, true)
                }
                _ => return None,
            };
            (min_content, None)
        } else {
            let width_edges = edges[1] + edges[3];
            let mut measured = node.clone();
            let specified = measured.props.width.take();
            let preferred = (max_content_width(&measured, l) - width_edges).max(0.0);
            measured.props.width = specified;
            let width = Self::block_size(p, preferred, width_edges, l);
            Self::layout_orthogonal(&mut measured, width, None, edges, l, cb);
            ((measured.height - edges[0] - edges[2]).max(0.0), Some(width))
        };
        let mut caption = Self { node, margin, edges, min_inline: 0.0, orthogonal_width };
        caption.min_inline = caption.inline_size(min_content, None, l) + margin[0] + margin[2];
        Some(caption)
    }

    fn block_size(p: &ResolvedProps, content: f64, edges: f64, l: &Layout) -> f64 {
        let inset = if p.box_sizing == BoxSizing::ContentBox { 0.0 } else { edges };
        let specified = table_height_value(p.width, p, None, l).unwrap_or(content + inset);
        (l.clamp_width(specified, p, 0.0) - inset).max(0.0) + edges
    }

    fn inline_size(&self, content: f64, basis: Option<f64>, l: &Layout) -> f64 {
        let p = &self.node.props;
        let edges = self.edges[0] + self.edges[2];
        let inset = if p.box_sizing == BoxSizing::ContentBox { 0.0 } else { edges };
        let specified = table_height_value(p.height, p, basis, l).unwrap_or(content + inset);
        (l.clamp_height(specified, p, basis) - inset).max(0.0) + edges
    }

    fn layout_orthogonal(
        node: &mut BoxNode, width: f64, height: Option<f64>, [top, right, bottom, left]: [f64; 4],
        l: &Layout, cb: Cb,
    ) {
        let style = node.props.clone();
        let p = &mut node.props;
        let inset = |edges| if p.box_sizing == BoxSizing::ContentBox { edges } else { 0.0 };
        let width_inset = inset(left + right);
        let height_inset = inset(top + bottom);
        p.width = Some(Length::Px((width - width_inset).max(0.0)));
        p.margin = [Length::Px(0.0); 4];
        if let Some(height) = height {
            p.height = Some(Length::Px((height - height_inset).max(0.0)));
            p.min_height = None;
            p.max_height = None;
        }
        layout_block_f(node, 0.0, 0.0, width, l, &mut Vec::new(), cb);
        node.props = style;
    }

    fn layout(&mut self, grid_inline: f64, l: &Layout, cb: Cb) {
        let [top, right, bottom, left] = self.edges;
        let content = (grid_inline - self.margin[0] - self.margin[2] - top - bottom).max(0.0);
        let height = self.inline_size(content, Some(grid_inline), l);
        if let Some(width) = self.orthogonal_width {
            Self::layout_orthogonal(&mut self.node, width, Some(height), self.edges, l, cb);
            return;
        }
        let node = &mut self.node;
        node.x = 0.0;
        node.y = 0.0;
        node.height = height;
        let inline = (height - top - bottom).max(0.0);
        let width_edges = left + right;
        let content = node.children.first_mut().map_or(0.0, |wrapper| {
            measure_vertical_inline(wrapper, &node.props, inline, l, cb).0
        });
        node.width = Self::block_size(&node.props, content, width_edges, l);
        if let Some(wrapper) = node.children.first_mut() {
            place_vertical_inline_lines(
                wrapper, node.props.writing_mode, [left, top], inline, (node.width - width_edges).max(0.0),
            );
        }
    }

    fn outer_block_size(&self) -> f64 {
        self.node.width + self.margin[1] + self.margin[3]
    }
}

/// Position the captions around the grid, then place the table wrapper in
/// normal flow. The grid offset keeps painting and hit geometry independent
/// of the space occupied by the captions.
fn place_vertical_table_wrapper(
    table: &mut BoxNode, [x, y]: [f64; 2], containing_width: f64, margin: [f64; 4],
    [width, height]: [f64; 2], captions: &mut [VerticalCaption], l: &Layout, cb: Cb,
) -> f64 {
    let p = &table.props;
    let has_captions = !captions.is_empty();
    let mut start_width = 0.0;
    let mut end_width = 0.0;
    for caption in captions.iter_mut() {
        caption.layout(height, l, cb);
        let width = if caption.node.props.caption_side == CaptionSide::Top { &mut start_width } else { &mut end_width };
        *width += caption.outer_block_size();
    }
    table.width = width + start_width + end_width;
    table.height = height;
    table.x = if p.margin[1] == Length::Auto && p.margin[3] == Length::Auto {
        x + ((containing_width - table.width) / 2.0).max(0.0)
    } else {
        x + margin[3]
    };
    table.y = y + margin[0];
    if !p.border_collapse { table.suppress_border_paint = false; }
    let grid_offset = if p.writing_mode.block_reversed() { end_width } else { start_width };
    table.table_grid_rect = has_captions.then_some([grid_offset, 0.0, width, height]);
    let direction_rtl = vertical_table_direction(p);
    let axes = TableAxes::new(p.writing_mode, direction_rtl);
    let mut before = 0.0;
    let mut after = start_width + width;
    let reverse_inline = p.writing_mode.inline_reversed(direction_rtl);
    let block_basis = table_height_value(p.width, p, Some(containing_width), l).map(|_| table.width);
    let basis = [block_basis, Some(table.height)];
    for caption in captions {
        let outer_width = caption.outer_block_size();
        let block = if caption.node.props.caption_side == CaptionSide::Top { &mut before } else { &mut after };
        let inline_start = caption.margin[if reverse_inline { 2 } else { 0 }];
        let [caption_x, caption_y, _, _] = axes.rect(
            [table.x, table.y], [height, table.width], [inline_start, *block, caption.node.height, outer_width],
        );
        translate(&mut caption.node, caption_x + caption.margin[3], caption_y);
        offset_table_caption(&mut caption.node, basis, l);
        *block += outer_width;
    }
    table.x + grid_offset
}

fn visit_table_column_styles(
    columns: &[crate::box_tree::TableColumnStyle],
    mut visit: impl FnMut(std::ops::Range<usize>, BorderOrigin, &crate::box_tree::TableTrackStyle),
) {
    for (index, track) in columns.iter().enumerate() {
        if let Some(style) = &track.column {
            visit(index..index + 1, BorderOrigin::Column, style);
        }
    }
    let mut start = 0;
    while start < columns.len() {
        let mut end = start + 1;
        if let Some(group) = &columns[start].group {
            while columns.get(end).and_then(|track| track.group.as_ref())
                .is_some_and(|next| std::sync::Arc::ptr_eq(group, next))
            {
                end += 1;
            }
            visit(start..end, BorderOrigin::ColumnGroup, group);
        }
        start = end;
    }
}

fn vertical_table_direction(p: &ResolvedProps) -> bool {
    p.direction_rtl && (!p.upright_vertical_text || p.writing_mode.is_sideways())
}

fn vertical_column_hint(
    track: &crate::box_tree::TableColumnStyle, fixed: bool, l: &Layout,
) -> (Length, f64) {
    let (hint, style) = if fixed || track.column_height != Length::Auto {
        (track.column_height, track.column.as_ref())
    } else {
        (track.group_height, track.group.as_ref())
    };
    let minimum = if fixed { 0.0 } else {
        [&track.column, &track.group].into_iter().flatten().filter_map(|part| {
            table_height_value(part.props.min_height, &part.props, None, l)
        }).fold(0.0, f64::max)
    };
    let hint = match (hint, style) {
        (Length::Auto, _) => Length::Auto,
        (hint, _) if hint.has_percent() => hint,
        (hint, Some(style)) => Length::Px(l.resolve_len(&hint, &style.props, None).max(0.0)),
        _ => Length::Auto,
    };
    (hint, minimum)
}

/// Spend a group’s extra block space on its automatic rows first. When
/// every row is constrained, their current sizes provide the weights.
fn grow_vertical_rows(
    widths: &mut [f64], range: std::ops::Range<usize>, constrained: &[bool], extra: f64,
) {
    let has_auto = constrained[range.clone()].iter().any(|&fixed| !fixed);
    let eligible = |index: &usize| !has_auto || !constrained[*index];
    let mut total = 0.0;
    let mut count = 0;
    for index in range.clone().filter(eligible) {
        total += widths[index];
        count += 1;
    }
    for index in range.filter(eligible) {
        let weight = if total > 0.0 { widths[index] / total } else { 1.0 / count as f64 };
        widths[index] += extra * weight;
    }
}

fn distribute_vertical_row_sizes(
    widths: &mut [f64], rows: &[BoxNode], groups: &[std::ops::Range<usize>],
    placements: &[Vec<(usize, usize, usize)>], spacing: f64,
    block_budget: f64, percentage_basis: Option<f64>, l: &Layout,
) {
    let declared = |style: &ResolvedProps| {
        table_height_value(style.width, style, percentage_basis, l).is_some()
    };
    let constrained: Vec<_> = rows.iter().zip(placements).map(|(row, placement)| {
        declared(&row.props) || row.children.iter().zip(placement)
            .any(|(cell, &(_, _, span))| span == 1 && declared(&cell.props))
    }).collect();
    let group_style = |group: &std::ops::Range<usize>| {
        rows[group.start].table_row_group_style.as_ref().map(|group| &group.props)
    };
    let extent = |tracks: &[f64], group: &std::ops::Range<usize>| {
        tracks[group.clone()].iter().sum::<f64>() + spacing * (group.len() - 1) as f64
    };
    for group in groups {
        let length = group_style(group).and_then(|style| table_height_value(style.width, style, None, l));
        if let Some(length) = length {
            let extra = (length - extent(widths, group)).max(0.0);
            grow_vertical_rows(widths, group.clone(), &constrained, extra);
        }
    }
    if let Some(basis) = percentage_basis {
        let mut targets = widths.to_vec();
        let percentage_minimum = |style: &ResolvedProps, remaining: &mut f64| {
            let percent = table_percentage_hint(style.width, None).min(*remaining);
            if percent > 0.0 {
                *remaining = (*remaining - percent).max(0.0);
            }
            basis * percent
        };
        let mut percent = 1.0;
        for (target, row) in targets.iter_mut().zip(rows) {
            *target = target.max(percentage_minimum(&row.props, &mut percent));
        }
        let mut percent = 1.0;
        for group in groups {
            if let Some(style) = group_style(group) {
                let extra = (percentage_minimum(style, &mut percent) - extent(&targets, group)).max(0.0);
                grow_vertical_rows(&mut targets, group.clone(), &constrained, extra);
            }
        }
        let growth: f64 = targets.iter().zip(&*widths).map(|(target, width)| target - width).sum();
        if growth > 0.0 {
            let remaining = block_budget - widths.iter().sum::<f64>();
            let fraction = (remaining / growth).clamp(0.0, 1.0);
            for (width, target) in widths.iter_mut().zip(targets) {
                *width += (target - *width) * fraction;
            }
        }
    }
    let extra = block_budget - widths.iter().sum::<f64>();
    if extra <= 0.0 {
        return;
    }
    let auto_groups = groups.iter().any(|group| !group_style(group).is_some_and(declared));
    let eligible = |group: &&std::ops::Range<usize>| !auto_groups || !group_style(group).is_some_and(declared);
    let total: f64 = groups.iter().filter(eligible).map(|group| extent(widths, group)).sum();
    let count = groups.iter().filter(eligible).count();
    for group in groups.iter().filter(eligible) {
        let weight = if total > 0.0 { extent(widths, group) / total } else { 1.0 / count as f64 };
        grow_vertical_rows(widths, group.clone(), &constrained, extra * weight);
    }
}

/// Lay out the supported definite and simple intrinsic cells on vertical axes.
/// Complex tracks continue through the existing table path until their sizing,
/// painting and conflict resolution can all use logical axes together.
fn layout_vertical_measured_grid(
    table: &mut BoxNode,
    x: f64,
    y: f64,
    containing_width: f64,
    l: &Layout,
    cb: Cb,
) -> Option<f64> {
    let p = table.props.clone();
    let auto = |v: Option<Length>| v.is_none_or(|v| v == Length::Auto);
    let definite = |v: Option<Length>| v.is_some_and(|v| v != Length::Auto && !v.has_percent());
    let table_inline_size = table_height_value(p.height, &p, l.containing_height, l);
    let fixed = p.table_layout == TableLayout::Fixed && table_inline_size.is_some();
    let auto_block_size = auto(p.width) && auto(p.min_width) && auto(p.max_width);
    let cyclic_cell_width = |v| auto_block_size && matches!(v, Some(Length::Percent(_)));
    let intrinsic_cell = |p: &ResolvedProps| auto(p.width) || cyclic_cell_width(p.width) || auto(p.height);
    let supported_row_track = |style: &ResolvedProps| {
        matches!(style.visibility, Visibility::Visible | Visibility::Collapse)
            && matches!(style.position, Position::Static | Position::Relative)
            && style.opacity == 1.0 && style.transform.is_empty()
            && style.table_vertical_align.is_none() && style.html_align_hint.is_none() && !style.html_align_char
            && style.z_index.is_none()
            && style.width.is_none_or(|width| !width.has_percent() || matches!(width, Length::Percent(_)))
    };
    if !p.writing_mode.is_vertical()
        || p.intrinsic_width.is_some()
        || p.clear != ClearSide::None
        || table.table_columns.iter().any(|track| {
            [&track.column, &track.group].into_iter().flatten().any(|part| {
                part.props.html_align_hint.is_some()
                    || part.props.table_vertical_align.is_some() || part.props.html_align_char
            })
        })
        || p.html_align_hint.is_some() || p.html_align_char
        || ((p.margin[1] == Length::Auto) != (p.margin[3] == Length::Auto))
        || p.border_spacing.iter().chain(&p.padding).any(|v| v.has_percent())
    { return None; }
    let TableRows { mut rows, groups, captions } = collect_table_rows(table.children.clone());
    let mut captions = captions.into_iter().map(|caption| VerticalCaption::measure(caption, l, cb))
        .collect::<Option<Vec<_>>>()?;
    let min_caption_inline = captions.iter().map(|caption| caption.min_inline).fold(0.0, f64::max);
    let margin: [f64; 4] = std::array::from_fn(|side| l.resolve_len(&p.margin[side], &p, Some(containing_width)));
    if rows.is_empty() {
        if captions.is_empty() { return None; }
        let edge = |side: usize| l.resolve_len(&p.border_width[side], &p, None)
            + if p.border_collapse { 0.0 } else { l.resolve_len(&p.padding[side], &p, Some(containing_width)) };
        let border_box = |specified: f64, edges: f64| {
            if p.box_sizing == BoxSizing::ContentBox { specified + edges } else { specified.max(edges) }
        };
        let width = table_height_value(p.width, &p, Some(containing_width), l).unwrap_or(0.0);
        let width = border_box(l.clamp_width(width, &p, containing_width), edge(1) + edge(3));
        let height = l.clamp_height(table_inline_size.unwrap_or(0.0), &p, l.containing_height);
        let height = border_box(height, edge(0) + edge(2)).max(min_caption_inline);
        place_vertical_table_wrapper(table, [x, y], containing_width, margin, [width, height], &mut captions, l, cb);
        table.children = captions.into_iter().map(|caption| caption.node).collect();
        return Some(margin[0] + height + margin[2]);
    }
    if rows.iter().any(|row| {
        !supported_row_track(&row.props)
            || row.table_row_group_style.as_ref().is_some_and(|g| !supported_row_track(&g.props))
            || row.children.iter().any(|cell| {
                let baseline = vertical_cell_baseline_alignment(cell);
                cell.props.position != Position::Static
                    || (cell.props.table_vertical_align.is_some_and(|align| align != VAlign::Middle) && !baseline)
                    || (baseline && (cell.rowspan != 1 || vertical_cell_intrinsic(cell, l).is_none()))
                    || (cell.props.writing_mode != p.writing_mode && !cell.children.is_empty())
                    || !(auto(cell.props.width) || cyclic_cell_width(cell.props.width) || definite(cell.props.width))
                    || !(auto(cell.props.height) || definite(cell.props.height)
                        || (fixed && matches!(cell.props.height, Some(Length::Percent(_)))))
                    || (intrinsic_cell(&cell.props) && vertical_cell_intrinsic(cell, l).is_none())
                    || cell.props.min_width.is_some() || cell.props.max_width.is_some()
                    || [cell.props.min_height, cell.props.max_height].into_iter().any(|limit| {
                        !auto(limit) && (fixed || !definite(limit))
                    })
                    || cell.props.table_char_alignment.is_some()
                    || cell.props.html_align_hint.is_some() || cell.props.html_align_char
                    || cell.children.iter().any(has_percentage_height)
                    || cell.table_part_source_content.as_ref().is_some_and(|source| source.iter().any(has_percentage_height))
                    || cell.props.padding.iter().any(|v| v.has_percent())
            })
    }) { return None; }
    let mut occupied = vec![Vec::new(); rows.len()];
    let mut placements = vec![Vec::new(); rows.len()];
    let mut ncols = 0;
    for group in &groups {
        for row in group.clone() {
            let mut cursor = 0;
            for cell in &rows[row].children {
                let placement = table_grid_slot(&mut occupied, row, group.end, &mut cursor, cell.colspan, cell.rowspan);
                ncols = ncols.max(placement.0 + placement.1);
                placements[row].push(placement);
            }
        }
    }
    if ncols == 0 { return None; }
    let (column_hints, column_minimums): (Vec<_>, Vec<_>) = table.table_columns.iter()
        .map(|track| vertical_column_hint(track, fixed, l)).unzip();
    let has_column_hints = column_hints.iter().any(|hint| *hint != Length::Auto)
        || column_minimums.iter().any(|&minimum| minimum > 0.0);
    // Explicit column boxes describe tracks even when a row has no cell
    // originating in the last column.
    ncols = ncols.max(table.table_columns.len());
    let reverse_block = p.writing_mode.block_reversed();
    let direction_rtl = vertical_table_direction(&p);
    let reverse_inline = p.writing_mode.inline_reversed(direction_rtl);
    let nrows = rows.len();
    let physical_columns = |start: usize, end: usize| {
        if reverse_block { nrows - end..nrows - start } else { start..end }
    };
    let physical_rows = |start: usize, end: usize| {
        if reverse_inline { ncols - end..ncols - start } else { start..end }
    };
    let mut removed_rows = vec![false; nrows];
    for group in &groups {
        let group_collapsed = rows[group.start].table_row_group_style.as_ref()
            .is_some_and(|style| style.props.visibility == Visibility::Collapse);
        for row in group.clone() {
            removed_rows[row] = group_collapsed || rows[row].props.visibility == Visibility::Collapse;
        }
    }
    let removed_columns = (0..ncols).map(|column| {
        table.table_columns.get(column).and_then(|track| track.column.as_ref().or(track.group.as_ref()))
            .is_some_and(|style| style.props.visibility == Visibility::Collapse)
    }).collect::<Vec<_>>();
    // Collapsed grids also need the cells' original intrinsic alignment
    // information, even when every cell has explicit dimensions.
    let has_intrinsic = removed_rows.iter().chain(&removed_columns).any(|&removed| removed)
        || rows.iter().flat_map(|row| &row.children).any(|cell| {
            intrinsic_cell(&cell.props) || vertical_cell_baseline_alignment(cell)
                || vertical_cell_inline_intrinsic(cell, l).is_some()
                || (vertical_simple_intrinsic(cell).is_none() && vertical_cell_block_intrinsic(cell, l).is_some())
        });
    // Rows of the physical border grid are logical columns, and its columns
    // are logical rows. Offer physical sides without rotating their styles.
    for cell in rows.iter_mut().flat_map(|row| &mut row.children) {
        CollapsedGrid::restore(cell);
    }
    let collapsed = if p.border_collapse {
        let mut grid = CollapsedGrid::new_with_row_direction(ncols, nrows, reverse_block, reverse_inline);
        let resolve = |width: &Length, style: &ResolvedProps| l.resolve_len(width, style, None);
        grid.offer(0..ncols, 0..nrows, BorderOrigin::Table, &p, resolve);
        visit_table_column_styles(&table.table_columns, |range, origin, style| {
            grid.offer(physical_rows(range.start, range.end), 0..nrows, origin, &style.props, resolve);
        });
        for group in &groups {
            if let Some(style) = &rows[group.start].table_row_group_style {
                grid.offer(0..ncols, physical_columns(group.start, group.end), BorderOrigin::RowGroup, &style.props, resolve);
            }
        }
        for (row_index, row) in rows.iter().enumerate() {
            let columns = physical_columns(row_index, row_index + 1);
            grid.offer(0..ncols, columns.clone(), BorderOrigin::Row, &row.props, resolve);
            for (cell, &(column, cs, rs)) in row.children.iter().zip(&placements[row_index]) {
                grid.offer(physical_rows(column, column + cs), physical_columns(row_index, row_index + rs), BorderOrigin::Cell, &cell.props, resolve);
            }
        }
        for (row_index, placement) in placements.iter().enumerate() {
            for &(column, cs, rs) in placement {
                grid.suppress_interior(physical_rows(column, column + cs), physical_columns(row_index, row_index + rs));
            }
        }
        grid.apply_table(table);
        for (row_index, row) in rows.iter_mut().enumerate() {
            for (cell, &(column, cs, rs)) in row.children.iter_mut().zip(&placements[row_index]) {
                grid.apply_cell(cell, physical_rows(column, column + cs), physical_columns(row_index, row_index + rs));
            }
        }
        Some(grid)
    } else { None };
    // The first border-spacing value is inline-axis spacing and the
    // second is block-axis spacing; in vertical writing these are y and x.
    let hs = if p.border_collapse { 0.0 } else { l.resolve_len(&p.border_spacing[1], &p, Some(containing_width)).max(0.0) };
    let vs = if p.border_collapse { 0.0 } else { l.resolve_len(&p.border_spacing[0], &p, Some(containing_width)).max(0.0) };
    let border: [f64; 4] = std::array::from_fn(|side| l.resolve_len(&table.props.border_width[side], &table.props, None));
    let padding: [f64; 4] = if p.border_collapse { [0.0; 4] } else {
        std::array::from_fn(|side| l.resolve_len(&p.padding[side], &p, Some(containing_width)))
    };
    let mut intrinsic_content: Vec<Vec<_>> = rows.iter().map(|row| {
        row.children.iter().map(|cell| has_intrinsic.then(|| vertical_cell_intrinsic(cell, l)).flatten()).collect()
    }).collect();
    let needs_content_layout = intrinsic_content.iter().flatten().flatten().any(|content| content.needs_vertical_layout());
    let baseline_sides = |cell: &BoxNode, intrinsic: Option<VerticalIntrinsic>| {
        // Empty cells do not contribute a shared baseline for their row.
        if !vertical_cell_baseline_alignment(cell) || cell.children.is_empty() { return None; }
        let (start, end) = if reverse_block { (1, 3) } else { (3, 1) };
        let edge = |side: usize| l.resolve_len(&cell.props.padding[side], &cell.props, None)
            + l.resolve_len(&cell.props.border_width[side], &cell.props, None);
        let intrinsic = intrinsic?;
        // Without a line box the baseline is the block-end content edge.
        let baseline = match intrinsic.content {
            VerticalCellContent::Inline { first_baseline, .. } => first_baseline,
            VerticalCellContent::BlockFlow { first_baseline: Some(baseline), .. } => baseline,
            _ => intrinsic.size[0],
        };
        Some([edge(start) + baseline, edge(end) + intrinsic.size[0] - baseline])
    };
    let outer_width = |cell: &BoxNode, intrinsic: Option<VerticalIntrinsic>| {
        let edges = horizontal_edges(cell, None, l);
        let natural = intrinsic.map_or(0.0, |content| content.size[0]) + edges;
        // A percentage block size depends on the automatic table's row sizes
        // and cannot supply a minimum while computing those sizes.
        let width = table_height_value(cell.props.width, &cell.props, None, l);
        let specified = width.map_or(natural, |width| {
            if cell.props.box_sizing == BoxSizing::BorderBox { width.max(edges) } else { width + edges }
        });
        let minimum = if intrinsic.is_some_and(VerticalIntrinsic::needs_vertical_layout) {
            natural
        } else {
            min_content_width(cell, l)
        };
        specified.max(natural).max(minimum)
    };
    let block_edges = 2.0 * hs + padding[1] + padding[3] + border[1] + border[3];
    let inline_edges = 2.0 * vs + padding[0] + padding[2] + border[0] + border[2];
    let content_box = p.box_sizing == BoxSizing::ContentBox;
    let block_inset = if content_box { padding[1] + padding[3] + border[1] + border[3] } else { 0.0 };
    let inline_inset = if content_box { padding[0] + padding[2] + border[0] + border[2] } else { 0.0 };
    let specified_block = table_height_value(p.width, &p, Some(containing_width), l);
    let block_minimum = l.clamp_width(specified_block.unwrap_or(0.0), &p, containing_width)
        + block_inset - block_edges;
    let block_budget = (block_minimum - hs * nrows.saturating_sub(1) as f64).max(0.0);
    let size_rows = |rows: &[BoxNode], contents: &[Vec<Option<VerticalIntrinsic>>]| {
        let mut widths: Vec<_> = rows.iter().map(|row| {
            table_height_value(row.props.width, &row.props, None, l).unwrap_or(0.0)
        }).collect();
        let mut baselines = vec![0.0_f64; nrows];
        let mut spans = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            let mut after_baseline = 0.0_f64;
            for ((cell, &(_, _, span)), &content) in row.children.iter().zip(&placements[r]).zip(&contents[r]) {
                let width = outer_width(cell, content);
                if span == 1 {
                    widths[r] = widths[r].max(width);
                } else {
                    spans.push((r, span, width));
                }
                if let Some([before, after]) = baseline_sides(cell, content) {
                    baselines[r] = baselines[r].max(before);
                    after_baseline = after_baseline.max(after);
                }
            }
            widths[r] = widths[r].max(baselines[r] + after_baseline);
        }
        // Row-spanning minima contribute in row and cell order.
        for (start, span, minimum) in spans {
            grow_table_span(&mut widths[start..start + span], minimum, hs, EmptySpanTracks::Last);
        }
        distribute_vertical_row_sizes(
            &mut widths, rows, &groups, &placements, hs, block_budget, specified_block.map(|_| block_budget), l,
        );
        (widths, baselines)
    };
    let (mut row_widths, mut row_baselines) = size_rows(&rows, &intrinsic_content);
    let inline_minimum = (l.clamp_height(table_inline_size.unwrap_or(0.0), &p, l.containing_height)
        + inline_inset).max(min_caption_inline) - inline_edges;
    let mut col_heights = if fixed {
        let col_space = (inline_minimum - vs * (ncols - 1) as f64).max(0.0);
        fixed_table_tracks(ncols, col_space, vs, &p, &column_hints, &[], rows[0].children.iter().zip(&placements[0]),
            FixedTrackAxis::Vertical, l)
    } else {
        vec![0.0; ncols]
    };
    let mut min_col_heights = vec![0.0_f64; ncols];
    let mut constrained_cols = vec![false; ncols];
    let mut auto_tracks = vec![AutoTableTrack::default(); ncols];
    if !fixed {
        for (i, (&hint, &minimum)) in column_hints.iter().zip(&column_minimums).enumerate() {
            auto_tracks[i].percentage = table_percentage_hint(Some(hint), None);
            let length = table_height_value(Some(hint), &p, None, l);
            constrained_cols[i] = length.is_some() || minimum > 0.0;
            col_heights[i] = length.unwrap_or(0.0).max(minimum);
        }
    }
    let mut column_spans = Vec::new();
    let mut context = l.with_containing_height(None);
    context.inside_table_cell = true;
    for (r, row) in rows.iter_mut().enumerate() {
        for ((cell, &(column, cs, rs)), &intrinsic) in row.children.iter_mut().zip(&placements[r]).zip(&intrinsic_content[r]) {
            if !p.border_collapse { cell.suppress_border_paint = false; }
            cell.table_cell_fully_collapsed = false;
            cell.table_cell_clip = false;
            cell.suppress_empty_cell_paint = !p.border_collapse && cell.table_cell_empty;
            if let Some(source) = &cell.table_part_source_content {
                cell.children = source.to_vec();
            } else if intrinsic.is_some_and(|content| !matches!(content.content, VerticalCellContent::Block)) {
                cell.table_part_source_content = Some(cell.children.clone().into());
            }
            let width = row_widths[r..r + rs].iter().sum::<f64>() + hs * (rs - 1) as f64;
            let fallback = if !needs_content_layout {
                layout_cell_content(cell, 0.0, 0.0, width, &context, cb);
                cell.height
            } else if intrinsic.is_none() && !fixed {
                // Layout of other contents waits until wrapped text has set
                // the final row sizes. Only the fallback needs an early trial.
                let mut measured = cell.clone();
                layout_cell_content(&mut measured, 0.0, 0.0, width, &context, cb);
                measured.height
            } else {
                0.0
            };
            // After the first-row size hints, fixed layout ignores both cell
            // contents and internal borders along the inline axis.
            if fixed { continue; }
            if cs == 1 {
                auto_tracks[column].has_origin = true;
                auto_tracks[column].spanning_only = false;
            } else {
                for track in &mut auto_tracks[column..column + cs] {
                    track.spanning_only = !track.has_origin;
                }
            }
            let edges = cell_vertical_edges(cell, l);
            let inline_size = |value| table_height_value(value, &cell.props, None, l).map(|height| {
                if cell.props.box_sizing == BoxSizing::BorderBox { height.max(edges) } else { height + edges }
            });
            let specified = inline_size(cell.props.height).unwrap_or(0.0);
            let min_inline = inline_size(cell.props.min_height).unwrap_or(0.0);
            let max_inline = inline_size(cell.props.max_height).unwrap_or(f64::INFINITY);
            // In vertical writing the cell's physical height is its inline
            // size hint, not a row minimum. A definite table height can
            // shrink the track toward the content's intrinsic minimum.
            let (minimum, preferred) = intrinsic.map_or_else(
                || (fallback.max(edges), fallback.max(edges)),
                |content| {
                    let min = match content.content {
                        VerticalCellContent::Inline { min_inline, .. } | VerticalCellContent::BlockFlow { min_inline, .. } => min_inline,
                        _ => content.size[1],
                    };
                    (min + edges, content.size[1] + edges)
                }
            );
            // A maximum limits the preferred size without clipping the
            // cell's minimum content size or overriding its minimum.
            let minimum = minimum.max(min_inline);
            let preferred = specified.max(preferred).min(max_inline).max(minimum);
            if cs == 1 {
                constrained_cols[column] |= !auto(cell.props.height) && !cell.props.height.is_some_and(|height| height.has_percent());
                auto_tracks[column].percentage = auto_tracks[column].percentage
                    .max(table_percentage_hint(cell.props.height, cell.props.max_height));
                min_col_heights[column] = min_col_heights[column].max(minimum);
                col_heights[column] = col_heights[column].max(preferred);
            } else {
                column_spans.push((column, cs, [minimum, preferred]));
            }
        }
    }
    if !fixed {
        column_spans.sort_by_key(|&(_, span, _)| span);
        let mut first = 0;
        while first < column_spans.len() {
            let span = column_spans[first].1;
            let end = first + column_spans[first..].partition_point(|&(_, size, _)| size == span);
            // Equal-length spans contribute from the same earlier stage.
            let previous_minimum = min_col_heights.clone();
            let previous_preferred = col_heights.clone();
            for &(column, _, [minimum, preferred]) in &column_spans[first..end] {
                let range = column..column + span;
                let mut min_track_sizes = previous_minimum[range.clone()].to_vec();
                let mut preferred_track_sizes = previous_preferred[range.clone()].to_vec();
                grow_table_column_minimums(&mut min_track_sizes, &preferred_track_sizes,
                    &constrained_cols[range.clone()], minimum, vs);
                grow_table_span(&mut preferred_track_sizes, preferred, vs, EmptySpanTracks::Even);
                for (track, value) in min_col_heights[range.clone()].iter_mut().zip(min_track_sizes) {
                    *track = track.max(value);
                }
                for (track, value) in col_heights[range].iter_mut().zip(preferred_track_sizes) {
                    *track = track.max(value);
                }
            }
            for (preferred, &minimum) in col_heights.iter_mut().zip(&min_col_heights) {
                *preferred = preferred.max(minimum);
            }
            first = end;
        }
        let track_gutters = vs * (ncols - 1) as f64;
        let mut remaining_percent: f64 = 1.0;
        for track in &mut auto_tracks {
            track.percentage = track.percentage.min(remaining_percent);
            remaining_percent = (remaining_percent - track.percentage).max(0.0);
        }
        let percentage_hints = remaining_percent < 1.0;
        let intrinsic: f64 = col_heights.iter().sum();
        let preferred = if percentage_hints {
            let demand = percentage_table_preferred_width(auto_tracks.iter().zip(&col_heights)
                .map(|(track, &width)| (track.percentage, width, width)));
            if demand.is_finite() { demand } else { l.containing_height.unwrap_or(intrinsic) }
        } else {
            intrinsic
        };
        let minimum = min_col_heights.iter().sum::<f64>();
        let preferred_box = preferred + track_gutters + inline_edges - inline_inset;
        let automatic = if needs_content_layout || percentage_hints {
            l.containing_height.map_or(preferred_box, |height| {
                preferred_box.min(height - margin[0] - margin[2] - inline_inset)
            })
        } else {
            preferred_box
        };
        let available = (l.clamp_height(table_inline_size.unwrap_or(automatic), &p, l.containing_height)
            + inline_inset).max(min_caption_inline) - inline_edges - track_gutters;
        if has_column_hints || percentage_hints {
            col_heights = percentage_table_used_tracks(&auto_tracks, &min_col_heights, &col_heights, &constrained_cols, available.max(minimum));
        } else if available <= minimum {
            col_heights = min_col_heights;
        } else if available < preferred {
            let fraction = (available - minimum) / (preferred - minimum);
            for (track, minimum) in col_heights.iter_mut().zip(min_col_heights) {
                *track = minimum + (*track - minimum) * fraction;
            }
        } else {
            grow_table_span(&mut col_heights, available + track_gutters, vs, EmptySpanTracks::Even);
        }
    }
    let inline_extent = |column: usize, span: usize| {
        col_heights[column..column + span].iter().sum::<f64>() + vs * (span - 1) as f64
    };
    if needs_content_layout {
        for (r, row) in rows.iter_mut().enumerate() {
            for ((cell, &(column, span, _)), intrinsic) in row.children.iter_mut().zip(&placements[r]).zip(&mut intrinsic_content[r]) {
                let assigned = inline_extent(column, span);
                if let Some(content) = intrinsic {
                    match &mut content.content {
                        VerticalCellContent::Inline { first_baseline, .. } => {
                            (content.size[0], *first_baseline) = measure_vertical_table_inline(cell, assigned, l, cb);
                        }
                        VerticalCellContent::BlockFlow { first_baseline, .. } => {
                            let inline = (assigned - cell_vertical_edges(cell, l)).max(0.0);
                            (content.size[0], *first_baseline) = vertical_block::layout_table_cell_blocks(cell, inline, l, cb);
                        }
                        _ => {}
                    }
                }
            }
        }
        // Line breaks are known only after inline track sizing. Recompute
        // row minima and baselines before distributing extra block size.
        (row_widths, row_baselines) = size_rows(&rows, &intrinsic_content);
    }
    let row_tracks = TableTracks::new(&row_widths, removed_rows, hs);
    let column_tracks = TableTracks::new(&col_heights, removed_columns, vs);
    let block_size = row_tracks.extent(0..nrows);
    let inline_size = column_tracks.extent(0..ncols);
    let width = block_size + block_edges;
    let height = inline_size + inline_edges;
    let grid_x = place_vertical_table_wrapper(
        table, [x, y], containing_width, margin, [width, height], &mut captions, l, cb,
    );
    let origin = [grid_x + border[3] + padding[3] + hs, table.y + border[0] + padding[0] + vs];
    let axes = TableAxes::new(p.writing_mode, direction_rtl);
    let mut group_offsets = vec![[0.0, 0.0]; nrows];
    for group in &groups {
        if let Some(style) = &rows[group.start].table_row_group_style {
            group_offsets[group.clone()].fill(vertical_row_relative_offset(&style.props, height, l));
        }
    }
    for (row_index, row) in rows.iter_mut().enumerate() {
        let (block, row_width, _) = row_tracks.compacted_span(row_index..row_index + 1);
        let [row_x, row_y, row_w, row_h] = axes.rect(origin, [inline_size, block_size], [0.0, block, inline_size, row_width]);
        row.x = row_x;
        row.y = row_y;
        row.width = row_w;
        row.height = row_h;
        row.suppress_border_paint = true;
        for (i, (cell, &(column, cs, rs))) in row.children.iter_mut().zip(&placements[row_index]).enumerate() {
            let columns = column..column + cs;
            let cell_rows = row_index..row_index + rs;
            let (inline, visible_inline, all_columns_removed) = column_tracks.compacted_span(columns.clone());
            let (block, visible_block, all_rows_removed) = row_tracks.compacted_span(cell_rows.clone());
            let [cx, cy, cw, ch] = axes.rect(
                origin, [inline_size, block_size], [inline, block, visible_inline, visible_block],
            );
            let collapsed_columns = column_tracks.removed[columns].iter().any(|&removed| removed);
            let collapsed_rows = row_tracks.removed[cell_rows.clone()].iter().any(|&removed| removed);
            cell.table_cell_fully_collapsed = all_columns_removed || all_rows_removed;
            cell.table_cell_clip = collapsed_rows || collapsed_columns;
            let uncollapsed_inline = inline_extent(column, cs);
            let uncollapsed_block = row_widths[cell_rows].iter().sum::<f64>() + hs * (rs - 1) as f64;
            // Line breaking keeps the uncollapsed measure. The logical
            // inline start of that content follows the compacted cell.
            let inline_y = if reverse_inline { cy + ch - uncollapsed_inline } else { cy };
            let content = intrinsic_content[row_index][i];
            if needs_content_layout && !content.is_some_and(VerticalIntrinsic::needs_vertical_layout) {
                layout_cell_content(cell, 0.0, 0.0, uncollapsed_block, &context, cb);
            }
            if content.is_some_and(VerticalIntrinsic::needs_vertical_layout) {
                (cell.x, cell.y) = (cx, inline_y);
            } else {
                translate(cell, cx - cell.x, inline_y - cell.y);
            }
            cell.width = cw;
            cell.height = uncollapsed_inline;
            if let Some(content) = content {
                let [content_width, content_height] = content.size;
                let block_free = cw - horizontal_edges(cell, None, l) - content_width;
                let block_extra = block_free.max(0.0);
                let block_overflow = if reverse_block && collapsed_rows { block_free.min(0.0) } else { 0.0 };
                let cell_inline_content = (uncollapsed_inline - cell_vertical_edges(cell, l)).max(0.0);
                let inline_extra = (cell_inline_content - content_height).max(0.0);
                let dy = if cell.props.writing_mode.inline_reversed(cell.props.direction_rtl) { inline_extra } else { 0.0 };
                if let VerticalCellContent::Image(id) = content.content {
                    let left = l.resolve_len(&cell.props.padding[3], &cell.props, Some(cw))
                        + l.resolve_len(&cell.props.border_width[3], &cell.props, None);
                    let top = l.resolve_len(&cell.props.padding[0], &cell.props, Some(cw))
                        + l.resolve_len(&cell.props.border_width[0], &cell.props, None);
                    let target = [cell.x + left + block_extra / 2.0 + block_overflow, cell.y + top + dy];
                    if let Some(wrapper) = cell.children.first_mut() {
                        if let Some(image_y) = vertical_find_image(wrapper, id).map(|image| image.y) {
                            translate(wrapper, 0.0, target[1] - image_y);
                            if let Some(image) = vertical_find_image_mut(wrapper, id) {
                                translate(image, target[0] - image.x, 0.0);
                            }
                        }
                    }
                } else {
                    let dx = if let Some([before, _]) = baseline_sides(cell, Some(content)) {
                        let offset = row_baselines[row_index] - before;
                        if reverse_block { block_extra - offset } else { offset }
                    } else if cell.props.vertical_align == VAlign::Middle { block_extra / 2.0 }
                        else if reverse_block { block_extra } else { 0.0 };
                    let dx = dx + block_overflow;
                    if matches!(content.content, VerticalCellContent::Inline { .. }) {
                        place_vertical_table_inline(cell, dx, content_width, l);
                    } else if matches!(content.content, VerticalCellContent::BlockFlow { .. }) {
                        let edge = |side| l.resolve_len(&cell.props.padding[side], &cell.props, None)
                            + l.resolve_len(&cell.props.border_width[side], &cell.props, None);
                        let left = cell.x + edge(3) + dx;
                        let top = cell.y + edge(0);
                        for child in &mut cell.children {
                            translate(child, left, top);
                        }
                    } else if let [child] = cell.children.as_mut_slice() {
                        // The measured empty block uses its content width
                        // on the block axis and stretches on the inline axis.
                        child.width = content_width;
                        if auto(child.props.height) {
                            child.height = cell_inline_content;
                            translate(child, dx, 0.0);
                        } else {
                            translate(child, dx, dy);
                        }
                    }
                }
            }
            (cell.x, cell.y, cell.width, cell.height) = (cx, cy, cw, ch);
        }
        let [group_x, group_y] = group_offsets[row_index];
        let [row_x, row_y] = vertical_row_relative_offset(&row.props, height, l);
        if group_x + row_x != 0.0 || group_y + row_y != 0.0 {
            translate(row, group_x + row_x, group_y + row_y);
        }
    }
    if let Some(grid) = collapsed {
        let mut physical_widths = row_tracks.sizes.clone();
        let mut physical_heights = column_tracks.sizes.clone();
        let mut removed_widths = row_tracks.removed.clone();
        let mut removed_heights = column_tracks.removed.clone();
        if reverse_block {
            physical_widths.reverse();
            removed_widths.reverse();
        }
        if reverse_inline {
            physical_heights.reverse();
            removed_heights.reverse();
        }
        table.collapsed_borders = grid.paint_compacted_segments(
            (&physical_widths, &removed_widths), (&physical_heights, &removed_heights),
            [origin[0] - table.x, origin[1] - table.y],
        );
    }
    let group_area = |group: std::ops::Range<usize>| {
        let [dx, dy] = group_offsets[group.start];
        axes.rect(
            [origin[0] - table.x + dx, origin[1] - table.y + dy], [inline_size, block_size],
            [0.0, row_tracks.offsets[group.start], inline_size, row_tracks.extent(group)],
        )
    };
    table.table_group_outlines = table_group_outlines(&rows, &groups, |group| {
        (!row_tracks.removed[group.clone()].iter().all(|&removed| removed)
            && !column_tracks.removed.iter().all(|&removed| removed))
            .then(|| group_area(group.clone()))
    });
    table.table_cell_backgrounds = vertical_table_backgrounds(
        table, &mut rows, &placements, axes, origin, [inline_size, block_size], &column_tracks, group_area,
    );
    // Captions are outside the table grid. Paint their visible overflow
    // above the grid's row backgrounds and contents.
    table.children = rows;
    table.children.extend(captions.into_iter().map(|caption| caption.node));
    Some(margin[0] + height + margin[2])
}

fn vertical_row_relative_offset(p: &ResolvedProps, inline_size: f64, l: &Layout) -> [f64; 2] {
    if p.position != Position::Relative {
        return [0.0; 2];
    }
    let offset = |side: usize, basis| {
        p.offset[side].filter(|value| *value != Length::Auto)
            .map(|value| l.resolve_len(&value, p, Some(basis)))
    };
    // The internal track has no percentage basis for its block-axis
    // relative inset. Inline-axis insets use the table's inline extent.
    let x = offset(3, 0.0).or_else(|| offset(1, 0.0).map(|value| -value)).unwrap_or(0.0);
    let y = offset(0, inline_size).or_else(|| offset(2, inline_size).map(|value| -value)).unwrap_or(0.0);
    [x, y]
}

fn table_group_outlines(
    rows: &[BoxNode],
    groups: &[std::ops::Range<usize>],
    bounds: impl Fn(&std::ops::Range<usize>) -> Option<[f64; 4]>,
) -> Option<Box<[crate::box_tree::TableGroupOutline]>> {
    let outlines: Vec<_> = groups.iter().filter_map(|group| {
        let props = &rows[group.start].table_row_group_style.as_ref()?.props;
        let outline = *props.outline.as_deref()?;
        if props.visibility != Visibility::Visible || props.opacity <= 0.0 {
            return None;
        }
        Some(crate::box_tree::TableGroupOutline {
            rect: bounds(group)?, outline, em: props.font.size_px, opacity: props.opacity,
        })
    }).collect();
    (!outlines.is_empty()).then(|| outlines.into_boxed_slice())
}

/// Lower layers use their track bounds to position images. The starting
/// cell supplies the visible clip, including any span over adjacent tracks.
fn table_background_layer(props: &ResolvedProps, node: Option<NodeId>, area: [f64; 4]) -> TableBackgroundLayer {
    if props.visibility != Visibility::Visible {
        return TableBackgroundLayer::default();
    }
    let image = node.zip(props.background_image.as_ref())
        .map(|(node, (_, repeat))| (TableBackgroundSource::Bitmap(node), *repeat))
        .or_else(|| props.background_gradient.as_ref().map(|(tokens, repeat)| {
            (TableBackgroundSource::Gradient(tokens.clone()), *repeat)
        }));
    TableBackgroundLayer {
        color: props.background.filter(|color| color.a > 0.0),
        image: image.map(|(source, repeat)| std::sync::Arc::new(TableBackgroundImage {
            source,
            area,
            repeat,
            position: props.background_position,
            size: props.background_size,
            em: props.font.size_px,
        })),
    }
}

fn table_column_background_layers(
    column_tracks: &[Option<&crate::box_tree::TableColumnStyle>],
    area: impl Fn(std::ops::Range<usize>) -> [f64; 4],
) -> Vec<[TableBackgroundLayer; 2]> {
    let mut column_layers = Vec::with_capacity(column_tracks.len());
    let mut group_end = 0;
    let mut column_group = TableBackgroundLayer::default();
    for (col, track) in column_tracks.iter().enumerate() {
        if col == group_end {
            group_end = col + 1;
            column_group = TableBackgroundLayer::default();
            if let Some(group) = track.and_then(|track| track.group.as_ref()) {
                while column_tracks.get(group_end).and_then(|track| *track)
                    .and_then(|track| track.group.as_ref())
                    .is_some_and(|next| std::sync::Arc::ptr_eq(group, next))
                {
                    group_end += 1;
                }
                column_group = table_background_layer(&group.props, group.node, area(col..group_end));
            }
        }
        let column = track.and_then(|track| track.column.as_ref()).map_or_else(
            TableBackgroundLayer::default,
            |style| table_background_layer(&style.props, style.node, area(col..col + 1)),
        );
        column_layers.push([column_group.clone(), column]);
    }
    column_layers
}

fn vertical_table_backgrounds(
    table: &BoxNode, rows: &mut [BoxNode], placements: &[Vec<(usize, usize, usize)>],
    axes: TableAxes, [x, y]: [f64; 2], grid: [f64; 2], tracks: &TableTracks,
    group_area: impl Fn(std::ops::Range<usize>) -> [f64; 4],
) -> Vec<TableCellBackground> {
    let styles: Vec<_> = (0..tracks.sizes.len()).map(|index| table.table_columns.get(index)).collect();
    let origin = [x - table.x, y - table.y];
    let layers = table_column_background_layers(&styles, |range| {
        let offset = tracks.offsets[range.start];
        axes.rect(origin, grid, [offset, 0.0, tracks.extent(range), grid[1]])
    });
    table_backgrounds_by_row(
        table, rows, placements, &layers, |column, _| column, group_area,
        |row, local| {
            let [x, y] = if local { [0.0, 0.0] } else { [row.x - table.x, row.y - table.y] };
            [x, y, row.width, row.height]
        },
    )
}

fn table_cell_backgrounds(
    table: &BoxNode,
    rows: &mut [BoxNode],
    placements: &[Vec<(usize, usize, usize)>],
    columns: &TableTracks,
    row_tracks: &TableTracks,
    grid_x: f64,
) -> Vec<TableCellBackground> {
    let widths = &columns.sizes;
    let column_x: Vec<_> = columns.offsets.iter().map(|offset| grid_x - table.x + offset).collect();
    let grid_width = columns.extent(0..widths.len());
    let grid_y = rows[0].y - table.y;
    let grid_height = row_tracks.extent(0..rows.len());
    let column_tracks: Vec<_> = (0..widths.len()).map(|col| {
        let logical = if table.props.direction_rtl { widths.len() - col - 1 } else { col };
        table.table_columns.get(logical)
    }).collect();
    let column_layers = table_column_background_layers(&column_tracks, |range| {
        [column_x[range.start], grid_y, columns.extent(range), grid_height]
    });

    table_backgrounds_by_row(
        table, rows, placements, &column_layers,
        |column, span| if table.props.direction_rtl { column + span - 1 } else { column },
        |group| {
            let y = grid_y + row_tracks.offsets[group.start];
            [grid_x - table.x, y, grid_width, row_tracks.extent(group)]
        },
        |row, local| {
            if local { [grid_x - row.x, 0.0, grid_width, row.height] }
            else { [grid_x - table.x, row.y - table.y, grid_width, row.height] }
        },
    )
}

fn table_backgrounds_by_row(
    table: &BoxNode, rows: &mut [BoxNode], placements: &[Vec<(usize, usize, usize)>],
    column_layers: &[[TableBackgroundLayer; 2]],
    originating_column: impl Fn(usize, usize) -> usize,
    group_area: impl Fn(std::ops::Range<usize>) -> [f64; 4],
    row_area: impl Fn(&BoxNode, bool) -> [f64; 4],
) -> Vec<TableCellBackground> {
    // In the separate model a row's background must follow its outer shadow
    // in row paint order. Keep the lower layers on the table, and retain cell
    // clipping when moving the row layer to the row itself.
    let paint_rows_in_order = !table.props.border_collapse && rows.iter().any(|row| {
        row.props.box_shadows.as_ref().is_some_and(|shadows| shadows.iter().any(|shadow| !shadow.inset))
    });
    let mut backgrounds = Vec::new();
    let mut first = 0;
    while first < rows.len() {
        let end = rows[first + 1..].iter().position(|row| row.table_row_group_start)
            .map_or(rows.len(), |offset| first + 1 + offset);
        let group = rows[first].table_row_group_style.as_ref().map_or_else(
            TableBackgroundLayer::default,
            |style| table_background_layer(&style.props, style.node, group_area(first..end)),
        );
        for (row, placement) in rows[first..end].iter_mut().zip(&placements[first..end]) {
            let row_layer = table_background_layer(&row.props, row.element, row_area(row, paint_rows_in_order));
            let lower_row_layer = if paint_rows_in_order { TableBackgroundLayer::default() } else { row_layer.clone() };
            row.table_paints_row_color = true;
            row.table_cell_backgrounds.clear();
            for (cell, &(col, span, _)) in row.children.iter().zip(placement) {
                if cell.suppress_empty_cell_paint || cell.table_cell_fully_collapsed || cell.width <= 0.0 || cell.height <= 0.0 {
                    continue;
                }
                let origin = originating_column(col, span);
                let [column_group, column] = &column_layers[origin];
                let background = |layers| TableCellBackground { x: cell.x, y: cell.y, width: cell.width, height: cell.height, layers };
                let layers = [column_group.clone(), column.clone(), group.clone(), lower_row_layer.clone()];
                if layers.iter().any(|layer| layer.color.is_some() || layer.image.is_some()) {
                    backgrounds.push(background(layers));
                }
                if paint_rows_in_order && (row_layer.color.is_some() || row_layer.image.is_some()) {
                    let mut layers = std::array::from_fn(|_| TableBackgroundLayer::default());
                    layers[3] = row_layer.clone();
                    row.table_cell_backgrounds.push(background(layers));
                }
            }
        }
        first = end;
    }
    backgrounds
}

fn resolve_replaced_edges(b: &mut BoxNode, width: Option<f64>, layout: &Layout) {
    if matches!(b.control_appearance.kind, ControlKind::Textarea { .. }) {
        // Paint and text hit testing need the same padding that layout used.
        b.props.padding = b.props.padding.map(|length| Length::Px(layout.resolve_len(&length, &b.props, width)));
    } else if b.control_appearance.kind == ControlKind::ImageButton {
        b.control_appearance.image_insets = Some(crate::box_tree::replaced_box_insets(
            &b.props, width, layout.root_font_size,
        ));
    } else if b.props.image_insets.is_some() {
        b.props.image_insets = Some(crate::box_tree::replaced_box_insets(
            &b.props, width, layout.root_font_size,
        ));
    }
}

fn replaced_border_size(b: &BoxNode, l: &Layout) -> (f64, f64) {
    let (width, height) = replaced_size_with_width_base(b, l, l.containing_width);
    let insets = if matches!(b.control_appearance.kind, ControlKind::Textarea { .. }) {
        Some(crate::box_tree::replaced_box_insets(&b.props, l.containing_width, l.root_font_size))
    } else {
        b.props.image_insets
    };
    if let Some([top, right, bottom, left]) = insets {
        (width + left + right, height + top + bottom)
    } else {
        (width, height)
    }
}

/// Compute the (w, h) of a replaced box: CSS width/height > HTML width/height
/// attrs > intrinsic size > 300x150, preserving aspect ratio when only one
/// dimension is specified.
fn replaced_size(b: &BoxNode, l: &Layout) -> (f64, f64) {
    // Size estimates inside table cells leave cyclic widths unresolved.
    // Placement goes through replaced_border_size with the known width.
    let width_base = if l.inside_table_cell { None } else { l.containing_width };
    replaced_size_with_width_base(b, l, width_base)
}

fn replaced_size_with_width_base(b: &BoxNode, l: &Layout, width_base: Option<f64>) -> (f64, f64) {
    let zoom = b.props.iframe_zoom;
    // Resolve percentages in the containing coordinate space while scaling
    // absolute lengths into the iframe element’s displayed box.
    let unscaled = |base: Option<f64>| base.map(|base| base / zoom);
    // `auto`, and a percentage with nothing definite to resolve against, both
    // leave a dimension unspecified.
    let definite = |length: Length, base: Option<f64>| match length {
        Length::Auto => None,
        length if length.has_percent() && base.is_none() => None,
        length => Some(l.resolve_len(&length, &b.props, unscaled(base)) * zoom),
    };
    let mut css_w = b.props.width.and_then(|w| definite(w, width_base));
    let mut css_h = if l.inside_table_cell {
        table_height_value(b.props.height, &b.props, unscaled(l.containing_height), l).map(|height| height * zoom)
    } else {
        b.props.height.and_then(|h| definite(h, l.containing_height))
    };
    let image_button = b.control_appearance.kind == ControlKind::ImageButton;
    let ordinary_image = b.props.image_insets.is_some();
    let (horizontal_edges, vertical_edges) = if image_button || ordinary_image {
        let [top, right, bottom, left] = crate::box_tree::replaced_box_insets(&b.props, width_base, l.root_font_size);
        (left + right, top + bottom)
    } else {
        (0.0, 0.0)
    };
    let border_box = (image_button || ordinary_image)
        && b.props.box_sizing == crate::box_tree::BoxSizing::BorderBox;
    if border_box {
        css_w = css_w.map(|width| (width - horizontal_edges).max(0.0));
        css_h = css_h.map(|height| (height - vertical_edges).max(0.0));
    }
    let limit = |length: Option<Length>, base| length.and_then(|v| definite(v, base));
    let control_size = match b.control_appearance.kind {
        ControlKind::Checkbox { .. } | ControlKind::Radio { .. } => Some((13.0, 13.0)),
        ControlKind::ColorWell => Some((50.0, 27.0)),
        ControlKind::Range => Some(match b.control_appearance.range_start {
            Some(donnatella_css::logical::PhysicalSide::Top | donnatella_css::logical::PhysicalSide::Bottom) =>
                (16.0, 129.0),
            _ => (129.0, 16.0),
        }),
        ControlKind::Textarea { cols, rows } => {
            let [top, right, bottom, left] =
                crate::box_tree::replaced_box_insets(&b.props, width_base, l.root_font_size);
            let [horizontal, vertical] = if b.props.box_sizing == BoxSizing::BorderBox {
                [left + right, top + bottom]
            } else {
                [0.0; 2]
            };
            let content = |outer: Option<f64>, edges: f64| outer.map(|size| (size - edges).max(0.0));
            let intrinsic_width = l.metrics.text_width("0", &b.props.font) * f64::from(cols);
            let intrinsic_height = l.line_height_px(&b.props) * f64::from(rows);
            let width = content(css_w, horizontal).unwrap_or(intrinsic_width)
                .min(content(limit(b.props.max_width, width_base), horizontal).unwrap_or(f64::INFINITY))
                .max(content(limit(b.props.min_width, width_base), horizontal).unwrap_or(0.0));
            let height = content(css_h, vertical).unwrap_or(intrinsic_height)
                .min(content(limit(b.props.max_height, l.containing_height), vertical).unwrap_or(f64::INFINITY))
                .max(content(limit(b.props.min_height, l.containing_height), vertical).unwrap_or(0.0));
            return (width, height);
        }
        ControlKind::Select { rows, .. } => Some((300.0, l.line_height_px(&b.props) * f64::from(rows) + 8.0)),
        ControlKind::Text | ControlKind::ImageButton => None,
        ControlKind::Button | ControlKind::ImageButtonFallback | ControlKind::Field { .. } | ControlKind::Temporal(_) => {
            let extra = |a: usize, b_side: usize| {
                let padding: f64 = [a, b_side]
                    .iter()
                    .map(|&i| l.resolve_len(&b.props.padding[i], &b.props, l.containing_width))
                    .sum();
                let border: f64 = [a, b_side]
                    .iter()
                    .map(|&i| l.resolve_len(&b.props.border_width[i], &b.props, None))
                    .sum();
                // a control nobody gave a border is stroked with 1px
                padding + if border > 0.0 || b.props.border_declared { border } else { 2.0 }
            };
            let (across, down) = (extra(1, 3), extra(0, 2));
            let text = match b.control_appearance.kind {
                ControlKind::Field { size } => l.metrics.text_width("0", &b.props.font) * f64::from(size),
                ControlKind::Temporal(kind) => l.metrics.text_width(crate::box_tree::temporal_format_hint(kind), &b.props.font) + 20.0,
                _ => l.metrics.text_width(b.control_label.as_deref().unwrap_or(""), &b.props.font),
            };
            // buttons are sized by their border box; fields by their content
            // unless the author says otherwise
            let field_content_box = matches!(b.control_appearance.kind, ControlKind::Field { .. } | ControlKind::Temporal(_))
                && b.props.box_sizing != crate::box_tree::BoxSizing::BorderBox;
            let css_w = css_w.map(|w| if field_content_box { w + across } else { w });
            let css_h = css_h.map(|h| if field_content_box { h + down } else { h });
            return (
                css_w.unwrap_or(text + across),
                css_h.unwrap_or(l.line_height_px(&b.props) + down),
            );
        }
    };
    if let Some((width, height)) = control_size {
        let width = css_w.unwrap_or(width)
            .min(limit(b.props.max_width, width_base).unwrap_or(f64::INFINITY))
            .max(limit(b.props.min_width, width_base).unwrap_or(0.0));
        let height = css_h.unwrap_or(height)
            .min(limit(b.props.max_height, l.containing_height).unwrap_or(f64::INFINITY))
            .max(limit(b.props.min_height, l.containing_height).unwrap_or(0.0));
        return (width, height);
    }
    let attr = |value: f64| (value > 0.0).then_some(value * zoom);
    let attr_w = b.attr_size.and_then(|(w, _)| attr(w));
    let attr_h = b.attr_size.and_then(|(_, h)| attr(h));
    let natural_size = b.natural_size.filter(|_| !b.props.size_containment);
    let natural_aspect = natural_size.filter(|(w, h)| *w > 0.0 && *h > 0.0).map(|(w, h)| h / w);
    let aspect = match b.props.aspect_ratio {
        Some(preferred) if preferred.auto => natural_aspect.or_else(|| preferred.height_over_width()),
        Some(preferred) => preferred.height_over_width().or(natural_aspect),
        None => natural_aspect.or_else(|| Some(attr_h? / attr_w?)),
    };
    // The attributes of replaced elements still using attr_size are hints.
    // A CSS percentage that behaves as `auto` replaces them too, if the other
    // side and the aspect ratio say what the size is.
    let hinted = |css: Option<Length>, other: Option<f64>| css.is_none() || other.is_none() || aspect.is_none();
    let spec_w = css_w.or(attr_w.filter(|_| !b.props.width_auto && hinted(b.props.width, css_h)));
    let spec_h = css_h.or(attr_h.filter(|_| !b.props.height_auto && hinted(b.props.height, css_w)));
    let fallback = if b.props.size_containment {
        let [width, height] = b.props.contain_intrinsic_size.map(|size| {
            size.map_or(0.0, |length| l.resolve_len(&length, &b.props, None).max(0.0) * zoom)
        });
        (width, height)
    } else {
        (300.0 * zoom, 150.0 * zoom)
    };
    let stretched = width_base.filter(|_| {
        b.ratio_only && spec_w.is_none() && spec_h.is_none() && b.props.aspect_ratio.is_none()
    });
    let (natural_w, natural_h) = match (stretched, aspect) {
        (Some(base), Some(ratio)) => {
            let margins: f64 = [1, 3].iter()
                .map(|&i| l.resolve_len(&b.props.margin[i], &b.props, Some(base)))
                .sum();
            let width = (base - margins).max(0.0);
            (width, width * ratio)
        }
        _ => natural_size.unwrap_or(fallback),
    };
    let mut w = spec_w
        .or_else(|| Some(spec_h? / aspect?))
        .unwrap_or(natural_w);
    let mut h = spec_h
        .or_else(|| Some(spec_w? * aspect?))
        .unwrap_or(natural_h);
    if spec_w.is_none() && spec_h.is_none() && b.props.aspect_ratio.is_some() {
        if let Some(ratio) = aspect {
            h = w * ratio;
        }
    }

    // min/max constraints; an unspecified other side keeps the aspect ratio
    let width_adjustment = if border_box && ordinary_image { horizontal_edges } else { 0.0 };
    let height_adjustment = if border_box && ordinary_image { vertical_edges } else { 0.0 };
    let max_w = limit(b.props.max_width, width_base).map_or(f64::INFINITY, |value| (value - width_adjustment).max(0.0));
    let min_w = limit(b.props.min_width, width_base).map_or(0.0, |value| (value - width_adjustment).max(0.0));
    let constrained = w.min(max_w).max(min_w);
    if constrained != w {
        w = constrained;
        if let (None, Some(ratio)) = (spec_h, aspect) {
            h = w * ratio;
        }
    }
    let constrained = if l.inside_table_cell {
        l.clamp_height(h / zoom, &b.props, unscaled(l.containing_height)) * zoom
    } else {
        let max_h = limit(b.props.max_height, l.containing_height)
            .map_or(f64::INFINITY, |value| (value - height_adjustment).max(0.0));
        let min_h = limit(b.props.min_height, l.containing_height)
            .map_or(0.0, |value| (value - height_adjustment).max(0.0));
        h.min(max_h).max(min_h)
    };
    if constrained != h {
        h = constrained;
        if let (None, Some(ratio)) = (spec_w, aspect) {
            w = h / ratio;
        }
    }
    if image_button {
        (w + horizontal_edges, h + vertical_edges)
    } else {
        (w, h)
    }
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
    // `auto` margins are zero on a float
    for margin in &mut b.props.margin {
        if matches!(margin, Length::Auto) {
            *margin = Length::Px(0.0);
        }
    }
    let side = |i: usize| l.resolve_len(&b.props.margin[i], &b.props, Some(content_width));
    let (mt, mr, mb, ml) = (side(0), side(1), side(2), side(3));
    if b.kind == BoxKind::Replaced {
        resolve_replaced_edges(b, Some(content_width), l);
        let (w, h) = replaced_border_size(b, l);
        let (x, y) = place_float(
            floats, b.props.float, content_x, content_width, y, ml + w + mr, mt + h + mb,
        );
        b.x = x + ml;
        b.y = y + mt;
        b.width = w;
        b.height = h;
        floats.push(FloatRect { x, y, w: ml + w + mr, h: mt + h + mb, side: b.props.float });
        return;
    }
    let available = (content_width - ml - mr).max(0.0);
    let pad_border = [1, 3]
        .into_iter()
        .map(|i| {
            l.resolve_len(&b.props.padding[i], &b.props, Some(content_width))
                + l.resolve_len(&b.props.border_width[i], &b.props, None)
        })
        .sum::<f64>();
    let border_box = b.props.box_sizing == crate::box_tree::BoxSizing::BorderBox;
    let original_width = b.props.width;
    let float_side = b.props.float;
    // A float holds its own floats: they neither see nor affect outer ones.
    let mut inner = Vec::new();
    // A table's width is only known once it is laid out. Lay it out just once
    // and move it: a trial layout would double the work at every nesting level.
    if matches!(b.props.display, Display::Table) {
        layout_block_f(b, 0.0, 0.0, content_width, l, &mut inner, cb);
        let height = b.y + b.height + mb;
        let outer_width = ml + b.width + mr;
        let (x, y) = place_float(floats, float_side, content_x, content_width, y, outer_width, 1.0);
        translate(b, x, y);
        floats.push(FloatRect { x, y, w: outer_width, h: height, side: float_side });
        return;
    }
    // The border-box width, which decides where the float goes.
    let specified = match original_width {
        Some(w) => l.resolve_len(&w, &b.props, Some(content_width)),
        None => {
            let shrink = if matches!(b.props.display, Display::Grid) {
                available
            } else {
                // Rounding up to whole pixels would wrap floats that fit exactly.
                let round_up = |width: f64| (width * 64.0).ceil() / 64.0;
                round_up(max_content_width(b, l)).min(round_up(min_content_width(b, l)).max(available))
            };
            if border_box { shrink } else { (shrink - pad_border).max(0.0) }
        }
    };
    let specified = l.clamp_box_width(specified, b, content_width);
    // pin it so layout does not resolve a percentage a second time
    b.props.width = Some(Length::Px(specified));
    let width = if border_box { specified } else { specified + pad_border };
    let outer_width = ml + width + mr;
    let (x, y) = place_float(floats, float_side, content_x, content_width, y, outer_width, 1.0);
    layout_block_f(b, x, y, content_width, l, &mut inner, cb);
    b.props.width = original_width;
    // and it grows to contain them
    if b.props.height.is_none() {
        let bottom = inner.iter().map(|f| f.y + f.h).fold(0.0, f64::max);
        let below = l.resolve_len(&b.props.padding[2], &b.props, Some(content_width))
            + l.resolve_len(&b.props.border_width[2], &b.props, None);
        b.height = b.height.max(bottom + below - b.y);
    }
    floats.push(FloatRect {
        x,
        y,
        w: outer_width,
        h: b.y - y + b.height + mb,
        side: float_side,
    });
}

/// Top-left corner of a float's margin box: as high as `y` allows, moving
/// down past earlier floats until it fits beside the rest.
fn place_float(
    floats: &[FloatRect],
    side: FloatSide,
    content_x: f64,
    content_width: f64,
    y: f64,
    width: f64,
    height: f64,
) -> (f64, f64) {
    let right_edge = content_x + content_width;
    // a float may not sit higher than an earlier one
    let mut y = floats.iter().map(|f| f.y).fold(y, f64::max);
    loop {
        let y1 = y + height.max(1.0);
        let left = float_intrusion(floats, y, y1, FloatSide::Left, content_x, right_edge);
        let right = float_intrusion(floats, y, y1, FloatSide::Right, content_x, right_edge);
        let next = floats
            .iter()
            .filter(|f| f.intrudes(y, y1))
            .map(|f| f.y + f.h)
            .fold(f64::INFINITY, f64::min);
        if width <= content_width - left - right + 0.01
            || (left == 0.0 && right == 0.0)
            || !next.is_finite()
        {
            let x = match side {
                FloatSide::Right => right_edge - right - width,
                _ => content_x + left,
            };
            return (x, y);
        }
        y = next;
    }
}

/// Shift a box and its whole subtree (used for `position: relative`).
pub(crate) fn translate(b: &mut BoxNode, dx: f64, dy: f64) {
    b.x += dx;
    b.y += dy;
    if let Some(marker) = &mut b.outside_marker {
        marker.x += dx;
        marker.y += dy;
    }
    for background in &mut b.table_cell_backgrounds {
        background.x += dx;
        background.y += dy;
    }
    for c in &mut b.children {
        translate(c, dx, dy);
    }
}

/// Relative insets shift the box without affecting normal flow.
fn relative_offset(props: &ResolvedProps, l: &Layout, [width, height]: [Option<f64>; 2]) -> (f64, f64) {
    let resolve = |side: usize, base: Option<f64>| {
        props.offset[side].filter(|length| base.is_some() || !length.has_percent())
            .map_or(0.0, |length| l.resolve_len(&length, props, base))
    };
    // A percentage-dependent inset is auto with no definite basis, even
    // when the expression also has an absolute length.
    let dx = resolve(3, width) - resolve(1, width);
    let dy = resolve(0, height) - resolve(2, height);
    (dx, dy)
}

fn inline_padding_and_border(props: &ResolvedProps, l: &Layout) -> f64 {
    let to_px = |length: &Length| length.to_px(props.font.size_px, l.root_font_size, None);
    let padding = if props.border_collapse && matches!(props.display, Display::Table | Display::InlineTable) {
        0.0
    } else {
        to_px(&props.padding[1]) + to_px(&props.padding[3])
    };
    padding
        + to_px(&props.border_width[1]) + to_px(&props.border_width[3])
}

/// The margins of an `inline-block`, which take room on its line. Percentages
/// resolve against `base`; `auto` is zero.
fn inline_block_margins(b: &BoxNode, base: Option<f64>, l: &Layout) -> [f64; 4] {
    if b.kind != BoxKind::InlineBlock
        || b.props.display == Display::InlineTable
        || (b.ruby_base_row.is_some() && !b.ruby_inter_character)
    {
        return [0.0; 4];
    }
    std::array::from_fn(|side| l.resolve_len(&b.props.margin[side], &b.props, base))
}

fn horizontal_margins(b: &BoxNode, l: &Layout) -> f64 {
    let margin = inline_block_margins(b, None, l);
    margin[1] + margin[3]
}

fn inline_shaping_scope_barrier(props: &ResolvedProps) -> bool {
    props.vertical_align != VAlign::Baseline
        || props.writing_mode.is_vertical()
        || props.position != Position::Static
        || !props.transform.is_empty()
}

fn inline_shaping_edge(props: &ResolvedProps, side: usize) -> bool {
    inline_shaping_scope_barrier(props)
        || !matches!(props.margin[side], Length::Px(0.0) | Length::Auto)
        || props.padding[side] != Length::Px(0.0)
        || props.border_width[side] != Length::Px(0.0)
}

fn joinable_inline_fragment(node: &BoxNode) -> bool {
    !inline_shaping_scope_barrier(&node.props)
        && !node.props.white_space_pre
        // A nowrap descendant may place its collapsed spaces inside one
        // fragment, while preferred width measures those as separate pieces.
        && !(node.props.white_space == crate::box_tree::WhiteSpace::Nowrap
            && node.text.chars().any(crate::box_tree::is_collapsible_space))
}

fn text_needs_bidi_shaping(text: &str, l: &Layout) -> bool {
    !text.is_ascii() && (l.metrics.text_has_rtl(text)
        || text.chars().any(|ch| matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')))
}

/// Both intrinsic sizing and line fitting use the advance-only path for
/// simple LTR inline streams. Leave reordered, per-character, and wrapped
/// bidi fragments to the existing formatting and paint path.
fn inline_run_supports_joining(boxes: &[BoxNode], l: &Layout) -> bool {
    boxes.iter().all(|node| {
        let p = &node.props;
        p.direction == crate::box_tree::Direction::Ltr && !p.bidi_plaintext
            && p.bidi_scopes.is_empty() && p.bidi_overrides.is_empty()
            && p.word_break != crate::box_tree::WordBreak::BreakAll
            && p.line_break != crate::box_tree::LineBreak::Anywhere
            && match node.kind {
                BoxKind::TextRun | BoxKind::Marker => !text_needs_bidi_shaping(&node.text, l),
                BoxKind::Inline | BoxKind::AnonymousBlock => inline_run_supports_joining(&node.children, l),
                _ => true,
            }
    })
}

#[derive(Default)]
struct PreferredInlineWidth<'a> {
    minimum: bool,
    vertical: bool,
    line: f64,
    widest_line: f64,
    pending_space: Option<f64>,
    shaping_word: Option<PreferredShapingWord<'a>>,
    join_text: bool,
}

struct PreferredShapingWord<'a> {
    font: &'a FontSpec,
    wraps: bool,
    fragments: Vec<Box<str>>,
    measured: f64,
    bytes: usize,
}

impl<'a> PreferredInlineWidth<'a> {
    fn flush_shaping_word(&mut self, l: &Layout) {
        if let Some(word) = self.shaping_word.take() {
            let width = if word.fragments.len() < 2 {
                word.measured
            } else {
                let fragments: Vec<_> = word.fragments.iter().map(AsRef::as_ref).collect();
                inline_text::joined_advances(l.metrics, &fragments, word.font)
                    .map_or(word.measured, |widths| widths.into_iter().sum())
            };
            self.push(width);
        }
    }

    fn push_shaping_text(&mut self, text: &str, width: f64, last_piece: bool,
        measurement: &TextMeasurement<'a>, wraps: bool, enabled: bool, l: &Layout) {
        if !enabled || !measurement.can_join() {
            self.flush_shaping_word(l);
            self.push(width);
            return;
        }
        if self.shaping_word.as_ref().is_some_and(|word| word.font != measurement.font || word.wraps != wraps) {
            self.flush_shaping_word(l);
        }
        if self.shaping_word.is_none() && !last_piece {
            self.push(width);
            return;
        }
        let word = self.shaping_word.get_or_insert_with(|| PreferredShapingWord {
            font: measurement.font,
            wraps,
            fragments: Vec::new(),
            measured: 0.0,
            bytes: 0,
        });
        if word.bytes <= inline_text::MAX_JOINED_BYTES {
            word.bytes += text.len();
            if word.fragments.len() >= inline_text::MAX_JOINED_FRAGMENTS
                || word.bytes > inline_text::MAX_JOINED_BYTES
            {
                word.fragments.clear();
                word.bytes = inline_text::MAX_JOINED_BYTES + 1;
            } else {
                word.fragments.push(text.into());
            }
        }
        word.measured += width;
    }

    fn push(&mut self, width: f64) {
        let space = self.pending_space.take().unwrap_or(0.0);
        self.line += if self.line > 0.0 { space + width } else { width };
    }

    fn end_line(&mut self) {
        self.widest_line = self.widest_line.max(self.line);
        self.line = 0.0;
        self.pending_space = None;
    }

    fn measure(&mut self, b: &'a BoxNode, l: &Layout) {
        let traversable = matches!(b.kind, BoxKind::Inline | BoxKind::AnonymousBlock)
            && b.props.width.is_none() && inline_padding_and_border(&b.props, l) == 0.0;
        if inline_shaping_edge(&b.props, 3) || !traversable && b.kind != BoxKind::TextRun || b.forced_break || b.soft_break {
            self.flush_shaping_word(l);
        }
        if self.vertical {
            let inline = if is_vertical_ruby_atom(b) {
                vertical_atomic_dimensions(&b.props).map(|_| vertical_ruby_inline_extent(b, l))
            } else {
                vertical_atomic_size(b, l).map(|size| size[1])
            };
            if let Some(inline) = inline {
                let wrap = self.minimum && b.props.white_space.wraps();
                if wrap { self.end_line(); }
                self.push(inline);
                if wrap { self.end_line(); }
                return;
            }
        }
        match b.kind {
            BoxKind::TextRun if b.forced_break => self.end_line(),
            BoxKind::TextRun if b.soft_break => {
                if self.minimum && b.props.white_space.wraps() {
                    self.end_line();
                }
            }
            BoxKind::TextRun => {
                let measurement = TextMeasurement {
                    font: &b.props.font,
                    letter_spacing: l.resolve_len(&b.props.letter_spacing, &b.props, None),
                    word_spacing: l.resolve_len(&b.props.word_spacing, &b.props, None),
                    shaping: TextShaping::Override(b.props.bidi_overrides.last().map(|scope| scope.1)),
                };
                let width = |text: &str| measurement.width(text, l.metrics);
                let wrap = self.minimum && b.props.white_space.wraps();
                let joinable = self.join_text && joinable_inline_fragment(b);
                for LineSegment { text, forced_break } in
                    inline_text::line_segments(&b.text, b.props.white_space.preserves_newlines())
                {
                    if b.props.white_space_pre {
                        self.flush_shaping_word(l);
                        if wrap {
                            for piece in inline_text::word_pieces(text, WordSeparators::Preserved) {
                                let text = piece.text();
                                if b.props.white_space == crate::box_tree::WhiteSpace::BreakSpaces {
                                    let mut start = 0;
                                    for end in line_breaks_inside(text) {
                                        self.push(width(&text[start..end]));
                                        self.end_line();
                                        start = end;
                                    }
                                    // Preserve the final separator advance in this intrinsic path.
                                    self.push(width(&piece.source[start..]));
                                } else {
                                    self.push(width(text));
                                }
                                if piece.separator.is_some() {
                                    self.end_line();
                                }
                            }
                        } else if !text.is_empty() {
                            self.push(width(text));
                        }
                    } else {
                        let text = inline_text::collapse_whitespace(text);
                        for piece in inline_text::word_pieces(&text, WordSeparators::Collapsed) {
                            let text = piece.text();
                            if !text.is_empty() {
                                self.push_shaping_text(text, width(text), piece.separator.is_none(), &measurement,
                                    b.props.white_space.wraps(), joinable, l);
                            }
                            if piece.separator.is_some() {
                                self.flush_shaping_word(l);
                                if wrap {
                                    self.end_line();
                                } else {
                                    self.pending_space.get_or_insert_with(|| width(" "));
                                }
                            }
                        }
                    }
                    if forced_break {
                        self.flush_shaping_word(l);
                        self.end_line();
                    }
                }
            }
            BoxKind::Inline | BoxKind::AnonymousBlock
                if traversable =>
            {
                for child in &b.children {
                    self.measure(child, l);
                }
                if inline_shaping_edge(&b.props, 1) {
                    self.flush_shaping_word(l);
                }
            }
            _ if b.props.marquee_viewport && !self.minimum => {
                self.push(outer_max_content_width(b, l));
            }
            BoxKind::InlineBlock
                if b.props.display == Display::InlineBlock
                    && !b.button
                    && !b.props.marquee_viewport
                    && b.ruby_base_row.is_none()
                    && fixed_width(&b.props).is_some_and(|width| width != Length::Auto) =>
            {
                // The definite width (with edges and size limits) is the
                // contribution to either intrinsic size of the parent line.
                if self.minimum { self.end_line(); }
                self.push(outer_min_content_width(b, l));
                if self.minimum { self.end_line(); }
            }
            _ if self.minimum => {
                self.end_line();
                let width = if b.props.marquee_viewport {
                    outer_min_content_width(b, l)
                } else {
                    min_content_width(b, l) + horizontal_margins(b, l)
                };
                self.push(width);
                self.end_line();
            }
            _ => self.push(max_content_width(b, l) + horizontal_margins(b, l)),
        }
    }
}

fn measure_inline_width(boxes: &[BoxNode], l: &Layout, minimum: bool) -> f64 {
    measure_inline_width_on_axis(boxes, l, minimum, false)
}

fn measure_inline_width_on_axis(boxes: &[BoxNode], l: &Layout, minimum: bool, vertical: bool) -> f64 {
    let join_text = !vertical && inline_run_supports_joining(boxes, l);
    let mut measure = PreferredInlineWidth { minimum, vertical, join_text, ..Default::default() };
    let mut has_ruby_overhang = false;
    for b in boxes {
        has_ruby_overhang |= b.ruby_overhang_subtree;
        measure.measure(b, l);
    }
    measure.flush_shaping_word(l);
    let width = measure.widest_line.max(measure.line);
    if minimum || vertical || !has_ruby_overhang { return width; }
    ruby_overhang_max_content_width(boxes, l, width, join_text)
}

fn ruby_overhang_max_content_width(boxes: &[BoxNode], l: &Layout, fallback: f64, join_text: bool) -> f64 {
    if !boxes.iter().any(|item| item.forced_break) {
        let overlap = ruby_overhang_intrinsic(boxes, l);
        return (fallback - overlap).max(0.0);
    }

    // A max-content measurement can still have multiple forced lines. Apply
    // each line's own overhang before selecting the widest one.
    let mut widest = 0.0_f64;
    let mut start = 0;
    for (index, item) in boxes.iter().enumerate() {
        if item.forced_break {
            widest = widest.max(ruby_intrinsic_line_width(&boxes[start..=index], l, join_text));
            start = index + 1;
        }
    }
    if start < boxes.len() {
        widest = widest.max(ruby_intrinsic_line_width(&boxes[start..], l, join_text));
    }
    widest
}

fn ruby_intrinsic_line_width(items: &[BoxNode], l: &Layout, join_text: bool) -> f64 {
    let mut measure = PreferredInlineWidth { join_text, ..Default::default() };
    for item in items { measure.measure(item, l); }
    measure.flush_shaping_word(l);
    let width = measure.widest_line.max(measure.line);
    if !items.iter().any(|item| item.ruby_overhang_subtree) { return width; }
    (width - ruby_overhang_intrinsic(items, l)).max(0.0)
}

fn ruby_overhang_intrinsic(boxes: &[BoxNode], l: &Layout) -> f64 {
    if !boxes.iter().any(|item| item.ruby_overhang_subtree) { return 0.0; }
    if boxes.iter().any(|item| item.forced_break) {
        let mut widest_line_discount = 0.0_f64;
        let mut start = 0;
        for (index, item) in boxes.iter().enumerate() {
            if item.forced_break {
                widest_line_discount = widest_line_discount.max(ruby_intrinsic_segment(&boxes[start..=index], l));
                start = index + 1;
            }
        }
        return widest_line_discount.max(ruby_intrinsic_segment(&boxes[start..], l));
    }
    ruby_intrinsic_segment(boxes, l)
}

fn ruby_intrinsic_segment(boxes: &[BoxNode], l: &Layout) -> f64 {
    if !boxes.iter().any(|item| item.ruby_overhang_subtree) { return 0.0; }
    let mut left_requests = vec![0.0; boxes.len()];
    let mut right_requests = vec![0.0; boxes.len()];
    for (index, ruby) in boxes.iter().enumerate() {
        if !ruby.ruby_overhang_subtree || ruby.ruby_base_row.is_none()
            || ruby.props.writing_mode.is_vertical()
            || ruby.props.ruby_overhang != RubyOverhang::Spaces
        { continue; }
        if let Some(base) = ruby.ruby_base_row.and_then(|base| ruby.children.get(base)) {
            let extra = (max_content_width(ruby, l) - max_content_width(base, l)).max(0.0);
            let left = box_edge_space_width(index.checked_sub(1).and_then(|i| boxes.get(i)), false, l);
            let right = box_edge_space_width(boxes.get(index + 1), true, l);
            let overlap = extra.min(left + right);
            left_requests[index] = left.min(overlap);
            right_requests[index] = (overlap - left_requests[index]).min(right);
        }
    }
    for index in 0..boxes.len() {
        let from_previous = if index > 0 { right_requests[index - 1] } else { 0.0 };
        let from_next = if index + 1 < boxes.len() { left_requests[index + 1] } else { 0.0 };
        let requested = from_previous + from_next;
        if requested <= 0.0 || boxes[index].kind != BoxKind::TextRun { continue; }
        let available = box_edge_space_width(boxes.get(index), true, l)
            .max(box_edge_space_width(boxes.get(index), false, l));
        if requested > available {
            let scale = available / requested;
            if index > 0 { right_requests[index - 1] *= scale; }
            if index + 1 < boxes.len() { left_requests[index + 1] *= scale; }
        }
    }
    let mut overlap = left_requests.iter().sum::<f64>() + right_requests.iter().sum::<f64>();
    let nested_overlap = boxes.iter().filter_map(|item| {
        (item.ruby_overhang_subtree
            && matches!(item.kind, BoxKind::Inline | BoxKind::AnonymousBlock | BoxKind::Line)
            && item.props.width.is_none()
            && inline_padding_and_border(&item.props, l) == 0.0)
            .then(|| ruby_overhang_intrinsic(&item.children, l))
    }).fold(0.0_f64, f64::max);
    overlap += nested_overlap;
    overlap
}

fn box_edge_space_width(item: Option<&BoxNode>, start: bool, l: &Layout) -> f64 {
    let Some(item) = item.filter(|item| item.kind == BoxKind::TextRun) else { return 0.0 };
    let is_space = |ch: char| ch.is_whitespace() && ch != '\n' && ch != '\r';
    let edge = if start {
        item.text.chars().take_while(|&ch| is_space(ch)).collect::<String>()
    } else {
        item.text.chars().rev().take_while(|&ch| is_space(ch)).collect::<Vec<_>>()
            .into_iter().rev().collect::<String>()
    };
    if edge.is_empty() || edge_adjacent_to_punctuation(&item.text, edge.len(), start) { return 0.0; }
    let letter = l.resolve_len(&item.props.letter_spacing, &item.props, None);
    let word = l.resolve_len(&item.props.word_spacing, &item.props, None);
    l.metrics.text_width_spacing(&edge, &item.props.font, letter, word)
}

/// The specified width, unless it is a percentage. A percentage depends on the
/// width being measured, so measurement treats it as `auto`.
fn fixed_width(props: &ResolvedProps) -> Option<Length> {
    props.width.filter(|width| !width.has_percent())
}

/// Approximate max-content (preferred) width of a box, used for
/// shrink-to-fit sizing of absolutely positioned boxes with `width: auto`.
/// Inline-level children share one whitespace collapse context.
fn max_content_width(b: &BoxNode, l: &Layout) -> f64 {
    max_content_width_using_preferred_size(b, l, true)
}

fn max_content_width_using_preferred_size(b: &BoxNode, l: &Layout, use_preferred_size: bool) -> f64 {
    if let Some(width) = inter_character_intrinsic_width(b, l) {
        return width;
    }
    if let Some((_, width)) = ruby_segment_widths(b, l) {
        return width;
    }
    if matches!(b.props.display, Display::Table | Display::InlineTable)
        && b.props.width == Some(Length::Auto)
        && side_caption_intrinsic_width(b, l, false) > 0.0
    {
        return table_intrinsic_width(b, l, false);
    }
    if let Some(w) = fixed_width(&b.props).filter(|_| use_preferred_size) {
        let side = if matches!(b.props.display, Display::Table | Display::InlineTable) {
            side_caption_intrinsic_width(b, l, false)
        } else { 0.0 };
        return l.resolve_len(&w, &b.props, None) + side;
    }
    if matches!(b.props.display, Display::Table | Display::InlineTable) {
        return table_intrinsic_width(b, l, false);
    }
    if flex_row_container(b) && !b.props.inline_size_containment {
        return flex_intrinsic_width(b, l, false) + inline_padding_and_border(&b.props, l);
    }
    if grid_container(b) && !b.props.inline_size_containment {
        return grid_intrinsic_width(b, l, GridIntrinsicWidth::MaxContent) + inline_padding_and_border(&b.props, l);
    }
    let inner = match b.kind {
        BoxKind::Marker if b.natural_size.is_some() => {
            let (width, _) = b.natural_size.unwrap();
            return width + marker_image_gap(l, &b.props);
        }
        BoxKind::TextRun => measure_inline_width(std::slice::from_ref(b), l, false),
        BoxKind::Marker => {
            let ls = l.resolve_len(&b.props.letter_spacing, &b.props, None);
            let ws = l.resolve_len(&b.props.word_spacing, &b.props, None);
            l.metrics.text_width_spacing(&b.text, &b.props.font, ls, ws)
        }
        BoxKind::Replaced => replaced_size(b, l).0,
        _ => {
            if b.props.inline_size_containment {
                0.0
            } else if has_only_inline_children(b) {
                measure_inline_width(&b.children, l, false)
            } else {
                block_max_content_width(b, l)
            }
        }
    };
    inner + inline_padding_and_border(&b.props, l)
}

/// Inter-character annotations have vertical text flow even when their ruby
/// container is horizontal. Use the vertical atom's physical block extent for
/// the enclosing ruby's intrinsic width, rather than measuring its text runs
/// horizontally before the final vertical layout pass.
fn inter_character_intrinsic_width(b: &BoxNode, l: &Layout) -> Option<f64> {
    if !b.ruby_inter_character {
        return None;
    }
    let mut atom = b.clone();
    vertical_ruby_layout(&mut atom, l, (0.0, 0.0, 0.0, 0.0))
        .map(|[block, _]| block + inline_padding_and_border(&b.props, l))
}

fn has_only_inline_children(b: &BoxNode) -> bool {
    b.children.iter().all(|child| {
        matches!(
            child.kind,
            BoxKind::Inline | BoxKind::TextRun | BoxKind::Marker | BoxKind::Replaced | BoxKind::InlineBlock
        ) && child.props.float == FloatSide::None
    })
}

/// Widest line of block-level children. Adjacent floats share a line, as do
/// the items of a flex row.
fn block_max_content_width(b: &BoxNode, l: &Layout) -> f64 {
    let flex_row = b.fieldset.is_none() && matches!(b.props.display, Display::Flex | Display::InlineFlex)
        && matches!(
            b.props.flex_direction,
            crate::box_tree::FlexDirection::Row | crate::box_tree::FlexDirection::RowReverse
        );
    let (mut widest, mut row) = (0.0_f64, 0.0_f64);
    for child in &b.children {
        if matches!(child.props.position, Position::Absolute | Position::Fixed) {
            continue;
        }
        let width = outer_max_content_width(child, l);
        if flex_row || child.props.float != FloatSide::None {
            row += width;
        } else {
            widest = widest.max(row).max(width);
            row = 0.0;
        }
    }
    widest.max(row)
}

/// Intrinsic width of a table: the sum of the contributions of its columns.
/// This only measures. Running table layout here is exponential when tables
/// are nested.
fn table_intrinsic_width(table: &BoxNode, l: &Layout, minimum: bool) -> f64 {
    let contribution = if minimum { outer_min_content_width } else { outer_max_content_width };
    fn measure(b: &BoxNode, l: &Layout, contribution: fn(&BoxNode, &Layout) -> f64,
               columns: &mut Vec<f64>, other: &mut f64) {
        for child in &b.children {
            match child.props.display {
                Display::TableCaption if matches!(child.props.caption_side, CaptionSide::Left | CaptionSide::Right) => {},
                Display::TableRowGroup => measure(child, l, contribution, columns, other),
                Display::TableRow => {
                    let mut column = 0;
                    for cell in &child.children {
                        let span = cell.colspan.max(1);
                        if columns.len() < column + span {
                            columns.resize(column + span, 0.0);
                        }
                        let share = contribution(cell, l) / span as f64;
                        for width in &mut columns[column..column + span] {
                            *width = width.max(share);
                        }
                        column += span;
                    }
                }
                // captions and loose content
                _ => *other = other.max(contribution(child, l)),
            }
        }
    }
    let (mut columns, mut other) = (Vec::new(), 0.0);
    measure(table, l, contribution, &mut columns, &mut other);
    let spacing = if table.props.border_collapse {
        0.0
    } else {
        l.resolve_len(&table.props.border_spacing[0], &table.props, None)
    };
    let cells = columns.iter().sum::<f64>()
        + if columns.is_empty() { 0.0 } else { spacing * (columns.len() + 1) as f64 };
    cells.max(other) + inline_padding_and_border(&table.props, l)
        + side_caption_intrinsic_width(table, l, minimum)
}

fn fit_content_width_limit(props: &ResolvedProps, basis: Option<f64>, l: &Layout) -> Option<f64> {
    let length = props.fit_content_widths.as_ref()?.preferred?;
    if basis.is_none() && length.has_percent() {
        return None;
    }
    Some(l.resolve_len(&length, props, basis).max(0.0))
}

fn has_fit_content_width_bounds(props: &ResolvedProps) -> bool {
    props.fit_content_widths.as_ref().is_some_and(|widths| widths.min.is_some() || widths.max.is_some())
}

/// Resolve the fit-content minimum and maximum independently of the box's
/// preferred width. With no basis, a cyclic minimum resolves against zero
/// and a cyclic maximum uses the max-content bound.
fn fit_content_width_bounds(b: &BoxNode, basis: Option<f64>, l: &Layout, border_box: bool) -> [Option<f64>; 2] {
    let p = &b.props;
    let Some(limits) = p.fit_content_widths.as_deref().filter(|_| has_fit_content_width_bounds(p)) else {
        return [None, None];
    };
    let intrinsic_edges = inline_padding_and_border(p, l);
    let used_edges = horizontal_edges(b, basis, l);
    let margins = [1, 3].into_iter().map(|side| l.resolve_len(&p.margin[side], p, basis)).sum::<f64>();
    let minimum = if matches!(p.display, Display::Table | Display::InlineTable) {
        table_intrinsic_width(b, l, true)
    } else {
        min_content_width(b, l)
    };
    let maximum = max_content_width_using_preferred_size(b, l, false);
    let edge_delta = used_edges - intrinsic_edges;
    let inset = if border_box || p.box_sizing == BoxSizing::BorderBox { 0.0 } else { used_edges };
    let fit = |limit: Option<Length>, maximum_constraint: bool| {
        limit.map(|length| {
            let available = if maximum_constraint && basis.is_none() && length.has_percent() {
                f64::INFINITY
            } else {
                l.resolve_len(&length, p, basis.or(Some(0.0))).max(0.0) - margins
            };
            (available.min(maximum + edge_delta).max(minimum + edge_delta) - inset).max(0.0)
        })
    };
    [fit(limits.min, false), fit(limits.max, true)]
}

/// Border-box contribution of a definite fit-content() width. A cyclic
/// percentage argument contributes the ordinary intrinsic size instead.
fn definite_fit_content_width(b: &BoxNode, margins: f64, l: &Layout) -> Option<f64> {
    let available = fit_content_width_limit(&b.props, None, l)? - margins;
    Some(max_content_width(b, l).min(available).max(min_content_width(b, l)))
}

/// Min-content width of a child's margin box.
fn outer_min_content_width(b: &BoxNode, l: &Layout) -> f64 {
    outer_min_content_width_with_width(b, l, fixed_width(&b.props))
}

fn outer_min_content_width_with_width(b: &BoxNode, l: &Layout, width: Option<Length>) -> f64 {
    let p = &b.props;
    let table = matches!(p.display, Display::Table | Display::InlineTable);
    let edges = inline_padding_and_border(p, l);
    let insets = if p.box_sizing == BoxSizing::ContentBox { edges } else { 0.0 };
    let grid_minimum = table.then(|| table_intrinsic_width(b, l, true));
    let margins = l.resolve_len(&p.margin[1], p, None) + l.resolve_len(&p.margin[3], p, None);
    let preferred = if let Some(width) = width {
        l.resolve_len(&width, p, None) + insets
    } else if let Some(width) = definite_fit_content_width(b, margins, l) {
        width
    } else if p.intrinsic_width == Some(MaxContent) {
        max_content_width(b, l)
    } else {
        grid_minimum.unwrap_or_else(|| min_content_width(b, l))
    };
    let definite = |length: Option<Length>| length.filter(|v| *v != Length::Auto && !v.has_percent())
        .map(|v| l.resolve_len(&v, p, None) + insets);
    let [fit_min, fit_max] = fit_content_width_bounds(b, None, l, true);
    preferred.min(fit_max.or_else(|| definite(p.max_width)).unwrap_or(f64::INFINITY))
        .max(fit_min.or_else(|| definite(p.min_width)).unwrap_or_default())
        .max(grid_minimum.unwrap_or(edges)) + margins
}

/// Max-content width of a child's margin box.
fn outer_max_content_width(b: &BoxNode, l: &Layout) -> f64 {
    let margins = l.resolve_len(&b.props.margin[1], &b.props, None)
        + l.resolve_len(&b.props.margin[3], &b.props, None);
    let width = if let Some(width) = definite_fit_content_width(b, margins, l) {
        width
    } else if fixed_width(&b.props).is_some() && b.props.box_sizing != crate::box_tree::BoxSizing::BorderBox {
        max_content_width(b, l) + inline_padding_and_border(&b.props, l)
    } else {
        max_content_width(b, l)
    };
    let width = if has_fit_content_width_bounds(&b.props) {
        let props = &b.props;
        let [fit_min, fit_max] = fit_content_width_bounds(b, None, l, true);
        let insets = if props.box_sizing == BoxSizing::ContentBox {
            inline_padding_and_border(props, l)
        } else {
            0.0
        };
        let definite = |limit: Option<Length>| limit.filter(|length| *length != Length::Auto && !length.has_percent())
            .map(|length| l.resolve_len(&length, props, None) + insets);
        width.min(fit_max.or_else(|| definite(props.max_width)).unwrap_or(f64::INFINITY))
            .max(fit_min.or_else(|| definite(props.min_width)).unwrap_or(0.0))
    } else { width };
    width + margins
}

type PositionedArea = (Cb, WritingMode);

/// Place out-of-flow descendants using the final padding geometry of their
/// absolute or fixed positioning containing block.
fn finalize_positioned_descendants(
    b: &mut BoxNode,
    inherited_absolute: PositionedArea,
    inherited_fixed: PositionedArea,
    l: &Layout,
) {
    let establishes_fixed = b.establishes_fixed_containing_block();
    let establishes_absolute = b.props.position != Position::Static || establishes_fixed;
    let absolute = if establishes_absolute {
        let edge = b
            .props
            .border_width
            .map(|width| l.resolve_len(&width, &b.props, None));
        b.paint_containment_insets = b.props.paint_containment.then(|| Box::new(edge));
        ((
            b.x + edge[3],
            b.y + edge[0],
            (b.width - edge[1] - edge[3]).max(0.0),
            (b.height - edge[0] - edge[2]).max(0.0),
        ), b.props.writing_mode)
    } else {
        inherited_absolute
    };
    let mut child_context = l.with_containing_height(l.containing_height);
    child_context.inside_table_cell |= b.kind == BoxKind::TableCell;
    child_context.inside_fieldset |= b.fieldset.is_some();
    let flex_static = b.flex_static_insets.as_ref().map(|insets| FlexStaticPosition {
        content: [
            b.x + insets[3], b.y + insets[0],
            (b.width - insets[3] - insets[1]).max(0.0),
            (b.height - insets[0] - insets[2]).max(0.0),
        ],
        container: &b.props,
    });
    let fieldset_positioning = b.fieldset.as_ref().filter(|fieldset| {
        establishes_absolute && fieldset.legend_alignment.is_some()
    }).map(|fieldset| {
        let [top, right, bottom, left] = fieldset.legend_reserve;
        let (x, y, width, height) = absolute.0;
        ((x + left, y + top, (width - left - right).max(0.0), (height - top - bottom).max(0.0)), absolute.1)
    });
    for (index, child) in b.children.iter_mut().enumerate() {
        // The fieldset content box excludes the legend's reserved space.
        // The rendered legend is a separate child of the outer fieldset.
        let child_absolute = if index == 0 { absolute } else { fieldset_positioning.unwrap_or(absolute) };
        let child_fixed = if establishes_fixed { child_absolute } else { inherited_fixed };
        if matches!(child.props.position, Position::Absolute | Position::Fixed)
            && !matches!(
                child.dialog_box,
                Some(DialogBox::Modal | DialogBox::Popover | DialogBox::SelectPicker | DialogBox::Backdrop)
            )
        {
            let area = if child.props.position == Position::Fixed { child_fixed } else { child_absolute };
            layout_absolute(child, area.0, &child_context, &mut Vec::new(), flex_static, area.1);
        }
        finalize_positioned_descendants(child, child_absolute, child_fixed, &child_context);
    }
    if fieldset_positioning.is_some() {
        crate::defer_legend_positioned_descendants(b);
    }
}

#[derive(Clone, Copy)]
struct FlexStaticPosition<'a> {
    content: [f64; 4],
    container: &'a ResolvedProps,
}

impl FlexStaticPosition<'_> {
    fn position(
        self,
        axis: usize,
        size: f64,
        margins: (f64, f64),
        child: &ResolvedProps,
        containing: (f64, f64),
        containing_mode: WritingMode,
    ) -> f64 {
        let container = self.container;
        let axes = FlexAxes::new(container);
        let main = (axis == 0) == axes.main_is_x;
        let logical_reverse = axes.logical_reverse(axis == 0);
        let extent = self.content[axis + 2];
        let origin = self.content[axis];
        let outer = size + margins.0 + margins.1;
        let (keyword, align, reversed) = if main {
            let align = match container.justify_content {
                JustifyContent::FlexEnd => 1.0,
                JustifyContent::Center | JustifyContent::SpaceAround | JustifyContent::SpaceEvenly => 0.5,
                JustifyContent::FlexStart | JustifyContent::SpaceBetween => 0.0,
            };
            (container.static_justify_content, align, axes.reverse_main)
        } else {
            let (keyword, align) = match child.align_self {
                AlignSelf::Auto => (container.static_align_items, container.align_items),
                AlignSelf::Items(align) => (child.static_align_self, align),
            };
            let align = match align {
                AlignItems::FlexEnd => 1.0,
                AlignItems::Center => 0.5,
                _ => 0.0,
            };
            (keyword, align, axes.reverse_cross)
        };
        let (align, reversed) = match keyword.position {
            FlexStaticAlign::Start => (0.0, logical_reverse),
            FlexStaticAlign::End => (1.0, logical_reverse),
            FlexStaticAlign::SelfStart => (0.0, FlexAxes::axis_reversed(child, axis == 0)),
            FlexStaticAlign::SelfEnd => (1.0, FlexAxes::axis_reversed(child, axis == 0)),
            FlexStaticAlign::Left if axis == 0 => (0.0, false),
            FlexStaticAlign::Right if axis == 0 => (1.0, false),
            FlexStaticAlign::Left | FlexStaticAlign::Right => (0.0, logical_reverse),
            FlexStaticAlign::FlexStart => (0.0, reversed),
            FlexStaticAlign::FlexEnd => (1.0, reversed),
            FlexStaticAlign::Center => (0.5, false),
            FlexStaticAlign::Flex => (align, reversed),
        };
        let align = if reversed { 1.0 - align } else { align };
        if !main
            && child.static_align_self.overflow == crate::box_tree::AlignmentOverflow::Safe
            && containing_mode.is_vertical() == container.writing_mode.is_vertical()
        {
            // Safe self-alignment uses the available space around the
            // requested static anchor in the actual containing block.
            let anchor = origin + extent * align;
            let (start, length) = containing;
            let end = start + length;
            let (before, after) = match align {
                0.0 => (anchor, end.max(anchor)),
                1.0 => (start.min(anchor), anchor),
                _ => {
                    let half = (anchor - start).min(end - anchor).max(0.0);
                    (anchor - half, anchor + half)
                }
            };
            if outer > after - before {
                let start = if logical_reverse { after - outer } else { before };
                return start + margins.0;
            }
        }
        origin + (extent - outer) * align + margins.0
    }
}

/// Position and lay out an absolutely/fixed positioned box. `cb` is the
/// containing block: the padding box of the nearest positioned ancestor,
/// or the viewport for `fixed` (and for boxes with no positioned ancestor).
/// Where an absolutely positioned box starts on one axis when both offsets and
/// an `auto` margin are set (CSS 2.1 §10.3.7 and §10.6.4).
fn auto_margin_position(
    props: &ResolvedProps,
    (start_side, end_side): (usize, usize),
    (start, end): (Option<f64>, Option<f64>),
    origin: f64,
    extent: f64,
    size: f64,
) -> Option<f64> {
    let (start, end) = (start?, end?);
    if !matches!(props.margin[start_side], Length::Auto) || !extent.is_finite() {
        return None;
    }
    let free = (extent - start - end - size).max(0.0);
    let share = if matches!(props.margin[end_side], Length::Auto) { free / 2.0 } else { free };
    Some(origin + start + share)
}

fn layout_absolute(
    b: &mut BoxNode,
    cb: Cb,
    l: &Layout,
    floats: &mut Vec<FloatRect>,
    flex_static: Option<FlexStaticPosition<'_>>,
    containing_mode: WritingMode,
) {
    let (cbx, cby, cbw, cbh) = cb;
    let static_edge = b.static_edge.take();
    let (static_x, static_y) = static_edge.map_or((cbx, cby), |_| (b.x, b.y));
    let props = b.props.clone();
    let ml = l.resolve_len(&props.margin[3], &props, Some(cbw));
    let mr = l.resolve_len(&props.margin[1], &props, Some(cbw));
    let mt = l.resolve_len(&props.margin[0], &props, Some(cbw));
    let mb = l.resolve_len(&props.margin[2], &props, Some(cbw));
    let off = |i: usize, base: Option<f64>| {
        props.offset[i].filter(|v| *v != Length::Auto).map(|v| l.resolve_len(&v, &props, base))
    };
    let left = off(3, Some(cbw));
    let right = off(1, Some(cbw));
    let h_base = if cbh.is_infinite() { None } else { Some(cbh) };
    let top = off(0, h_base);
    let bottom = off(2, h_base);
    let position_x = |width| {
        if let Some(lo) = left {
            cbx + ml + lo
        } else if let Some(ro) = right {
            cbx + cbw - mr - ro - width
        } else if let Some(flex) = flex_static {
            flex.position(0, width, (ml, mr), &props, (cbx, cbw), containing_mode)
        } else if matches!(static_edge, Some(StaticEdge::Right)) {
            static_x - mr - width
        } else {
            static_x + ml
        }
    };
    let position_y = |height| {
        if let Some(to) = top {
            cby + mt + to
        } else if let Some(bo) = bottom.filter(|_| cbh.is_finite()) {
            cby + cbh - mb - bo - height
        } else if let Some(flex) = flex_static.filter(|_| bottom.is_none()) {
            flex.position(1, height, (mt, mb), &props, (cby, cbh), containing_mode)
        } else {
            static_y + mt
        }
    };

    if b.kind == BoxKind::Replaced {
        let (w, h) = if matches!(b.control_appearance.kind, ControlKind::ImageButton | ControlKind::Textarea { .. })
            || b.props.image_insets.is_some()
        {
            let mut context = l.with_containing_height(h_base);
            context.containing_width = Some(cbw);
            resolve_replaced_edges(b, Some(cbw), &context);
            replaced_border_size(b, &context)
        } else {
            let (rw, rh) = replaced_size(b, l);
            (
                props.width.map(|w| l.resolve_len(&w, &props, Some(cbw))).unwrap_or(rw),
                props.height.map(|h| l.resolve_len(&h, &props, h_base)).unwrap_or(rh),
            )
        };
        let x = position_x(w);
        let y = position_y(h);
        b.x = x;
        b.y = y;
        b.width = w;
        b.height = h;
        return;
    }

    let inset_width = if left.is_none() && right.is_none() {
        match static_edge {
            Some(StaticEdge::Left) => static_x - cbx,
            Some(StaticEdge::Right) => cbx + cbw - static_x,
            None => 0.0,
        }
    } else {
        left.unwrap_or(0.0) + right.unwrap_or(0.0)
    };
    let avail = (cbw - inset_width - ml - mr).max(0.0);
    // Negative insets or a static position outside the containing block
    // can widen the inset rectangle. An automatic table still fits its
    // intrinsic width against at most the containing block's width.
    let avail = if matches!(props.display, Display::Table | Display::InlineTable) {
        avail.min(cbw)
    } else {
        avail
    };
    let width = match props.width {
        Some(w) => l.clamp_box_width(l.resolve_len(&w, &props, Some(cbw)), b, cbw),
        // with both offsets set, an auto width fills the space between them
        None if left.is_some() && right.is_some() => {
            l.clamp_box_width(avail.max(0.0), b, cbw)
        }
        None => {
            // shrink-to-fit (CSS 10.3.7): min(max-content, available)
            let preferred = max_content_width(b, l);
            l.clamp_box_width(preferred.min(avail).max(0.0), b, cbw)
        }
    };
    let x = position_x(width);
    let specified_h = props
        .height
        .map(|h| l.clamp_height(l.resolve_len(&h, &props, h_base), &props, h_base.or(l.viewport_height.get())));
    let y = position_y(specified_h.unwrap_or(0.0));
    // With top and bottom both definite and height auto, the used height is
    // determined by the containing block. Feed that height into block/flex/
    // grid layout so percentage and stretched children see a definite size.
    let inset_height = if matches!(props.height, None | Some(Length::Auto))
        && top.is_some()
        && bottom.is_some()
        && cbh.is_finite()
    {
        let vertical_insets = [0, 2].into_iter().map(|side| {
            l.resolve_len(&props.padding[side], &props, Some(cbw))
                + l.resolve_len(&props.border_width[side], &props, None)
        }).sum::<f64>();
        let outside = top.unwrap() + bottom.unwrap() + mt + mb;
        let height = cbh - outside - if props.box_sizing == BoxSizing::BorderBox { 0.0 } else { vertical_insets };
        Some(height.max(0.0))
    } else {
        None
    };
    if let Some(height) = inset_height {
        b.props.height = Some(Length::Px(height));
    }
    let mut context = l.with_containing_height(h_base);
    context.inside_absolute = true;
    if props.fit_content_widths.as_ref().is_some_and(|limits| limits.preferred.is_some()) {
        // A percentage argument resolves against the containing block.
        layout_block_f(b, x, y, cbw, &context, floats, cb);
    } else if props.width.is_none() && has_fit_content_width_bounds(&props)
        && !matches!(props.display, Display::Table | Display::InlineTable)
    {
        // Give the auto-width box its resolved width while retaining the
        // containing block as the basis for percentage arguments.
        b.props.width = Some(Length::Px(width));
        layout_block_f(b, x, y, cbw, &context, floats, cb);
        b.props.width = None;
    } else if props.width.is_none() && left.is_some() && right.is_some() {
        // block layout applies the margins itself: hand it the margin box
        layout_block_f(b, x - ml, y, width + ml + mr, &context, floats, cb);
    } else if props.width.is_some() {
        // Percentage widths resolve against the containing block, not the
        // already-resolved used width.
        layout_block_f(b, x, y, cbw, &context, floats, cb);
    } else {
        layout_block_f(b, x, y, width, &context, floats, cb);
    }
    if inset_height.is_some() {
        b.props.height = props.height;
    }
    // Position the used border box, including padding and borders. Its
    // height can be content-dependent, so right/bottom anchoring must use
    // the final laid-out size rather than the content width or zero height.
    let final_x = position_x(b.width);
    let final_y = position_y(b.height);
    // with both offsets set, auto margins share what the box leaves free
    let final_x = auto_margin_position(&props, (3, 1), (left, right), cbx, cbw, b.width)
        .unwrap_or(final_x);
    let final_y = auto_margin_position(&props, (0, 2), (top, bottom), cby, cbh, b.height)
        .filter(|_| props.height.is_some())
        .unwrap_or(final_y);
    translate(b, final_x - b.x, final_y - b.y);

    if b.dialog_box == Some(DialogBox::Modeless)
        && matches!(props.margin[3], Length::Auto)
        && matches!(props.margin[1], Length::Auto)
    {
        if let (Some(left), Some(right)) = (left, right) {
            let centered = cbx + left + ((cbw - left - right - b.width) / 2.0).max(0.0);
            translate(b, centered - b.x, 0.0);
        }
    }

}

fn layout_dialog_backdrop(backdrop: &mut BoxNode, width: f64, height: f64, l: &Layout) {
    let props = &backdrop.props;
    let axis = |extent: f64, length: Option<Length>, start: usize, end: usize| {
        let offset = |side: usize| props.offset[side].map(|value| l.resolve_len(&value, props, Some(extent)));
        let before = offset(start);
        let after = offset(end);
        let size = length.filter(|length| *length != Length::Auto)
            .map_or_else(|| extent - before.unwrap_or(0.0) - after.unwrap_or(0.0),
                         |length| l.resolve_len(&length, props, Some(extent)))
            .max(0.0);
        let position = before.or_else(|| after.map(|after| extent - after - size)).unwrap_or(0.0);
        (position, size)
    };
    (backdrop.x, backdrop.width) = axis(width, props.width, 3, 1);
    (backdrop.y, backdrop.height) = axis(height, props.height, 0, 2);
}

fn element_box_rect(node: &BoxNode, id: donnatella_dom::NodeId) -> Option<[f64; 4]> {
    if node.element == Some(id) && !matches!(node.kind, BoxKind::TextRun | BoxKind::Line) {
        return Some([node.x, node.y, node.width, node.height]);
    }
    node.children.iter().find_map(|child| element_box_rect(child, id))
}

fn layout_select_picker(picker: &mut BoxNode, [x, y, anchor_width, anchor_height]: [f64; 4],
    width: f64, height: f64, l: &Layout,
) {
    let above = y.clamp(0.0, height);
    let below = (height - (y + anchor_height)).clamp(0.0, height);
    let available = above.max(below);
    let original_max = picker.props.max_height;
    let max_height = original_max.and_then(|value| l.resolve_height(&value, &picker.props, width));
    picker.props.max_height = Some(Length::Px(max_height.map_or(available, |limit| limit.min(available))));
    let containing = if picker.props.width.is_some() { width }
        else { max_content_width(picker, l).max(anchor_width).min(width) };
    layout_block_f(picker, 0.0, 0.0, containing, l, &mut Vec::new(), (0.0, 0.0, width, height));
    picker.props.max_height = original_max;

    let x = if picker.props.direction_rtl { x + anchor_width - picker.width } else { x };
    let x = x.clamp(0.0, (width - picker.width).max(0.0));
    let y = if picker.height <= below || below >= above { y + anchor_height } else { y - picker.height };
    let y = y.clamp(0.0, (height - picker.height).max(0.0));
    translate(picker, x - picker.x, y - picker.y);
}

fn layout_modal_dialog(dialog: &mut BoxNode, width: f64, height: f64, l: &Layout) {
    let props = dialog.props.clone();
    let width_auto = matches!(props.width, None | Some(Length::Auto));
    let containing_width = if width_auto {
        dialog.props.width = None;
        max_content_width(dialog, l).min(width)
    } else {
        width
    };
    dialog.props.margin = [Length::Px(0.0); 4];
    layout_block_f(dialog, 0.0, 0.0, containing_width, l, &mut Vec::new(), (0.0, 0.0, width, height));
    dialog.props.width = props.width;
    dialog.props.margin = props.margin;
    let place = |extent: f64, size: f64, start: usize, end: usize| {
        let offset = |side: usize| props.offset[side].map(|value| l.resolve_len(&value, &props, Some(extent)));
        let margin = |side: usize| l.resolve_len(&props.margin[side], &props, Some(width));
        match (offset(start), offset(end)) {
            (Some(before), Some(after))
                if matches!(props.margin[start], Length::Auto) && matches!(props.margin[end], Length::Auto) =>
            {
                before + ((extent - before - after - size) / 2.0).max(0.0)
            }
            (Some(before), _) => before + margin(start),
            (_, Some(after)) => extent - after - size - margin(end),
            _ => margin(start),
        }
    };
    let x = place(width, dialog.width, 3, 1);
    let y = place(height, dialog.height, 0, 2);
    translate(dialog, x - dialog.x, y - dialog.y);
}

struct InlineControl {
    label: String,
    appearance: ControlAppearance,
    range_ticks: Option<std::sync::Arc<Vec<f64>>>,
    focused: bool,
    selection: Option<[usize; 2]>,
    placeholder_style: Option<Box<ControlPlaceholderStyle>>,
}

#[derive(Clone, Copy)]
enum InlineBreak {
    Element(ClearSide),
    PreservedLineFeed,
}

/// One inline item: a text run or a replaced box.
struct InlineItem {
    text: Option<String>,
    baseline_shift: f64,
    background: Option<donnatella_css::Color>,
    first_letter_bytes: Option<Box<std::ops::Range<usize>>>,
    replaced: Option<(f64, f64)>, // (w, h)
    natural_size: Option<(f64, f64)>,
    image_object_style: Option<std::sync::Arc<crate::box_tree::ImageObjectStyle>>,
    /// the picture of a replaced item that is an inline `<svg>`
    inline_svg: Option<std::sync::Arc<(donnatella_dom::Document, NodeId)>>,
    /// `display: inline-block` box (non-replaced): carried whole so its
    /// children can be laid out shrink-to-fit when the line is flushed
    ibox: Option<BoxNode>,
    /// precomputed width for `ibox` items (shrink-to-fit result)
    fixed_w: f64,
    /// Inline-start whitespace borrowed by a ruby annotation overhang.
    ruby_overhang_left: f64,
    element: Option<NodeId>,
    generated_from: Option<NodeId>,
    alt_text: Option<String>,
    control: Option<InlineControl>,
    /// Replaced boxes keep their whole style: backgrounds, borders, padding.
    style: Option<Box<ResolvedProps>>,
    font: FontSpec,
    color: donnatella_css::Color,
    line_height: f64,
    line_break: Option<InlineBreak>,
    soft_break: bool,  // <wbr>
    inside_marker: bool,
    preserve_whitespace: bool,
    own_inline_color: bool,
    can_wrap: bool,
    nowrap: bool,
    break_spaces: bool,
    letter_spacing: f64,
    tab_size: f64,
    word_spacing: f64,
    text_decoration: crate::box_tree::TextDecoration,
    visibility: crate::box_tree::Visibility,
    bidi_overrides: Vec<(NodeId, crate::box_tree::Direction)>,
    bidi_scopes: Vec<crate::box_tree::BidiScope>,
    resolved_bidi_level: Option<u8>,
    bidi_ghost: bool,
    shaping_group: Option<usize>,
}

impl InlineItem {
    fn atomic(node: BoxNode, width: f64, line_height: f64, baseline_shift: f64) -> Self {
        let p = &node.props;
        Self {
            text: None,
            baseline_shift,
            background: None,
            first_letter_bytes: None,
            replaced: None,
            natural_size: None,
            image_object_style: None,
            inline_svg: None,
            fixed_w: width,
            ruby_overhang_left: 0.0,
            element: node.element,
            generated_from: node.generated_from,
            alt_text: None,
            font: p.font.clone(),
            control: None,
            style: None,
            color: p.color,
            line_height,
            line_break: None,
            soft_break: false,
            inside_marker: false,
            preserve_whitespace: false,
            own_inline_color: false,
            can_wrap: true,
            nowrap: false,
            break_spaces: false,
            letter_spacing: 0.0,
            tab_size: 8.0,
            word_spacing: 0.0,
            text_decoration: Default::default(),
            visibility: p.visibility,
            bidi_overrides: p.bidi_overrides.clone(),
            bidi_scopes: p.bidi_scopes.clone(),
            resolved_bidi_level: None,
            bidi_ghost: false,
            shaping_group: None,
            ibox: Some(node),
        }
    }

    fn text_piece(&self, text: String) -> Self {
        Self {
            text: Some(text),
            baseline_shift: self.baseline_shift,
            background: self.background,
            first_letter_bytes: None,
            replaced: None,
            natural_size: None,
            image_object_style: None,
            inline_svg: None,
            ibox: None,
            fixed_w: 0.0,
            ruby_overhang_left: 0.0,
            element: self.element,
            generated_from: self.generated_from,
            alt_text: None,
            control: None,
            style: None,
            font: self.font.clone(),
            color: self.color,
            line_height: self.line_height,
            line_break: None,
            soft_break: false,
            inside_marker: self.inside_marker,
            preserve_whitespace: self.preserve_whitespace,
            own_inline_color: self.own_inline_color,
            can_wrap: self.can_wrap,
            nowrap: self.nowrap,
            break_spaces: self.break_spaces,
            letter_spacing: self.letter_spacing,
            tab_size: self.tab_size,
            word_spacing: self.word_spacing,
            text_decoration: self.text_decoration.clone(),
            visibility: self.visibility,
            bidi_overrides: self.bidi_overrides.clone(),
            bidi_scopes: self.bidi_scopes.clone(),
            resolved_bidi_level: self.resolved_bidi_level,
            bidi_ghost: self.bidi_ghost,
            shaping_group: self.shaping_group,
        }
    }

    fn width(&self, l: &Layout) -> f64 {
        match &self.text {
            Some(text) => {
                let shaping = match self.bidi_overrides.last() {
                    Some(&(_, direction)) => TextShaping::Override(Some(direction)),
                    None => self.resolved_bidi_level.map_or(TextShaping::Plain, TextShaping::ResolvedLevel),
                };
                TextMeasurement {
                    font: &self.font,
                    letter_spacing: self.letter_spacing,
                    word_spacing: self.word_spacing,
                    shaping,
                }.width(text, l.metrics)
            }
            None => self
                .replaced
                .map(|(w, _)| w + self.fixed_w)
                .or_else(|| if self.ibox.is_some() { Some(self.fixed_w) } else { None })
                .unwrap_or(0.0),
        }
    }
}

/// A list-style image is followed by a space in the marker's font.
fn marker_image_gap(l: &Layout, props: &ResolvedProps) -> f64 {
    let letter = l.resolve_len(&props.letter_spacing, props, None);
    let word = l.resolve_len(&props.word_spacing, props, None);
    l.metrics.text_width_spacing(" ", &props.font, letter, word)
}

/// Measure the table at a local origin before line breaking so the
/// atomic inline item can reserve the table's used margin-box size.
fn inline_table_size(
    table: &mut BoxNode,
    containing_width: f64,
    l: &Layout,
    cb: Cb,
) -> (f64, f64) {
    for side in [1, 3] {
        if table.props.margin[side] == Length::Auto {
            table.props.margin[side] = Length::Px(0.0);
        }
    }
    let margin_width: f64 = [1, 3].into_iter()
        .map(|side| l.resolve_len(&table.props.margin[side], &table.props, Some(containing_width)))
        .sum();
    let height = layout_table_f(table, 0.0, 0.0, containing_width, l, &mut Vec::new(), cb);
    (table.width + margin_width, height)
}

/// Flatten inline-level boxes into measurable items. `avail` is the available
/// inline width (used for inline-block shrink-to-fit). Consumes the boxes so
/// inline-block boxes can be carried into the line for layout.
fn flatten_inline(
    boxes: Vec<BoxNode>, l: &Layout, avail: f64, cb: Cb, parent_shift: f64,
    parent_background: Option<donnatella_css::Color>, inline_parent: Option<&ResolvedProps>,
    vertical: bool, out: &mut Vec<InlineItem>, shaping_group: &mut usize,
) {
    for mut b in boxes {
        if b.ruby_inter_character {
            if let Some([block, inline]) = vertical_ruby_layout(&mut b, l, cb) {
                let base_inline = b
                    .props
                    .height
                    .map(|length| l.resolve_len(&length, &b.props, None))
                    .unwrap_or(0.0);
                let used_inline = inline.max(base_inline);
                if used_inline > inline {
                    let shift = if b.props.vertical_align == VAlign::Top {
                        0.0
                    } else {
                        (used_inline - inline) / 2.0
                    };
                    for row in &mut b.children { translate(row, 0.0, shift); }
                }
                b.width = block;
                b.height = used_inline;
                let [top, right, bottom, left] = inline_block_margins(&b, Some(avail), l);
                out.push(InlineItem::atomic(
                    b,
                    block + left + right,
                    used_inline + top + bottom,
                    parent_shift,
                ));
                continue;
            }
        }
        if vertical {
            if is_vertical_ruby_atom(&b) && vertical_atomic_dimensions(&b.props).is_some() {
                let [block, inline] = vertical_ruby_layout(&mut b, l, cb).expect("vertical ruby atom");
                b.width = inline;
                b.height = block;
                out.push(InlineItem::atomic(b, inline, block, parent_shift));
                continue;
            }
            if let Some([block, inline]) = vertical_atomic_size(&b, l) {
                if b.kind == BoxKind::Replaced {
                    resolve_replaced_edges(&mut b, None, l);
                } else if !b.children.is_empty() {
                    b.props.margin = [Length::Px(0.0); 4];
                    let mut context = l.with_containing_height(Some(inline));
                    if b.props.writing_mode.is_vertical() {
                        // The atom is a separate vertical formatting context.
                        context.inside_table_cell = false;
                    }
                    layout_block_f(&mut b, 0.0, 0.0, block, &context, &mut Vec::new(), cb);
                }
                b.width = inline;
                b.height = block;
                out.push(InlineItem::atomic(b, inline, block, parent_shift));
                continue;
            }
        }
        match b.kind {
            BoxKind::TextRun | BoxKind::Marker => {
                let spacing = (
                    l.resolve_len(&b.props.letter_spacing, &b.props, None),
                    l.resolve_len(&b.props.word_spacing, &b.props, None),
                );
                let deco = b.props.text_decoration.clone();
                let inside_marker = b.kind == BoxKind::Marker;
                if let Some((w, h)) = b.natural_size.filter(|_| inside_marker) {
                    out.push(InlineItem {
                        text: None,
                        baseline_shift: parent_shift,
                        background: parent_background,
                        first_letter_bytes: None,
                        replaced: Some((w, h)),
                        natural_size: Some((w, h)),
                        image_object_style: None,
                        inline_svg: None,
                        ibox: None,
                        fixed_w: marker_image_gap(l, &b.props),
                        ruby_overhang_left: 0.0,
                        element: b.element,
                        generated_from: b.generated_from,
                        alt_text: None,
                        control: None,
                        style: None,
                        font: b.props.font.clone(),
                        color: b.props.color,
                        line_height: l.line_height_px(&b.props).max(h),
                        line_break: None,
                        soft_break: false,
                        inside_marker,
                        preserve_whitespace: true,
                        own_inline_color: false,
                        can_wrap: b.props.white_space.wraps(),
                        nowrap: false,
                        break_spaces: false,
                        letter_spacing: 0.0,
                        tab_size: 8.0,

                        word_spacing: 0.0,
                        text_decoration: Default::default(),
                        visibility: b.props.visibility,
                        bidi_overrides: b.props.bidi_overrides.clone(),
                        bidi_scopes: b.props.bidi_scopes.clone(),
                        resolved_bidi_level: None,
                        bidi_ghost: false,
                        shaping_group: None,
                    });
                    continue;
                }
                // A standards-mode <br> ends its inline box. Its own styling
                // does not add height beyond the enclosing inline and block.
                let line_box = if b.forced_break && !vertical && !l.omit_inline_strut {
                    inline_parent
                } else {
                    Some(&b.props)
                };
                let mut item = InlineItem {
                    text: None,
                    baseline_shift: parent_shift,
                    background: parent_background,
                    first_letter_bytes: None,
                    replaced: None,
                    natural_size: None,
                    image_object_style: None,
                    inline_svg: None,
                    ibox: None,
                    fixed_w: 0.0,
                    ruby_overhang_left: 0.0,
                    element: b.element,
                    generated_from: b.generated_from,
                    alt_text: None,
                    control: None,
                    style: None,
                    font: line_box.unwrap_or(&b.props).font.clone(),
                    color: b.props.color,
                    line_height: line_box.map_or(0.0, |props| l.line_height_px(props)),
                    line_break: b.forced_break.then_some(InlineBreak::Element(b.props.clear)),
                    soft_break: b.soft_break,
                    inside_marker,
                    preserve_whitespace: b.props.white_space_pre,
                    own_inline_color: b.own_inline_color,
                    can_wrap: b.props.white_space.wraps(),
                    nowrap: b.props.white_space == crate::box_tree::WhiteSpace::Nowrap,
                    break_spaces: b.props.white_space == crate::box_tree::WhiteSpace::BreakSpaces,
                    letter_spacing: spacing.0,
                    tab_size: b.props.tab_size,

                    word_spacing: spacing.1,
                    text_decoration: deco,
                    visibility: b.props.visibility,
                    bidi_overrides: b.props.bidi_overrides.clone(),
                    bidi_scopes: b.props.bidi_scopes.clone(),
                    resolved_bidi_level: None,
                    bidi_ghost: false,
                    shaping_group: (!vertical && joinable_inline_fragment(&b)
                        && spacing == (0.0, 0.0) && !inside_marker)
                        .then_some(*shaping_group),
                };
                if b.soft_break {
                    *shaping_group += 1;
                }
                if item.line_break.is_some() || item.soft_break && b.props.white_space.wraps() {
                    out.push(item);
                } else if b.props.white_space.preserves_newlines() && !inside_marker {
                    for LineSegment { text, forced_break } in inline_text::line_segments(&b.text, true) {
                        if !text.is_empty() {
                            out.push(item.text_piece(text.to_string()));
                        }
                        if forced_break {
                            let mut line_break = item.text_piece(String::new());
                            line_break.line_break = Some(InlineBreak::PreservedLineFeed);
                            out.push(line_break);
                        }
                    }
                } else {
                    let text = if b.props.white_space.preserves_spaces() { b.text } else { inline_text::collapse_whitespace(&b.text) };
                    if !text.is_empty() {
                        item.text = Some(text);
                        out.push(item);
                    }
                }
            }
            BoxKind::Replaced => {
                let width_base = l.containing_width.or(Some(avail));
                resolve_replaced_edges(&mut b, width_base, l);
                let (w, h) = replaced_border_size(&b, l);
                let margin = b.props.margin.map(|length| l.resolve_len(&length, &b.props, width_base));
                let vertical_margin = if b.props.inline_embedded_alignment {
                    b.props.margin[0] = Length::Px(margin[0]);
                    b.props.margin[2] = Length::Px(margin[2]);
                    margin[0] + margin[2]
                } else {
                    0.0
                };
                b.props.margin[3] = Length::Px(margin[3]);
                b.props.margin[1] = Length::Px(margin[1]);
                let required_height = h + vertical_margin;
                let line_height = if !vertical && is_baseline_image(&b) {
                    required_height
                } else {
                    l.line_height_px(&b.props).max(required_height)
                };
                out.push(InlineItem {
                    text: None,
                    baseline_shift: parent_shift,
                    background: None,
                    first_letter_bytes: None,
                    replaced: Some((w, h)),
                    natural_size: b.natural_size,
                    image_object_style: b.image_object_style,
                    inline_svg: b.inline_svg.clone(),
                    ibox: None,
                    fixed_w: margin[3] + margin[1],
                    ruby_overhang_left: 0.0,
                    element: b.element,
                    generated_from: b.generated_from,
                    alt_text: b.alt_text.clone(),
                    control: b.control_label.map(|label| InlineControl {
                        label,
                        appearance: b.control_appearance,
                        range_ticks: b.range_ticks,
                        focused: b.focused,
                        selection: b.control_text_selection,
                        placeholder_style: b.control_placeholder_style,
                    }),
                    style: Some(Box::new(b.props.clone())),
                    font: b.props.font.clone(),
                    color: b.props.color,
                    line_height,
                    line_break: None,
                    soft_break: false,
                    inside_marker: false,
                    preserve_whitespace: false,
                    own_inline_color: false,
                    can_wrap: true,
                    nowrap: false,
                    break_spaces: false,
                    letter_spacing: 0.0,
                    tab_size: 8.0,
                    word_spacing: 0.0,
                    text_decoration: Default::default(),
                    visibility: b.props.visibility,
                    bidi_overrides: b.props.bidi_overrides.clone(),
                    bidi_scopes: b.props.bidi_scopes.clone(),
                    resolved_bidi_level: None,
                    bidi_ghost: false,
                    shaping_group: None,
                });
            }
            BoxKind::InlineBlock => {
                let line_height = l.line_height_px(&b.props);
                let (w, lh) = if b.props.display == Display::InlineTable {
                    let (width, height) = inline_table_size(&mut b, avail, l, cb);
                    (width, height.max(line_height))
                } else if !vertical && (vertical_block::supported(&b, l)
                    || is_vertical_flex(&b) || is_vertical_grid(&b))
                {
                    let available = avail.max(0.0);
                    let [width, height] = vertical_block::definite_border_box(&b, available, l).unwrap_or_else(|| {
                        let measured = l.measure_trial(&b, available, cb, None);
                        [measured.width, measured.height]
                    });
                    (width, height.max(line_height))
                } else if b.ruby_base_row.is_some() && vertical {
                    if let Some([block, inline]) = vertical_ruby_layout(&mut b, l, cb) {
                        b.width = inline;
                        b.height = block;
                        (inline, block.max(line_height))
                    } else {
                        (max_content_width(&b, l), line_height)
                    }
                } else if b.ruby_base_row.is_some() {
                    (max_content_width(&b, l), line_height)
                } else if b.props.display == Display::InlineGrid && b.fieldset.is_some()
                    && b.props.width.is_some_and(|width| width != Length::Auto)
                {
                    // Use the same specified width and CSS minimum for
                    // line measurement and final fieldset layout.
                    (block_geometry(&b, avail.max(0.0), l).width, line_height)
                } else if b.props.intrinsic_width.is_some()
                    || b.props.marquee_viewport && !b.props.width_auto
                {
                    // The default marquee size stretches its margin box to
                    // the containing block, independently of earlier items.
                    // An explicit width, including zero, can clip its text.
                    (block_geometry(&b, avail.max(0.0), l).width.max(0.0), line_height)
                } else if b.props.marquee_viewport {
                    let available = avail.max(0.0);
                    let edges = horizontal_edges(&b, Some(available), l);
                    let margin = inline_block_margins(&b, Some(available), l);
                    let preferred = max_content_width(&b, l) - inline_padding_and_border(&b.props, l) + edges;
                    let width = preferred.min(available - margin[1] - margin[3]).max(edges);
                    let insets = if b.props.box_sizing == BoxSizing::ContentBox { edges } else { 0.0 };
                    let width = l.clamp_width(width - insets, &b.props, available) + insets;
                    (width.max(edges), line_height)
                } else {
                    let available = avail.max(0.0);
                    let min_content = min_content_width(&b, l).min(available);
                    let width = match b.props.width {
                        Some(width) if width != Length::Auto => {
                            // A specified width can overflow the line.
                            let width = l.resolve_len(&width, &b.props, Some(available));
                            let edges = if b.props.box_sizing == BoxSizing::ContentBox && !b.button {
                                horizontal_edges(&b, Some(available), l)
                            } else {
                                0.0
                            };
                            (width + edges).max(min_content)
                        }
                        _ => max_content_width(&b, l).clamp(min_content, available),
                    };
                    (width, line_height)
                };
                // the item occupies its margin box on the line
                let margin = inline_block_margins(&b, Some(avail.max(0.0)), l);
                let w = w + margin[1] + margin[3];
                out.push(InlineItem::atomic(b, w, lh, parent_shift));
            }
            BoxKind::Inline | BoxKind::AnonymousBlock => {
                // inline elements wrap their text runs in an anonymous block;
                // flatten through both
                let own_shift = match b.props.vertical_align {
                    VAlign::Sub => b.props.font.size_px * 0.2,
                    VAlign::Super => -b.props.font.size_px * 0.35,
                    _ => 0.0,
                };
                if inline_shaping_edge(&b.props, 3) {
                    *shaping_group += 1;
                }
                flatten_inline(
                    b.children, l, avail, cb, parent_shift + own_shift,
                    b.props.background.filter(|color| color.a > 0.0).or(parent_background),
                    Some(&b.props), vertical, out, shaping_group,
                );
                if inline_shaping_edge(&b.props, 1) {
                    *shaping_group += 1;
                }
            }
            _ => *shaping_group += 1,
        }
    }
}

fn line_breaks_inside(text: &str) -> impl Iterator<Item = usize> + '_ {
    // The end of a text run is not itself a break opportunity.
    unicode_linebreak::linebreaks(text).filter_map(move |(offset, _)| {
        (offset < text.len()).then_some(offset)
    })
}

/// Reorder the already line-broken runs inside nested override scopes.
/// Pango shapes each run with the same override; reversing run order here
/// keeps styled fragments and spaces in visual order without reversing text.
fn reorder_overrides(items: &mut [(InlineItem, f64)], depth: usize, parent: crate::box_tree::Direction) {
    let mut start = 0;
    while start < items.len() {
        let Some(scope) = items[start].0.bidi_overrides.get(depth).copied() else { start += 1; continue };
        let mut end = start + 1;
        while end < items.len() && items[end].0.bidi_overrides.get(depth) == Some(&scope) { end += 1; }
        if scope.1 != parent { items[start..end].reverse(); }
        reorder_overrides(&mut items[start..end], depth + 1, scope.1);
        start = end;
    }
}

/// P2/P3 pick the first strong character outside directional isolates.
fn plaintext_direction(text: &str) -> crate::box_tree::Direction {
    use crate::box_tree::Direction;
    use donnatella_dom::Directionality;

    let mut isolates = 0usize;
    for ch in text.chars() {
        match ch {
            '\u{2066}'..='\u{2068}' => isolates += 1,
            '\u{2069}' => isolates = isolates.saturating_sub(1),
            _ if isolates == 0 => match donnatella_dom::strong_direction(ch) {
                Some(Directionality::Ltr) => return Direction::Ltr,
                Some(Directionality::Rtl) => return Direction::Rtl,
                None => {}
            },
            _ => {}
        }
    }
    Direction::Ltr
}

/// Resolve right-to-left text, isolation and explicit bidi controls with the
/// shaping backend's Unicode bidi engine.
/// Directional controls are temporary: the resulting fragments retain their
/// logical text and originating element for shaping and hit testing.
fn resolve_bidi_paragraph(
    original: &mut Vec<InlineItem>,
    l: &Layout,
    base: &mut crate::box_tree::Direction,
    force: bool,
    plaintext: bool,
) -> bool {
    use crate::box_tree::{BidiScope, BidiScopeKind, Direction};
    if !plaintext && !force && *base != Direction::Rtl && !original.iter().any(|item| {
        !item.bidi_scopes.is_empty()
            || item.text.as_ref().is_some_and(|text| text_needs_bidi_shaping(text, l))
    }) {
        return false;
    }
    let items = std::mem::take(original);
    let mut input = String::new();
    let mut ranges = Vec::with_capacity(items.len());
    let ending_controls = |scope: BidiScope| match scope.kind {
        BidiScopeKind::Embed | BidiScopeKind::Override => "\u{202c}",
        BidiScopeKind::Isolate | BidiScopeKind::Plaintext => "\u{2069}",
        BidiScopeKind::IsolateOverride => "\u{202c}\u{2069}",
    };
    let mut open: Vec<BidiScope> = Vec::new();
    for item in &items {
        let common = open
            .iter()
            .zip(&item.bidi_scopes)
            .take_while(|(a, b)| a == b)
            .count();
        for scope in open.drain(common..).rev() {
            input.push_str(ending_controls(scope));
        }
        for scope in &item.bidi_scopes[common..] {
            input.push_str(match (scope.kind, scope.direction) {
                (BidiScopeKind::Embed, Direction::Ltr) => "\u{202a}",
                (BidiScopeKind::Embed, Direction::Rtl) => "\u{202b}",
                (BidiScopeKind::Isolate, Direction::Ltr) => "\u{2066}",
                (BidiScopeKind::Isolate, Direction::Rtl) => "\u{2067}",
                (BidiScopeKind::Override, Direction::Ltr) => "\u{202d}",
                (BidiScopeKind::Override, Direction::Rtl) => "\u{202e}",
                (BidiScopeKind::IsolateOverride, Direction::Ltr) => "\u{2068}\u{202d}",
                (BidiScopeKind::IsolateOverride, Direction::Rtl) => "\u{2068}\u{202e}",
                (BidiScopeKind::Plaintext, _) => "\u{2068}",
            });
            open.push(*scope);
        }
        let start = input.len();
        if let Some(text) = &item.text {
            input.push_str(text);
        } else {
            input.push(if item.line_break.is_some() {
                '\u{2028}'
            } else if item.soft_break {
                '\u{200b}'
            } else {
                '\u{fffc}'
            });
        }
        ranges.push((start, input.len()));
    }
    for scope in open.into_iter().rev() {
        input.push_str(ending_controls(scope));
    }
    if plaintext {
        *base = plaintext_direction(&input);
    }
    let Some(levels) = l.metrics.bidi_levels(&input, *base) else {
        *original = items;
        return false;
    };
    // The resolver supplies logical ranges in order. Start each search at
    // the first overlapping range so many styled runs don't cause a full
    // paragraph scan per item.
    let overlapping = |start, end| levels[levels.partition_point(|&(_, b, _)| b <= start)..]
        .iter()
        .take_while(move |&&(a, _, _)| a < end);
    let level_at = |position| overlapping(position, position + 1)
        .next()
        .map_or(0, |entry| entry.2);
    // Validate backend byte ranges before splitting any original text.
    for &(start, end) in &ranges {
        let mut cursor = start;
        for &(a, b, _) in overlapping(start, end) {
            let a = a.max(start);
            let b = b.min(end);
            if a >= b {
                continue;
            }
            if a != cursor || !input.is_char_boundary(a) || !input.is_char_boundary(b) {
                *original = items;
                return false;
            }
            cursor = b;
        }
        if cursor != end {
            *original = items;
            return false;
        }
    }
    let mut resolved = Vec::new();
    let ghost_template = items.first().map(|item| item.text_piece(String::new()));
    let mut cursor = 0;
    for (item, (start, end)) in items.into_iter().zip(ranges)
    {
        // Isolate initiators and PDI participate in L2 even though they paint
        // no glyph. Retain zero-width entries until after visual reordering.
        for (offset, ch) in input[cursor..start].char_indices() {
            if matches!(ch, '\u{2066}'..='\u{2069}') {
                let pos = cursor + offset;
                let level = level_at(pos);
                let mut ghost = item.text_piece(String::new());
                ghost.bidi_ghost = true;
                ghost.resolved_bidi_level = Some(level);
                resolved.push(ghost);
            }
        }
        cursor = end;
        if let Some(text) = item.text.as_ref() {
            let mut chunks: Vec<(usize, usize, u8)> = Vec::new();
            for &(a, b, level) in overlapping(start, end) {
                let a = a.max(start);
                let b = b.min(end);
                if a >= b {
                    continue;
                }
                if let Some(last) = chunks
                    .last_mut()
                    .filter(|last| last.1 == a && last.2 == level)
                {
                    last.1 = b;
                } else {
                    chunks.push((a, b, level));
                }
            }
            if chunks.is_empty() {
                resolved.push(item);
                continue;
            }
            for (a, b, level) in chunks {
                let fragment = &text[a - start..b - start];
                let mut segment_start = 0;
                for (offset, ch) in fragment.char_indices() {
                    if !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                        continue;
                    }
                    if segment_start < offset {
                        let mut piece = item.text_piece(fragment[segment_start..offset].to_owned());
                        // Each Pango bidi run has a single resolved level;
                        // shaping by its parity reproduces both overrides and
                        // normal resolved directional runs.
                        piece.bidi_overrides.clear();
                        piece.resolved_bidi_level = Some(level);
                        resolved.push(piece);
                    }
                    // X9 removes embedding/override controls. Isolate
                    // controls participate in L1/L2 but paint no glyph.
                    if matches!(ch, '\u{2066}'..='\u{2069}') {
                        let mut ghost = item.text_piece(String::new());
                        ghost.bidi_ghost = true;
                        ghost.resolved_bidi_level = Some(level);
                        resolved.push(ghost);
                    }
                    segment_start = offset + ch.len_utf8();
                }
                if segment_start < fragment.len() {
                    let mut piece = item.text_piece(fragment[segment_start..].to_owned());
                    piece.bidi_overrides.clear();
                    piece.resolved_bidi_level = Some(level);
                    resolved.push(piece);
                }
            }
        } else {
            let level = level_at(start);
            let mut item = item;
            item.resolved_bidi_level = Some(level);
            resolved.push(item);
        }
    }
    if let Some(template) = ghost_template {
        for (offset, ch) in input[cursor..].char_indices() {
            if matches!(ch, '\u{2066}'..='\u{2069}') {
                let pos = cursor + offset;
                let level = level_at(pos);
                let mut ghost = template.text_piece(String::new());
                ghost.bidi_ghost = true;
                ghost.resolved_bidi_level = Some(level);
                resolved.push(ghost);
            }
        }
    }
    // Keep the resolved levels in logical order. Line breaking uses these
    // same levels, and each line performs L1/L2 after it is broken.
    *original = resolved;
    true
}

fn reorder_resolved_line(items: &mut Vec<(InlineItem, f64)>, base: crate::box_tree::Direction) {
    let base_level = u8::from(base == crate::box_tree::Direction::Rtl);
    // UAX #9 L1 resets trailing whitespace and isolate controls to the
    // paragraph level after the line's break positions are known.
    for (item, _) in items.iter_mut().rev() {
        if item.bidi_ghost
            || item.text.as_ref().is_some_and(|text| {
                text.chars()
                    .all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r'))
            })
        {
            item.resolved_bidi_level = Some(base_level);
        } else {
            break;
        }
    }
    let max = items
        .iter()
        .filter_map(|entry| entry.0.resolved_bidi_level)
        .max()
        .unwrap_or(base_level);
    let lowest = items
        .iter()
        .filter_map(|entry| entry.0.resolved_bidi_level)
        .filter(|level| level % 2 == 1)
        .min();
    if let Some(lowest) = lowest {
        for level in (lowest..=max).rev() {
            let mut i = 0;
            while i < items.len() {
                if items[i].0.resolved_bidi_level.unwrap_or(base_level) < level {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < items.len()
                    && items[i].0.resolved_bidi_level.unwrap_or(base_level) >= level
                {
                    i += 1;
                }
                items[start..i].reverse();
            }
        }
    }
    items.retain(|entry| !entry.0.bidi_ghost);
}

fn ruby_gap(left: Option<&str>, right: Option<&str>, spacing: RubySpacing) -> bool {
    let east_asian = |grapheme: &str| {
        use unicode_linebreak::BreakClass::*;
        let Some(first) = grapheme.chars().next() else { return false };
        if spacing == RubySpacing::Annotation && matches!(first, '\u{3100}'..='\u{312f}' | '\u{31a0}'..='\u{31bf}') {
            return false;
        }
        matches!(unicode_linebreak::break_property(first as u32),
            Ideographic | ConditionalJapaneseStarter | HangulLvSyllable | HangulLvtSyllable | HangulLJamo
        )
    };
    let word_separator = |grapheme: &str| {
        matches!(grapheme, " " | "\t" | "\u{00a0}" | "\u{1361}" | "\u{2000}" | "\u{2001}" |
            "\u{2002}" | "\u{2003}" | "\u{2004}" | "\u{2005}" | "\u{2006}" | "\u{2008}" |
            "\u{2009}" | "\u{200a}" | "\u{202f}" | "\u{205f}" | "\u{3000}")
    };
    let word_gap = || left.is_some_and(word_separator) && !right.is_some_and(word_separator);
    let cjk_gap = || left.is_some_and(east_asian) && right.is_some_and(east_asian);
    match spacing {
        RubySpacing::None => false,
        RubySpacing::InterWord => word_gap(),
        RubySpacing::InterCharacter => true,
        RubySpacing::Annotation => cjk_gap(),
        RubySpacing::Auto => word_gap() || cjk_gap(),
    }
}

/// Width of contiguous whitespace at one edge of a neighboring inline item.
fn edge_space_width(item: Option<&(InlineItem, f64)>, start: bool, l: &Layout) -> f64 {
    let Some((item, _)) = item else { return 0.0 };
    let Some(text) = item.text.as_deref() else { return 0.0 };
    let is_space = |ch: char| ch.is_whitespace() && ch != '\n' && ch != '\r';
    let edge = if start {
        text.chars().take_while(|&ch| is_space(ch)).collect::<String>()
    } else {
        text.chars().rev().take_while(|&ch| is_space(ch)).collect::<Vec<_>>()
            .into_iter().rev().collect::<String>()
    };
    if edge.is_empty() || edge_adjacent_to_punctuation(text, edge.len(), start) { 0.0 }
    else { l.metrics.text_width_spacing(&edge, &item.font, item.letter_spacing, item.word_spacing) }
}

fn edge_adjacent_to_punctuation(text: &str, edge_len: usize, start: bool) -> bool {
    let adjacent = if start {
        text.get(edge_len..).and_then(|rest| rest.chars().next())
    } else {
        text.get(..text.len().saturating_sub(edge_len)).and_then(|rest| rest.chars().next_back())
    };
    adjacent.is_some_and(|ch| matches!(unicode_linebreak::break_property(ch as u32),
        unicode_linebreak::BreakClass::OpenPunctuation | unicode_linebreak::BreakClass::ClosePunctuation))
}

/// Reduce an explicitly `ruby-overhang: spaces` ruby's line advance by the
/// whitespace it may overlap. Its actual box remains full width for painting.
fn ruby_spaces_overhang(items: &mut [(InlineItem, f64)], l: &Layout) -> bool {
    let is_ruby = |item: &InlineItem| item.ibox.as_ref().is_some_and(|ruby| {
        ruby.ruby_base_row.is_some() && !ruby.props.writing_mode.is_vertical()
            && ruby.props.ruby_overhang == RubyOverhang::Spaces
    });
    if !items.iter().any(|(item, _)| is_ruby(item)) { return false; }
    let mut left_requests = vec![0.0; items.len()];
    let mut right_requests = vec![0.0; items.len()];
    for index in 0..items.len() {
        let Some(ruby) = items[index].0.ibox.as_ref().filter(|_| is_ruby(&items[index].0)) else { continue };
        let Some(base_index) = ruby.ruby_base_row else { continue };
        let Some(base) = ruby.children.get(base_index) else { continue };
        let actual = items[index].1;
        let base_width = max_content_width(base, l).min(actual);
        let extra = (actual - base_width).max(0.0);
        if extra <= 0.0 { continue; }
        let left = edge_space_width(index.checked_sub(1).and_then(|i| items.get(i)), false, l);
        let right = edge_space_width(items.get(index + 1), true, l);
        let overlap = extra.min(left + right);
        left_requests[index] = left.min(overlap);
        right_requests[index] = (overlap - left_requests[index]).min(right);
    }

    // A whitespace-only item between adjacent ruby columns is visible from
    // both sides. Divide its measured advance between those requests so they
    // cannot each borrow the complete width and make the annotations collide.
    for index in 0..items.len() {
        let from_previous = if index > 0 { right_requests[index - 1] } else { 0.0 };
        let from_next = if index + 1 < items.len() { left_requests[index + 1] } else { 0.0 };
        let requested = from_previous + from_next;
        let available = items[index].1.max(0.0);
        if requested > available && requested > 0.0 {
            let scale = available / requested;
            if index > 0 { right_requests[index - 1] *= scale; }
            if index + 1 < items.len() { left_requests[index + 1] *= scale; }
        }
    }

    let mut changed = false;
    for index in 0..items.len() {
        let overlap = left_requests[index] + right_requests[index];
        if overlap > 0.0 {
            items[index].0.ruby_overhang_left = left_requests[index];
            items[index].1 = (items[index].1 - overlap).max(0.0);
            changed = true;
        }
    }
    changed
}

/// Insert alignment opportunities into a ruby row without changing its line breaks.
fn distribute_ruby_line(
    items: &mut Vec<(InlineItem, f64)>, line_width: f64, around: bool, spacing: RubySpacing, l: &Layout,
) -> (f64, f64, Vec<bool>) {
    let used: f64 = items.iter().map(|(_, width)| width).sum();
    let available = line_width - used;
    if available <= 0.0 || spacing == RubySpacing::None {
        return (available.max(0.0) / 2.0, 0.0, Vec::new());
    }
    let mut pieces = Vec::with_capacity(items.len());
    for (item, width) in std::mem::take(items) {
        let Some(text) = item.text.as_deref() else {
            pieces.push((item, width));
            continue;
        };
        let splits: Vec<_> = text.graphemes(true).zip(text.grapheme_indices(true).skip(1))
            .filter_map(|(left, (offset, right))| ruby_gap(Some(left), Some(right), spacing).then_some(offset))
            .collect();
        if splits.is_empty() {
            pieces.push((item, width));
            continue;
        }
        let first_piece = pieces.len();
        let mut start = 0;
        for end in splits.into_iter().chain(std::iter::once(text.len())) {
            let piece = item.text_piece(text[start..end].into());
            let advance = piece.width(l) + if end < text.len() { item.letter_spacing } else { 0.0 };
            pieces.push((piece, advance));
            start = end;
        }
        let rtl = item.bidi_overrides.last().map_or_else(
            || item.resolved_bidi_level.is_some_and(|level| level % 2 == 1),
            |scope| scope.1 == crate::box_tree::Direction::Rtl,
        );
        if rtl {
            pieces[first_piece..].reverse();
        }
    }

    let gaps: Vec<_> = pieces.windows(2).map(|pair| {
        let left = pair[0].0.text.as_deref().and_then(|text| text.graphemes(true).next_back());
        let right = pair[1].0.text.as_deref().and_then(|text| text.graphemes(true).next());
        ruby_gap(left, right, spacing)
    }).collect();
    let count = gaps.iter().filter(|&&gap| gap).count();
    let used: f64 = pieces.iter().map(|(_, width)| width).sum();
    *items = pieces;
    let available = (line_width - used).max(0.0);
    if count == 0 {
        return (available / 2.0, 0.0, gaps);
    }
    let extra = available / (count + usize::from(around)) as f64;
    (if around { extra / 2.0 } else { 0.0 }, extra, gaps)
}

fn is_baseline_image(item: &BoxNode) -> bool {
    item.props.inline_embedded_alignment
        && item.kind == BoxKind::Replaced
        && item.props.is_html_image
        && item.props.display != Display::Block
        && item.props.vertical_align == VAlign::Baseline
}

/// Reconcile embedded margin boxes with the line's alignment edges.
fn align_inline_embedded(
    items: &mut [BoxNode], line_y: f64, height: f64, other_strut: f64,
    run_heights: &[f64], parent: Option<&ResolvedProps>, l: &Layout,
) -> f64 {
    if !items.iter().any(|item| {
        item.props.inline_embedded_alignment
            && match item.props.vertical_align {
                VAlign::Top => false,
                VAlign::Baseline => is_baseline_image(item),
                _ => true,
            }
    }) {
        return height;
    }

    let mut text_baseline = items.iter().zip(run_heights).filter(|(item, _)| {
        item.kind == BoxKind::TextRun && !item.text.trim().is_empty()
    })
        .map(|(item, &line_height)| {
            let natural = l.metrics.natural_line_height(&item.props.font);
            l.metrics.text_baseline(&item.text, &item.props.font)
                + (line_height - natural) / 2.0
        })
        .reduce(f64::max);
    let mut parent_descent = None;
    let margin = |item: &BoxNode, side: usize| {
        l.resolve_len(&item.props.margin[side], &item.props, None)
    };
    if let Some(image) = items.iter().find(|item| is_baseline_image(item)) {
        // The zero-width strut takes its font and line-height from the line's
        // container. A replaced image contributes its margin box instead.
        if !l.omit_inline_strut {
            let props = parent.unwrap_or(&image.props);
            let line_height = l.line_height_px(props);
            let leading = (line_height - l.metrics.natural_line_height(&props.font)) / 2.0;
            let baseline = l.metrics.text_baseline("", &props.font) + leading;
            parent_descent = Some(line_height - baseline);
            text_baseline = Some(text_baseline.map_or(baseline, |text| text.max(baseline)));
        } else if text_baseline.is_none() {
            // With no strut or text, align the images at the deepest margin edge.
            text_baseline = items.iter().filter(|item| is_baseline_image(item))
                .map(|item| item.height + margin(item, 0) + margin(item, 2))
                .reduce(f64::max);
        }
        if let Some(target) = text_baseline {
            for (item, _) in items.iter_mut().zip(run_heights).filter(|(item, _)| {
                item.kind == BoxKind::TextRun && !item.text.trim().is_empty()
            }) {
                let baseline = l.metrics.text_baseline(&item.text, &item.props.font);
                item.y += target - baseline;
            }
        }
    }
    let mut top = line_y;
    let mut bottom = line_y + other_strut;
    if let (Some(descent), Some(baseline)) = (parent_descent, text_baseline) {
        bottom = bottom.max(line_y + baseline + descent);
    }
    let mut edge_height = 0.0f64;
    for item in items.iter_mut() {
        if !item.props.inline_embedded_alignment
            || (item.props.vertical_align == VAlign::Baseline && !is_baseline_image(item))
        {
            if matches!(item.kind, BoxKind::Replaced | BoxKind::InlineBlock) {
                bottom = bottom.max(item.y + item.height);
            }
            continue;
        }
        let mt = margin(item, 0);
        let mb = margin(item, 2);
        let outer_height = item.height + mt + mb;
        let align = item.props.vertical_align;
        if matches!(align, VAlign::Top | VAlign::Bottom) {
            edge_height = edge_height.max(outer_height);
            continue;
        }
        let font_baseline = l.metrics.text_baseline("", &item.props.font);
        let line_height = l.line_height_px(&item.props).max(other_strut);
        let leading = (line_height - l.metrics.natural_line_height(&item.props.font)) / 2.0;
        let baseline = text_baseline.unwrap_or(font_baseline + leading);
        let y = line_y + mt + match align {
            VAlign::Baseline if is_baseline_image(item) => baseline - outer_height,
            VAlign::Middle => baseline - item.props.font.size_px / 4.0 - outer_height / 2.0,
            VAlign::BaselineMiddle => baseline - outer_height / 2.0,
            VAlign::TextTop => baseline - font_baseline,
            _ => 0.0,
        };
        translate(item, 0.0, y - item.y);
        top = top.min(y - mt);
        bottom = bottom.max(y + item.height + mb);
    }

    let shift = line_y - top;
    let height = (bottom - top).max(edge_height);
    for item in items {
        let dy = if item.props.inline_embedded_alignment {
            match item.props.vertical_align {
                VAlign::Top => line_y + margin(item, 0) - item.y,
                VAlign::Bottom => line_y + height - item.height - margin(item, 2) - item.y,
                _ => shift,
            }
        } else {
            shift
        };
        if dy != 0.0 {
            translate(item, 0.0, dy);
        }
    }
    height
}

#[derive(Clone, Copy)]
struct VerticalLineStrut {
    height: f64,
    baseline: f64,
    alphabetic: bool,
}

impl VerticalLineStrut {
    fn run_baseline(self, text: &str, font: &FontSpec, height: f64, l: &Layout) -> f64 {
        if self.alphabetic {
            let leading = (height - l.metrics.natural_line_height(font)) / 2.0;
            leading + l.metrics.text_baseline(text, font)
        } else {
            height / 2.0
        }
    }
}

#[derive(Default)]
struct InitialLineColors {
    line: Option<donnatella_css::Color>,
    letter: Option<donnatella_css::Color>,
}

impl InitialLineColors {
    fn from_inline_run(run: &BoxNode) -> Self {
        let letter = match run.first_letter_color.as_deref() {
            Some(crate::box_tree::FirstLetterColor::Line(color)) => Some(*color),
            _ => None,
        };
        Self { line: run.first_line_color.as_deref().copied(), letter }
    }
}

struct LineBuilder<'f> {
    lines: Vec<BoxNode>,
    cur: Vec<(InlineItem, f64)>,
    /// Styled pieces between wrap opportunities form one unbreakable word.
    word: Vec<(InlineItem, f64)>,
    cur_width: f64,
    cur_height: f64,
    line_y: f64,
    x: f64,
    width: f64,
    align: TextAlign,
    /// `text-align-last` (None = auto)
    align_last: Option<TextAlign>,
    direction: crate::box_tree::Direction,
    paragraph_bidi: bool,
    join_text: bool,
    /// break inside words when they don't fit (`word-break: break-all`,
    /// `line-break: anywhere`)
    break_all: bool,
    /// whether soft wraps are allowed (`white-space` nowrap/pre = false)
    can_wrap: bool,
    floats: &'f [FloatRect],
    /// `text-indent`: extra space at the start of the first line only
    first_indent: f64,
    horizontal_parent: Option<&'f ResolvedProps>,
    vertical_strut: Option<VerticalLineStrut>,
    first_vertical_baseline: Option<f64>,
    line_colors: InitialLineColors,
}

/// Find the initial letter in logical order after line breaking, before
/// bidi reorders the pieces. Only the paint range is recorded.
fn mark_first_letter(items: &mut [(InlineItem, f64)]) {
    use crate::first_letter::{InitialText, initial_text};
    let mut prefix = None;
    for index in 0..items.len() {
        let item = &items[index].0;
        if item.bidi_ghost || item.inside_marker {
            continue;
        }
        let Some(text) = item.text.as_deref() else { return };
        match initial_text(text) {
            InitialText::Empty => {}
            InitialText::Blocked => return,
            InitialText::Prefix(bytes) => {
                prefix.get_or_insert((index, bytes));
            }
            InitialText::Letter(bytes) => {
                if let Some((start, punctuation)) = prefix {
                    let opening = &items[start].0;
                    let same_text = opening.element.is_some() && opening.element == item.element;
                    let same_generated = opening.generated_from.is_some()
                        && opening.generated_from == item.generated_from;
                    // Choose the initial part when the text crosses inline
                    // elements. Keep punctuation and letter from one text node.
                    items[start].0.first_letter_bytes = Some(Box::new(punctuation));
                    if !same_text && !same_generated {
                        return;
                    }
                }
                items[index].0.first_letter_bytes = Some(Box::new(bytes));
                return;
            }
        }
    }
}

fn measure_joined_word(word: &mut [(InlineItem, f64)], l: &Layout) {
    let mut remaining = word;
    while let Some((first, _)) = remaining.first() {
        let Some(group) = first.shaping_group else {
            remaining = &mut remaining[1..];
            continue;
        };
        let count = remaining.iter().take_while(|(item, _)| {
            item.shaping_group == Some(group) && item.can_wrap == first.can_wrap && item.font == first.font
        }).count();
        let (pieces, rest) = remaining.split_at_mut(count);
        if (2..=inline_text::MAX_JOINED_FRAGMENTS).contains(&pieces.len()) {
            if let Some(fragments) = pieces.iter().map(|(item, _)| item.text.as_deref()).collect::<Option<Vec<_>>>() {
                if let Some(advances) = inline_text::joined_advances(l.metrics, &fragments, &pieces[0].0.font) {
                    for ((_, width), advance) in pieces.iter_mut().zip(advances) {
                        *width = advance;
                    }
                }
            }
        }
        remaining = rest;
    }
}

impl<'f> LineBuilder<'f> {
    fn new(
        x: f64,
        y: f64,
        width: f64,
        align: TextAlign,
        align_last: Option<TextAlign>,
        direction: crate::box_tree::Direction,
        break_all: bool,
        can_wrap: bool,
        floats: &'f [FloatRect],
        first_indent: f64,
    ) -> Self {
        LineBuilder {
            lines: Vec::new(),
            cur: Vec::new(),
            word: Vec::new(),
            cur_width: 0.0,
            cur_height: 0.0,
            line_y: y,
            x,
            width,
            align,
            align_last,
            direction,
            paragraph_bidi: false,
            join_text: false,
            break_all,
            can_wrap,
            floats,
            first_indent,
            horizontal_parent: None,
            vertical_strut: None,
            first_vertical_baseline: None,
            line_colors: InitialLineColors::default(),
        }
    }

    /// Resolve logical alignment values against `direction`.
    fn physical(&self, a: TextAlign) -> TextAlign {
        use crate::box_tree::Direction::*;
        match a {
            TextAlign::Start | TextAlign::MatchParent => match self.direction {
                Ltr => TextAlign::Left,
                Rtl => TextAlign::Right,
            },
            TextAlign::End => match self.direction {
                Ltr => TextAlign::Right,
                Rtl => TextAlign::Left,
            },
            other => other,
        }
    }

    /// Alignment for a line; `is_last` selects `text-align-last` (auto: like
    /// start, except a justified last line is not stretched).
    fn effective_align(&self, is_last: bool) -> TextAlign {
        if !is_last {
            return self.physical(self.align);
        }
        match self.align_last {
            Some(TextAlign::Justify) => TextAlign::JustifyAll,
            Some(a) => self.physical(a),
            None => {
                if self.align == TextAlign::Justify {
                    self.physical(TextAlign::Start)
                } else {
                    self.physical(self.align)
                }
            }
        }
    }

    fn push(&mut self, item: InlineItem, l: &Layout) {
        let w = item.width(l);
        self.cur_height = self.cur_height.max(item.line_height);
        self.cur.push((item, w));
        self.cur_width += w;
    }

    /// How far floats on each side reach into a line of `height` at `line_y`.
    fn intrusions(&self, height: f64) -> (f64, f64) {
        let reach = |side| float_intrusion(
            self.floats, self.line_y, self.line_y + height.max(1.0), side, self.x, self.x + self.width,
        );
        (reach(FloatSide::Left), reach(FloatSide::Right))
    }

    /// Room for text on the current line if it becomes `height` tall.
    fn available(&self, height: f64) -> f64 {
        let (left, right) = self.intrusions(self.cur_height.max(height));
        let indent = if self.lines.is_empty() { self.first_indent } else { 0.0 };
        (self.width - left - right - indent).max(0.0)
    }

    fn fits(&self, w: f64, height: f64) -> bool {
        // nowrap / pre: no soft wraps
        !self.can_wrap
            || self.cur_width == 0.0
            // Sums of widths can be off by a rounding error.
            || self.cur_width + w <= self.available(height) + 0.01
    }

    /// Move a line that is too narrow for `w` below the floats beside it.
    fn clear_narrow_line(&mut self, w: f64, height: f64) {
        while w > self.available(height) + 0.01 {
            let bottom = self.line_y + self.cur_height.max(height).max(1.0);
            let next = self.floats.iter()
                .filter(|float| float.w > 0.0 && float.intrudes(self.line_y, bottom))
                .filter(|float| float.x < self.x + self.width && float.x + float.w > self.x)
                .map(|float| float.y + float.h)
                .fold(f64::INFINITY, f64::min);
            if !next.is_finite() || next <= self.line_y {
                break;
            }
            self.line_y = next;
        }
    }

    fn flush(&mut self, l: &Layout, cb: Cb, line_break: Option<&InlineItem>) {
        self.flush_impl(l, cb, line_break, false)
    }

    fn flush_last(&mut self, l: &Layout, cb: Cb) {
        self.flush_impl(l, cb, None, true)
    }

    fn flush_impl(&mut self, l: &Layout, cb: Cb, line_break: Option<&InlineItem>, is_last: bool) {
        if self.cur.is_empty() && line_break.is_none() {
            return;
        }
        if self.lines.is_empty() && self.line_colors.letter.is_some() {
            mark_first_letter(&mut self.cur);
        }
        let isolated = self.paragraph_bidi;
        if isolated {
            reorder_resolved_line(&mut self.cur, self.direction);
        }
        if !isolated { reorder_overrides(&mut self.cur, 0, crate::box_tree::Direction::Ltr); }
        if ruby_spaces_overhang(&mut self.cur, l) {
            self.cur_width = self.cur.iter().map(|entry| entry.1).sum();
        }
        if self.cur.is_empty() && line_break.is_none() {
            return;
        }
        let line_break = line_break.filter(|item| {
            self.vertical_strut.is_some() || !l.omit_inline_strut || self.cur.is_empty()
                || matches!(item.line_break, Some(InlineBreak::PreservedLineFeed))
        });
        let break_height = line_break.map(|item| item.line_height);
        let h0 = self.cur_height.max(break_height.unwrap_or(0.0));
        // shrink the line box around floats intruding into this line's band
        if self.cur_width > 0.0 {
            self.clear_narrow_line(self.cur_width, h0);
        }
        let (left_intr, right_intr) = self.intrusions(h0);
        let first = self.lines.is_empty();
        let line_x = self.x + left_intr + if first { self.first_indent } else { 0.0 };
        let line_w = (self.width - left_intr - right_intr - if first { self.first_indent } else { 0.0 }).max(0.0);
        let align = self.effective_align(is_last);
        // justify: stretch word gaps on every line but the last (unless
        // justify-all / explicit text-align-last: justify)
        let justify = matches!(align, TextAlign::Justify | TextAlign::JustifyAll)
            && (!is_last || align == TextAlign::JustifyAll);
        let n_spaces = self
            .cur
            .iter()
            .filter(|(it, _)| it.text.as_deref().map_or(false, |t| t.trim().is_empty() && !t.is_empty()))
            .count();
        let extra = if justify && n_spaces > 0 {
            ((line_w - self.cur_width) / n_spaces as f64).max(0.0)
        } else {
            0.0
        };
        // Ruby distributes the available space in the already reordered line.
        let free = line_w - self.cur_width;
        let (offset, ruby_extra, ruby_gaps) = match align {
            TextAlign::RubyJustify { around, spacing } => {
                distribute_ruby_line(&mut self.cur, line_w, around, spacing, l)
            }
            // Overlong lines align to the inline start and overflow at the end.
            _ if free < 0.0 => {
                let start = if self.direction == crate::box_tree::Direction::Rtl { free } else { 0.0 };
                (start, 0.0, Vec::new())
            }
            TextAlign::Center => (free / 2.0, 0.0, Vec::new()),
            TextAlign::Right => (free, 0.0, Vec::new()),
            _ => (0.0, 0.0, Vec::new()),
        };
        let mut cx = line_x + offset;
        let mut h = h0;
        let mut placed: Vec<BoxNode> = Vec::new();
        let mut run_heights: Vec<f64> = self.cur.iter().map(|(item, _)| item.line_height).collect();
        let run_margins: Vec<(f64, f64)> = self.cur.iter().map(|(item, _)| {
            let props = item.ibox.as_ref().map(|node| &node.props).or(item.style.as_deref());
            props.map_or((0.0, 0.0), |props| {
                (l.resolve_len(&props.margin[0], props, Some(self.width)),
                 l.resolve_len(&props.margin[2], props, Some(self.width)))
            })
        }).collect();
        let other_strut = self.cur.iter()
            .filter(|(item, _)| {
                let props = item.style.as_deref().or_else(|| item.ibox.as_ref().map(|b| &b.props));
                props.is_none_or(|props| !props.inline_embedded_alignment)
            })
            .map(|(item, _)| item.line_height)
            .fold(break_height.unwrap_or(0.0), f64::max);
        for (index, (item, mut w)) in self.cur.drain(..).enumerate() {
            let layout_w = item.fixed_w.max(w);
            let ruby_x = cx - item.ruby_overhang_left;
            let ruby_gap = if ruby_gaps.get(index) == Some(&true) { ruby_extra } else { 0.0 };
            let is_space = item.text.as_deref().map_or(false, |t| !t.is_empty() && t.trim().is_empty());
            if is_space && extra > 0.0 {
                w += extra;
            }
            if let Some(mut ib) = item.ibox {
                if ib.ruby_inter_character {
                    let [top, right, bottom, left] = inline_block_margins(&ib, Some(self.width), l);
                    translate(&mut ib, cx + left, self.line_y + top);
                    ib.used_inline_margin =
                        (top != 0.0 || right != 0.0 || bottom != 0.0 || left != 0.0)
                            .then(|| Box::new([top, right, bottom, left]));
                    h = h.max(top + ib.height + bottom);
                    placed.push(ib);
                    cx += w + ruby_gap;
                    continue;
                }
                if self.vertical_strut.is_some() {
                    if ib.ruby_base_row.is_some() && ib.props.writing_mode.is_vertical() {
                        run_heights[index] = ib.height;
                    }
                    ib.x = cx;
                    ib.y = self.line_y;
                    ib.inline_baseline_shift = item.baseline_shift;
                    placed.push(ib);
                    cx += w + ruby_gap;
                    continue;
                }
                if ib.props.display == Display::InlineTable {
                    let (dx, dy) = if ib.props.position == Position::Relative {
                        relative_offset(&ib.props, l, [Some(self.width), l.containing_height])
                    } else {
                        (0.0, 0.0)
                    };
                    translate(&mut ib, cx + dx, self.line_y + dy);
                    placed.push(ib);
                    cx += w + ruby_gap;
                    continue;
                }
                let [top, right, bottom, left] = inline_block_margins(&ib, Some(self.width), l);
                if vertical_block::supported(&ib, l) || is_vertical_flex(&ib) || is_vertical_grid(&ib) {
                    ib.props.margin = [Length::Px(0.0); 4];
                    layout_block_f(&mut ib, cx + left, self.line_y + top, self.width, l, &mut Vec::new(), cb);
                    let margin = [top, right, bottom, left];
                    ib.used_inline_margin = (margin != [0.0; 4]).then(|| Box::new(margin));
                } else if let Some((tracks, _)) = ruby_segment_widths(&ib, l) {
                    layout_ruby_segment(&mut ib, ruby_x, self.line_y, layout_w, &tracks, l, cb);
                } else {
                    // lay out the inline-block's contents shrink-to-fit inside its margins
                    let inner = layout_w - left - right;
                    let base = if ib.props.marquee_viewport { self.width } else { inner };
                    let p = ib.props.clone();
                    let hpb = horizontal_edges(&ib, Some(base), l);
                    ib.props.margin = [Length::Px(0.0); 4];
                    let border_box = p.box_sizing == BoxSizing::BorderBox;
                    ib.props.width = Some(Length::Px((if border_box { inner } else { inner - hpb }).max(0.0)));
                    if let Some(height) = p.height.filter(Length::has_percent).filter(|_| l.containing_height.is_some()) {
                        ib.props.height = Some(Length::Px(l.resolve_len(&height, &p, l.containing_height)));
                    }
                    let mut tmp_floats = Vec::new();
                    layout_block_f(&mut ib, ruby_x + left, self.line_y + top, base, l, &mut tmp_floats, cb);
                    let margin = [top, right, bottom, left];
                    ib.used_inline_margin = (margin != [0.0; 4]).then(|| Box::new(margin));
                    if ib.props.inline_embedded_alignment {
                        ib.props.margin[0] = Length::Px(top);
                        ib.props.margin[2] = Length::Px(bottom);
                    }
                }
                ib.kind = BoxKind::InlineBlock;
                ib.x = ruby_x + left;
                ib.y = self.line_y + top;
                h = h.max(top + ib.height + bottom);
                placed.push(ib);
            } else {
                let kind = if item.inside_marker {
                    BoxKind::Marker
                } else if item.replaced.is_some() {
                    BoxKind::Replaced
                } else {
                    BoxKind::TextRun
                };
                let mut b = BoxNode::new(
                    kind,
                    item.element,
                    item.style.map(|style| *style).unwrap_or(ResolvedProps {
                        font: item.font,
                        color: item.color,
                        text_decoration: item.text_decoration.clone(),
                        letter_spacing: Length::Px(item.letter_spacing),
                        word_spacing: Length::Px(item.word_spacing),
                        visibility: item.visibility,
                        bidi_overrides: item.bidi_overrides,
                        resolved_bidi_level: item.resolved_bidi_level,
                        ..Default::default()
                    }),
                );
                b.generated_from = item.generated_from;
                b.x = cx;
                b.y = self.line_y;
                b.width = w;
                b.height = h0;
                b.text = item.text.unwrap_or_default();
                b.inline_baseline_shift = item.baseline_shift;
                if b.kind == BoxKind::TextRun {
                    b.props.background = item.background;
                    if first && !item.own_inline_color {
                        if let Some(color) = self.line_colors.line {
                            b.props.color = color;
                        }
                    }
                    if let (Some(bytes), Some(color)) = (item.first_letter_bytes, self.line_colors.letter) {
                        if *bytes == (0..b.text.len()) {
                            b.props.color = color;
                        } else if b.props.color != color {
                            b.first_letter_color = Some(Box::new(crate::box_tree::FirstLetterColor::Fragment {
                                bytes: *bytes, color,
                            }));
                        }
                    }
                }
                b.alt_text = item.alt_text;
                if let Some(control) = item.control {
                    b.control_label = Some(control.label);
                    b.control_text_selection = control.selection;
                    b.control_appearance = control.appearance;
                    b.range_ticks = control.range_ticks;
                    b.control_placeholder_style = control.placeholder_style;
                    b.focused = control.focused;
                }
                b.inline_svg = item.inline_svg;
                b.natural_size = item.natural_size;
                b.image_object_style = item.image_object_style;
                if let Some((rw, rh)) = item.replaced {
                    b.x += l.resolve_len(&b.props.margin[3], &b.props, None);
                    if b.props.inline_embedded_alignment {
                        b.y += l.resolve_len(&b.props.margin[0], &b.props, None);
                    }
                    b.width = rw;
                    b.height = rh;
                }
                placed.push(b);
            }
            cx += w + ruby_gap;
        }
        let ruby = placed.iter().any(|item| item.ruby_base_row.is_some());
        let text_only = placed.iter().all(|item| {
            matches!(item.kind, BoxKind::TextRun | BoxKind::Marker) && item.natural_size.is_none()
        });
        if let Some(strut) = self.vertical_strut {
            let baselines: Vec<_> = placed.iter().zip(&run_heights).map(|(item, &height)| {
                let baseline = if item.kind != BoxKind::TextRun && strut.alphabetic {
                    // An atomic inline without a line box synthesizes its
                    // alphabetic baseline at the line-under edge.
                    height
                } else {
                    strut.run_baseline(&item.text, &item.props.font, height, l)
                };
                baseline - item.inline_baseline_shift
            }).collect();
            let mut before = strut.baseline;
            let mut after = strut.height - strut.baseline;
            for (&baseline, &height) in baselines.iter().zip(&run_heights) {
                before = before.max(baseline);
                after = after.max(height - baseline);
            }
            self.first_vertical_baseline.get_or_insert(before);
            h = (before + after).max(h);
            for ((item, baseline), &height) in placed.iter_mut().zip(baselines).zip(&run_heights) {
                item.y += before - baseline;
                item.height = height;
            }
        } else if ruby {
            h = h.max(align_ruby_line(&mut placed, self.line_y, l));
        } else if text_only {
            // Each run's resolved font can have a different ascent, even when
            // CSS font properties match (for example a fallback Hebrew font).
            // Align them to the largest content or font-strut baseline.
            let block_strut = self.horizontal_parent.filter(|_| !l.omit_inline_strut);
            let (target, baselines) = {
                let mut target = f64::NEG_INFINITY;
                let mut descent = f64::NEG_INFINITY;
                let mut struts: Vec<(&FontSpec, f64)> = Vec::new();
                let mut baselines = Vec::with_capacity(placed.len());
                let mut add_strut = |font: &FontSpec, line_height: f64| {
                    let baseline = l.metrics.text_baseline("", font)
                        + (line_height - l.metrics.natural_line_height(font)) / 2.0;
                    target = target.max(baseline);
                    descent = descent.max(line_height - baseline);
                };
                if let Some(parent) = block_strut {
                    add_strut(&parent.font, l.line_height_px(parent));
                }
                if let Some(item) = line_break.filter(|item| item.line_height > 0.0) {
                    add_strut(&item.font, item.line_height);
                }
                for (item, line_height) in placed.iter().zip(&run_heights) {
                    if item.text.is_empty() {
                        baselines.push(None);
                        continue;
                    }
                    let font = &item.props.font;
                    // Half of what the line height adds to the font's own
                    // height goes above the text.
                    let leading = (line_height - l.metrics.natural_line_height(font)) / 2.0;
                    let strut = leading + if let Some((_, baseline)) = struts.iter().find(|(known, _)| *known == font) {
                        *baseline
                    } else {
                        let baseline = l.metrics.text_baseline("", font);
                        struts.push((font, baseline));
                        baseline
                    };
                    let baseline = l.metrics.text_baseline(&item.text, font);
                    let ascent = baseline + leading;
                    target = target.max(ascent).max(strut);
                    descent = descent.max(line_height - strut);
                    baselines.push(Some(baseline));
                }
                h = h.max(target + descent);
                (target, baselines)
            };
            for (item, baseline) in placed.iter_mut().zip(baselines) {
                if let Some(baseline) = baseline {
                    item.y += target - baseline;
                }
            }
        }
        if !ruby && self.vertical_strut.is_none() {
            if let Some(height) = align_atomic_inline_baselines(&mut placed, &run_heights, &run_margins, self.line_y, l) {
                h = h.max(height);
            } else {
                h = align_inline_embedded(&mut placed, self.line_y, h, other_strut, &run_heights, self.horizontal_parent, l);
            }
        }
        if self.vertical_strut.is_none() {
            for item in &mut placed {
                if item.kind == BoxKind::TextRun && item.inline_baseline_shift != 0.0 {
                    translate(item, 0.0, item.inline_baseline_shift);
                }
            }
        }
        if self.vertical_strut.is_none() && placed.iter().any(|item| item.kind == BoxKind::TextRun && item.inline_baseline_shift != 0.0) {
            let mut line_top = 0.0f64;
            let mut line_bottom = h;
            for (item, &run_height) in placed.iter().zip(&run_heights)
                .filter(|(item, _)| item.kind == BoxKind::TextRun && !item.text.is_empty() && item.inline_baseline_shift != 0.0)
            {
                let natural = l.metrics.natural_line_height(&item.props.font);
                let run_height = run_height.max(natural);
                let leading = (run_height - natural) / 2.0;
                let top = item.y - self.line_y - leading;
                line_top = line_top.min(top);
                line_bottom = line_bottom.max(top + run_height);
            }
            if line_top < 0.0 || line_bottom > h {
                for item in &mut placed {
                    translate(item, 0.0, -line_top);
                }
                h = line_bottom - line_top;
            }
        }
        let mut line = BoxNode::new(BoxKind::Line, None, ResolvedProps::default());
        line.x = line_x;
        line.y = self.line_y;
        line.width = line_w;
        line.height = h;
        for mut b in placed {
            // text runs take the (possibly inline-block-grown) line height;
            // replaced/inline-block boxes keep their own height
            if self.vertical_strut.is_none() && matches!(b.kind, BoxKind::TextRun | BoxKind::Marker) && b.natural_size.is_none() {
                b.height = if text_only && !ruby {
                    (h - (b.y - self.line_y)).max(0.0)
                } else {
                    h
                };
            }
            line.children.push(b);
        }
        self.lines.push(line);
        self.line_y += h;
        self.cur_width = 0.0;
        self.cur_height = 0.0;
    }

    fn prepare_item(&mut self, width: f64, height: f64, pending: &mut Option<InlineItem>, l: &Layout, cb: Cb) {
        let gap = pending.take().filter(|_| self.cur_width > 0.0);
        let gap_width = gap.as_ref().map_or(0.0, |gap| gap.width(l));
        if !self.fits(width + gap_width, height) {
            // A sequence of collapsible spaces has no width at a line edge.
            self.flush(l, cb, None);
        } else if let Some(gap) = gap {
            self.push(gap, l);
        }
        if self.can_wrap && self.cur_width == 0.0 {
            self.clear_narrow_line(width, height);
        }
    }

    fn flush_word(&mut self, pending: &mut Option<InlineItem>, l: &Layout, cb: Cb) {
        if self.word.is_empty() {
            return;
        }
        // Closing isolate controls alone do not make trailing collapsible
        // whitespace visible, nor do they contribute to line height.
        if self.word.iter().all(|(item, _)| item.bidi_ghost) {
            self.cur.extend(self.word.drain(..));
            return;
        }
        if self.join_text && !self.paragraph_bidi {
            measure_joined_word(&mut self.word, l);
        }
        let width = self.word.iter().map(|(_, width)| width).sum();
        let height = self.word.iter().map(|(item, _)| item.line_height).fold(0.0, f64::max);
        self.prepare_item(width, height, pending, l, cb);
        for (piece, width) in self.word.drain(..) {
            self.cur_height = self.cur_height.max(piece.line_height);
            self.cur.push((piece, width));
            self.cur_width += width;
        }
    }

    fn word_ends_in_collapsible_space(&self) -> bool {
        self.word.last().is_some_and(|(item, _)| {
            item.nowrap
                && item.text.as_deref().is_some_and(|text| text.ends_with(' '))
        })
    }

    fn trim_word_trailing_collapsible_space(&mut self, l: &Layout) {
        while let Some((item, width)) = self.word.last_mut() {
            if !item.nowrap {
                break;
            }
            let Some(text) = item.text.as_mut() else { break };
            let trimmed_len = text.trim_end_matches(' ').len();
            if trimmed_len == text.len() {
                break;
            }
            text.truncate(trimmed_len);
            if text.is_empty() {
                self.word.pop();
            } else {
                *width = item.width(l);
                break;
            }
        }
    }

    fn push_word(&mut self, item: &InlineItem, word: &str, pending: &mut Option<InlineItem>, l: &Layout, cb: Cb) {
        let piece = item.text_piece(word.to_owned());
        let may_break_word = self.can_wrap && self.break_all;
        let width = piece.width(l);
        if !may_break_word {
            self.word.push((piece, width));
            return;
        }
        if let Some(gap) = pending.take().filter(|_| self.cur_width > 0.0) {
            self.push(gap, l);
        }
        let avail = (self.available(item.line_height) - self.cur_width).max(0.0);
        if width <= avail {
            // push whole; a word alone on a line overflows rather than breaks
            self.push(piece, l);
            return;
        }

        // Hard-break an oversized word (or a break-all word) char by char,
        // filling the current line's remaining width first.
        let mut fragment = String::new();
        for character in word.chars() {
            fragment.push(character);
            let fw = l.metrics.text_width_override(
                &fragment, &item.font, item.letter_spacing, item.word_spacing, item.bidi_overrides.last().map(|scope| scope.1),
            );
            let avail = (self.available(item.line_height) - self.cur_width).max(0.0);
            if fw > avail && fragment.len() > character.len_utf8() {
                fragment.pop();
                self.push(item.text_piece(std::mem::take(&mut fragment)), l);
                self.flush(l, cb, None);
                fragment.push(character);
            }
        }
        if !fragment.is_empty() {
            self.push(item.text_piece(fragment), l);
        }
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
    let (lines, height, _) = layout_inline_run_f(
        run,
        x,
        y,
        width,
        l,
        align,
        None,
        crate::box_tree::Direction::Ltr,
        false,
        false,
        crate::box_tree::WhiteSpace::Normal,
        &[],
        0.0,
        (0.0, 0.0, width, f64::INFINITY),
        InlineFlow::Horizontal(None),
        InitialLineColors::default(),
    );
    (lines, height)
}

enum InlineFlow<'a> {
    Horizontal(Option<&'a ResolvedProps>),
    Vertical(&'a ResolvedProps),
}

fn layout_inline_run_f(
    run: Vec<BoxNode>,
    x: f64,
    y: f64,
    width: f64,
    l: &Layout,
    align: TextAlign,
    align_last: Option<TextAlign>,
    direction: crate::box_tree::Direction,
    break_all: bool,
    plaintext: bool,
    white_space: crate::box_tree::WhiteSpace,
    floats: &[FloatRect],
    first_indent: f64,
    cb: Cb,
    flow: InlineFlow<'_>,
    line_colors: InitialLineColors,
) -> (Vec<BoxNode>, f64, Option<f64>) {
    let join_text = matches!(flow, InlineFlow::Horizontal(_))
        && !matches!(align, TextAlign::RubyJustify { .. }) && !break_all && !plaintext
        && direction == crate::box_tree::Direction::Ltr && inline_run_supports_joining(&run, l);
    let mut items = Vec::new();
    let mut shaping_group = 0;
    flatten_inline(run, l, width, cb, 0.0, None, None, matches!(flow, InlineFlow::Vertical(_)), &mut items, &mut shaping_group);
    // A non-wrapping line context (for example a synthetic ruby row) already
    // prevents soft wraps at the line-builder level. Do not reinterpret its
    // inherited white-space as an inline nowrap boundary: ruby rows split
    // their base text at spaces for alignment before layout.
    if !white_space.wraps() {
        for item in &mut items {
            item.nowrap = false;
        }
    }
    let distribute_characters = matches!(align, TextAlign::RubyJustify { spacing: RubySpacing::InterCharacter, .. });
    // Close and reopen CSS bidi scopes on either side of forced breaks,
    // then resolve each paragraph before wrapping it into visual lines.
    let mut remaining = items.into_iter().peekable();
    let paragraphs = std::iter::from_fn(|| {
        remaining.peek()?;
        let mut paragraph = Vec::new();
        let mut end = None;
        for item in remaining.by_ref() {
            if item.line_break.is_some() {
                end = Some(item);
                break;
            }
            paragraph.push(item);
        }
        let mut base = direction;
        let resolved = resolve_bidi_paragraph(&mut paragraph, l, &mut base, distribute_characters, plaintext);
        paragraph.extend(end);
        Some(paragraph.into_iter().map(move |item| (item, base, resolved)))
    });
    let can_wrap = white_space.wraps();
    let mut lb = LineBuilder::new(x, y, width, align, align_last, direction, break_all, can_wrap, floats, first_indent);
    lb.line_colors = line_colors;
    lb.join_text = join_text;
    match flow {
        InlineFlow::Horizontal(parent) => lb.horizontal_parent = parent,
        InlineFlow::Vertical(p) => {
            let mut strut = VerticalLineStrut {
                height: l.line_height_px(p),
                baseline: 0.0,
                alphabetic: p.writing_mode.is_sideways(),
            };
            strut.baseline = strut.run_baseline("", &p.font, strut.height, l);
            lb.vertical_strut = Some(strut);
        }
    }
    let mut pending_space = None;
    for (item, base, resolved) in paragraphs.flatten() {
        lb.direction = base;
        lb.paragraph_bidi = resolved;
        if item.bidi_ghost {
            lb.word.push((item, 0.0));
        } else if let Some(line_break) = item.line_break {
            let clear = match line_break {
                InlineBreak::Element(clear) => clear,
                InlineBreak::PreservedLineFeed => ClearSide::None,
            };
            lb.trim_word_trailing_collapsible_space(l);
            lb.flush_word(&mut pending_space, l, cb);
            pending_space = None;
            lb.flush(l, cb, Some(&item));
            lb.line_y = floats.iter()
                .filter(|float| matches!((clear, float.side),
                    (ClearSide::Left, FloatSide::Left)
                    | (ClearSide::Right, FloatSide::Right)
                    | (ClearSide::Both, _)))
                .map(|float| float.y + float.h)
                .fold(lb.line_y, f64::max);
        } else if item.soft_break {
            if can_wrap && item.can_wrap {
                lb.trim_word_trailing_collapsible_space(l);
                lb.flush_word(&mut pending_space, l, cb);
            }
        } else if let Some(text) = item.text.as_deref().filter(|_| !item.inside_marker) {
            let item_can_wrap = can_wrap && item.can_wrap;
            if item.preserve_whitespace {
                // pre / pre-wrap / break-spaces: keep every space; wrap at
                // spaces (pre-wrap, break-spaces) — pre/nowrap never wrap
                if !item_can_wrap {
                    lb.flush_word(&mut pending_space, l, cb);
                    // push the whole segment: pango then aligns tabs to tab
                    // stops relative to the run origin (the line start)
                    lb.push(item.text_piece(text.to_owned()), l);
                } else {
                    for piece in inline_text::word_pieces(text, WordSeparators::Preserved) {
                        let word = piece.text();
                        let mut start = 0;
                        if item.break_spaces {
                            for end in line_breaks_inside(word) {
                                lb.push_word(&item, &word[start..end], &mut pending_space, l, cb);
                                lb.flush_word(&mut pending_space, l, cb);
                                start = end;
                            }
                        }
                        let word = &word[start..];
                        if !word.is_empty() {
                            lb.push_word(&item, word, &mut pending_space, l, cb);
                        }
                        let Some(separator) = piece.separator else { continue };
                        if !item.break_spaces {
                            lb.flush_word(&mut pending_space, l, cb);
                        }
                        let space = if separator == '\t' {
                            let space_width = l.metrics.text_width_spacing(
                                " ", &item.font, item.letter_spacing, item.word_spacing,
                            ).max(0.5);
                            let word_width: f64 = lb.word.iter().map(|(_, width)| width).sum();
                            let column = (lb.x + lb.cur_width + word_width) / space_width;
                            let advance = item.tab_size - column % item.tab_size;
                            " ".repeat(advance.round().max(1.0) as usize)
                        } else {
                            " ".to_owned()
                        };
                        let space = item.text_piece(space);
                        if item.break_spaces {
                            // The wrap opportunity follows the preserved space.
                            // Keep the space with the preceding word when fitting.
                            let width = space.width(l);
                            lb.word.push((space, width));
                            lb.flush_word(&mut pending_space, l, cb);
                        } else {
                            lb.push(space, l);
                        }
                    }
                }
            } else if can_wrap && !item.can_wrap {
                // A nowrap inline descendant must keep all its collapsed
                // spaces in one unbreakable word, even when its parent wraps.
                let trim_leading = text.starts_with(' ')
                    && (pending_space.is_some()
                        || lb.word_ends_in_collapsible_space()
                        || lb.word.is_empty() && lb.cur_width == 0.0);
                let text = if trim_leading { text.trim_start_matches(' ') } else { text };
                let piece = item.text_piece(text.to_owned());
                let width = piece.width(l);
                if !text.is_empty() {
                    lb.word.push((piece, width));
                }
            } else {
                for piece in inline_text::word_pieces(text, WordSeparators::Collapsed) {
                    let word = piece.text();
                    if !word.is_empty() {
                        lb.push_word(&item, word, &mut pending_space, l, cb);
                    }
                    if piece.separator.is_some() {
                        if word.is_empty() {
                            lb.trim_word_trailing_collapsible_space(l);
                        }
                        lb.flush_word(&mut pending_space, l, cb);
                        if pending_space.is_none() {
                            pending_space = Some(item.text_piece(" ".to_owned()));
                        }
                    }
                }
            }
        } else {
            lb.flush_word(&mut pending_space, l, cb);
            lb.prepare_item(item.width(l), item.line_height, &mut pending_space, l, cb);
            lb.push(item, l);
        }
    }
    lb.trim_word_trailing_collapsible_space(l);
    lb.flush_word(&mut pending_space, l, cb);
    lb.flush_last(l, cb);
    let total = lb.total_height(y);
    (lb.lines, total, lb.first_vertical_baseline)
}

#[cfg(test)]
mod vertical_intrinsic_tests {
    use super::*;

    fn element_box<'a>(node: NodeId, item: &'a BoxNode) -> Option<&'a BoxNode> {
        if item.element == Some(node) { return Some(item); }
        item.children.iter().find_map(|child| element_box(node, child))
    }

    fn line_discounts(markup: &str, css: &str) -> Vec<f64> {
        let doc = donnatella_html::parse(markup);
        let element = doc.get_element_by_id("box").unwrap();
        let tree = crate::build_and_layout(&doc, css, 500.0, &crate::MockMetrics);
        let block = element_box(element, &tree.root).unwrap();
        fn lines<'a>(item: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
            if item.kind == BoxKind::Line { out.push(item); }
            else { for child in &item.children { lines(child, out); } }
        }
        let mut line_boxes = Vec::new();
        lines(block, &mut line_boxes);
        let layout = Layout::new(&crate::MockMetrics);
        line_boxes.iter().map(|line| ruby_intrinsic_segment(&line.children, &layout)).collect()
    }

    #[test]
    fn ruby_overhang_intrinsic_limits_shared_space_and_forced_lines() {
        let auto = "<div id=box><ruby><rb>A</rb><rt>CCCC</rt></ruby> <ruby><rb>B</rb><rt>DDDD</rt></ruby></div>";
        let shared = line_discounts(auto, "body,div{margin:0} ruby{ruby-overhang:spaces}");
        assert_eq!(shared.len(), 1);
        assert!((shared[0] - 8.0).abs() < 0.01,
            "adjacent rubies share one 8px whitespace budget: discount={}", shared[0]);

        let first = "<div id=box>A <ruby><rb>B</rb><rt>CCCC</rt></ruby> Z</div>";
        let second = "<div id=box>E <ruby><rb>F</rb><rt>GGGG</rt></ruby> H</div>";
        let both = "<div id=box>A <ruby><rb>B</rb><rt>CCCC</rt></ruby> Z<br>E <ruby><rb>F</rb><rt>GGGG</rt></ruby> H</div>";
        let overhang_css = "body,div{margin:0} ruby{ruby-overhang:spaces}";
        let first_discount = line_discounts(first, overhang_css).into_iter().max_by(f64::total_cmp).unwrap();
        let second_discount = line_discounts(second, overhang_css).into_iter().max_by(f64::total_cmp).unwrap();
        let both_doc = donnatella_html::parse(both);
        let tree = crate::build_and_layout(&both_doc, overhang_css, 500.0, &crate::MockMetrics);
        let box_element = both_doc.get_element_by_id("box").unwrap();
        let block = element_box(box_element, &tree.root).unwrap();
        let layout = Layout::new(&crate::MockMetrics);
        let mut line_boxes = Vec::new();
        fn lines<'a>(item: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
            if item.kind == BoxKind::Line { out.push(item); }
            else { for child in &item.children { lines(child, out); } }
        }
        lines(block, &mut line_boxes);
        let mut combined = line_boxes[0].children.clone();
        let mut forced_break = BoxNode::new(BoxKind::TextRun, None, ResolvedProps::default());
        forced_break.forced_break = true;
        combined.push(forced_break);
        combined.extend(line_boxes[1].children.iter().cloned());
        assert!((ruby_overhang_intrinsic(&combined, &layout) - first_discount.max(second_discount)).abs() < 0.01,
            "forced-line intrinsic allowance should equal one line, got {:?}, lines {} and {}",
            ruby_overhang_intrinsic(&combined, &layout), first_discount, second_discount);
    }

    #[test]
    fn physical_image_fallback_requires_a_loaded_unstyled_image_without_a_strut() {
        let metrics = crate::MockMetrics;
        let l = Layout::new(&metrics);
        let mut cell = BoxNode::new(BoxKind::TableCell, None, ResolvedProps::default());
        cell.props.vertical_align = VAlign::Middle;
        cell.props.mixed_vertical_text = false;
        let mut wrapper = BoxNode::new(BoxKind::AnonymousBlock, None, ResolvedProps::default());
        let mut image = BoxNode::new(BoxKind::Replaced, Some(1), ResolvedProps::default());
        image.props.is_html_image = true;
        image.props.display = Display::Block;
        image.natural_size = Some((20.0, 30.0));
        wrapper.children.push(image);
        cell.children.push(wrapper);
        assert_eq!(vertical_cell_intrinsic(&cell, &l).map(|value| value.size), Some([20.0, 30.0]));
        cell.children[0].children[0].props.display = Display::Inline;
        assert!(vertical_cell_intrinsic(&cell, &l).is_none(), "inline image needs its strut");
        cell.props.line_height = LineHeight::Number(0.0);
        cell.children[0].children[0].props.line_height = LineHeight::Number(0.0);
        assert_eq!(vertical_cell_intrinsic(&cell, &l).map(|value| value.size), Some([20.0, 30.0]));
        cell.children[0].children[0].props.table_vertical_align = Some(VAlign::Baseline);
        assert!(vertical_cell_intrinsic(&cell, &l).is_none(), "authored image alignment needs layout");
        cell.children[0].children[0].props.table_vertical_align = None;
        cell.children[0].children[0].props.display = Display::Block;
        cell.children[0].children[0].natural_size = None;
        assert!(vertical_cell_intrinsic(&cell, &l).is_none(), "missing image needs fallback layout");
        cell.children[0].children[0].natural_size = Some((20.0, 30.0));
        cell.children[0].children[0].props.width = Some(Length::Percent(50.0));
        assert!(vertical_cell_intrinsic(&cell, &l).is_none(), "percentage image sizing is cyclic");
    }

    #[test]
    fn simple_intrinsic_excludes_non_block_displays_and_markers() {
        let mut cell = BoxNode::new(BoxKind::TableCell, None, ResolvedProps::default());
        cell.props.vertical_align = VAlign::Middle;
        let mut child = BoxNode::new(BoxKind::Block, None, ResolvedProps::default());
        child.props.width = Some(Length::Px(20.0));
        child.props.height = Some(Length::Px(30.0));
        child.props.display = Display::Block;
        cell.children.push(child);
        assert_eq!(vertical_simple_intrinsic(&cell), Some([20.0, 30.0]));
        for display in [Display::ListItem, Display::Flex, Display::Grid] {
            cell.children[0].props.display = display;
            assert_eq!(vertical_simple_intrinsic(&cell), None, "{display:?}");
        }
        cell.children[0].props.display = Display::Block;
        cell.children[0].outside_marker = Some(Box::new(BoxNode::new(
            BoxKind::Marker, None, ResolvedProps::default(),
        )));
        assert_eq!(vertical_simple_intrinsic(&cell), None, "outside marker");
        cell.children[0].outside_marker = None;
        cell.children[0].props.padding[0] = Length::Px(1.0);
        assert_eq!(vertical_simple_intrinsic(&cell), None, "child padding");
        cell.children[0] = BoxNode::new(BoxKind::TextRun, None, ResolvedProps::default());
        cell.children[0].text = "text".into();
        assert_eq!(vertical_simple_intrinsic(&cell), None, "text content");
    }
}
