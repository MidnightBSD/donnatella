//! Box tree: built from the DOM + computed styles, then positioned by
//! [`crate::layout`].

mod ruby;

use crate::counter_style::CounterStyles;
use donnatella_css::logical::PhysicalSide;
use donnatella_css::{
    parse_length_raw, Color, ComputedStyle, FontSpec, Length, ObjectFit, ObjectPosition,
    PseudoElement, Token, Tokenizer,
};
use donnatella_dom::{Document, MeterRegion, NodeId, NodeKind, TemporalInputKind, DOCUMENT_NODE};
use std::collections::BTreeMap;
use std::sync::Arc;

/// CSS pixel dimensions used by a replaced box's child browsing context.
pub fn embedded_viewport_size(size: [f64; 2], zoom: f64) -> [u32; 2] {
    size.map(|side| (side / zoom).ceil().clamp(1.0, 4096.0) as u32)
}

/// Styles for generated pseudo-elements, keyed by (element, pseudo).
pub type PseudoStyles = BTreeMap<(NodeId, PseudoElement), ComputedStyle>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    ListItem,
    None,
    Table,
    InlineTable,
    TableRowGroup,
    TableColumn,
    TableColumnGroup,
    TableRow,
    TableCell,
    TableCaption,
    /// `display: flex` (phase 8)
    Flex,
    /// `display: inline-flex` (phase 8; currently block-level like `flex`)
    InlineFlex,
    /// `display: grid` (phase 9)
    Grid,
    /// `display: inline-grid` (phase 9; currently block-level like `grid`)
    InlineGrid,
}

/// CSS `flex-direction` (phase 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

impl FlexDirection {
    pub(crate) fn is_reverse(self) -> bool {
        matches!(self, FlexDirection::RowReverse | FlexDirection::ColumnReverse)
    }
}

/// CSS `flex-wrap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexWrap {
    Nowrap,
    Wrap,
    WrapReverse,
}

/// CSS `justify-content`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Alignment keywords whose reference edges differ from flex-start and flex-end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FlexStaticAlign {
    #[default]
    Flex,
    FlexStart,
    FlexEnd,
    Center,
    Start,
    End,
    SelfStart,
    SelfEnd,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FlexStaticAlignment {
    pub position: FlexStaticAlign,
    pub overflow: AlignmentOverflow,
}

impl FlexStaticAlignment {
    fn parse(value: &str) -> Self {
        let (overflow, value) = if let Some(value) = value.strip_prefix("safe ") {
            (AlignmentOverflow::Safe, value.trim_start())
        } else if let Some(value) = value.strip_prefix("unsafe ") {
            (AlignmentOverflow::Unsafe, value.trim_start())
        } else {
            (AlignmentOverflow::Default, value)
        };
        let position = match value {
            "start" | "baseline" | "first baseline" => FlexStaticAlign::Start,
            "end" | "last baseline" => FlexStaticAlign::End,
            "self-start" => FlexStaticAlign::SelfStart,
            "self-end" => FlexStaticAlign::SelfEnd,
            "left" => FlexStaticAlign::Left,
            "right" => FlexStaticAlign::Right,
            "flex-start" => FlexStaticAlign::FlexStart,
            "flex-end" => FlexStaticAlign::FlexEnd,
            "center" => FlexStaticAlign::Center,
            _ => FlexStaticAlign::Flex,
        };
        Self { position, overflow }
    }
}

/// CSS `align-items` / `align-self` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignItems {
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
    Stretch,
}

/// CSS `align-content`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignContent {
    Normal,
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Stretch,
    Baseline,
    LastBaseline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AlignmentOverflow {
    #[default]
    Default,
    Safe,
    Unsafe,
}

/// CSS `flex-basis`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FlexBasis {
    Auto,
    Length(Length),
}

/// CSS `align-self` (`auto` = follow `align-items`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignSelf {
    Auto,
    Items(AlignItems),
}

// ---- CSS Grid (phase 9) ----------------------------------------------------

/// One track of a grid template (`grid-template-columns/rows`).
#[derive(Clone, Debug, PartialEq)]
pub enum GridTrack {
    Length(Length),
    /// `<n>fr`
    Fr(f64),
    Auto,
    MinContent,
    MaxContent,
    MinMax(Box<GridTrack>, Box<GridTrack>),
    /// `repeat(<n>, <tracks>)` with a numeric count
    Repeat(u32, Vec<GridTrack>),
    /// `repeat(auto-fill|auto-fit, <tracks>)` — count resolved at layout time
    RepeatAuto(bool, Vec<GridTrack>), // bool = is_fit
    /// A bracketed line-name list. This is template metadata, not a track.
    LineNames(Vec<String>),
    /// The `subgrid` keyword. This is template metadata, not a track.
    Subgrid,
}

/// A parsed `grid-template-columns`/`grid-template-rows` value. Line names and
/// `subgrid` stay alongside the tracks so layout can expand repeats without
/// losing the information needed for named placement and inheritance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridTemplate {
    pub entries: Vec<GridTrack>,
}

impl GridTemplate {
    pub fn is_subgrid(&self) -> bool {
        self.entries.iter().any(|entry| matches!(entry, GridTrack::Subgrid))
    }

    /// Span used when a subgrid has automatic placement in this axis. Only
    /// the local line-name list specifies tracks here; name-only auto-fill is
    /// expanded later, once the parent placement has supplied a used span.
    pub fn automatic_span(&self) -> usize {
        fn line_lists(entries: &[GridTrack]) -> usize {
            entries.iter().fold(0usize, |total, entry| total.saturating_add(match entry {
                GridTrack::LineNames(_) => 1,
                GridTrack::Repeat(count, inner) => (*count as usize).saturating_mul(line_lists(inner)),
                GridTrack::RepeatAuto(_, _) => 0,
                _ => 0,
            }))
        }
        let local = self.entries.iter().skip_while(|entry| !matches!(entry, GridTrack::Subgrid)).skip(1);
        let entries: Vec<GridTrack> = local.cloned().collect();
        line_lists(&entries).saturating_sub(1).max(1)
    }
}

/// A grid line reference (`grid-column-start` etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GridLine {
    Auto,
    /// 1-based line number; negative counts back from the end of the explicit grid
    Line(i64),
    /// `span N`
    Span(i64),
    /// A named line or named area (`grid-area: header`, `grid-column: content-start`).
    Named(String),
    /// A named line with an occurrence index (`content 2`, `content -1`).
    NamedOccurrence(String, i64),
    /// A span counted in lines with a particular name (`span content 2`).
    SpanNamed(String, i64),
}

/// CSS `grid-auto-flow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridAutoFlow {
    Row,
    Column,
    RowDense,
    ColumnDense,
}

/// CSS `justify-items`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifyItems {
    Start,
    End,
    Left,
    Right,
    SelfStart,
    SelfEnd,
    Center,
    Stretch,
}

/// Parse one track size from a token run (`12px`, `50%`, `1fr`, `auto`, …).
fn parse_single_track(toks: &[donnatella_css::Token]) -> GridTrack {
    use donnatella_css::Token;
    match toks {
        [Token::Ident(w)] => match w.to_ascii_lowercase().as_str() {
            "auto" => GridTrack::Auto,
            "min-content" => GridTrack::MinContent,
            "max-content" => GridTrack::MaxContent,
            _ => GridTrack::Auto,
        },
        [Token::Dimension(v, u)] if u.eq_ignore_ascii_case("fr") => GridTrack::Fr(*v),
        other => parse_length_raw(other).map(GridTrack::Length).unwrap_or(GridTrack::Auto),
    }
}

/// Collect the argument tokens of a `fn(...)` starting at `toks[i]`
/// (Token::Function); returns (args, index just past the closing paren).
fn collect_fn_args(toks: &[donnatella_css::Token], i: usize) -> (Vec<donnatella_css::Token>, usize) {
    use donnatella_css::Token;
    let mut depth = 0usize;
    let mut j = i + 1;
    let mut args = Vec::new();
    while j < toks.len() {
        match &toks[j] {
            Token::Function(_) | Token::Delim('(') => {
                depth += 1;
                args.push(toks[j].clone());
            }
            Token::Delim(')') => {
                if depth == 0 {
                    return (args, j + 1);
                }
                depth -= 1;
                args.push(toks[j].clone());
            }
            t => args.push(t.clone()),
        }
        j += 1;
    }
    (args, j)
}

/// Split a token run on top-level commas.
fn split_commas(toks: &[donnatella_css::Token]) -> Vec<Vec<donnatella_css::Token>> {
    use donnatella_css::Token;
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut depth = 0usize;
    for t in toks {
        match t {
            Token::Function(_) | Token::Delim('(') => {
                depth += 1;
                cur.push(t.clone());
            }
            Token::Delim(')') => {
                depth = depth.saturating_sub(1);
                cur.push(t.clone());
            }
            Token::Delim(',') if depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(t.clone()),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Parse a track list for `grid-auto-columns/rows`. Template-only metadata is
/// filtered out recursively; use [`parse_grid_template`] when line names matter.
pub fn parse_track_list(value: &str) -> Vec<GridTrack> {
    fn without_metadata(entries: Vec<GridTrack>) -> Vec<GridTrack> {
        entries.into_iter().filter_map(|entry| match entry {
            GridTrack::LineNames(_) | GridTrack::Subgrid => None,
            GridTrack::Repeat(count, inner) => {
                Some(GridTrack::Repeat(count, without_metadata(inner)))
            }
            GridTrack::RepeatAuto(fit, inner) => {
                Some(GridTrack::RepeatAuto(fit, without_metadata(inner)))
            }
            other => Some(other),
        }).collect()
    }

    // Keep the compatibility parser's existing treatment of ordinary idents
    // (including `none`) instead of applying template-specific CSS-wide rules.
    let toks: Vec<donnatella_css::Token> = donnatella_css::Tokenizer::tokenize(value)
        .into_iter()
        .filter(|token| !matches!(token, donnatella_css::Token::WhiteSpace | donnatella_css::Token::Eof))
        .collect();
    without_metadata(parse_tracks(&toks))
}

fn grid_css_wide(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "initial" | "inherit" | "unset" | "revert" | "revert-layer")
}

/// Parse a complete grid template, preserving bracketed line names and the
/// `subgrid` keyword for layout-time expansion and inheritance.
pub fn parse_grid_template(value: &str) -> GridTemplate {
    use donnatella_css::Token;
    let toks: Vec<Token> = Tokenizer::tokenize(value)
        .into_iter()
        .filter(|t| !matches!(t, Token::WhiteSpace | Token::Eof))
        .collect();
    if matches!(toks.as_slice(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none")
        || grid_css_wide(word))
    {
        return GridTemplate::default();
    }
    GridTemplate { entries: parse_tracks(&toks) }
}

fn parse_tracks(toks: &[donnatella_css::Token]) -> Vec<GridTrack> {
    use donnatella_css::Token;
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Token::Function(name) if name.eq_ignore_ascii_case("repeat") => {
                let (args, next) = collect_fn_args(toks, i);
                let parts = split_commas(&args);
                if parts.len() >= 2 {
                    let count_toks: Vec<Token> = parts[0].clone();
                    let inner = parse_tracks(&parts[1..].concat());
                    match count_toks.as_slice() {
                        [Token::Number(n)] if *n >= 1.0 => {
                            out.push(GridTrack::Repeat(*n as u32, inner));
                        }
                        [Token::Ident(w)] if w.eq_ignore_ascii_case("auto-fill") => {
                            out.push(GridTrack::RepeatAuto(false, inner));
                        }
                        [Token::Ident(w)] if w.eq_ignore_ascii_case("auto-fit") => {
                            out.push(GridTrack::RepeatAuto(true, inner));
                        }
                        _ => {}
                    }
                }
                i = next;
            }
            Token::Function(name) if name.eq_ignore_ascii_case("minmax") => {
                let (args, next) = collect_fn_args(toks, i);
                let parts = split_commas(&args);
                if parts.len() == 2 {
                    out.push(GridTrack::MinMax(
                        Box::new(parse_single_track(&parts[0])),
                        Box::new(parse_single_track(&parts[1])),
                    ));
                }
                i = next;
            }
            Token::Delim('[') => {
                let mut depth = 1;
                let mut names = Vec::new();
                i += 1;
                while i < toks.len() && depth > 0 {
                    match &toks[i] {
                        Token::Delim('[') => depth += 1,
                        Token::Delim(']') => depth -= 1,
                        Token::Ident(name) if depth == 1 => names.push(name.clone()),
                        _ => {}
                    }
                    i += 1;
                }
                out.push(GridTrack::LineNames(names));
            }
            Token::Ident(word) if word.eq_ignore_ascii_case("subgrid") => {
                out.push(GridTrack::Subgrid);
                i += 1;
            }
            Token::Function(_) => {
                let (_, next) = collect_fn_args(toks, i);
                out.push(parse_single_track(&toks[i..next]));
                i = next;
            }
            t => {
                out.push(parse_single_track(std::slice::from_ref(t)));
                i += 1;
            }
        }
    }
    out
}

/// Parse one side of a `grid-column`/`grid-row` value into a [`GridLine`].
fn parse_grid_line(s: &str) -> GridLine {
    use donnatella_css::Token;
    let toks: Vec<Token> = Tokenizer::tokenize(s)
        .into_iter()
        .filter(|t| !matches!(t, Token::WhiteSpace | Token::Eof))
        .collect();
    parse_grid_line_tokens(&toks)
}

/// Parse a `grid-column`/`grid-row` shorthand ("a / b") into (start, end).
fn parse_grid_axis(s: &str) -> (GridLine, GridLine) {
    use donnatella_css::Token;
    let toks: Vec<Token> = Tokenizer::tokenize(s)
        .into_iter()
        .filter(|t| !matches!(t, Token::WhiteSpace | Token::Eof))
        .collect();
    let mut start = Vec::new();
    let mut end = Vec::new();
    let mut cur = &mut start;
    for t in &toks {
        if matches!(t, Token::Delim('/')) {
            cur = &mut end;
        } else {
            cur.push(t.clone());
        }
    }
    let s_line = if start.is_empty() {
        GridLine::Auto
    } else {
        parse_grid_line_tokens(&start)
    };
    let e_line = if end.is_empty() {
        match &s_line {
            GridLine::Named(name) => GridLine::Named(name.clone()),
            _ => GridLine::Auto,
        }
    } else {
        parse_grid_line_tokens(&end)
    };
    (s_line, e_line)
}

fn parse_grid_line_tokens(toks: &[donnatella_css::Token]) -> GridLine {
    use donnatella_css::Token;
    match toks {
        [Token::Ident(w), Token::Number(n)] if w.eq_ignore_ascii_case("span") && *n >= 1.0 => GridLine::Span(*n as i64),
        [Token::Ident(w), Token::Ident(name)] if w.eq_ignore_ascii_case("span") => GridLine::SpanNamed(name.clone(), 1),
        [Token::Ident(w), Token::Ident(name), Token::Number(n)] if w.eq_ignore_ascii_case("span") && *n >= 1.0 => {
            GridLine::SpanNamed(name.clone(), *n as i64)
        }
        [Token::Ident(w), Token::Number(n), Token::Ident(name)] if w.eq_ignore_ascii_case("span") && *n >= 1.0 => {
            GridLine::SpanNamed(name.clone(), *n as i64)
        }
        [Token::Ident(w)] if grid_css_wide(w) => GridLine::Auto,
        [Token::Ident(w)] if w.eq_ignore_ascii_case("auto") => GridLine::Auto,
        [Token::Ident(w)] if w.eq_ignore_ascii_case("span") => GridLine::Span(1),
        [Token::Ident(w)] => GridLine::Named(w.clone()),
        [Token::Number(n)] if *n != 0.0 => GridLine::Line(*n as i64),
        [Token::Ident(name), Token::Number(n)] if *n != 0.0 => GridLine::NamedOccurrence(name.clone(), *n as i64),
        [Token::Number(n), Token::Ident(name)] if *n != 0.0 => GridLine::NamedOccurrence(name.clone(), *n as i64),
        _ => GridLine::Auto,
    }
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
    Justify,
    /// logical: start edge (left in ltr, right in rtl)
    Start,
    /// logical: end edge
    End,
    /// like start but based on the parent's direction (approximated as start)
    MatchParent,
    /// justify all lines including the last
    JustifyAll,
    RubyJustify { around: bool, spacing: RubySpacing },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RubySpacing {
    Auto,
    Annotation,
    InterWord,
    InterCharacter,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RubyOverhang {
    #[default]
    Auto,
    Spaces,
}

/// CSS `direction` (ltr/rtl) — resolves logical text-align values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

impl Default for Direction {
    fn default() -> Self {
        Direction::Ltr
    }
}

/// CSS writing mode, including the block progression direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WritingMode {
    #[default]
    HorizontalTb,
    VerticalRl,
    VerticalLr,
    SidewaysRl,
    SidewaysLr,
}

impl WritingMode {
    pub fn is_vertical(self) -> bool {
        self != Self::HorizontalTb
    }

    pub(crate) fn is_sideways(self) -> bool {
        matches!(self, Self::SidewaysRl | Self::SidewaysLr)
    }

    pub(crate) fn inline_reversed(self, direction_rtl: bool) -> bool {
        direction_rtl ^ (self == Self::SidewaysLr)
    }

    pub(crate) fn block_reversed(self) -> bool {
        matches!(self, Self::VerticalRl | Self::SidewaysRl)
    }
}

/// CSS `float` (basic left/right support).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatSide {
    None,
    Left,
    Right,
}

/// CSS `position`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
}

/// CSS `clear`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearSide {
    None,
    Left,
    Right,
    Both,
}

/// `background-repeat` mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgRepeat {
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackgroundClip {
    #[default]
    BorderBox,
    PaddingBox,
    ContentBox,
}

/// CSS `border-style` (per side).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderStyle {
    #[default]
    None,
    Hidden,
    Solid,
    Dashed,
    Dotted,
    Double,
    Ridge,
    Outset,
    Groove,
    Inset,
}

impl BorderStyle {
    pub fn to_css(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Hidden => "hidden",
            Self::Solid => "solid",
            Self::Dashed => "dashed",
            Self::Dotted => "dotted",
            Self::Double => "double",
            Self::Ridge => "ridge",
            Self::Outset => "outset",
            Self::Groove => "groove",
            Self::Inset => "inset",
        }
    }

    pub fn parse(s: &str) -> BorderStyle {
        match s.to_ascii_lowercase().as_str() {
            "hidden" => BorderStyle::Hidden,
            "solid" => BorderStyle::Solid,
            "dashed" => BorderStyle::Dashed,
            "dotted" => BorderStyle::Dotted,
            "double" => BorderStyle::Double,
            "ridge" => BorderStyle::Ridge,
            "outset" => BorderStyle::Outset,
            "groove" => BorderStyle::Groove,
            "inset" => BorderStyle::Inset,
            _ => BorderStyle::None,
        }
    }

    /// Conflict-resolution rank (CSS 2.1 §17.6.2.1): after `hidden` and width,
    /// higher rank wins. `Hidden` is handled separately (beats everything).
    pub fn rank(self) -> u8 {
        match self {
            BorderStyle::None => 0,
            BorderStyle::Inset => 1,
            BorderStyle::Groove => 2,
            BorderStyle::Outset => 3,
            BorderStyle::Ridge => 4,
            BorderStyle::Dotted => 5,
            BorderStyle::Dashed => 6,
            BorderStyle::Solid => 7,
            BorderStyle::Double => 8,
            BorderStyle::Hidden => 9,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum OutlineOffset {
    Length(Length),
    Inset,
}

#[derive(Clone, Copy, Debug)]
pub struct Outline {
    pub width: Length,
    pub offset: OutlineOffset,
    pub style: BorderStyle,
    pub color: Color,
}

#[derive(Clone, Copy, Debug)]
pub struct TableGroupOutline {
    pub rect: [f64; 4],
    pub outline: Outline,
    pub em: f64,
    pub opacity: f64,
}

/// Alignment for table cells and inline images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAlign {
    Baseline,
    Sub,
    Super,
    Top,
    Middle,
    Bottom,
    TextTop,
    BaselineMiddle,
}

/// `table-layout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableLayout {
    Auto,
    Fixed,
}

/// Intrinsic sizing keyword for a preferred dimension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntrinsicSize {
    MinContent,
    MaxContent,
    FitContent,
}

#[derive(Clone, Debug)]
pub(crate) struct FitContentWidths {
    pub(crate) preferred: Option<Length>,
    pub(crate) min: Option<Length>,
    pub(crate) max: Option<Length>,
}

/// `caption-side`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionSide {
    Top,
    Bottom,
    /// HTML4/XHTML legacy presentational hints, not CSS caption-side values.
    Left,
    Right,
}

/// HTML `rules` attribute on `<table>` (interior border lines in the
/// separate-borders model).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableRules {
    None,
    Groups,
    Rows,
    Cols,
    All,
}

/// Lines and their originating colors, propagated through in-flow boxes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextDecoration {
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
    origin: Option<Arc<DecorationLayer>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecorationOrigin {
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq)]
struct DecorationLayer {
    line: DecorationOrigin,
    outer: Option<Arc<DecorationLayer>>,
}

impl TextDecoration {
    pub fn origins(&self) -> impl Iterator<Item = DecorationOrigin> + '_ {
        std::iter::successors(self.origin.as_deref(), |layer| layer.outer.as_deref())
            .map(|layer| layer.line)
    }

    fn establish_origin(&mut self, color: Color) {
        if self.underline || self.overline || self.line_through {
            self.origin = Some(Arc::new(DecorationLayer {
                line: DecorationOrigin {
                    underline: self.underline,
                    overline: self.overline,
                    line_through: self.line_through,
                    color,
                },
                outer: None,
            }));
        }
    }

    fn propagate_from(&mut self, parent: &Self) {
        let Some(outer) = &parent.origin else { return };
        if let Some(own) = &mut self.origin {
            // Nested boxes share the ancestor chain instead of copying its
            // entire list of decorations at each depth.
            Arc::make_mut(own).outer = Some(outer.clone());
        } else {
            self.origin = Some(outer.clone());
        }
        self.underline |= parent.underline;
        self.overline |= parent.overline;
        self.line_through |= parent.line_through;
    }
}

/// CSS `white-space` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

impl Default for WhiteSpace {
    fn default() -> Self {
        WhiteSpace::Normal
    }
}

impl WhiteSpace {
    pub fn preserves_spaces(self) -> bool {
        matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces)
    }
    pub fn preserves_newlines(self) -> bool {
        matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine | WhiteSpace::BreakSpaces)
    }
    pub fn wraps(self) -> bool {
        !matches!(self, WhiteSpace::Nowrap | WhiteSpace::Pre)
    }
}

// CSS `word-break`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    BreakAll,
    KeepAll,
}

impl Default for WordBreak {
    fn default() -> Self {
        WordBreak::Normal
    }
}

/// CSS `line-break`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineBreak {
    Auto,
    Loose,
    Normal,
    Strict,
    Anywhere,
}

impl Default for LineBreak {
    fn default() -> Self {
        LineBreak::Auto
    }
}

/// CSS `text-transform` (inherited).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

/// `visibility` (inherited).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

/// `list-style-type` (inherited).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListStyleType {
    Disc,
    Circle,
    Square,
    Decimal,
    LowerAlpha,
    UpperAlpha,
    None,
    String(String),
    CounterStyle(String),
}

impl ListStyleType {
    pub fn parse(s: &str) -> ListStyleType {
        let tokens = donnatella_css::Tokenizer::tokenize(s);
        let name = match tokens.as_slice() {
            [donnatella_css::Token::Str(text)] => return ListStyleType::String(text.clone()),
            [donnatella_css::Token::Ident(name)] => name.as_str(),
            _ => s,
        };
        match name.to_ascii_lowercase().as_str() {
            "disc" => ListStyleType::Disc,
            "circle" => ListStyleType::Circle,
            "square" => ListStyleType::Square,
            "decimal" => ListStyleType::Decimal,
            "lower-alpha" | "lower-latin" => ListStyleType::LowerAlpha,
            "upper-alpha" | "upper-latin" => ListStyleType::UpperAlpha,
            "none" => ListStyleType::None,
            _ => ListStyleType::CounterStyle(name.into()),
        }
    }

    /// Marker text for the n-th (1-based) list item.
    pub fn marker(&self, n: usize) -> Option<String> {
        self.marker_for_ordinal(i32::try_from(n).unwrap_or(i32::MAX))
    }

    /// Marker text for a signed CSS list-item counter value.
    pub(crate) fn marker_for_ordinal(&self, ordinal: i32) -> Option<String> {
        let name = match self {
            Self::None => return None,
            Self::Disc => return Some("\u{2022}".into()),
            Self::Circle => return Some("\u{25E6}".into()),
            Self::Square => return Some("\u{25AA}".into()),
            Self::String(text) => return Some(text.clone()),
            Self::Decimal => "decimal",
            Self::LowerAlpha => "lower-alpha",
            Self::UpperAlpha => "upper-alpha",
            Self::CounterStyle(name) => name,
        };
        let text = crate::counter_style::format_builtin(name, ordinal)
            .unwrap_or_else(|| ordinal.to_string());
        Some(format!("{text}."))
    }
}

/// `list-style-position` (inherited).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStylePosition {
    Outside,
    Inside,
}

/// `box-sizing`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Number(f64),
    Length(Length),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BidiScopeKind {
    Embed,
    Isolate,
    Override,
    IsolateOverride,
    Plaintext,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BidiScope {
    pub node: NodeId,
    pub direction: Direction,
    pub kind: BidiScopeKind,
}

/// One function in a CSS `transform` list. Lengths stay unresolved until
/// paint time, when the border box size is known (translate percentages
/// resolve against it).
#[derive(Clone, Debug, PartialEq)]
pub enum TransformFn {
    /// `translate(tx, ty)`; `translateY` uses a zero x, `translateX` a zero y.
    Translate(Length, Length),
    /// `scale(sx, sy)` (sy defaults to sx).
    Scale(f64, f64),
    /// `rotate(angle)`, in radians.
    Rotate(f64),
    /// `skew(ax, ay)`, in radians (skewX/skewY zero the other axis).
    Skew(f64, f64),
    /// `matrix(a, b, c, d, e, f)`.
    Matrix([f64; 6]),
}

/// Resolved (typed) properties for one box.
#[derive(Clone, Debug)]
pub struct ResolvedProps {
    pub display: Display,
    /// Whether the element generates a list marker.
    pub is_list_item: bool,
    pub width: Option<Length>,
    pub height: Option<Length>,
    /// `width: auto` or `height: auto` was specified.
    pub width_auto: bool,
    pub height_auto: bool,
    pub(crate) marquee_viewport: bool,
    /// Preferred aspect ratio of replaced content.
    pub aspect_ratio: Option<donnatella_css::AspectRatio>,
    /// Physical content insets for an HTML image or image-backed object.
    pub image_insets: Option<[f64; 4]>,
    pub is_html_image: bool,
    /// Local magnification of an iframe's box in its containing document.
    pub iframe_zoom: f64,
    /// Embedded boxes use their margin box for inline vertical alignment.
    pub(crate) inline_embedded_alignment: bool,
    /// The document's block line-height quirk, carried by the viewport box.
    pub(crate) omit_inline_strut: bool,
    pub size_containment: bool,
    /// The contents do not contribute to the intrinsic width.
    pub inline_size_containment: bool,
    pub(crate) layout_containment: bool,
    pub(crate) paint_containment: bool,
    pub contain_intrinsic_size: [Option<Length>; 2],
    pub margin: [Length; 4],      // top right bottom left
    pub padding: [Length; 4],
    pub border_width: [Length; 4],
    /// The style sheets say something about the border, so a control must not
    /// add its default outline to a zero-width one.
    pub border_declared: bool,
    /// Any background was declared, which also turns off a control's own face.
    pub background_declared: bool,
    pub background: Option<Color>,
    pub color: Color,
    pub font: FontSpec,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub ruby_overhang: RubyOverhang,
    pub(crate) text_align_declared: bool,
    /// Legacy HTML alignment that also positions over-constrained blocks.
    pub(crate) html_align_hint: Option<TextAlign>,
    pub(crate) html_align_char: bool,
    pub(crate) html_char: Option<char>,
    pub(crate) html_charoff: Option<Length>,
    pub(crate) html_default_char: char,
    pub(crate) table_char_alignment: Option<TableCharAlignment>,
    /// `text-align-last` (None = auto: like start, except justify stays un-justified)
    pub text_align_last: Option<TextAlign>,
    pub direction: Direction,
    /// Nested bidi-override scopes, from outermost to innermost.
    pub bidi_overrides: Vec<(NodeId, Direction)>,
    pub bidi_scopes: Vec<BidiScope>,
    pub resolved_bidi_level: Option<u8>,
    /// Inline direction, used to lay out table columns.
    pub direction_rtl: bool,
    pub bidi_plaintext: bool,
    /// The writing mode controls the physical direction of both axes.
    pub writing_mode: WritingMode,
    pub(crate) mixed_vertical_text: bool,
    pub(crate) upright_vertical_text: bool,
    pub white_space_pre: bool,
    /// full `white-space` model (normal/nowrap/pre/pre-wrap/pre-line/break-spaces)
    pub white_space: WhiteSpace,
    /// `tab-size` (number of space widths per tab stop)
    pub tab_size: f64,
    pub float: FloatSide,
    pub position: Position,
    pub clear: ClearSide,
    /// top, right, bottom, left offsets (`position` != static)
    pub offset: [Option<Length>; 4],
    pub min_width: Option<Length>,
    pub max_width: Option<Length>,
    pub min_height: Option<Length>,
    pub max_height: Option<Length>,
    /// per-side border colors: [top, right, bottom, left]
    pub border_color: [Color; 4],
    /// per-side border styles: [top, right, bottom, left]
    pub border_style: [BorderStyle; 4],
    pub outline: Option<Box<Outline>>,
    pub box_shadows: Option<std::sync::Arc<[donnatella_css::BoxShadow]>>,
    /// `background-image` url + repeat mode (painted over background-color)
    pub background_image: Option<(String, BgRepeat)>,
    pub background_gradient: Option<(std::sync::Arc<[donnatella_css::Token]>, BgRepeat)>,
    pub background_position: [Length; 2],
    pub background_size: BackgroundSize,
    pub background_clip: BackgroundClip,
    /// `border-collapse: collapse` (table boxes)
    pub border_collapse: bool,
    /// Whether separated empty cells suppress their backgrounds and borders.
    pub(crate) empty_cells_hide: bool,
    /// `border-spacing`: [inline-axis, block-axis] (table boxes)
    pub border_spacing: [Length; 2],
    /// `vertical-align` (table cells)
    pub vertical_align: VAlign,
    /// A table alignment specified on this cell, track, or group.
    pub(crate) table_vertical_align: Option<VAlign>,
    /// `table-layout` (table boxes)
    pub table_layout: TableLayout,
    pub(crate) intrinsic_width: Option<IntrinsicSize>,
    pub(crate) fit_content_widths: Option<Box<FitContentWidths>>,
    pub(crate) intrinsic_height: Option<IntrinsicSize>,
    /// `caption-side` (caption boxes)
    pub caption_side: CaptionSide,
    /// `text-decoration` flags
    pub text_decoration: TextDecoration,
    /// `text-indent` (inherited)
    pub text_indent: Length,
    /// `letter-spacing` (inherited; `normal` = 0)
    pub letter_spacing: Length,
    /// `word-spacing` (inherited; `normal` = 0)
    pub word_spacing: Length,
    /// `text-transform` (inherited)
    pub text_transform: TextTransform,
    /// `word-break` (inherited)
    pub word_break: WordBreak,
    /// `line-break` (inherited)
    pub line_break: LineBreak,
    /// `visibility` (inherited)
    pub visibility: Visibility,
    /// `z-index` (`None` = auto)
    pub z_index: Option<i32>,
    /// `list-style-type` (inherited)
    pub list_style_type: ListStyleType,
    /// `list-style-position` (inherited)
    pub list_style_position: ListStylePosition,
    /// Computed marker image, if present.
    pub list_style_image: Option<String>,
    /// `box-sizing`
    pub box_sizing: BoxSizing,
    /// Physical overflow modes, horizontal then vertical.
    pub overflow: [Overflow; 2],
    pub stop_scroll_chain: [bool; 2],
    /// Whether the box separates its own margins from its children.
    pub separate_margin_context: bool,
    /// `border-radius` per corner: [top-left, top-right, bottom-right, bottom-left]
    pub border_radius: [Length; 4],
    /// `opacity` (0..1)
    pub opacity: f64,
    /// Net inversion for a list of CSS invert() filters.
    pub filter_invert: Option<f64>,
    /// `clip-path: inset(...)`: distances from the edges of the border box.
    /// Other shapes are not supported and do not clip.
    pub clip_inset: Option<[Length; 4]>,
    /// `transform` function list (empty = `none`). Applied at paint time;
    /// layout positions are unaffected.
    pub transform: Vec<TransformFn>,
    /// `transform-origin` (default 50% 50% of the border box).
    pub transform_origin: [Length; 2],
    // ---- flexbox (phase 8); container properties ----
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: JustifyContent,
    pub(crate) static_justify_content: FlexStaticAlignment,
    pub align_items: AlignItems,
    pub(crate) static_align_items: FlexStaticAlignment,
    pub align_content: AlignContent,
    pub(crate) align_content_overflow: AlignmentOverflow,
    // ---- flex item properties ----
    pub flex_grow: f64,
    pub flex_shrink: f64,
    pub flex_basis: FlexBasis,
    pub align_self: AlignSelf,
    pub(crate) static_align_self: FlexStaticAlignment,
    pub order: i64,
    // ---- grid (phase 9); container properties ----
    pub grid_template_columns: GridTemplate,
    pub grid_template_rows: GridTemplate,
    /// Rows of named cells from `grid-template-areas`; `None` is a null cell.
    pub grid_template_areas: Vec<Vec<Option<String>>>,
    /// `grid-auto-columns`/`grid-auto-rows` (implicit track sizes; cycled)
    pub grid_auto_columns: Vec<GridTrack>,
    pub grid_auto_rows: Vec<GridTrack>,
    pub grid_auto_flow: GridAutoFlow,
    /// `gap` split: [row-gap, column-gap]
    pub gap: [Length; 2],
    /// Whether each gap is `normal`, which a subgrid takes from its parent.
    pub(crate) gap_normal: [bool; 2],
    /// `None` follows the container's `justify-items`.
    pub justify_self: Option<JustifyItems>,
    pub(crate) justify_items_safe: bool,
    pub(crate) justify_self_safe: bool,
    pub justify_items: JustifyItems,
    // ---- grid item placement ----
    pub grid_column_start: GridLine,
    pub grid_column_end: GridLine,
    pub grid_row_start: GridLine,
    pub grid_row_end: GridLine,
}

impl Default for ResolvedProps {
    fn default() -> Self {
        ResolvedProps {
            display: Display::Inline,
            is_list_item: false,
            width: None,
            height: None,
            width_auto: false,
            height_auto: false,
            marquee_viewport: false,
            aspect_ratio: None,
            image_insets: None,
            is_html_image: false,
            iframe_zoom: 1.0,
            inline_embedded_alignment: false,
            omit_inline_strut: false,
            size_containment: false,
            inline_size_containment: false,
            layout_containment: false,
            paint_containment: false,
            contain_intrinsic_size: [None; 2],
            margin: [Length::Px(0.0); 4],
            padding: [Length::Px(0.0); 4],
            border_width: [Length::Px(0.0); 4],
            border_declared: false,
            background_declared: false,
            clip_inset: None,
            background: None,
            color: Color::BLACK,
            font: FontSpec::default(),
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            ruby_overhang: RubyOverhang::Auto,
            text_align_declared: false,
            html_align_hint: None,
            html_align_char: false,
            html_char: None,
            html_charoff: None,
            html_default_char: '.',
            table_char_alignment: None,
            text_align_last: None,
            direction: Direction::Ltr,
            bidi_overrides: Vec::new(),
            bidi_scopes: Vec::new(),
            resolved_bidi_level: None,
            direction_rtl: false,
            bidi_plaintext: false,
            writing_mode: WritingMode::HorizontalTb,
            mixed_vertical_text: true,
            upright_vertical_text: false,
            white_space_pre: false,
            white_space: WhiteSpace::Normal,
            float: FloatSide::None,
            tab_size: 8.0,

            position: Position::Static,
            clear: ClearSide::None,
            offset: [None; 4],
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            border_color: [Color::BLACK; 4],
            border_style: [BorderStyle::None; 4],
            outline: None,
            box_shadows: None,
            background_image: None,
            background_gradient: None,
            background_position: [Length::Percent(0.0); 2],
            background_size: BackgroundSize::default(),
            background_clip: BackgroundClip::default(),
            border_collapse: false,
            empty_cells_hide: false,
            border_spacing: [Length::Px(0.0); 2],
            vertical_align: VAlign::Baseline,
            table_vertical_align: None,
            table_layout: TableLayout::Auto,
            intrinsic_width: None,
            fit_content_widths: None,
            intrinsic_height: None,
            caption_side: CaptionSide::Top,
            text_decoration: TextDecoration::default(),
            text_indent: Length::Px(0.0),
            letter_spacing: Length::Px(0.0),
            word_spacing: Length::Px(0.0),
            text_transform: TextTransform::None,
            word_break: WordBreak::Normal,
            line_break: LineBreak::Auto,
            visibility: Visibility::Visible,
            z_index: None,
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            list_style_image: None,
            box_sizing: BoxSizing::ContentBox,
            overflow: [Overflow::Visible; 2],
            stop_scroll_chain: [false; 2],
            separate_margin_context: false,
            border_radius: [Length::Px(0.0); 4],
            opacity: 1.0,
            filter_invert: None,
            transform: Vec::new(),
            transform_origin: [Length::Percent(50.0); 2],
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Nowrap,
            justify_content: JustifyContent::FlexStart,
            static_justify_content: FlexStaticAlignment::default(),
            align_items: AlignItems::Stretch,
            static_align_items: FlexStaticAlignment::default(),
            align_content: AlignContent::Normal,
            align_content_overflow: AlignmentOverflow::Default,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: FlexBasis::Auto,
            align_self: AlignSelf::Auto,
            static_align_self: FlexStaticAlignment::default(),
            order: 0,
            grid_template_columns: GridTemplate::default(),
            grid_template_rows: GridTemplate::default(),
            grid_template_areas: Vec::new(),
            grid_auto_columns: vec![GridTrack::Auto],
            grid_auto_rows: vec![GridTrack::Auto],
            grid_auto_flow: GridAutoFlow::Row,
            gap: [Length::Px(0.0); 2],
            gap_normal: [true; 2],
            justify_self: None,
            justify_items_safe: false,
            justify_self_safe: false,
            justify_items: JustifyItems::Stretch,
            grid_column_start: GridLine::Auto,
            grid_column_end: GridLine::Auto,
            grid_row_start: GridLine::Auto,
            grid_row_end: GridLine::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
    Clip,
    Auto,
    Scroll,
}

impl Overflow {
    fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("").to_ascii_lowercase().as_str() {
            "hidden" => Self::Hidden,
            "clip" => Self::Clip,
            "auto" | "overlay" => Self::Auto,
            "scroll" => Self::Scroll,
            _ => Self::Visible,
        }
    }

    pub fn user_scrollable(self) -> bool {
        matches!(self, Self::Auto | Self::Scroll)
    }

    pub(crate) fn programmatically_scrollable(self) -> bool {
        self.user_scrollable() || self == Self::Hidden
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxKind {
    Block,
    AnonymousBlock,
    Inline,
    /// a line box produced during inline layout
    Line,
    /// a run of text (leaf)
    TextRun,
    /// A list-item marker.
    Marker,
    /// replaced content (img, input, …)
    Replaced,
    /// `display: inline-block` on a non-replaced element: an inline-level
    /// box sized shrink-to-fit around its contents (phase 8 fix; previously
    /// mapped to `Replaced` and rendered as a 300x150 placeholder)
    InlineBlock,
    /// `display: table`
    Table,
    /// `display: table-row` (real or anonymous)
    TableRow,
    /// `display: table-cell` (real or anonymous)
    TableCell,
}

/// Presentation of an HTML control. Submitted values remain in the DOM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlKind {
    #[default]
    Text,
    /// A push button, sized to its label.
    Button,
    /// A submit button displaying its loaded image.
    ImageButton,
    /// An image-submit button displaying its alternate label.
    ImageButtonFallback,
    /// A single-line text field, `size` characters wide.
    Field { size: u32 },
    Checkbox { checked: bool, indeterminate: bool },
    Radio { checked: bool },
    Range,
    ColorWell,
    Temporal(TemporalInputKind),
    Textarea { cols: u32, rows: u32 },
    Select { rows: u32, dropdown: bool },
}

impl ControlKind {
    pub fn paints_button_face(self) -> bool {
        matches!(self, Self::Button | Self::ImageButtonFallback)
    }
}

pub(crate) fn replaced_box_insets(props: &ResolvedProps, width: Option<f64>, root_em: f64) -> [f64; 4] {
    std::array::from_fn(|side| {
        props.padding[side].to_px(props.font.size_px, root_em, width).max(0.0)
            + props.border_width[side].to_px(props.font.size_px, root_em, None).max(0.0)
    })
}

pub fn temporal_format_hint(kind: TemporalInputKind) -> &'static str {
    match kind {
        TemporalInputKind::Date => "yyyy-mm-dd",
        TemporalInputKind::Month => "yyyy-mm",
        TemporalInputKind::Week => "yyyy-Www",
        TemporalInputKind::Time => "hh:mm",
        TemporalInputKind::DateTimeLocal => "yyyy-mm-ddThh:mm",
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ControlAppearance {
    pub kind: ControlKind,
    pub disabled: bool,
    /// The label is the field's `placeholder`, not its value.
    pub placeholder: bool,
    pub caret_upstream: bool,
    pub text_view_offset: Option<[u32; 2]>,
    /// Distance along a range track from the minimum to the maximum.
    pub range_fraction: f64,
    pub range_start: Option<PhysicalSide>,
    pub color_swatch: Option<Color>,
    pub(crate) image_insets: Option<[f64; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub struct RangeTrack {
    pub start: [f64; 2],
    pub end: [f64; 2],
    pub radius: f64,
}

impl RangeTrack {
    /// A value position in the same coordinates used by the slider thumb.
    pub fn point(self, fraction: f64) -> [f64; 2] {
        std::array::from_fn(|axis| self.start[axis] + (self.end[axis] - self.start[axis]) * fraction)
    }

    /// Returns the position and thumb radius in units of the track's length.
    pub fn position(self, point: [f64; 2]) -> Option<(f64, f64)> {
        let axis = usize::from(self.start[0] == self.end[0]);
        let length = self.end[axis] - self.start[axis];
        (length != 0.0).then(|| ((point[axis] - self.start[axis]) / length, self.radius / length.abs()))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum TableRowGroupKind {
    #[default]
    Body,
    Header,
    Footer,
}

impl TableRowGroupKind {
    fn from_style(style: &ComputedStyle) -> Self {
        match style.get("display") {
            Some("table-header-group") => Self::Header,
            Some("table-footer-group") => Self::Footer,
            _ => Self::Body,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TableCharAlignment {
    pub(crate) character: char,
    pub(crate) offset: Option<Length>,
}

/// Style of a table track or group that does not have its own paint box.
#[derive(Clone, Debug)]
pub(crate) struct TableTrackStyle {
    pub(crate) node: Option<NodeId>,
    pub(crate) props: ResolvedProps,
}

/// A grid column identifies its originating column and group, where authored.
#[derive(Clone, Debug)]
pub(crate) struct TableColumnStyle {
    pub(crate) column: Option<std::sync::Arc<TableTrackStyle>>,
    pub(crate) group: Option<std::sync::Arc<TableTrackStyle>>,
    /// Automatic layout can use the group hint when a child column's
    /// mixed length-percentage width resolves to automatic sizing.
    pub(crate) auto_width_fallback: Option<Length>,
    /// Physical heights are the inline-size hints of a vertical table.
    pub(crate) column_height: Length,
    pub(crate) group_height: Length,
}

/// Lower table background layers clipped to an originating cell's border box.
#[derive(Clone, Debug)]
pub struct TableCellBackground {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Column group, column, row group, and row, ordered back to front.
    pub layers: [TableBackgroundLayer; 4],
}

#[derive(Clone, Debug, Default)]
pub struct TableBackgroundLayer {
    pub color: Option<Color>,
    pub image: Option<std::sync::Arc<TableBackgroundImage>>,
}

#[derive(Clone, Debug)]
pub enum TableBackgroundSource {
    Bitmap(NodeId),
    Gradient(std::sync::Arc<[donnatella_css::Token]>),
}

#[derive(Clone, Debug)]
pub struct TableBackgroundImage {
    pub source: TableBackgroundSource,
    /// Positioning area [x, y, width, height], relative to the table box.
    pub area: [f64; 4],
    pub repeat: BgRepeat,
    pub position: [Length; 2],
    pub size: BackgroundSize,
    pub em: f64,
}

/// One winning border run, in coordinates relative to the table box.
#[derive(Clone, Debug)]
pub struct CollapsedBorderSegment {
    pub horizontal: bool,
    pub center: f64,
    pub start: f64,
    pub end: f64,
    /// Longitudinal offset at the negative cross-axis edge of a border
    /// corner. The opposite edge uses the negated offset.
    pub start_join: f64,
    pub end_join: f64,
    pub width: f64,
    pub style: BorderStyle,
    pub color: Color,
}

#[derive(Clone, Debug)]
pub(crate) struct TableBorderStyle {
    pub(crate) width: [Length; 4],
    pub(crate) style: [BorderStyle; 4],
    pub(crate) color: [Color; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogBox {
    Modeless,
    Modal,
    Popover,
    SelectPicker,
    Backdrop,
}

#[derive(Clone, Copy, Debug)]
pub struct GaugeAppearance {
    /// Indeterminate progress has no fraction.
    pub fraction: Option<f64>,
    pub accent: Color,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum LegendAlignment {
    Left,
    Center,
    Right,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LegacyLegendSide { Left, Right }

#[derive(Clone, Debug)]
pub struct FieldsetLayout {
    /// Paint origin below the fieldset's flow position, relative to its top.
    pub border_offset: f64,
    /// Reserve space below the bottom border for a legacy bottom legend.
    pub border_bottom_offset: f64,
    pub(crate) legend_at_bottom: bool,
    /// Horizontal insets for a legend centered on a legacy side border.
    pub border_left_offset: f64,
    pub border_right_offset: f64,
    pub(crate) legend_side: Option<LegacyLegendSide>,
    /// Border cutout [left, top, width, height] relative to the fieldset box.
    pub legend_gap: Option<[f64; 4]>,
    /// The first child is the rendered legend when this is present.
    pub(crate) legend_alignment: Option<LegendAlignment>,
    /// Space the legend reserves inside the outer fieldset's border edges.
    pub(crate) legend_reserve: [f64; 4],
    pub(crate) content_border: [f64; 4],
    pub(crate) content_end_padding: [f64; 2],
    pub(crate) min_content: bool,
}

/// The text styling used while an empty control shows its placeholder.
#[derive(Clone, Debug)]
pub struct ControlPlaceholderStyle {
    pub font: FontSpec,
    pub color: Color,
    pub background: Option<Color>,
    pub opacity: f64,
}

#[derive(Clone, Debug)]
pub(crate) enum RubyTrackRow {
    None,
    OneCellPerTrack,
    Spanning(Box<[std::ops::Range<usize>]>),
}

impl RubyTrackRow {
    pub(crate) fn tracks(&self, cell: usize) -> std::ops::Range<usize> {
        match self {
            Self::Spanning(ranges) => ranges[cell].clone(),
            _ => cell..cell + 1,
        }
    }
}

/// Paint data for the first typographic letter without splitting its text run.
#[derive(Clone, Debug)]
pub enum FirstLetterColor {
    Line(Color),
    Fragment { bytes: std::ops::Range<usize>, color: Color },
}

#[derive(Clone, Debug)]
pub struct BoxNode {
    pub kind: BoxKind,
    /// Identifies this box and its copies during layout; 0 for boxes that
    /// layout itself creates.
    pub(crate) measure_id: usize,
    /// First-letter styling on an unlaid inline run or a laid-out text fragment.
    pub first_letter_color: Option<Box<FirstLetterColor>>,
    /// Foreground color applied after breaking the initial inline run into lines.
    pub(crate) first_line_color: Option<Box<Color>>,
    /// The local or inherited inline color takes precedence over first-line color.
    pub(crate) own_inline_color: bool,
    pub(crate) paint_containment_insets: Option<Box<[f64; 4]>>,
    pub(crate) dialog_box: Option<DialogBox>,
    pub fieldset: Option<FieldsetLayout>,
    pub rendered_legend: bool,
    /// Original parent width of a legend descendant painted with the fieldset.
    pub legend_paint_parent_width: Option<f64>,
    /// The base row of an inline ruby column, used for baseline alignment.
    pub(crate) ruby_base_row: Option<usize>,
    /// A subtree contains a ruby whose annotation may overhang spaces.
    pub(crate) ruby_overhang_subtree: bool,
    /// Unlaid rows for vertical Ruby layout, which can be measured more than once.
    pub(crate) ruby_source_rows: Option<Arc<[BoxNode]>>,
    /// An inter-character annotation atom laid out in vertical writing.
    pub(crate) ruby_inter_character: bool,
    /// Placement of cells on the segment's shared base and separator tracks.
    pub(crate) ruby_track_row: RubyTrackRow,
    pub element: Option<NodeId>,
    /// Originating element for generated boxes that have no DOM node of their own.
    pub(crate) generated_from: Option<NodeId>,
    generated_pseudo: Option<PseudoElement>,
    pub children: Vec<BoxNode>,
    /// absolute position/size, filled in by layout
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// For an unlaid positioned box, whether x is its right or left static edge.
    /// Its y is the static top edge. Subtree translation moves both coordinates.
    pub(crate) static_edge: Option<StaticEdge>,
    /// Resolved content insets when this flex box provides a static-position rectangle.
    pub(crate) flex_static_insets: Option<Box<[f64; 4]>>,
    pub props: ResolvedProps,
    /// Margins applied by the inline formatter before it lays out the box
    /// contents with zero margins.
    pub used_inline_margin: Option<Box<[f64; 4]>>,
    /// Lay out horizontal marquee content to its natural width inside the
    /// fixed, clipped marquee viewport.
    pub(crate) horizontal_marquee: bool,
    /// Text content for TextRun boxes.
    pub text: String,
    /// The text run's rect is physical, and `writing_mode` determines its rotation.
    pub vertical_text: bool,
    /// Baseline displacement accumulated from inline ancestor boxes.
    pub inline_baseline_shift: f64,
    /// This text-run placeholder represents an HTML line break.
    pub(crate) forced_break: bool,
    /// A zero-width wrapping opportunity from HTML's wbr element.
    pub(crate) soft_break: bool,
    /// An outside marker sits beside the item and takes no space in its flow.
    pub outside_marker: Option<Box<BoxNode>>,
    /// CSS natural size of replaced content, including responsive density.
    pub natural_size: Option<(f64, f64)>,
    /// `natural_size` only stands for an aspect ratio (an `<svg>` with a
    /// `viewBox` and no size): the width then fills the containing block.
    pub ratio_only: bool,
    /// Fitting and positioning affect image painting without changing layout.
    pub image_object_style: Option<Arc<ImageObjectStyle>>,
    /// An `<svg>` element inside HTML, copied into a document of its own with
    /// the page's computed paint on each element, and its root in that copy.
    pub inline_svg: Option<std::sync::Arc<(Document, NodeId)>>,
    /// size from the HTML width/height attributes (px)
    pub attr_size: Option<(f64, f64)>,
    /// alt text of an <img> (rendered when the image is unavailable)
    pub alt_text: Option<String>,
    /// label of a form control (input `value`, button/select/textarea text)
    pub control_label: Option<String>,
    /// Focused text selection anchor and focus as UTF-8 offsets in the label.
    pub control_text_selection: Option<[usize; 2]>,
    pub control_appearance: ControlAppearance,
    pub(crate) range_ticks: Option<Arc<Vec<f64>>>,
    pub(crate) base_select_sizing: Option<BaseSelectSizing>,
    pub custom_select_picker: bool,
    pub control_placeholder_style: Option<Box<ControlPlaceholderStyle>>,
    pub gauge: Option<GaugeAppearance>,
    /// the element currently has focus (browser sets the `focused`
    /// attribute on the element); painted as a focus ring on controls
    pub focused: bool,
    /// `colspan` of a table cell (1 = normal)
    pub colspan: usize,
    /// `rowspan` of a table cell. Zero spans the remaining rows in its group.
    pub rowspan: usize,
    pub(crate) table_row_group_kind: TableRowGroupKind,
    pub(crate) table_row_group_start: bool,
    pub(crate) table_row_group_style: Option<std::sync::Arc<TableTrackStyle>>,
    pub(crate) table_block_align: Option<TextAlign>,
    pub(crate) table_columns: Vec<TableColumnStyle>,
    /// Solid-color backgrounds beneath the cells of a laid-out table.
    pub table_cell_backgrounds: Vec<TableCellBackground>,
    /// Outlines of row groups flattened into this table's row children.
    pub table_group_outlines: Option<Box<[TableGroupOutline]>>,
    /// Painted table grid [x, y, width, height] relative to the wrapper box.
    /// Captions are siblings of this grid inside the wrapper.
    pub table_grid_rect: Option<[f64; 4]>,
    /// The table has already located this row's color under its origin cells.
    pub table_paints_row_color: bool,
    /// `<col>`/`<colgroup>` widths collected on a table box
    pub col_widths: Vec<Length>,
    /// the element's computed style set a `border*` property (cells: the
    /// HTML `rules` attribute must not override it)
    pub css_border: bool,
    /// `<table rules>` mode, collected on a table box
    pub table_rules: TableRules,
    pub collapsed_borders: Vec<CollapsedBorderSegment>,
    pub suppress_border_paint: bool,
    pub(crate) table_cell_empty: bool,
    /// A `<button>` with markup inside: it shrinks to fit, and its content is
    /// centered vertically.
    pub(crate) button: bool,
    /// Original content for repeated table-cell or caption layout.
    pub(crate) table_part_source_content: Option<std::sync::Arc<[BoxNode]>>,
    pub suppress_empty_cell_paint: bool,
    /// No row or column survives in one dimension of this cell's span.
    pub table_cell_fully_collapsed: bool,
    /// Contents use uncollapsed sizing but clip to the compacted cell box.
    pub table_cell_clip: bool,
    pub(crate) table_border_style: Option<Box<TableBorderStyle>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum StaticEdge {
    Left,
    Right,
}

impl BoxNode {
    /// Computed border properties before any collapsed-border conflict resolution.
    pub fn computed_border(&self) -> (&[Length; 4], &[BorderStyle; 4]) {
        self.table_border_style.as_ref().map_or(
            (&self.props.border_width, &self.props.border_style),
            |border| (&border.width, &border.style),
        )
    }

    pub fn paints_dom_text(&self) -> bool {
        self.kind == BoxKind::TextRun && self.generated_from.is_none()
    }

    /// The `[x, y, width, height]` left visible by `clip-path: inset(...)`.
    pub fn clip_path_rect(&self) -> Option<[f64; 4]> {
        let inset = self.props.clip_inset?;
        let em = self.props.font.size_px;
        let px = |side: usize, base: f64| inset[side].to_px(em, 16.0, Some(base));
        let (top, right) = (px(0, self.height), px(1, self.width));
        let (bottom, left) = (px(2, self.height), px(3, self.width));
        Some([
            self.x + left,
            self.y + top,
            (self.width - left - right).max(0.0),
            (self.height - top - bottom).max(0.0),
        ])
    }

    /// Axes on which descendants are clipped by this box.
    pub fn overflow_clip_axes(&self) -> [bool; 2] {
        if self.table_cell_clip {
            return [true; 2];
        }
        if self.control_label.is_some() || matches!(self.kind, BoxKind::Inline | BoxKind::Line | BoxKind::TextRun | BoxKind::Marker) {
            return [false; 2];
        }
        self.props.overflow.map(|mode| mode != Overflow::Visible)
    }

    /// The padding rectangle used to clip a paint-contained box's contents.
    pub fn paint_containment_rect(&self) -> Option<[f64; 4]> {
        let &[top, right, bottom, left] = self.paint_containment_insets.as_deref()?;
        Some([
            self.x + left, self.y + top,
            (self.width - left - right).max(0.0), (self.height - top - bottom).max(0.0),
        ])
    }

    /// Whether this box paints in the legend branch outside the content clip.
    pub fn paints_with_fieldset_legend(&self) -> bool {
        self.rendered_legend || self.legend_paint_parent_width.is_some()
    }

    /// Whether this box establishes a containing block for fixed descendants.
    pub fn establishes_fixed_containing_block(&self) -> bool {
        self.props.layout_containment || (self.props.filter_invert.is_some()
            && (self.element.is_some() || self.generated_from.is_some()))
    }

    /// Padding rectangle of a fieldset's anonymous content box. The
    /// rendered legend, when present, is outside this viewport.
    pub fn fieldset_content_viewport(&self) -> Option<[f64; 4]> {
        let fieldset = self.fieldset.as_ref()?;
        let [top, right, bottom, left] = std::array::from_fn(|side| {
            fieldset.content_border[side] + fieldset.legend_reserve[side]
        });
        Some([
            self.x + left,
            self.y + top,
            (self.width - left - right).max(0.0),
            (self.height - top - bottom).max(0.0),
        ])
    }

    /// Painted image rectangle, excluding border and padding.
    pub fn image_content_rect(&self) -> Option<[f64; 4]> {
        let [top, right, bottom, left] = self.props.image_insets?;
        Some([
            self.x + left,
            self.y + top,
            (self.width - left - right).max(0.0),
            (self.height - top - bottom).max(0.0),
        ])
    }

    /// Image submission and painting share the content edges of a loaded button.
    pub fn image_button_content_rect(&self) -> Option<[f64; 4]> {
        if self.control_appearance.kind != ControlKind::ImageButton {
            return None;
        }
        let [top, right, bottom, left] = self.control_appearance.image_insets
            .unwrap_or_else(|| replaced_box_insets(&self.props, Some(self.width), 16.0));
        Some([self.x + left, self.y + top, (self.width - left - right).max(0.0),
            (self.height - top - bottom).max(0.0)])
    }

    /// Positions of allowed datalist values along this control's range track.
    pub fn range_tick_fractions(&self) -> &[f64] {
        self.range_ticks.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn range_track(&self) -> Option<RangeTrack> {
        let side = self.control_appearance.range_start?;
        if self.width <= 0.0 || self.height <= 0.0 {
            return None;
        }
        let radius = self.width.min(self.height).min(16.0) / 2.0;
        let center_x = self.x + self.width / 2.0;
        let center_y = self.y + self.height / 2.0;
        let left = [self.x + radius, center_y];
        let right = [self.x + self.width - radius, center_y];
        let top = [center_x, self.y + radius];
        let bottom = [center_x, self.y + self.height - radius];
        let (start, end) = match side {
            PhysicalSide::Left => (left, right),
            PhysicalSide::Right => (right, left),
            PhysicalSide::Top => (top, bottom),
            PhysicalSide::Bottom => (bottom, top),
        };
        Some(RangeTrack { start, end, radius })
    }

    pub fn paint_origin(&self) -> Option<NodeId> {
        self.element.or(self.generated_from)
    }

    pub fn generated_pseudo(&self) -> Option<(NodeId, &PseudoElement)> {
        self.generated_from.zip(self.generated_pseudo.as_ref())
    }

    pub fn is_dialog_backdrop(&self) -> bool {
        self.dialog_box == Some(DialogBox::Backdrop)
    }

    pub fn new(kind: BoxKind, element: Option<NodeId>, props: ResolvedProps) -> Self {
        BoxNode {
            measure_id: 0,
            first_letter_color: None,
            first_line_color: None,
            own_inline_color: false,
            paint_containment_insets: None,
            kind,
            dialog_box: None,
            fieldset: None,
            rendered_legend: false,
            legend_paint_parent_width: None,
            ruby_base_row: None,
            ruby_overhang_subtree: false,
            ruby_source_rows: None,
            ruby_inter_character: false,
            ruby_track_row: RubyTrackRow::None,
            element,
            generated_from: None,
            generated_pseudo: None,
            children: Vec::new(),
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            static_edge: None,
            flex_static_insets: None,
            props,
            used_inline_margin: None,
            horizontal_marquee: false,
            text: String::new(),
            vertical_text: false,
            inline_baseline_shift: 0.0,
            forced_break: false,
            soft_break: false,
            outside_marker: None,
            natural_size: None,
            ratio_only: false,
            image_object_style: None,
            inline_svg: None,
            attr_size: None,
            alt_text: None,
            control_label: None,
            control_text_selection: None,
            control_appearance: ControlAppearance::default(),
            range_ticks: None,
            base_select_sizing: None,
            custom_select_picker: false,
            control_placeholder_style: None,
            gauge: None,
            focused: false,
            colspan: 1,
            rowspan: 1,
            table_row_group_kind: TableRowGroupKind::Body,
            table_row_group_start: false,
            table_row_group_style: None,
            table_block_align: None,
            table_columns: Vec::new(),
            table_cell_backgrounds: Vec::new(),
            table_group_outlines: None,
            table_grid_rect: None,
            table_paints_row_color: false,
            col_widths: Vec::new(),
            css_border: false,
            table_rules: TableRules::None,
            collapsed_borders: Vec::new(),
            suppress_border_paint: false,
            button: false,
            table_cell_empty: false,
            table_part_source_content: None,
            suppress_empty_cell_paint: false,
            table_cell_fully_collapsed: false,
            table_cell_clip: false,
            table_border_style: None,
        }
    }
}

pub struct BoxTree {
    pub root: BoxNode,
}

#[derive(Debug)]
pub struct ImageObjectStyle {
    pub fit: ObjectFit,
    pub position: ObjectPosition,
    pub root_font_size: f64,
}

/// Elements that are replaced content.
const REPLACED: &[&str] = &["img", "input", "select", "textarea", "button", "iframe", "audio", "video", "canvas", "embed"];
/// Elements that never render.
const NEVER_RENDER: &[&str] = &["head", "script", "style", "meta", "link", "base", "title", "template"];

/// Parse the optional outer and inner display keywords of a list item.
pub(crate) fn list_display(value: &str) -> Option<Display> {
    let mut outer = None;
    let mut inner = None;
    let mut list_item = false;
    for word in value.split_ascii_whitespace() {
        match word.to_ascii_lowercase().as_str() {
            "block" if outer.is_none() => outer = Some(false),
            "inline" if outer.is_none() => outer = Some(true),
            "flow" if inner.is_none() => inner = Some(false),
            "flow-root" if inner.is_none() => inner = Some(true),
            "list-item" if !list_item => list_item = true,
            _ => return None,
        }
    }
    list_item.then_some(match (outer, inner) {
        (Some(true), Some(true)) => Display::InlineBlock,
        (Some(true), _) => Display::Inline,
        _ => Display::ListItem,
    })
}

fn display_of(style: &ComputedStyle) -> Display {
    let value = style.get("display").unwrap_or("inline");
    if let Some(display) = list_display(value) {
        return display;
    }
    let mut keywords = value.split_ascii_whitespace();
    let value = match (keywords.next(), keywords.next(), keywords.next()) {
        (Some("inline"), Some("table"), None) | (Some("table"), Some("inline"), None) => {
            return Display::InlineTable;
        }
        (Some("block"), Some("table"), None) | (Some("table"), Some("block"), None) => {
            return Display::Table;
        }
        // Formatting contexts are tracked by `separate_margin_context`.
        (Some("block"), Some("flow" | "flow-root"), None) | (Some("flow" | "flow-root"), Some("block"), None) => {
            return Display::Block;
        }
        (Some("inline"), Some("flow-root"), None) | (Some("flow-root"), Some("inline"), None) => {
            return Display::InlineBlock;
        }
        (Some("block"), Some("ruby"), None) | (Some("ruby"), Some("block"), None) => {
            return Display::Block;
        }
        (Some(value), None, None) => value,
        _ => return Display::Inline,
    };
    match value {
        "none" => Display::None,
        "table-column" => Display::TableColumn,
        "table-column-group" => Display::TableColumnGroup,
        "block" | "flow-root" => Display::Block,
        "grid" => Display::Grid,
        "inline-grid" => Display::InlineGrid,
        "flex" => Display::Flex,
        "inline-flex" => Display::InlineFlex,
        "inline-block" => Display::InlineBlock,
        "table" => Display::Table,
        "inline-table" => Display::InlineTable,
        "table-row" => Display::TableRow,
        "table-row-group" | "table-header-group" | "table-footer-group" => Display::TableRowGroup,
        "table-cell" => Display::TableCell,
        "table-caption" => Display::TableCaption,
        _ => Display::Inline,
    }
}

/// Parse a box shorthand (margin/padding/border-width) into raw lengths,
/// expanded to [top, right, bottom, left]. Longhand properties
/// (`margin-left`, `border-top-width`, …) override the shorthand per side.
/// Resolution to px happens in layout, where the bases are known.
fn length4(style: &ComputedStyle, prop: &str) -> [Length; 4] {
    length4_opt(style, prop).unwrap_or([Length::Px(0.0); 4])
}

fn length4_opt(style: &ComputedStyle, prop: &str) -> Option<[Length; 4]> {
    use donnatella_css::{parse_length_raw, split_shorthand, expand_box, Tokenizer};
    let zero = Length::Px(0.0);
    let mut out = [zero; 4];
    let mut any = false;
    if let Some(v) = style.get(prop) {
        let raw = Tokenizer::tokenize(v);
        let parts = split_shorthand(&raw);
        let parsed: Vec<Length> = parts.iter().filter_map(|p| parse_length_raw(p)).collect();
        if !parsed.is_empty() {
            out = expand_box(&parsed);
            any = true;
        }
    }
    for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
        // border-width longhands are named border-<side>-width
        let lh = if prop == "border-width" {
            format!("border-{}-width", side)
        } else {
            format!("{}-{}", prop, side)
        };
        if let Some(v) = style.get(&lh) {
            if let Some(l) = parse_length_raw(&Tokenizer::tokenize(v)) {
                out[i] = l;
                any = true;
            }
        }
    }
    if any {
        Some(out)
    } else {
        None
    }
}

/// Merge a box shorthand of identifiers (e.g. `border-style`) with its
/// longhands, longhands winning per side.
fn ident4_opt(style: &ComputedStyle, prop: &str) -> Option<[String; 4]> {
    let mut out = [String::new(), String::new(), String::new(), String::new()];
    let mut any = false;
    if let Some(v) = style.get(prop) {
        let parts: Vec<&str> = v.split_whitespace().collect();
        let expand = |parts: &[&str]| -> [String; 4] {
            let p: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
            match p.len() {
                1 => [p[0].clone(), p[0].clone(), p[0].clone(), p[0].clone()],
                2 => [p[0].clone(), p[1].clone(), p[0].clone(), p[1].clone()],
                3 => [p[0].clone(), p[1].clone(), p[2].clone(), p[1].clone()],
                _ => [p[0].clone(), p[1].clone(), p[2].clone(), p[3].clone()],
            }
        };
        if !parts.is_empty() {
            out = expand(&parts);
            any = true;
        }
    }
    for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
        let lh = if prop == "border-style" {
            format!("border-{}-style", side)
        } else if prop == "border-color" {
            format!("border-{}-color", side)
        } else {
            format!("{}-{}", prop, side)
        };
        if let Some(v) = style.get(&lh) {
            if !v.trim().is_empty() {
                out[i] = v.trim().to_string();
                any = true;
            }
        }
    }
    if any {
        Some(out)
    } else {
        None
    }
}

/// `inset(<length-percentage>{1,4} [round <border-radius>]?)`. The rounding is
/// ignored.
fn parse_clip_inset(value: &str) -> Option<[Length; 4]> {
    let value = value.trim();
    let inner = value.get(..6).filter(|name| name.eq_ignore_ascii_case("inset("))
        .and_then(|_| value[6..].strip_suffix(')'))?;
    let edges = inner.split(" round ").next()?;
    let lengths: Option<Vec<Length>> = donnatella_css::split_shorthand(&Tokenizer::tokenize(edges))
        .iter().map(|part| parse_length_raw(part)).collect();
    let lengths = lengths.filter(|lengths| (1..=4).contains(&lengths.len()))?;
    Some(donnatella_css::expand_box(&lengths))
}

fn parse_invert_filter(value: &str) -> Option<f64> {
    let mut tokens = Tokenizer::tokenize(value).into_iter()
        .filter(|token| !matches!(token, Token::WhiteSpace | Token::Eof))
        .peekable();
    let mut inversion = 0.0;
    tokens.peek()?;
    while let Some(Token::Function(name)) = tokens.next() {
        if !name.eq_ignore_ascii_case("invert") {
            return None;
        }
        let amount = match tokens.next()? {
            Token::Delim(')') => 1.0,
            token => {
                let amount = match token {
                    Token::Number(amount) => amount,
                    Token::Percentage(amount) => amount / 100.0,
                    _ => return None,
                };
                if !amount.is_finite() || amount < 0.0 || tokens.next()? != Token::Delim(')') {
                    return None;
                }
                amount.min(1.0)
            }
        };
        // Folding two inversions keeps the combined operation in one pass.
        inversion += amount * (1.0 - 2.0 * inversion);
        if tokens.peek().is_none() {
            return Some(inversion.clamp(0.0, 1.0));
        }
    }
    None
}

/// Parse a `transform` value into its function list. Returns None when the
/// value is invalid (a browser would drop the declaration); `none` parses
/// to an empty list. Supported: translate/translateX/translateY, scale/
/// scaleX/scaleY, rotate, skew/skewX/skewY and matrix(). 3D functions and
/// calc() are not supported.
pub fn parse_transform(value: &str) -> Option<Vec<TransformFn>> {
    use donnatella_css::Token;
    let tokens: Vec<Token> = Tokenizer::tokenize(value)
        .into_iter()
        .filter(|t| !matches!(t, Token::WhiteSpace | Token::Eof))
        .collect();
    if tokens.len() == 1 {
        if let Token::Ident(s) = &tokens[0] {
            if s.eq_ignore_ascii_case("none") {
                return Some(Vec::new());
            }
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let name = match &tokens[i] {
            Token::Function(name) => name.to_ascii_lowercase(),
            _ => return None,
        };
        // Find the matching close paren (transform functions do not nest).
        let mut depth = 1usize;
        let mut j = i + 1;
        while j < tokens.len() && depth > 0 {
            match &tokens[j] {
                Token::Function(_) | Token::Delim('(') => depth += 1,
                Token::Delim(')') => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth != 0 {
            return None;
        }
        out.push(parse_transform_fn(&name, &tokens[i + 1..j - 1])?);
        i = j;
    }
    Some(out)
}

/// Split function arguments on top-level commas.
fn split_args(args: &[donnatella_css::Token]) -> Vec<&[donnatella_css::Token]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (i, t) in args.iter().enumerate() {
        match t {
            donnatella_css::Token::Function(_) | donnatella_css::Token::Delim('(') => depth += 1,
            donnatella_css::Token::Delim(')') => depth = depth.saturating_sub(1),
            donnatella_css::Token::Delim(',') if depth == 0 => {
                parts.push(&args[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&args[start..]);
    parts
}

fn parse_transform_fn(name: &str, args: &[donnatella_css::Token]) -> Option<TransformFn> {
    use donnatella_css::Token;
    let parts = split_args(args);
    let single = |tokens: &[Token]| -> Option<Token> {
        let trimmed: Vec<Token> = tokens
            .iter()
            .filter(|t| !matches!(t, Token::WhiteSpace))
            .cloned()
            .collect();
        (trimmed.len() == 1).then(|| trimmed[0].clone())
    };
    let num = |tokens: &[Token]| -> Option<f64> {
        match single(tokens)? {
            Token::Number(v) => Some(v),
            _ => None,
        }
    };
    let angle = |tokens: &[Token]| -> Option<f64> {
        match single(tokens)? {
            Token::Number(v) if v == 0.0 => Some(0.0),
            Token::Dimension(v, unit) => match unit.to_ascii_lowercase().as_str() {
                "deg" => Some(v.to_radians()),
                "rad" => Some(v),
                "turn" => Some(v * std::f64::consts::TAU),
                "grad" => Some(v * std::f64::consts::PI / 200.0),
                _ => None,
            },
            _ => None,
        }
    };
    let len = |tokens: &[Token]| -> Option<Length> {
        let s = donnatella_css::tokens_to_string(tokens);
        parse_length_raw(&Tokenizer::tokenize(&s))
    };
    let one_len = |i: usize| -> Option<Length> { len(parts.get(i).copied()?) };
    let first_num = || -> Option<f64> { num(parts.first().copied()?) };
    let first_angle = || -> Option<f64> { angle(parts.first().copied()?) };
    match name {
        "translate" => {
            if parts.len() > 2 {
                return None;
            }
            let x = one_len(0)?;
            let y = if parts.len() > 1 { one_len(1)? } else { Length::Px(0.0) };
            Some(TransformFn::Translate(x, y))
        }
        "translatex" => Some(TransformFn::Translate(one_len(0)?, Length::Px(0.0))),
        "translatey" => Some(TransformFn::Translate(Length::Px(0.0), one_len(0)?)),
        "scale" => {
            if parts.len() > 2 {
                return None;
            }
            let x = first_num()?;
            let y = if parts.len() > 1 { num(parts[1])? } else { x };
            Some(TransformFn::Scale(x, y))
        }
        "scalex" => Some(TransformFn::Scale(first_num()?, 1.0)),
        "scaley" => Some(TransformFn::Scale(1.0, first_num()?)),
        "rotate" => Some(TransformFn::Rotate(first_angle()?)),
        "skew" => {
            if parts.len() > 2 {
                return None;
            }
            let ax = first_angle()?;
            let ay = if parts.len() > 1 { angle(parts[1])? } else { 0.0 };
            Some(TransformFn::Skew(ax, ay))
        }
        "skewx" => Some(TransformFn::Skew(first_angle()?, 0.0)),
        "skewy" => Some(TransformFn::Skew(0.0, first_angle()?)),
        "matrix" => {
            if parts.len() != 6 {
                return None;
            }
            let mut m = [0.0; 6];
            for (i, part) in parts.iter().enumerate() {
                m[i] = num(part)?;
            }
            Some(TransformFn::Matrix(m))
        }
        _ => None,
    }
}

/// Parse a `transform-origin` value (1-2 components; keywords left/right/
/// top/bottom/center map to 0%/100%/50%).
fn parse_transform_origin(value: &str) -> [Length; 2] {
    use donnatella_css::Token;
    let tokens = Tokenizer::tokenize(value);
    let parts = donnatella_css::split_shorthand(&tokens);
    let component = |tokens: &[Token]| -> Option<Length> {
        let t = tokens.iter().find(|t| !matches!(t, Token::WhiteSpace | Token::Eof))?;
        match t {
            Token::Ident(s) => match s.to_ascii_lowercase().as_str() {
                "left" | "top" => Some(Length::Percent(0.0)),
                "right" | "bottom" => Some(Length::Percent(100.0)),
                "center" => Some(Length::Percent(50.0)),
                _ => None,
            },
            _ => {
                let s = donnatella_css::tokens_to_string(tokens);
                parse_length_raw(&Tokenizer::tokenize(&s))
            }
        }
    };
    let mut out = [Length::Percent(50.0); 2];
    if let Some(first) = parts.first() {
        if let Some(v) = component(first) {
            out[0] = v;
        }
    }
    if let Some(second) = parts.get(1) {
        if let Some(v) = component(second) {
            out[1] = v;
        }
    }
    out
}

/// Multiply two 2D affine matrices in [a, b, c, d, e, f] form
/// (x' = a·x + c·y + e; y' = b·x + d·y + f). The result applies `m2` first.
fn mat_mul(m1: [f64; 6], m2: [f64; 6]) -> [f64; 6] {
    [
        m1[0] * m2[0] + m1[2] * m2[1],
        m1[1] * m2[0] + m1[3] * m2[1],
        m1[0] * m2[2] + m1[2] * m2[3],
        m1[1] * m2[2] + m1[3] * m2[3],
        m1[0] * m2[4] + m1[2] * m2[5] + m1[4],
        m1[1] * m2[4] + m1[3] * m2[5] + m1[5],
    ]
}

/// Resolve a box's `transform` list to a 2D affine matrix [a, b, c, d, e, f]
/// in page coordinates, including the transform-origin translation.
/// Percentages resolve against the border box (x against width, y against
/// height). Returns None when there is no transform. Layout positions are
/// not affected; this is applied at paint time only.
pub fn transform_matrix(props: &ResolvedProps, x: f64, y: f64, w: f64, h: f64) -> Option<[f64; 6]> {
    if props.transform.is_empty() {
        return None;
    }
    let em = props.font.size_px;
    let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for f in &props.transform {
        let fm = match *f {
            TransformFn::Translate(tx, ty) => [
                1.0,
                0.0,
                0.0,
                1.0,
                tx.to_px(em, 16.0, Some(w)),
                ty.to_px(em, 16.0, Some(h)),
            ],
            TransformFn::Scale(sx, sy) => [sx, 0.0, 0.0, sy, 0.0, 0.0],
            TransformFn::Rotate(a) => {
                let (sin, cos) = a.sin_cos();
                [cos, sin, -sin, cos, 0.0, 0.0]
            }
            TransformFn::Skew(ax, ay) => [1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0],
            TransformFn::Matrix(m6) => m6,
        };
        m = mat_mul(m, fm);
    }
    let ox = x + props.transform_origin[0].to_px(em, 16.0, Some(w));
    let oy = y + props.transform_origin[1].to_px(em, 16.0, Some(h));
    let to_origin = [1.0, 0.0, 0.0, 1.0, ox, oy];
    let from_origin = [1.0, 0.0, 0.0, 1.0, -ox, -oy];
    Some(mat_mul(mat_mul(to_origin, m), from_origin))
}

fn parse_border_shorthand(toks: &[donnatella_css::Token]) -> (Option<Length>, Option<String>, Option<Color>) {
    use donnatella_css::{parse_color, parse_length_raw};
    let mut w = None;
    let mut s = None;
    let mut c = None;
    for t in toks {
        if c.is_none() {
            if let Some(col) = parse_color(std::slice::from_ref(t)) {
                c = Some(col);
                continue;
            }
        }
        if let Some(l) = parse_length_raw(std::slice::from_ref(t)) {
            w = Some(l);
            continue;
        }
        if let donnatella_css::Token::Ident(id) = t {
            let l = id.to_ascii_lowercase();
            if matches!(
                l.as_str(),
                "none" | "hidden" | "solid" | "dotted" | "dashed" | "double" | "groove" | "ridge" | "inset" | "outset"
            ) {
                s = Some(l);
            }
        }
    }
    (w, s, c)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BackgroundSize {
    Dimensions([Length; 2]),
    Contain,
    Cover,
}

impl Default for BackgroundSize {
    fn default() -> Self {
        Self::Dimensions([Length::Auto; 2])
    }
}

/// Split the first background layer into keywords, lengths, and complete
/// function values, so color stops cannot become shorthand components.
fn background_components(value: &str) -> Vec<Vec<donnatella_css::Token>> {
    use donnatella_css::{Token, Tokenizer};
    let mut components = Vec::new();
    let mut depth = 0;
    for token in Tokenizer::tokenize(value) {
        if depth == 0 {
            match token {
                Token::WhiteSpace | Token::Eof => continue,
                Token::Delim(',') => break,
                _ => components.push(Vec::new()),
            }
        }
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') if depth > 0 => depth -= 1,
            _ => {}
        }
        components.last_mut().unwrap().push(token);
    }
    components
}

fn resolve_background_image(props: &mut ResolvedProps, style: &ComputedStyle, shorthand: &[Vec<donnatella_css::Token>]) {
    use donnatella_css::{parse_length_raw, Token, Tokenizer};
    let image = style.get("background-image").map(background_components);
    let image = image.as_deref().unwrap_or(shorthand);
    let image = image.iter().find(|component| match component.as_slice() {
        [Token::Url(_)] => true,
        [Token::Function(name), .., Token::Delim(')')] => matches!(name.to_ascii_lowercase().as_str(),
            "linear-gradient" | "repeating-linear-gradient" | "radial-gradient" | "repeating-radial-gradient"),
        _ => false,
    });
    let Some(image) = image else { return };
    let shorthand: Vec<_> = shorthand.iter().filter_map(|tokens| match tokens.as_slice() {
        [token] => Some(token.clone()),
        _ => None,
    }).collect();

    let repeat = |token: &Token| {
        let Token::Ident(keyword) = token else { return None };
        match keyword.to_ascii_lowercase().as_str() {
            "repeat" => Some(BgRepeat::Repeat),
            "repeat-x" => Some(BgRepeat::RepeatX),
            "repeat-y" => Some(BgRepeat::RepeatY),
            "no-repeat" => Some(BgRepeat::NoRepeat),
            _ => None,
        }
    };
    let repeats = style.get("background-repeat").map(Tokenizer::tokenize);
    let mut repeats = repeats.as_deref().unwrap_or(&shorthand).iter().filter_map(repeat);
    let repeat = match (repeats.next(), repeats.next()) {
        (Some(BgRepeat::Repeat), Some(BgRepeat::NoRepeat)) => BgRepeat::RepeatX,
        (Some(BgRepeat::NoRepeat), Some(BgRepeat::Repeat)) => BgRepeat::RepeatY,
        (first, _) => first.unwrap_or(BgRepeat::Repeat),
    };
    if let [Token::Url(url)] = image.as_slice() {
        props.background_image = Some((url.clone(), repeat));
    } else {
        props.background_gradient = Some((std::sync::Arc::from(image.as_slice()), repeat));
    }

    // A directional keyword identifies its axis; lengths and center can
    // fill whichever axis remains.
    let position = |token: &Token| match token {
        Token::Ident(keyword) => match keyword.to_ascii_lowercase().as_str() {
            "left" => Some((Some(0), Length::Percent(0.0))),
            "right" => Some((Some(0), Length::Percent(100.0))),
            "top" => Some((Some(1), Length::Percent(0.0))),
            "bottom" => Some((Some(1), Length::Percent(100.0))),
            "center" => Some((None, Length::Percent(50.0))),
            _ => None,
        },
        _ => parse_length_raw(std::slice::from_ref(token)).map(|length| (None, length)),
    };
    let slash = shorthand.iter().position(|token| *token == Token::Delim('/')).unwrap_or(shorthand.len());
    let positions = style.get("background-position").map(Tokenizer::tokenize);
    let positions = positions.as_deref().unwrap_or(&shorthand[..slash]);
    let values: Vec<_> = positions.iter().filter_map(position).collect();
    if let [first] = values.as_slice() {
        props.background_position = [Length::Percent(50.0); 2];
        props.background_position[first.0.unwrap_or(0)] = first.1;
    } else if let [first, second] = values.as_slice() {
        let axis = first.0.or_else(|| second.0.map(|axis| 1 - axis)).unwrap_or(0);
        props.background_position[axis] = first.1;
        props.background_position[1 - axis] = second.1;
    }
    for (axis, name) in ["background-position-x", "background-position-y"].into_iter().enumerate() {
        if let Some((_, length)) = style.get(name).map(Tokenizer::tokenize)
            .and_then(|tokens| tokens.iter().find_map(position))
        {
            props.background_position[axis] = length;
        }
    }

    let parse_size = |token: &Token| parse_length_raw(std::slice::from_ref(token));
    let sizes = style.get("background-size").map(Tokenizer::tokenize);
    let sizes = sizes.as_deref().unwrap_or(&shorthand[(slash + 1).min(shorthand.len())..]);
    if let Some(keyword) = sizes.iter().find_map(|token| match token {
        Token::Ident(keyword) if keyword.eq_ignore_ascii_case("cover") => Some(BackgroundSize::Cover),
        Token::Ident(keyword) if keyword.eq_ignore_ascii_case("contain") => Some(BackgroundSize::Contain),
        _ => None,
    }) {
        props.background_size = keyword;
    } else {
        let mut dimensions = sizes.iter().filter_map(parse_size);
        props.background_size = BackgroundSize::Dimensions([
            dimensions.next().unwrap_or(Length::Auto),
            dimensions.next().unwrap_or(Length::Auto),
        ]);
    }
}

/// Resolve a ComputedStyle into layout-ready props (lengths in px where
/// the base is known; percentages kept as Length for later resolution).
pub fn resolve_props(style: &ComputedStyle, parent_font: &FontSpec, parent_color: Color) -> ResolvedProps {
    use donnatella_css::{font_from_props, parse_color, parse_length_raw, Tokenizer};
    let get = |name: &str| style.get(name);
    let mut p = ResolvedProps::default();
    p.display = display_of(style);
    p.ruby_overhang = match get("ruby-overhang").unwrap_or("auto").to_ascii_lowercase().as_str() {
        "spaces" | "none" => RubyOverhang::Spaces,
        _ => RubyOverhang::Auto,
    };
    p.is_list_item = get("display").and_then(list_display).is_some();
    // An explicit `auto` sizes like an unset property. It is noted separately
    // because it also overrides the size attributes of replaced elements.
    let size = |name| get(name).and_then(|v| parse_length_raw(&Tokenizer::tokenize(v)));
    let (width, height) = (size("width"), size("height"));
    p.width_auto = width == Some(Length::Auto);
    p.height_auto = height == Some(Length::Auto);
    p.width = width.filter(|width| *width != Length::Auto);
    let intrinsic = |name| get(name).and_then(|value| {
        match value.to_ascii_lowercase().as_str() {
            "min-content" => Some(IntrinsicSize::MinContent),
            "max-content" => Some(IntrinsicSize::MaxContent),
            "fit-content" => Some(IntrinsicSize::FitContent),
            _ => None,
        }
    });
    let fit_content = |name| {
        get(name).and_then(|value| donnatella_css::parse::parse_fit_content_limit(&Tokenizer::tokenize(value)))
    };
    let preferred = fit_content("width");
    let min = fit_content("min-width");
    let max = fit_content("max-width");
    if preferred.is_some() || min.is_some() || max.is_some() {
        p.fit_content_widths = Some(Box::new(FitContentWidths { preferred, min, max }));
    }
    p.intrinsic_width = preferred.map(|_| IntrinsicSize::FitContent).or_else(|| intrinsic("width"));
    p.intrinsic_height = intrinsic("height");
    p.height = height.filter(|height| *height != Length::Auto);
    p.aspect_ratio = get("aspect-ratio")
        .and_then(|value| donnatella_css::parse_aspect_ratio(&Tokenizer::tokenize(value)));
    p.inline_size_containment = ["contain", "container-type"].into_iter().filter_map(&get)
        .flat_map(str::split_ascii_whitespace)
        .any(|keyword| ["size", "inline-size", "strict"].iter().any(|known| keyword.eq_ignore_ascii_case(known)));
    p.size_containment = get("contain").is_some_and(|value| value.split_ascii_whitespace()
        .any(|keyword| keyword.eq_ignore_ascii_case("size") || keyword.eq_ignore_ascii_case("strict")));
    if matches!(p.display, Display::Block | Display::InlineBlock | Display::ListItem
        | Display::Table | Display::InlineTable | Display::TableCell | Display::TableCaption
        | Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
    {
        let contain = get("contain").unwrap_or_default();
        let has = |word: &str| contain.split_ascii_whitespace().any(|value| value.eq_ignore_ascii_case(word));
        let hidden = get("content-visibility").is_some_and(|value| value.eq_ignore_ascii_case("hidden"));
        p.paint_containment = hidden || has("paint") || has("content") || has("strict");
        p.layout_containment = p.paint_containment || has("layout");
    }
    if let Some(value) = get("contain-intrinsic-size") {
        let tokens = Tokenizer::tokenize(value);
        let mut dimensions = tokens.iter().filter(|token| !matches!(token, Token::WhiteSpace));
        let intrinsic = |token: &Token| parse_length_raw(std::slice::from_ref(token))
            .filter(|length| *length != Length::Auto && !length.has_percent());
        if let Some(first) = dimensions.next() {
            let width = intrinsic(first);
            let height = dimensions.next().map_or(width, intrinsic);
            if dimensions.next().is_none() {
                p.contain_intrinsic_size = [width, height];
            }
        }
    }
    p.margin = length4(style, "margin");
    p.padding = length4(style, "padding");
    p.border_declared = ["", "-top", "-right", "-bottom", "-left"].iter().any(|side| {
        ["", "-width", "-style"].iter().any(|part| get(&format!("border{side}{part}")).is_some())
    });
    // `border` shorthand first, then border-width/style/color longhands
    let (bw, bs, bc) = match get("border") {
        Some(v) => parse_border_shorthand(&Tokenizer::tokenize(v)),
        None => (None, None, None),
    };
    if let Some(w) = bw {
        p.border_width = [w; 4];
    }
    if let Some(v) = length4_opt(style, "border-width") {
        p.border_width = v;
    }
    let style4: [String; 4] = ident4_opt(style, "border-style")
        .unwrap_or_else(|| match &bs {
            Some(s) => [s.clone(), s.clone(), s.clone(), s.clone()],
            None => ["none".to_string(), "none".to_string(), "none".to_string(), "none".to_string()],
        });
    p.border_style = style4.map(|s| BorderStyle::parse(&s));
    for i in 0..4 {
        if matches!(p.border_style[i], BorderStyle::None | BorderStyle::Hidden) {
            p.border_width[i] = Length::Px(0.0);
        }
    }
    let background = get("background").map(background_components).unwrap_or_default();
    p.background = get("background-color")
        .and_then(|value| parse_color(&Tokenizer::tokenize(value)))
        .or_else(|| background.iter().find_map(|component| parse_color(component)));
    p.background_declared = get("background").is_some() || get("background-color").is_some();
    p.box_shadows = get("box-shadow")
        .and_then(|value| donnatella_css::parse_box_shadows(&Tokenizer::tokenize(value)))
        .filter(|shadows| !shadows.is_empty())
        .map(Into::into);
    resolve_background_image(&mut p, style, &background);
    p.background_clip = match get("background-clip") {
        Some("padding-box") => BackgroundClip::PaddingBox,
        Some("content-box") => BackgroundClip::ContentBox,
        _ => BackgroundClip::BorderBox,
    };
    p.border_collapse = matches!(get("border-collapse"), Some("collapse"));
    p.empty_cells_hide = get("empty-cells").is_some_and(|value| value.eq_ignore_ascii_case("hide"));
    p.border_spacing = match get("border-spacing") {
        Some(v) => {
            let tokens = Tokenizer::tokenize(v);
            let parts = donnatella_css::split_shorthand(&tokens);
            let inline = parts.first().and_then(|value| parse_length_raw(value))
                .unwrap_or(Length::Px(0.0));
            let block = parts.get(1).and_then(|value| parse_length_raw(value))
                .unwrap_or(inline);
            [inline, block]
        }
        None => [Length::Px(0.0); 2],
    };
    p.color = get("color")
        .and_then(|v| parse_color(&Tokenizer::tokenize(v)))
        .unwrap_or(parent_color);
    let bc_default = bc.unwrap_or(p.color);
    p.outline = get("outline-style").and_then(|style| {
        let auto = style.eq_ignore_ascii_case("auto");
        let outline_style = if auto { BorderStyle::Solid } else { BorderStyle::parse(style) };
        if matches!(outline_style, BorderStyle::None | BorderStyle::Hidden) {
            return None;
        }
        let length = |name| get(name).and_then(|value| parse_length_raw(&Tokenizer::tokenize(value)));
        let offset = if get("outline-offset").is_some_and(|value| value.eq_ignore_ascii_case("inset")) {
            OutlineOffset::Inset
        } else {
            OutlineOffset::Length(length("outline-offset").unwrap_or(Length::Px(0.0)))
        };
        let accent = || get("accent-color").and_then(|value| parse_color(&Tokenizer::tokenize(value)));
        let color = match get("outline-color") {
            Some(value) if !value.eq_ignore_ascii_case("auto") => parse_color(&Tokenizer::tokenize(value)),
            _ if auto => accent(),
            _ => None,
        };
        Some(Box::new(Outline {
            width: length("outline-width").unwrap_or(Length::Px(3.0)),
            offset,
            style: outline_style,
            color: color.unwrap_or(p.color),
        }))
    });
    p.border_color = ident4_opt(style, "border-color")
        .map(|colors| colors.map(|value| {
            if value.eq_ignore_ascii_case("currentcolor") {
                p.color
            } else {
                parse_color(&Tokenizer::tokenize(&value)).unwrap_or(bc_default)
            }
        }))
        .unwrap_or([bc_default; 4]);
    p.font = font_from_props(&|n| get(n));
    if p.font.size_px == 16.0 && parent_font.size_px != 16.0 {
        // font-size not set on this element but parent changed: inherit
        if get("font-size").is_none() {
            p.font.size_px = parent_font.size_px;
            p.font.family = parent_font.family.clone();
            p.font.weight = parent_font.weight;
            p.font.italic = parent_font.italic;
        }
    }
    p.line_height = match get("line-height") {
        None => LineHeight::Normal,
        Some(v) => {
            let toks = Tokenizer::tokenize(v);
            match toks.as_slice() {
                [donnatella_css::Token::Number(n)] => LineHeight::Number(*n),
                _ => parse_length_raw(&toks).map(LineHeight::Length).unwrap_or(LineHeight::Normal),
            }
        }
    };
    fn parse_align(v: Option<&str>) -> Option<TextAlign> {
        Some(match v?.trim() {
            "left" => TextAlign::Left,
            "center" => TextAlign::Center,
            "right" => TextAlign::Right,
            "justify" => TextAlign::Justify,
            "start" => TextAlign::Start,
            "end" => TextAlign::End,
            "match-parent" => TextAlign::MatchParent,
            "justify-all" => TextAlign::JustifyAll,
            _ => return None,
        })
    }
    p.direction_rtl = get("direction").is_some_and(|value| value.eq_ignore_ascii_case("rtl"));
    p.direction = if p.direction_rtl { Direction::Rtl } else { Direction::Ltr };
    p.bidi_plaintext = get("unicode-bidi").is_some_and(|value| value.eq_ignore_ascii_case("plaintext"));
    p.writing_mode = match get("writing-mode").map(str::to_ascii_lowercase).as_deref() {
        Some("vertical-rl") => WritingMode::VerticalRl,
        Some("vertical-lr") => WritingMode::VerticalLr,
        Some("sideways-rl") => WritingMode::SidewaysRl,
        Some("sideways-lr") => WritingMode::SidewaysLr,
        _ => WritingMode::HorizontalTb,
    };
    p.upright_vertical_text = get("text-orientation").is_some_and(|v| v.eq_ignore_ascii_case("upright"));
    p.mixed_vertical_text = get("text-orientation").is_none_or(|v| v.eq_ignore_ascii_case("mixed"))
        && get("text-combine-upright").is_none_or(|v| v.eq_ignore_ascii_case("none"));
    p.text_align = parse_align(get("text-align")).unwrap_or(TextAlign::Start);
    p.text_align_declared = style.text_align_declared;
    p.text_align_last = get("text-align-last").and_then(|v| parse_align(Some(v)));
    p.white_space = match get("white-space").unwrap_or("normal") {
        "nowrap" => WhiteSpace::Nowrap,
        "pre" => WhiteSpace::Pre,
        "pre-wrap" => WhiteSpace::PreWrap,
        "pre-line" => WhiteSpace::PreLine,
        "break-spaces" => WhiteSpace::BreakSpaces,
        _ => WhiteSpace::Normal,
    };
    p.white_space_pre = p.white_space.preserves_spaces();
    p.tab_size = get("tab-size").and_then(|v| v.trim().parse::<f64>().ok()).filter(|&n| n > 0.0).unwrap_or(8.0);
    p.float = match get("float") {
        Some("left") => FloatSide::Left,
        Some("right") => FloatSide::Right,
        _ => FloatSide::None,
    };
    p.position = match get("position").unwrap_or("static") {
        "absolute" => Position::Absolute,
        "fixed" => Position::Fixed,
        "relative" => Position::Relative,
        _ => Position::Static,
    };
    p.clear = match get("clear").map(str::to_ascii_lowercase).as_deref() {
        Some("left") => ClearSide::Left,
        Some("right") => ClearSide::Right,
        Some("both") => ClearSide::Both,
        _ => ClearSide::None,
    };
    let offset_len = |name: &str| get(name).and_then(|v| parse_length_raw(&Tokenizer::tokenize(v)));
    p.offset = [
        offset_len("top"),
        offset_len("right"),
        offset_len("bottom"),
        offset_len("left"),
    ];
    p.min_width = offset_len("min-width");
    p.max_width = offset_len("max-width");
    p.min_height = offset_len("min-height");
    p.max_height = offset_len("max-height");
    p.vertical_align = match get("vertical-align").unwrap_or("baseline") {
        "sub" => VAlign::Sub,
        "super" => VAlign::Super,
        "top" => VAlign::Top,
        "text-top" => VAlign::TextTop,
        "middle" => VAlign::Middle,
        "-webkit-baseline-middle" => VAlign::BaselineMiddle,
        "bottom" => VAlign::Bottom,
        _ => VAlign::Baseline,
    };
    p.table_vertical_align = style.vertical_align_declared.then_some(p.vertical_align);
    p.table_layout = if get("table-layout") == Some("fixed") {
        TableLayout::Fixed
    } else {
        TableLayout::Auto
    };
    p.caption_side = if get("caption-side") == Some("bottom") {
        CaptionSide::Bottom
    } else {
        CaptionSide::Top
    };
    // text-decoration
    if let Some(v) = get("text-decoration") {
        let mut d = TextDecoration::default();
        for t in v.split_whitespace() {
            match t.to_ascii_lowercase().as_str() {
                "underline" => d.underline = true,
                "overline" => d.overline = true,
                "line-through" => d.line_through = true,
                "none" => d = TextDecoration::default(),
                _ => {}
            }
        }
        d.establish_origin(p.color);
        p.text_decoration = d;
    }
    let len_prop = |name: &str| get(name).and_then(|v| parse_length_raw(&Tokenizer::tokenize(v)));
    p.text_indent = len_prop("text-indent").unwrap_or(Length::Px(0.0));
    p.letter_spacing = len_prop("letter-spacing").unwrap_or(Length::Px(0.0)); // "normal" -> 0
    p.word_spacing = len_prop("word-spacing").unwrap_or(Length::Px(0.0));
    p.word_break = match get("word-break").unwrap_or("normal") {
        "break-all" => WordBreak::BreakAll,
        "keep-all" => WordBreak::KeepAll,
        _ => WordBreak::Normal,
    };
    p.line_break = match get("line-break").unwrap_or("auto") {
        "loose" => LineBreak::Loose,
        "strict" => LineBreak::Strict,
        "anywhere" => LineBreak::Anywhere,
        _ => LineBreak::Auto,
    };
    p.text_transform = match get("text-transform").unwrap_or("none") {
        "uppercase" => TextTransform::Uppercase,
        "lowercase" => TextTransform::Lowercase,
        "capitalize" => TextTransform::Capitalize,
        _ => TextTransform::None,
    };
    p.visibility = match get("visibility").map(str::to_ascii_lowercase).as_deref() {
        Some("hidden") => Visibility::Hidden,
        Some("collapse") => Visibility::Collapse,
        _ => Visibility::Visible,
    };
    p.z_index = get("z-index").and_then(|v| {
        let v = v.trim();
        if v.eq_ignore_ascii_case("auto") {
            None
        } else {
            v.parse::<i32>().ok().or_else(|| {
                donnatella_css::math::parse_number(&Tokenizer::tokenize(v)).map(|z| z.round() as i32)
            })
        }
    });
    p.list_style_type = get("list-style-type")
        .map(ListStyleType::parse)
        .unwrap_or(ListStyleType::Disc);
    p.list_style_position = if get("list-style-position").is_some_and(|v| v.eq_ignore_ascii_case("inside")) {
        ListStylePosition::Inside
    } else {
        ListStylePosition::Outside
    };
    p.list_style_image = get("list-style-image")
        .filter(|value| !value.eq_ignore_ascii_case("none"))
        .map(str::to_owned);
    p.box_sizing = if get("box-sizing") == Some("border-box") {
        BoxSizing::BorderBox
    } else {
        BoxSizing::ContentBox
    };
    let mut overflow = get("overflow").unwrap_or("").split_ascii_whitespace();
    let horizontal = Overflow::parse(overflow.next());
    let vertical = overflow.next().map_or(horizontal, |value| Overflow::parse(Some(value)));
    p.overflow = [
        get("overflow-x").map_or(horizontal, |value| Overflow::parse(Some(value))),
        get("overflow-y").map_or(vertical, |value| Overflow::parse(Some(value))),
    ];
    if p.overflow.iter().any(|value| !matches!(value, Overflow::Visible | Overflow::Clip)) {
        p.overflow = p.overflow.map(|value| match value {
            Overflow::Visible => Overflow::Auto,
            Overflow::Clip => Overflow::Hidden,
            _ => value,
        });
    }
    p.stop_scroll_chain = stop_scroll_chain(style);
    p.separate_margin_context = p.layout_containment || get("display")
        .is_some_and(|value| value.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("flow-root")))
        || p.overflow.iter().any(|value| !matches!(value, Overflow::Visible | Overflow::Clip));
    // border-radius: values before any `/` (elliptical) expanded per corner
    p.border_radius = get("border-radius")
        .map(|v| {
            let horiz = v.split('/').next().unwrap_or(v);
            let raw = Tokenizer::tokenize(horiz);
            let parts = donnatella_css::split_shorthand(&raw);
            let parsed: Vec<Length> = parts.iter().filter_map(|p| parse_length_raw(p)).collect();
            if parsed.is_empty() {
                [Length::Px(0.0); 4]
            } else {
                donnatella_css::expand_box(&parsed)
            }
        })
        .unwrap_or([Length::Px(0.0); 4]);
    p.opacity = get("opacity")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|o| o.clamp(0.0, 1.0))
        .unwrap_or(1.0);
    p.filter_invert = get("filter").and_then(parse_invert_filter);
    p.clip_inset = get("clip-path").and_then(parse_clip_inset);
    p.transform = get("transform").and_then(parse_transform).unwrap_or_default();
    p.transform_origin = get("transform-origin")
        .map(parse_transform_origin)
        .unwrap_or([Length::Percent(50.0); 2]);
    // ---- flexbox (phase 8) ----
    p.flex_direction = match get("flex-direction").unwrap_or("row") {
        "row-reverse" => FlexDirection::RowReverse,
        "column" => FlexDirection::Column,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => FlexDirection::Row,
    };
    p.flex_wrap = match get("flex-wrap").unwrap_or("nowrap") {
        "wrap" => FlexWrap::Wrap,
        "wrap-reverse" => FlexWrap::WrapReverse,
        _ => FlexWrap::Nowrap,
    };
    let justify = get("justify-content").unwrap_or("normal");
    p.static_justify_content = FlexStaticAlignment::parse(justify);
    p.justify_content = match justify {
        // `start` and `end` follow the writing direction, not the flex one
        "end" | "right" if !p.flex_direction.is_reverse() => JustifyContent::FlexEnd,
        "start" | "left" if p.flex_direction.is_reverse() => JustifyContent::FlexEnd,
        "flex-end" => JustifyContent::FlexEnd,
        "center" => JustifyContent::Center,
        "space-between" => JustifyContent::SpaceBetween,
        "space-around" => JustifyContent::SpaceAround,
        "space-evenly" => JustifyContent::SpaceEvenly,
        _ => JustifyContent::FlexStart,
    };
    let parse_align_items = |v: &str| -> AlignItems {
        match v {
            "flex-end" | "end" | "self-end" => AlignItems::FlexEnd,
            "center" => AlignItems::Center,
            "baseline" => AlignItems::Baseline,
            "stretch" => AlignItems::Stretch,
            _ => AlignItems::FlexStart,
        }
    };
    let align_items = get("align-items").unwrap_or("stretch");
    p.static_align_items = FlexStaticAlignment::parse(align_items);
    p.align_items = parse_align_items(align_items);
    let align_self = get("align-self").unwrap_or("auto");
    p.static_align_self = FlexStaticAlignment::parse(align_self);
    p.align_self = match align_self {
        "auto" => AlignSelf::Auto,
        other => AlignSelf::Items(parse_align_items(other)),
    };
    let alignment = get("align-content").unwrap_or("normal").to_ascii_lowercase();
    let mut keywords = alignment.split_ascii_whitespace();
    let (overflow, position) = match keywords.next().unwrap_or("normal") {
        "safe" => (AlignmentOverflow::Safe, keywords.next().unwrap_or("normal")),
        "unsafe" => (AlignmentOverflow::Unsafe, keywords.next().unwrap_or("normal")),
        position => (AlignmentOverflow::Default, position),
    };
    p.align_content = match (position, keywords.next()) {
        ("baseline", None) | ("first", Some("baseline")) => AlignContent::Baseline,
        ("last", Some("baseline")) => AlignContent::LastBaseline,
        ("flex-start" | "start", None) => AlignContent::FlexStart,
        ("flex-end" | "end", None) => AlignContent::FlexEnd,
        ("center", None) => AlignContent::Center,
        ("space-between", None) => AlignContent::SpaceBetween,
        ("space-around", None) => AlignContent::SpaceAround,
        ("space-evenly", None) => AlignContent::SpaceEvenly,
        ("stretch", None) => AlignContent::Stretch,
        _ => AlignContent::Normal,
    };
    p.align_content_overflow = overflow;
    // `flex` shorthand: none | auto | [ <grow> <shrink>? || <basis> ].
    // Unlike the longhands' initial values, an omitted basis in the numeric
    // shorthand is 0%, and a basis-only shorthand defaults to `1 1`.
    p.flex_grow = 0.0;
    p.flex_shrink = 1.0;
    p.flex_basis = FlexBasis::Auto;
    if let Some(v) = get("flex") {
        let toks: Vec<String> = v
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        match toks.as_slice() {
            [t] if t == "none" => {
                p.flex_grow = 0.0;
                p.flex_shrink = 0.0;
                p.flex_basis = FlexBasis::Auto;
            }
            [t] if t == "auto" => {
                p.flex_grow = 1.0;
                p.flex_shrink = 1.0;
                p.flex_basis = FlexBasis::Auto;
            }
            [t] if t == "initial" => {
                p.flex_grow = 0.0;
                p.flex_shrink = 1.0;
                p.flex_basis = FlexBasis::Auto;
            }
            _ => {
                let mut numbers = Vec::new();
                let mut basis = None;
                let mut valid = !toks.is_empty();
                for t in &toks {
                    if let Ok(n) = t.parse::<f64>() {
                        if numbers.len() < 2 {
                            if n < 0.0 || !n.is_finite() {
                                valid = false;
                            }
                            numbers.push(n);
                        } else if n == 0.0 && basis.is_none() {
                            // CSS allows a unitless zero as the third
                            // component (the flex basis), but not as a third
                            // grow/shrink number.
                            basis = Some(FlexBasis::Length(Length::Px(0.0)));
                        } else {
                            valid = false;
                        }
                    } else if t == "auto" || t == "content" {
                        if basis.replace(FlexBasis::Auto).is_some() {
                            valid = false;
                        }
                    } else if let Some(l) = parse_length_raw(&Tokenizer::tokenize(t)) {
                        if matches!(l, Length::Auto) || basis.replace(FlexBasis::Length(l)).is_some() {
                            valid = false;
                        }
                    } else {
                        valid = false;
                    }
                }
                if valid {
                    let (grow, shrink) = match numbers.as_slice() {
                        [] => (1.0, 1.0),
                        [grow] => (*grow, 1.0),
                        [grow, shrink] => (*grow, *shrink),
                        _ => {
                            valid = false;
                            (0.0, 1.0)
                        }
                    };
                    let basis = basis.unwrap_or_else(|| {
                        if numbers.is_empty() {
                            FlexBasis::Auto
                        } else {
                            FlexBasis::Length(Length::Percent(0.0))
                        }
                    });
                    if valid {
                        p.flex_grow = grow;
                        p.flex_shrink = shrink;
                        p.flex_basis = basis;
                    }
                }
            }
        }
    }
    // longhands override the shorthand per component
    if let Some(v) = get("flex-grow") {
        if let Ok(n) = v.trim().parse::<f64>() {
            p.flex_grow = n;
        }
    }
    if let Some(v) = get("flex-shrink") {
        if let Ok(n) = v.trim().parse::<f64>() {
            p.flex_shrink = n;
        }
    }
    if let Some(v) = get("flex-basis") {
        if v.trim() == "auto" || v.trim() == "content" {
            p.flex_basis = FlexBasis::Auto;
        } else if let Some(l) = parse_length_raw(&Tokenizer::tokenize(v)) {
            p.flex_basis = FlexBasis::Length(l);
        }
    }
    p.order = get("order")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(0);
    // ---- grid (phase 9) ----
    p.grid_template_columns = get("grid-template-columns")
        .map(parse_grid_template)
        .unwrap_or_default();
    p.grid_template_rows = get("grid-template-rows")
        .map(parse_grid_template)
        .unwrap_or_default();
    p.grid_template_areas = get("grid-template-areas")
        .map(|value| donnatella_css::parse_grid_template_areas(&Tokenizer::tokenize(value)))
        .unwrap_or_default();
    p.grid_auto_columns = get("grid-auto-columns")
        .map(parse_track_list)
        .unwrap_or_else(|| vec![GridTrack::Auto]);
    p.grid_auto_rows = get("grid-auto-rows")
        .map(parse_track_list)
        .unwrap_or_else(|| vec![GridTrack::Auto]);
    p.grid_auto_flow = match get("grid-auto-flow").unwrap_or("row") {
        f => {
            let col = f.contains("column");
            let dense = f.contains("dense");
            match (col, dense) {
                (false, false) => GridAutoFlow::Row,
                (true, false) => GridAutoFlow::Column,
                (false, true) => GridAutoFlow::RowDense,
                (true, true) => GridAutoFlow::ColumnDense,
            }
        }
    };
    p.gap = [Length::Px(0.0); 2];
    if let Some(v) = get("gap") {
        let parts = donnatella_css::split_shorthand(&Tokenizer::tokenize(v));
        let mut gaps = parts.iter().map(|part| donnatella_css::parse::parse_gap_component(part));
        match (gaps.next(), gaps.next(), gaps.next()) {
            (Some(Some(row)), None, None) => p.gap = [row; 2],
            (Some(Some(row)), Some(Some(column)), None) => p.gap = [row, column],
            _ => {}
        }
    }
    p.gap_normal = [get("gap").is_none_or(|gap| gap.trim().eq_ignore_ascii_case("normal")); 2];
    for (side, name) in ["row-gap", "column-gap"].into_iter().enumerate() {
        if let Some(gap) = get(name).and_then(|value| donnatella_css::parse::parse_gap_component(&Tokenizer::tokenize(value))) {
            p.gap[side] = gap;
            p.gap_normal[side] = false;
        }
    }
    let parse_justify = |value: &str| {
        let safe = value.strip_prefix("safe ");
        let keyword = safe.or_else(|| value.strip_prefix("unsafe ")).unwrap_or(value).trim();
        let position = match keyword {
            "start" | "flex-start" | "baseline" | "first baseline" | "last baseline" => JustifyItems::Start,
            "end" | "flex-end" => JustifyItems::End,
            "left" => JustifyItems::Left,
            "right" => JustifyItems::Right,
            "self-start" => JustifyItems::SelfStart,
            "self-end" => JustifyItems::SelfEnd,
            "center" => JustifyItems::Center,
            _ => JustifyItems::Stretch,
        };
        (position, safe.is_some())
    };
    (p.justify_items, p.justify_items_safe) = parse_justify(get("justify-items").unwrap_or("stretch"));
    if let Some(value) = get("justify-self").filter(|value| !value.eq_ignore_ascii_case("auto")) {
        let (position, safe) = parse_justify(value);
        p.justify_self = Some(position);
        p.justify_self_safe = safe;
    }
    // Item placement: shorthands first, then longhands override. This also
    // applies to var() shorthands, which are substituted without being
    // expanded into longhands during cascade processing.
    let (cs, ce) = get("grid-column")
        .map(parse_grid_axis)
        .unwrap_or((GridLine::Auto, GridLine::Auto));
    p.grid_column_start = cs;
    p.grid_column_end = ce;
    let (rs, re) = get("grid-row")
        .map(parse_grid_axis)
        .unwrap_or((GridLine::Auto, GridLine::Auto));
    p.grid_row_start = rs;
    p.grid_row_end = re;
    // grid-area: <row-start> / <col-start> / <row-end> / <col-end>
    if let Some(v) = get("grid-area") {
        use donnatella_css::Token;
        let toks: Vec<Token> = Tokenizer::tokenize(v)
            .into_iter()
            .filter(|t| !matches!(t, Token::WhiteSpace | Token::Eof))
            .collect();
        let mut parts: Vec<Vec<Token>> = vec![Vec::new()];
        for t in &toks {
            if matches!(t, Token::Delim('/')) {
                parts.push(Vec::new());
            } else {
                parts.last_mut().unwrap().push(t.clone());
            }
        }
        let line = |p: &[Token]| if p.is_empty() { GridLine::Auto } else { parse_grid_line_tokens(p) };
        if parts.len() == 1 && !parts[0].is_empty() {
            match line(&parts[0]) {
                GridLine::Named(name) => {
                    // A single custom-ident names an area, not just its
                    // row-start line: all four longhands refer to it.
                    p.grid_row_start = GridLine::Named(name.clone());
                    p.grid_column_start = GridLine::Named(name.clone());
                    p.grid_row_end = GridLine::Named(name.clone());
                    p.grid_column_end = GridLine::Named(name);
                }
                first => {
                    p.grid_row_start = first;
                    p.grid_column_start = GridLine::Auto;
                    p.grid_row_end = GridLine::Auto;
                    p.grid_column_end = GridLine::Auto;
                }
            }
        } else if !parts[0].is_empty() {
            let part = |i: usize| parts.get(i).map_or(GridLine::Auto, |part| line(part));
            p.grid_row_start = part(0);
            p.grid_column_start = part(1);
            p.grid_row_end = part(2);
            p.grid_column_end = part(3);
        }
    }
    if let Some(v) = get("grid-column-start") {
        p.grid_column_start = parse_grid_line(v);
    }
    if let Some(v) = get("grid-column-end") {
        p.grid_column_end = parse_grid_line(v);
    }
    if let Some(v) = get("grid-row-start") {
        p.grid_row_start = parse_grid_line(v);
    }
    if let Some(v) = get("grid-row-end") {
        p.grid_row_end = parse_grid_line(v);
    }
    p
}

/// Like [`resolve_props`], but inherited properties (CSS 2.1 §6.4:
/// `visibility`, `list-style-*`, `letter-spacing`, `word-spacing`,
/// `line-height`, `text-indent`, `text-transform`) fall back to the parent's
/// computed value.
pub fn resolve_props_inherited(style: &ComputedStyle, parent: &ResolvedProps) -> ResolvedProps {
    let mut p = resolve_props(style, &parent.font, parent.color);
    p.bidi_overrides = parent.bidi_overrides.clone();
    p.bidi_scopes = parent.bidi_scopes.clone();
    if p.text_decoration.origin.is_some() || parent.text_decoration.origin.is_some() {
        if style.get("display") == Some("contents") {
            p.text_decoration = parent.text_decoration.clone();
        } else if !matches!(p.position, Position::Absolute | Position::Fixed)
            && p.float == FloatSide::None
            && !matches!(p.display, Display::InlineBlock | Display::InlineTable | Display::InlineFlex | Display::InlineGrid)
        {
            p.text_decoration.propagate_from(&parent.text_decoration);
        }
    }
    if style.get("direction").is_none() {
        p.direction_rtl = parent.direction_rtl;
        p.direction = parent.direction;
    }
    if style.get("writing-mode").is_none() {
        p.writing_mode = parent.writing_mode;
    }
    if style.get("visibility").is_none() {
        p.visibility = parent.visibility;
    }
    if style.get("list-style-type").is_none() {
        p.list_style_type = parent.list_style_type.clone();
    }
    if style.get("list-style-position").is_none() {
        p.list_style_position = parent.list_style_position;
    }
    if style.get("list-style-image").is_none() {
        p.list_style_image = parent.list_style_image.clone();
    }
    if style.get("letter-spacing").is_none() {
        p.letter_spacing = parent.letter_spacing;
    }
    if style.get("word-spacing").is_none() {
        p.word_spacing = parent.word_spacing;
    }
    if style.get("line-height").is_none() {
        p.line_height = parent.line_height;
    }
    if style.get("text-indent").is_none() {
        p.text_indent = parent.text_indent;
    }
    if style.get("white-space").is_none() {
        p.white_space = parent.white_space;
        p.white_space_pre = parent.white_space_pre;
    }
    if style.get("tab-size").is_none() {
        p.tab_size = parent.tab_size;
    }
    if style.get("text-transform").is_none() {
        p.text_transform = parent.text_transform;
    }
    if style.get("word-break").is_none() {
        p.word_break = parent.word_break;
    }
    if style.get("line-break").is_none() {
        p.line_break = parent.line_break;
    }
    if style.get("text-align").is_none() {
        p.text_align = parent.text_align;
    }
    if style.get("text-align-last").is_none() {
        p.text_align_last = parent.text_align_last;
    }
    if style.get("direction").is_none() {
        p.direction = parent.direction;
    }
    p
}

/// Apply `text-transform` to a text run's content.
fn apply_transform(s: &str, t: TextTransform) -> String {
    match t {
        TextTransform::None => s.to_string(),
        TextTransform::Uppercase => s.to_uppercase(),
        TextTransform::Lowercase => s.to_lowercase(),
        TextTransform::Capitalize => s
            .split(' ')
            .map(|w| {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn is_inline_level(kind: &BoxKind) -> bool {
    matches!(
        kind,
        BoxKind::Inline | BoxKind::TextRun | BoxKind::Marker | BoxKind::Replaced | BoxKind::InlineBlock
    )
}

/// Build the box tree for a document given computed styles.
pub fn build_box_tree(doc: &Document, styles: &BTreeMap<NodeId, ComputedStyle>) -> BoxTree {
    build_box_tree_with(doc, styles, &std::collections::HashMap::new())
}

/// Like [`build_box_tree`], but `natural` maps `<img>` element ids to their
/// intrinsic (natural) pixel size, used for replaced-box sizing.
pub fn build_box_tree_with(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    natural: &std::collections::HashMap<NodeId, (u32, u32)>,
) -> BoxTree {
    build_box_tree_full(doc, styles, &BTreeMap::new(), natural)
}

/// A marker image may supply dimensions, a ratio, both, or neither.
#[derive(Clone, Copy, Debug, Default)]
pub struct MarkerImageSize {
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub ratio: Option<f64>,
}

impl MarkerImageSize {
    /// The default object size for markers is a 1em square.
    fn resolve(self, em: f64) -> (f64, f64) {
        match (self.width, self.height, self.ratio) {
            (Some(width), Some(height), _) => (width, height),
            (Some(width), None, ratio) => (width, ratio.map_or(em, |ratio| width / ratio)),
            (None, Some(height), ratio) => (ratio.map_or(em, |ratio| height * ratio), height),
            (None, None, Some(ratio)) if ratio >= 1.0 => (em, em / ratio),
            (None, None, Some(ratio)) => (em * ratio, em),
            (None, None, None) => (em, em),
        }
    }
}

/// Intrinsic image sizes in CSS pixels, separated by their role in the box tree.
pub struct ImageSizes<'a> {
    pub replaced: &'a std::collections::HashMap<NodeId, (u32, u32)>,
    pub unavailable: &'a std::collections::HashSet<NodeId>,
    pub markers: &'a std::collections::HashMap<NodeId, MarkerImageSize>,
    pub objects: &'a std::collections::HashSet<NodeId>,
    /// The successfully loaded objects whose content is an image.
    pub object_images: &'a std::collections::HashSet<NodeId>,
}

/// Full version: also generates `:before`/`:after` pseudo-element boxes from
/// `pseudo` (their `content` text + styles).
pub fn build_box_tree_full(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    natural: &std::collections::HashMap<NodeId, (u32, u32)>,
) -> BoxTree {
    build_box_tree_full_with_image_sizes(doc, styles, pseudo, ImageSizes {
        replaced: natural,
        unavailable: &std::collections::HashSet::new(),
        markers: &std::collections::HashMap::new(),
        objects: &std::collections::HashSet::new(),
        object_images: &std::collections::HashSet::new(),
    })
}

/// Generate the box tree with intrinsic sizes for replaced elements and markers.
pub fn build_box_tree_full_with_image_sizes(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    images: ImageSizes<'_>,
) -> BoxTree {
    build_box_tree_full_with_counter_styles(doc, styles, pseudo, images, &CounterStyles::default())
}

fn document_layout_root(doc: &Document, styles: &BTreeMap<NodeId, ComputedStyle>) -> Option<NodeId> {
    let document_element = doc.document_element();
    // Keep the body shortcut only when it accounts for all of the root's
    // renderable children. Script can insert boxes on either side of the body.
    let body = doc.body();
    let document_box = document_element.filter(|&node| {
        styles.get(&node).is_some_and(ruby::is_container)
            || doc.children(node).iter().copied().any(|child| {
                if Some(child) == body {
                    return false;
                }
                match doc.kind(child) {
                    NodeKind::Element { name, .. } => !NEVER_RENDER.contains(&name.as_str())
                        && !doc.is_dormant_object_declaration(child)
                        && styles.get(&child).and_then(|style| style.get("display")) != Some("none"),
                    NodeKind::Text { data } | NodeKind::Cdata { data } => {
                        data.chars().any(|ch| !matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c'))
                    }
                    _ => false,
                }
            })
    });
    document_box.or(body).or(document_element)
}

fn stop_scroll_chain(style: &ComputedStyle) -> [bool; 2] {
    ["overscroll-behavior-x", "overscroll-behavior-y"].map(|name| {
        style.get(name).is_some_and(|value| {
            value.eq_ignore_ascii_case("contain") || value.eq_ignore_ascii_case("none")
        })
    })
}

pub(crate) fn build_box_tree_full_with_counter_styles(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    images: ImageSizes<'_>,
    counter_styles: &CounterStyles,
) -> BoxTree {
    let counters = crate::counters::resolve_counters(doc, styles, pseudo, counter_styles);
    let legacy_basefonts = LegacyBaseFonts::collect(doc);
    let root_props = ResolvedProps {
        display: Display::Block,
        omit_inline_strut: doc.quirks_mode != donnatella_dom::QuirksMode::NoQuirks,
        ..Default::default()
    };
    let mut root = BoxNode::new(BoxKind::Block, None, root_props);
    if doc.document_element().is_some_and(|node| doc.is_dormant_object_declaration(node)) {
        return finish_box_tree(root);
    }
    // CSS 2.1 §14.2: the root element's (html) background propagates to the
    // canvas, so the renderer can fill the whole viewport with it.
    if let Some(html) = doc.document_element() {
        if let Some(style) = styles.get(&html) {
            // The root filter paints the canvas with its contents, but
            // leaves the viewport as the fixed positioning containing block.
            root.props.filter_invert = style.get("filter").and_then(parse_invert_filter);
            root.props.stop_scroll_chain = stop_scroll_chain(style);
            if let Some(bg) = style
                .get("background-color")
                .or_else(|| style.get("background"))
                .and_then(|v| donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize(v)))
            {
                root.props.background = Some(bg);
            }
        }
    }
    let document_element = doc.document_element();
    if let Some(body) = document_layout_root(doc, styles) {
        // the body (or root element) box itself
        if let Some(style) = styles.get(&body) {
            let mut b = BoxNode::new(
                BoxKind::Block,
                Some(body),
                resolve_props(&legacy_basefont_style(style.clone(), legacy_basefonts.0.get(&body)), &FontSpec::default(), Color::BLACK),
            );
            // The document's body/root box is laid out directly against the
            // synthetic viewport. Keep its canvas margins separate.
            b.props.separate_margin_context = true;
            // CSS Overflow 3 §3.3: `overflow` on the root element, or else on
            // the HTML body, is the viewport's. The box itself neither clips
            // nor scrolls, so content past its end is still part of the page.
            let root_overflow = document_element.filter(|&html| html != body)
                .and_then(|html| styles.get(&html))
                .map(|style| resolve_props(style, &FontSpec::default(), Color::BLACK).overflow);
            let propagates = document_element == Some(body) || doc.is_html_element(body, "body");
            if propagates && root_overflow.is_none_or(|overflow| overflow == [Overflow::Visible; 2]) {
                b.props.overflow = [Overflow::Visible; 2];
            }
            if document_element == Some(body) {
                b.props.filter_invert = None;
            }
            let author_font_size = has_author_font_size_ancestor(doc, body, styles);
            if !author_font_size {
                if let Some(defaults) = legacy_basefonts.0.get(&body) {
                    b.props.font.size_px = legacy_font_size_px(defaults.size.unwrap_or(3));
                }
            }
            if document_element == Some(body) && doc.element_name(body) == Some("svg")
                && doc.element_namespace(body) == Some(&donnatella_dom::Namespace::Svg)
            {
                if b.props.display != Display::None {
                    let dimension = |name| {
                        doc.content_attribute(body, name)
                            .and_then(|value| parse_length_raw(&Tokenizer::tokenize(value)))
                            .unwrap_or(Length::Percent(100.0))
                    };
                    b.kind = BoxKind::Replaced;
                    b.props.width = Some(b.props.width.unwrap_or_else(|| dimension("width")));
                    b.props.height = Some(b.props.height.unwrap_or_else(|| dimension("height")));
                    b.natural_size = Some(inline_svg_size(doc, body).0);
                    b.inline_svg = Some(copy_inline_svg(doc, body, styles));
                    root.children.push(b);
                }
                return finish_box_tree(root);
            }
            if document_element == Some(body) && doc.is_html_element(body, "html")
                && b.props.background == root.props.background {
                b.props.background = None;
            }
            let mut children = Vec::new();
            if let Some(head) = doc.head() {
                for &node in doc.children(head) {
                    if doc.is_legacy_xhtml_isindex(node)
                        && styles.get(&node).and_then(|style| style.get("display")) != Some("none") {
                        children.extend(legacy_isindex_boxes(doc, node, &b.props));
                    }
                }
            }
            children.extend(build_children_with(doc, body, styles, pseudo, &b.props, &images, &counters, counter_styles, &legacy_basefonts, LegacyFontContext { author: author_font_size, ..Default::default() }));
            let children = ruby::fixup(doc, body, children, &b.props, styles, false);
            b.children = fixup_children(children, b.props.display, &b.props);
            root.children = vec![b];
        }
    }
    if !doc.top_layer().is_empty() {
        let mut boxes = BTreeMap::new();
        take_top_layer_boxes(doc, &mut root, &mut boxes);
        for &node in doc.top_layer() {
            let Some(mut top_box) = boxes.remove(&node) else { continue };
            if top_box.select_picker_owner().is_some() {
                root.children.push(top_box);
                continue;
            }
            if let Some(style) = pseudo.get(&(node, PseudoElement::Backdrop)) {
                if style.get("display") != Some("none") {
                    let mut backdrop = BoxNode::new(
                        BoxKind::Block,
                        None,
                        resolve_props(style, &FontSpec::default(), Color::BLACK),
                    );
                    backdrop.generated_from = Some(node);
                    backdrop.generated_pseudo = Some(PseudoElement::Backdrop);
                    backdrop.dialog_box = Some(DialogBox::Backdrop);
                    backdrop.props.display = Display::Block;
                    backdrop.props.position = Position::Fixed;
                    backdrop.props.z_index = Some(i32::MAX);
                    root.children.push(backdrop);
                }
            }
            top_box.dialog_box = Some(if doc.is_modal_dialog(node) { DialogBox::Modal } else { DialogBox::Popover });
            top_box.props.position = Position::Fixed;
            top_box.props.z_index = Some(i32::MAX);
            root.children.push(top_box);
        }
    }
    finish_box_tree(root)
}

fn finish_box_tree(mut root: BoxNode) -> BoxTree {
    mark_ruby_overhang_subtree(&mut root);
    BoxTree { root }
}

fn mark_ruby_overhang_subtree(node: &mut BoxNode) -> bool {
    let mut child_has_overhang = false;
    for child in &mut node.children {
        child_has_overhang |= mark_ruby_overhang_subtree(child);
    }
    node.ruby_overhang_subtree = child_has_overhang
        || node.ruby_base_row.is_some() && node.props.ruby_overhang == RubyOverhang::Spaces;
    node.ruby_overhang_subtree
}

fn take_top_layer_boxes(doc: &Document, parent: &mut BoxNode, boxes: &mut BTreeMap<NodeId, BoxNode>) {
    for mut child in std::mem::take(&mut parent.children) {
        take_top_layer_boxes(doc, &mut child, boxes);
        let top_node = child.select_picker_owner().or_else(|| {
            child.element.filter(|node| child.dialog_box.is_some() && doc.top_layer().contains(node))
        });
        if let Some(node) = top_node {
            boxes.insert(node, child);
        } else {
            parent.children.push(child);
        }
    }
}

/// Build a `:before`/`:after` box from its computed style + `content`.
fn pseudo_box(
    owner: NodeId,
    pcs: &ComputedStyle,
    parent: &ResolvedProps,
    generated: Option<&str>,
) -> Option<BoxNode> {
    let content = pcs.get("content")?;
    let c = content.trim();
    if c == "none" || c == "normal" {
        return None;
    }
    let props = resolve_props_inherited(pcs, parent);
    if matches!(props.display, Display::None | Display::TableColumn | Display::TableColumnGroup) {
        return None;
    }
    let kind = generated_box_kind(props.display);
    let mut b = BoxNode::new(kind, None, props);
    b.generated_from = Some(owner);
    b.own_inline_color = pcs.color_declared;
    b.table_row_group_kind = TableRowGroupKind::from_style(pcs);
    // Counter output is already resolved in document order. Keep the legacy
    // string path for other generated content until more functions are supported.
    let text = generated.map(str::to_owned).unwrap_or_else(|| {
        if c.contains("attr(") || c.contains("counter(") || c.contains("counters(") {
            String::new()
        } else {
            c.trim_matches('"').trim_matches('\'').replace("\\\"", "\"").replace("\\\\", "\\")
        }
    });
    if !text.is_empty() {
        let mut t = BoxNode::new(
            BoxKind::TextRun,
            None,
            ResolvedProps {
                font: b.props.font.clone(),
                color: b.props.color,
                text_decoration: b.props.text_decoration.clone(),
                letter_spacing: b.props.letter_spacing,
                word_spacing: b.props.word_spacing,
                line_height: b.props.line_height,
                white_space_pre: b.props.white_space_pre,
                white_space: b.props.white_space,
                ..Default::default()
            },
        );
        t.generated_from = Some(owner);
        t.text = apply_transform(&text, b.props.text_transform);
        b.children.push(t);
    }
    Some(b)
}

fn generated_box_kind(display: Display) -> BoxKind {
    match display {
        Display::Block | Display::ListItem | Display::TableRowGroup | Display::TableCaption | Display::Flex | Display::Grid => BoxKind::Block,
        Display::InlineBlock | Display::InlineTable | Display::InlineFlex | Display::InlineGrid => BoxKind::InlineBlock,
        Display::Table => BoxKind::Table,
        Display::TableRow => BoxKind::TableRow,
        Display::TableCell => BoxKind::TableCell,
        _ => BoxKind::Inline,
    }
}

fn generated_box(
    node: NodeId,
    element: PseudoElement,
    props: &ResolvedProps,
    pseudo: &PseudoStyles,
    counters: &crate::counters::CounterResults,
) -> Option<BoxNode> {
    let key = (node, element);
    let mut generated = pseudo_box(
        node,
        pseudo.get(&key)?,
        props,
        counters.generated_content.get(&key).map(String::as_str),
    )?;
    generated.generated_pseudo = Some(key.1);
    Some(generated)
}

fn marker_font(style: &ComputedStyle, parent: &FontSpec) -> FontSpec {
    let parsed = donnatella_css::font_from_props(&|name| style.get(name));
    let mut font = if style.get("font").is_some() {
        parsed.clone()
    } else {
        parent.clone()
    };
    if style.get("font-family").is_some() {
        font.family = parsed.family;
    }
    if let Some(size) = style.get("font-size") {
        font.size_px = donnatella_css::parse_length(
            &donnatella_css::Tokenizer::tokenize(size),
            parent.size_px,
            16.0,
            Some(parent.size_px),
        ).unwrap_or(parsed.size_px);
    }
    if style.get("font-weight").is_some() {
        font.weight = parsed.weight;
    }
    if style.get("font-style").is_some() {
        font.italic = parsed.italic;
    }
    font
}

fn list_marker(
    item: &BoxNode,
    ordinal: i32,
    style: Option<&ComputedStyle>,
    generated: Option<&str>,
    image_size: Option<MarkerImageSize>,
    counter_styles: &CounterStyles,
) -> Option<BoxNode> {
    use donnatella_css::{Token, Tokenizer};
    if !matches!(item.kind, BoxKind::Block | BoxKind::Inline | BoxKind::InlineBlock) {
        return None;
    }

    let mut literal = generated.map(str::to_owned);
    if let Some(content) = style.and_then(|style| style.get("content")) {
        let tokens = Tokenizer::tokenize(content);
        match tokens.as_slice() {
            [Token::Ident(value)] if value.eq_ignore_ascii_case("none") => return None,
            _ if tokens.iter().all(|token| matches!(token, Token::Str(_) | Token::WhiteSpace)) => {
                literal = Some(tokens.into_iter().filter_map(|token| match token {
                    Token::Str(value) => Some(value),
                    _ => None,
                }).collect::<String>());
            }
            _ => {}
        }
    }
    let image = if literal.is_none() { image_size } else { None };
    let custom_name = match &item.props.list_style_type {
        ListStyleType::CounterStyle(name) if counter_styles.contains(name) => Some(name.as_str()),
        _ => None,
    };
    let text = if let Some(literal) = literal {
        literal
    } else if image.is_some() {
        String::new()
    } else if let Some(name) = custom_name {
        counter_styles.marker(name, ordinal)
    } else {
        let mut text = match &item.props.list_style_type {
            ListStyleType::CounterStyle(name) if name.eq_ignore_ascii_case("disclosure-open") => "▾".into(),
            ListStyleType::CounterStyle(name) if name.eq_ignore_ascii_case("disclosure-closed") => {
                if item.props.direction_rtl { "◂".into() } else { "▸".into() }
            }
            style => style.marker_for_ordinal(ordinal)?,
        };
        if !matches!(item.props.list_style_type, ListStyleType::String(_)) {
            text.push(' ');
        }
        text
    };
    if text.is_empty() && image.is_none() {
        return None;
    }
    let color = style.and_then(|style| style.get("color"))
        .and_then(|color| donnatella_css::parse_color(&Tokenizer::tokenize(color)))
        .unwrap_or(item.props.color);
    let mut marker = BoxNode::new(
        BoxKind::Marker,
        None,
        ResolvedProps {
            font: style.map_or_else(
                || item.props.font.clone(),
                |style| marker_font(style, &item.props.font),
            ),
            color,
            line_height: item.props.line_height,
            letter_spacing: item.props.letter_spacing,
            word_spacing: item.props.word_spacing,
            white_space_pre: true,
            white_space: WhiteSpace::Pre,
            visibility: item.props.visibility,
            ..Default::default()
        },
    );
    marker.text = text;
    if let Some(size) = image {
        marker.element = item.element;
        marker.natural_size = Some(size.resolve(marker.props.font.size_px));
    }
    Some(marker)
}

fn positive_control_attr(doc: &Document, control: NodeId, name: &str, default: u32) -> u32 {
    doc.get_attribute(control, name)
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|&value| value > 0)
        .unwrap_or(default)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum BaseSelectSizing {
    Listbox { rows: usize, horizontal: bool },
    Option { horizontal: bool },
    Legend { horizontal: bool },
}

impl BoxNode {
    /// Whether this anonymous box contains a ruby base and its annotation rows.
    pub fn is_ruby_column(&self) -> bool {
        self.ruby_base_row.is_some()
    }

    /// Base rectangle for a ruby column, excluding its annotation rows.
    pub fn ruby_base_bounds(&self) -> Option<[f64; 4]> {
        let base = self.children.get(self.ruby_base_row?)?;
        Some([base.x, base.y, base.width, base.height])
    }

    /// Whether this select renders its options as in-page boxes.
    pub fn is_base_select_listbox(&self) -> bool {
        matches!(self.base_select_sizing, Some(BaseSelectSizing::Listbox { .. }))
    }

    pub fn is_base_select_option(&self) -> bool {
        matches!(self.base_select_sizing, Some(BaseSelectSizing::Option { .. }))
    }

    /// The DOM select which owns this top-layer pseudo-element.
    pub fn select_picker_owner(&self) -> Option<NodeId> {
        (self.dialog_box == Some(DialogBox::SelectPicker)).then_some(self.generated_from).flatten()
    }
}

fn base_select_appearance(style: &ComputedStyle) -> bool {
    style.get("appearance")
        .is_some_and(|value| value.eq_ignore_ascii_case("base-select") || value.eq_ignore_ascii_case("base"))
}

fn base_select_listbox_rows(doc: &Document, node: NodeId, style: &ComputedStyle) -> Option<usize> {
    if !doc.is_html_element(node, "select") || !base_select_appearance(style) {
        return None;
    }
    let rows = doc.select_display_size(node);
    (rows > 1).then_some(rows)
}

fn base_select_dropdown(doc: &Document, node: NodeId, style: &ComputedStyle) -> bool {
    doc.is_html_element(node, "select") && !doc.has_attribute(node, "multiple")
        && doc.select_display_size(node) == 1 && base_select_appearance(style)
}

fn base_select_item_owner(
    doc: &Document,
    node: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
) -> Option<NodeId> {
    let mut parent = doc.parent(node);
    while let Some(ancestor) = parent {
        match doc.element_name(ancestor).filter(|_| doc.element_namespace(ancestor) == Some(&donnatella_dom::Namespace::Html)) {
            Some("select") => {
                let style = styles.get(&ancestor)?;
                return (base_select_listbox_rows(doc, ancestor, style).is_some()
                    || doc.open_select_picker() == Some(ancestor) && base_select_dropdown(doc, ancestor, style)
                        && pseudo.get(&(ancestor, PseudoElement::SelectPicker)).is_some_and(base_select_appearance))
                    .then_some(ancestor);
            }
            Some("option" | "selectedcontent" | "datalist" | "button") => return None,
            _ => parent = doc.parent(ancestor),
        }
    }
    None
}

fn listbox_legend(doc: &Document, group: NodeId) -> Option<NodeId> {
    doc.children(group).iter().copied()
        .find(|&child| doc.is_element(child))
        .filter(|&child| doc.is_html_element(child, "legend"))
}

fn listbox_inline_padding(props: &mut ResolvedProps, style: &ComputedStyle) {
    let sides = if props.writing_mode == WritingMode::HorizontalTb {
        [(1, "padding-right"), (3, "padding-left")]
    } else {
        [(0, "padding-top"), (2, "padding-bottom")]
    };
    if style.get("padding").is_none() {
        for (side, property) in sides {
            if style.get(property).is_none() {
                props.padding[side] = Length::Em(0.5);
            }
        }
    }
}


fn dropdown_trigger_defaults(props: &mut ResolvedProps, style: &ComputedStyle) {
    if style.get("align-items").is_none() { props.align_items = AlignItems::Center; }
    if style.get("gap").is_none() && style.get("column-gap").is_none() {
        props.gap[1] = Length::Em(0.5);
    }
    for (side, name) in ["padding-top", "padding-right", "padding-bottom", "padding-left"].into_iter().enumerate() {
        if style.get("padding").is_none() && style.get(name).is_none() {
            let inline = (side % 2 == 1) != props.writing_mode.is_vertical();
            props.padding[side] = Length::Em(if inline { 0.5 } else { 0.25 });
        }
    }
    if !props.border_declared {
        props.border_width = [Length::Px(1.0); 4];
        props.border_style = [BorderStyle::Solid; 4];
        props.border_color = [props.color; 4];
    }
    if style.get("border-radius").is_none() { props.border_radius = [Length::Em(0.5); 4]; }
    if style.get("box-sizing").is_none() { props.box_sizing = BoxSizing::BorderBox; }
    props.min_width.get_or_insert(Length::Px(24.0));
    props.min_height.get_or_insert(Length::Px(24.0));
}

fn finish_dropdown(
    doc: &Document,
    select: NodeId,
    b: &mut BoxNode,
    picker_style: Option<&ComputedStyle>,
    pseudo: &PseudoStyles,
    counters: &crate::counters::CounterResults,
) {
    let button = doc.select_button(select);
    let children = std::mem::take(&mut b.children);
    let mut picker_children = Vec::new();
    for child in children {
        if button.is_some() && child.element == button {
            b.children.push(child);
        } else {
            picker_children.push(child);
        }
    }
    if button.is_none() {
        let label = select_label(doc, select);
        b.children.push(inline_text(select, &label, &b.props, b.props.font.clone(), b.props.color));
    }
    if let Some(mut icon) = generated_box(select, PseudoElement::PickerIcon, &b.props, pseudo, counters) {
        icon.children = fixup_children(icon.children, icon.props.display, &icon.props);
        b.children.push(icon);
    }
    if let Some(style) = picker_style.filter(|_| doc.open_select_picker() == Some(select)) {
        let mut props = resolve_props_inherited(style, &b.props);
        props.position = Position::Fixed;
        props.z_index = Some(i32::MAX);
        let mut picker = BoxNode::new(BoxKind::Block, None, props);
        picker.generated_from = Some(select);
        picker.generated_pseudo = Some(PseudoElement::SelectPicker);
        picker.dialog_box = Some(DialogBox::SelectPicker);
        picker.children = fixup_children(picker_children, picker.props.display, &picker.props);
        b.children.push(picker);
    }
}

fn is_control_disabled(doc: &Document, control: NodeId) -> bool {
    if doc.has_attribute(control, "disabled") {
        return true;
    }
    let mut child = control;
    while let Some(parent) = doc.parent(child) {
        if doc.element_name(parent) == Some("fieldset") && doc.has_attribute(parent, "disabled") {
            let legend = doc.children(parent).iter().find(|&&node| doc.element_name(node) == Some("legend"));
            if legend != Some(&child) {
                return true;
            }
        }
        child = parent;
    }
    false
}

fn select_label(doc: &Document, select: NodeId) -> String {
    doc.select_options(select).into_iter().filter(|option| option.selected)
        .map(|option| option.label).collect::<Vec<_>>().join("\n")
}

/// The parts of a button's native look that the author left alone.
fn button_defaults(props: &mut ResolvedProps, style: &ComputedStyle) {
    let native = style.get("appearance") != Some("none") && !props.background_declared;
    if native {
        props.background = Some(Color { r: 232, g: 232, b: 232, a: 1.0 });
    }
    if !props.border_declared {
        props.border_width = [Length::Px(1.0); 4];
        if native {
            props.border_style = [BorderStyle::Solid; 4];
            props.border_color = [Color { r: 117, g: 117, b: 117, a: 1.0 }; 4];
        } else {
            props.border_color = [Color { r: 0, g: 0, b: 0, a: 0.0 }; 4];
        }
    }
    if style.get("text-align").is_none_or(|value| value == "start") {
        props.text_align = TextAlign::Center;
    }
    if style.get("box-sizing").is_none() {
        props.box_sizing = BoxSizing::BorderBox;
    }
}

fn apply_control_appearance(doc: &Document, node: NodeId, name: &str, b: &mut BoxNode) {
    let mut placeholder = false;
    let (mut kind, mut label) = match name {
        "button" => (ControlKind::Button, doc.text_content(node).split_ascii_whitespace().collect::<Vec<_>>().join(" ")),
        "input" => {
            let numeric = doc.numeric_input_edit_text(node);
            let text = doc.text_control_edit_value(node);
            let value = numeric.as_deref().or(text.as_deref())
                .or_else(|| doc.get_attribute(node, "value")).unwrap_or("");
            let checked = doc.input_checked(node);
            match doc.get_attribute(node, "type").unwrap_or("").to_ascii_lowercase().as_str() {
                "checkbox" => (ControlKind::Checkbox { checked, indeterminate: doc.input_indeterminate(node) }, String::new()),
                "radio" => (ControlKind::Radio { checked }, String::new()),
                "range" => (ControlKind::Range, String::new()),
                "color" => (ControlKind::ColorWell, String::new()),
                "password" => (ControlKind::Field { size: 20 }, "\u{2022}".repeat(value.chars().count())),
                kind @ ("button" | "submit" | "reset") => {
                    let fallback = match kind {
                        "submit" => "Submit",
                        "reset" => "Reset",
                        _ => "",
                    };
                    (ControlKind::Button, doc.get_attribute(node, "value").unwrap_or(fallback).to_owned())
                }
                "file" => {
                    let label = doc.selected_files(node).first()
                        .map_or_else(|| "Choose file".to_owned(), |file| file.name.clone());
                    (ControlKind::Button, label)
                }
                "image" if b.natural_size.is_some() => (ControlKind::ImageButton, String::new()),
                "image" => (ControlKind::ImageButtonFallback, doc.get_attribute(node, "alt").unwrap_or("Submit Query").into()),
                _ => {
                    if let Some(kind) = doc.temporal_input_kind(node) {
                        placeholder = value.is_empty();
                        let label = if placeholder { temporal_format_hint(kind) } else { value };
                        (ControlKind::Temporal(kind), label.to_owned())
                    } else {
                        (ControlKind::Field { size: 20 }, value.to_owned())
                    }
                }
            }
        }
        "textarea" => {
            let cols = doc.textarea_dimension(node, "cols", 20);
            let rows = doc.textarea_dimension(node, "rows", 2);
            (ControlKind::Textarea { cols, rows }, doc.textarea_value(node))
        }
        "select" => {
            let multiple = doc.has_attribute(node, "multiple");
            let rows = positive_control_attr(doc, node, "size", if multiple { 4 } else { 1 });
            let dropdown = !multiple && rows == 1;
            (ControlKind::Select { rows, dropdown }, select_label(doc, node))
        }
        _ => (ControlKind::Text, doc.text_content(node).trim().to_owned()),
    };
    let disabled = matches!(name, "input" | "textarea" | "select" | "button")
        && is_control_disabled(doc, node);
    if let ControlKind::Field { size } = &mut kind {
        *size = positive_control_attr(doc, node, "size", 20);
    }
    if matches!(kind, ControlKind::Select { .. }) {
        label = apply_transform(&label, b.props.text_transform);
    }
    if label.is_empty() && matches!(kind, ControlKind::Field { .. } | ControlKind::Textarea { .. }) {
        if let Some(text) = doc.get_attribute(node, "placeholder") {
            label = text.to_owned();
            placeholder = true;
        }
    }
    b.focused = !disabled && doc.has_attribute(node, "focused");
    if b.focused {
        if let Some(selection) = doc.text_selection(node) {
            let masked = doc.is_input_type(node, "password");
            let value = if masked { doc.text_control_value(node).unwrap_or_default() } else { String::new() };
            let value = if masked { &value } else { &label };
            let endpoints = if selection.direction == donnatella_dom::SelectionDirection::Backward {
                [selection.end, selection.start]
            } else {
                [selection.start, selection.end]
            };
            b.control_text_selection = Some(endpoints.map(|offset| {
                if placeholder { return 0; }
                let mut units = 0;
                let mut bytes = 0;
                for ch in value.chars() {
                    units += ch.len_utf16() as u32;
                    if units > offset { break; }
                    bytes += if masked { '\u{2022}'.len_utf8() } else { ch.len_utf8() };
                }
                bytes
            }));
        }
    }
    b.control_label = Some(label);
    if kind == ControlKind::Range {
        let ticks = doc.input_range_tick_fractions(node);
        if !ticks.is_empty() {
            b.range_ticks = Some(Arc::new(ticks));
        }
    }
    b.control_appearance = ControlAppearance {
        kind,
        disabled,
        placeholder,
        caret_upstream: b.focused && doc.text_caret_upstream(node),
        text_view_offset: doc.text_control_view_offset(node).filter(|_| b.focused),
        range_fraction: doc.input_range_fraction(node).unwrap_or(0.0),
        range_start: None,
        image_insets: None,
        color_swatch: if kind == ControlKind::ColorWell { donnatella_css::color_input_color(doc, node) } else { None },
    };
}

/// A file input renders an independently styled selector button and a file
/// summary. Both remain part of the input for focus and activation.
fn file_control_content(doc: &Document, node: NodeId, b: &mut BoxNode, pseudo: &PseudoStyles) {
    b.kind = if b.props.display == Display::Block { BoxKind::Block } else { BoxKind::InlineBlock };
    if b.kind == BoxKind::InlineBlock { b.props.display = Display::InlineBlock; }
    b.control_label = None;
    let mut children = Vec::new();
    let key = (node, PseudoElement::FileSelectorButton);
    let fallback = ComputedStyle::default();
    let style = pseudo.get(&key).unwrap_or(&fallback);
    let mut props = resolve_props_inherited(style, &b.props);
    if props.display != Display::None {
        props.display = Display::InlineBlock;
        button_defaults(&mut props, style);
        let mut button = BoxNode::new(BoxKind::InlineBlock, None, props);
        button.generated_from = Some(node);
        button.generated_pseudo = Some(PseudoElement::FileSelectorButton);
        button.button = true;
        button.focused = b.focused;
        let mut label = BoxNode::new(BoxKind::TextRun, None, button.props.clone());
        label.generated_from = Some(node);
        label.text = "Choose file".to_owned();
        button.children.push(label);
        children.push(button);
    }
    let files = doc.selected_files(node);
    let mut summary = BoxNode::new(BoxKind::TextRun, None, b.props.clone());
    summary.generated_from = Some(node);
    summary.text = match files.len() {
        0 => "No file chosen".to_owned(),
        1 => files[0].name.clone(),
        count => format!("{count} files"),
    };
    children.push(summary);
    // The inline bidi formatter places the selector at inline-start. Reversing
    // here as well makes Pango reorder the control contents a second time.
    b.children = children;
}

/// XHTML isindex has a generated prompt and text field, but remains one XML
/// element in the DOM. The field points back to that element for hit testing.
fn legacy_isindex_boxes(doc: &Document, node: NodeId, parent: &ResolvedProps) -> Vec<BoxNode> {
    let mut label = BoxNode::new(BoxKind::TextRun, None, parent.clone());
    label.text = doc.get_attribute(node, "prompt")
        .unwrap_or("This is a searchable index. Enter search keywords: ").to_owned();
    let mut field = BoxNode::new(BoxKind::Replaced, Some(node), parent.clone());
    field.props.display = Display::Inline;
    apply_control_appearance(doc, node, "input", &mut field);
    vec![label, field]
}

fn inline_text(node: NodeId, text: &str, parent: &ResolvedProps, font: FontSpec, color: Color) -> BoxNode {
    let props = ResolvedProps {
        font,
        color,
        text_align: parent.text_align,
        text_align_last: parent.text_align_last,
        direction: parent.direction,
        bidi_overrides: parent.bidi_overrides.clone(),
        bidi_scopes: parent.bidi_scopes.clone(),
        word_break: parent.word_break,
        line_break: parent.line_break,
        text_decoration: parent.text_decoration.clone(),
        letter_spacing: parent.letter_spacing,
        word_spacing: parent.word_spacing,
        line_height: parent.line_height,
        white_space_pre: parent.white_space_pre,
        white_space: parent.white_space,
        tab_size: parent.tab_size,
        visibility: parent.visibility,
        ..Default::default()
    };
    let mut run = BoxNode::new(BoxKind::TextRun, Some(node), props);
    run.text = apply_transform(text, parent.text_transform);
    run
}

fn applet_alternate_text(doc: &Document, node: NodeId) -> Option<&str> {
    if !doc.legacy_html_compatibility || !doc.is_html_element(node, "applet") {
        return None;
    }
    let alt = doc.get_attribute(node, "alt").filter(|alt| !alt.is_empty())?;
    let has_content = doc.children(node).iter().copied().any(|child| match doc.kind(child) {
        NodeKind::Text { data } | NodeKind::Cdata { data } => !data.chars().all(is_collapsible_space),
        NodeKind::Element { .. } => !doc.is_html_element(child, "param"),
        _ => false,
    });
    (!has_content).then_some(alt)
}

pub(crate) fn details_content_skipped(doc: &Document, node: NodeId, style: Option<&ComputedStyle>) -> bool {
    style.and_then(|style| style.get("display")) == Some("none")
        || style.and_then(|style| style.get("content-visibility"))
            .map_or(!doc.has_attribute(node, "open"), |value| value.eq_ignore_ascii_case("hidden"))
}

const SVG_PAINT: &[&str] = &[
    "color", "fill", "fill-opacity", "fill-rule", "stroke", "stroke-width",
    "stroke-opacity", "opacity", "display",
];

/// Copy an inline `<svg>` subtree and write the computed paint properties into
/// `style` attributes, where the SVG painter reads them.
fn copy_inline_svg(
    doc: &Document,
    node: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> std::sync::Arc<(Document, NodeId)> {
    fn paint(source: &Document, from: NodeId, copy: &mut Document, to: NodeId, styles: &BTreeMap<NodeId, ComputedStyle>, root: bool) {
        if let Some(style) = styles.get(&from) {
            let mut css = source.get_attribute(from, "style").unwrap_or("").to_string();
            for property in SVG_PAINT {
                // the outer box already applies its own display and opacity
                if root && matches!(*property, "display" | "opacity") {
                    continue;
                }
                if let Some(value) = style.get(property) {
                    css.push_str(&format!(";{property}:{value}"));
                }
            }
            if !css.is_empty() {
                copy.set_attribute(to, "style", &css);
            }
        }
        let children = source.children(from).iter().copied().zip(copy.children(to).to_vec());
        for (from, to) in children.collect::<Vec<_>>() {
            paint(source, from, copy, to, styles, false);
        }
    }
    let mut copy = Document::new();
    let root = copy.import_node(doc, node, true);
    paint(doc, node, &mut copy, root, styles, true);
    std::sync::Arc::new((copy, root))
}

/// The intrinsic size of an inline `<svg>`, and its `width`/`height` attributes
/// (0 where absent or relative).
fn inline_svg_size(doc: &Document, node: NodeId) -> ((f64, f64), (f64, f64)) {
    let length = |name| {
        doc.get_attribute(node, name)
            .and_then(|v| v.trim().trim_end_matches("px").trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let (width, height) = (length("width"), length("height"));
    let ratio = doc.get_attribute(node, "viewBox").and_then(|value| {
        let parts: Vec<f64> = value
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter_map(|part| part.parse().ok())
            .collect();
        (parts.len() == 4 && parts[2] > 0.0 && parts[3] > 0.0).then(|| parts[2] / parts[3])
    });
    let natural = match (width, height, ratio) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(ratio)) => (w, w / ratio),
        (None, Some(h), Some(ratio)) => (h * ratio, h),
        (None, None, Some(ratio)) => {
            let w = 300.0_f64.min(150.0 * ratio);
            (w, w / ratio)
        }
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    };
    (natural, (width.unwrap_or(0.0), height.unwrap_or(0.0)))
}

fn skips_hidden_contents(doc: &Document, node: NodeId, style: Option<&ComputedStyle>, props: &ResolvedProps) -> bool {
    !matches!(props.display, Display::Inline | Display::None)
        && style.and_then(|style| style.get("display")) != Some("contents")
        && (props.paint_containment || doc.is_hidden_until_found(node))
        && style.and_then(|style| style.get("content-visibility"))
            .is_some_and(|value| value.eq_ignore_ascii_case("hidden"))
}

fn has_authored_image_source(doc: &Document, image: NodeId) -> bool {
    let nonempty = |node, name| doc.get_attribute(node, name).is_some_and(|value| !value.trim().is_empty());
    ["src", "srcset", "href", "xlink:href"].into_iter().any(|name| nonempty(image, name))
        || doc.parent(image).filter(|&node| doc.is_html_element(node, "picture")).is_some_and(|picture| {
            doc.children(picture).iter().copied().take_while(|&node| node != image)
                .any(|node| doc.is_html_element(node, "source") && nonempty(node, "srcset"))
        })
}

fn build_children_with(
    doc: &Document,
    node: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    parent: &ResolvedProps,
    images: &ImageSizes<'_>,
    counters: &crate::counters::CounterResults,
    counter_styles: &CounterStyles,
    legacy_basefonts: &LegacyBaseFonts,
    legacy_font: LegacyFontContext,
) -> Vec<BoxNode> {
    let font = &parent.font;
    let parent_style = styles.get(&node);
    if skips_hidden_contents(doc, node, parent_style, parent) {
        return Vec::new();
    }
    let css_parent_size_px = css_parent_font_size(styles, node);
    let color = parent.color;
    if let Some(alt) = applet_alternate_text(doc, node) {
        return vec![inline_text(node, alt, parent, font.clone(), color)];
    }
    let mut out = Vec::new();
    let details = doc.is_html_element(node, "details");
    let summary = doc.details_summary(node);
    let open = doc.has_attribute(node, "open");
    static DEFAULT_DETAILS_STYLE: std::sync::OnceLock<ComputedStyle> = std::sync::OnceLock::new();
    let details_style = details.then(|| pseudo.get(&(node, PseudoElement::DetailsContent)).unwrap_or_else(|| {
        DEFAULT_DETAILS_STYLE.get_or_init(|| ComputedStyle {
            props: BTreeMap::from([("display".into(), "block".into())]),
            ..Default::default()
        })
    }));
    let mut content = details_style.map(|style| resolve_props_inherited(style, parent))
        .filter(|props| props.display != Display::None)
        .map(|props| {
            let mut box_node = BoxNode::new(generated_box_kind(props.display), None, props);
            box_node.generated_from = Some(node);
            box_node.generated_pseudo = Some(PseudoElement::DetailsContent);
            box_node
        });
    let skip_details_content = details && details_content_skipped(doc, node, details_style);
    if details && summary.is_none() {
        let props = ResolvedProps {
            display: Display::Block,
            font: font.clone(),
            color,
            direction_rtl: parent.direction_rtl,
            visibility: parent.visibility,
            ..Default::default()
        };
        let mut fallback = BoxNode::new(BoxKind::Block, Some(node), props.clone());
        let mut label = BoxNode::new(BoxKind::TextRun, None, props.clone());
        label.text = if open {
            "▾ Details"
        } else if parent.direction_rtl {
            "◂ Details"
        } else {
            "▸ Details"
        }.into();
        fallback.children = group_inline_runs(vec![label], &props);
        out.push(fallback);
    }
    let flat_children = doc.flat_children(node);
    let children = summary.into_iter().chain(flat_children.iter().copied()
        .filter(|&child| Some(child) != summary));
    let parent_dropdown = parent_style.is_some_and(|style| base_select_dropdown(doc, node, style));
    let picker_open = parent_dropdown && doc.open_select_picker() == Some(node)
        && pseudo.get(&(node, PseudoElement::SelectPicker)).is_some_and(base_select_appearance);
    let trigger = parent_dropdown.then(|| doc.select_button(node)).flatten();
    let fieldset_parent = doc.is_html_element(node, "fieldset") && uses_fieldset_layout(parent);
    let mut found_legend = false;
    for child in children {
        if parent_dropdown && !picker_open && trigger != Some(child) {
            continue;
        }
        let (parent, out) = if details && Some(child) != summary {
            let Some(content) = content.as_mut().filter(|_| !skip_details_content) else { continue };
            (&content.props, &mut content.children)
        } else {
            (parent, &mut out)
        };
        let font = &parent.font;
        let color = parent.color;
        match doc.kind(child) {
            NodeKind::Text { data } | NodeKind::Cdata { data } => {
                if !data.is_empty() {
                    let mut text_font = font.clone();
                    let mut color = color;
                    if let Some(defaults) = legacy_basefonts.0.get(&child) {
                        if let Some(face) = &defaults.face {
                            if parent_style.and_then(|style| style.get("font-family")).is_none() {
                                text_font.family = face.to_string();
                            }
                        }
                        if let Some(legacy_color) = defaults.color {
                            if parent_style.and_then(|style| style.get("color")).is_none() {
                                color = legacy_color;
                            }
                        }
                    }
                    if doc.legacy_html_compatibility && !legacy_font.heading && !legacy_font.author && !legacy_font.hint {
                        text_font.size_px *= legacy_basefonts.size_ratio(child, node);
                    }
                    out.push(inline_text(child, data, parent, text_font, color));
                }
            }
            NodeKind::Comment { .. } | NodeKind::ProcessingInstruction { .. } => {}
            NodeKind::Element { name, .. } => {
                if NEVER_RENDER.contains(&name.as_str()) || doc.is_dormant_object_declaration(child) {
                    continue;
                }
                // Resource metadata stays out of the picture/media fallback boxes.
                if matches!(name.as_str(), "source" | "track") && doc.is_html_element(child, name)
                    && (doc.is_html_element(node, "audio") || doc.is_html_element(node, "video")
                        || name == "source" && doc.is_html_element(node, "picture"))
                {
                    continue;
                }
                let style = styles.get(&child).cloned().unwrap_or_default();
                let style = legacy_basefont_style(style, legacy_basefonts.0.get(&child));
                let mut props = resolve_props_inherited(&style, parent);
                props.marquee_viewport = doc.is_html_element(child, "marquee");
                if props.height.is_none_or(|height| height == Length::Auto)
                    && doc.marquee(child).is_some_and(|marquee| marquee.direction.is_vertical())
                {
                    props.height = Some(Length::Px(200.0));
                }
                let display_contents = style.get("display").is_some_and(|value| value.eq_ignore_ascii_case("contents"));
                let rendered_legend = fieldset_parent && !found_legend
                    && is_fieldset_legend(doc, node, child, &props)
                    && props.display != Display::None && !display_contents;
                if rendered_legend {
                    // Use the blockified display before building table or ruby
                    // boxes. A rendered table-column legend still generates a box.
                    found_legend = true;
                    props.display = blockified_legend_display(props.display);
                }
                let base_rows = base_select_listbox_rows(doc, child, &style);
                let dropdown = base_select_dropdown(doc, child, &style);
                let picker_style = dropdown.then(|| pseudo.get(&(child, PseudoElement::SelectPicker)))
                    .flatten().filter(|style| base_select_appearance(style) && style.get("display") != Some("none"));
                let listbox_owner = match doc.element_name(child).filter(|_| doc.element_namespace(child) == Some(&donnatella_dom::Namespace::Html)) {
                    Some("option" | "optgroup" | "legend" | "hr") => base_select_item_owner(doc, child, styles, pseudo),
                    _ => None,
                };
                let list_option = listbox_owner.is_some() && doc.is_html_element(child, "option");
                let list_group = listbox_owner.is_some() && doc.is_html_element(child, "optgroup");
                let list_legend = listbox_owner.is_some() && doc.is_html_element(child, "legend")
                    && doc.parent(child).is_some_and(|group| doc.is_html_element(group, "optgroup")
                        && listbox_legend(doc, group) == Some(child));
                let horizontal = props.writing_mode == WritingMode::HorizontalTb;
                if base_rows.is_some() {
                    if style.get("overflow").is_none() {
                        for (axis, property) in ["overflow-x", "overflow-y"].into_iter().enumerate() {
                            if style.get(property).is_none() {
                                props.overflow[axis] = Overflow::Auto;
                            }
                        }
                    }
                    if !props.border_declared {
                        props.border_width = [Length::Px(1.0); 4];
                        props.border_style = [BorderStyle::Solid; 4];
                        props.border_color = [props.color; 4];
                    }
                    if doc.form_control_disabled(child) {
                        props.color.a *= 0.5;
                    }
                } else if dropdown {
                    dropdown_trigger_defaults(&mut props, &style);
                    if doc.form_control_disabled(child) { props.color.a *= 0.5; }
                } else if list_option {
                    if style.get("display").is_none() { props.display = Display::Flex; }
                    if style.get("align-items").is_none() { props.align_items = AlignItems::Center; }
                    if style.get("gap").is_none() && style.get("column-gap").is_none() {
                        props.gap[1] = Length::Em(0.5);
                    }
                    if style.get("white-space").is_none() { props.white_space = WhiteSpace::Nowrap; }
                    let min_inline = if horizontal { &mut props.min_width } else { &mut props.min_height };
                    min_inline.get_or_insert(Length::Px(24.0));
                    listbox_inline_padding(&mut props, &style);
                    if doc.form_control_disabled(child)
                        && !listbox_owner.is_some_and(|select| doc.form_control_disabled(select))
                    {
                        props.color.a *= 0.5;
                    }
                } else if list_group || list_legend {
                    if style.get("display").is_none() { props.display = Display::Block; }
                    if list_legend {
                        if style.get("font-weight").is_none() { props.font.weight = 700; }
                        if doc.parent(child).is_some_and(|group| doc.has_attribute(group, "disabled"))
                            && !listbox_owner.is_some_and(|select| doc.form_control_disabled(select))
                        {
                            props.color.a *= 0.5;
                        }
                        listbox_inline_padding(&mut props, &style);
                    }
                }
                props.html_align_hint = table_horizontal_alignment(doc, child);
                set_table_character_hints(&mut props, doc, child);
                if doc.is_legacy_xhtml_isindex(child) {
                    if props.display != Display::None {
                        out.extend(legacy_isindex_boxes(doc, child, &props));
                    }
                    continue;
                }
                let mut child_font = legacy_font;
                if doc.legacy_html_compatibility {
                    child_font.apply_element(
                        doc, child, legacy_basefonts.size(child), legacy_basefonts.size_ratio(child, node),
                        &style, css_parent_size_px, parent.font.size_px, &mut props.font.size_px,
                    );
                }
                let bidi_style = style.get("unicode-bidi").map(str::to_ascii_lowercase);
                let bidi_scope = match bidi_style.as_deref() {
                    Some("embed") if props.display == Display::Inline => Some(BidiScopeKind::Embed),
                    Some("isolate") if props.display == Display::Inline || doc.is_html_element(child, "bdi") => Some(BidiScopeKind::Isolate),
                    Some("bidi-override") if props.display == Display::Inline => Some(BidiScopeKind::Override),
                    Some("isolate-override") if props.display == Display::Inline => Some(BidiScopeKind::IsolateOverride),
                    Some("plaintext") if props.display == Display::Inline => Some(BidiScopeKind::Plaintext),
                    _ => None,
                };
                if let Some(kind) = bidi_scope {
                    if matches!(kind, BidiScopeKind::Override | BidiScopeKind::IsolateOverride) {
                        props.bidi_overrides.push((child, props.direction));
                    }
                    props.bidi_scopes.push(BidiScope { node: child, direction: props.direction, kind });
                }
                let legacy_applet = doc.legacy_html_compatibility && doc.is_html_element(child, "applet");
                if legacy_applet && props.display == Display::Inline && style.get("display").is_none() {
                    props.display = Display::InlineBlock;
                }
                let fieldset = doc.is_html_element(child, "fieldset");
                if fieldset && props.display == Display::Inline {
                    props.display = Display::InlineBlock;
                }
                let progress = doc.progress(child);
                let meter = doc.meter(child);
                let is_gauge = progress.is_some() || meter.is_some();
                if is_gauge && props.display == Display::Inline {
                    props.display = Display::InlineBlock;
                }
                let is_br = doc.is_html_element(child, "br");
                if props.display != Display::None && (is_br || doc.is_html_element(child, "wbr")) {
                    props.display = Display::Inline;
                    props.float = FloatSide::None;
                    let mut b = BoxNode::new(BoxKind::TextRun, Some(child), props);
                    b.forced_break = is_br;
                    b.soft_break = !b.forced_break;
                    out.push(b);
                    continue;
                }
                if matches!(props.display, Display::None | Display::TableColumn | Display::TableColumnGroup) {
                    // Columns are metadata on the surrounding table box.
                    continue;
                }
                let embed = doc.is_html_element(child, "embed");
                if embed && (display_contents || doc.embed_represents_nothing(child)) {
                    continue;
                }
                if display_contents && (base_rows.is_some() || !REPLACED.contains(&name.as_str()))
                    && !(doc.is_html_element(child, "object") && images.objects.contains(&child))
                {
                    if is_gauge {
                        continue;
                    }
                    let first = out.len();
                    out.extend(generated_box(child, PseudoElement::Before, &props, pseudo, counters));
                    out.extend(build_children_with(doc, child, styles, pseudo, &props, images, counters, counter_styles, legacy_basefonts, child_font));
                    out.extend(generated_box(child, PseudoElement::After, &props, pseudo, counters));
                    if style.color_declared {
                        for b in &mut out[first..] {
                            b.own_inline_color = true;
                        }
                    }
                    continue;
                }
                let canvas = doc.is_html_element(child, "canvas");
                let loaded_object = doc.is_html_element(child, "object") && images.objects.contains(&child);
                let failed_image = doc.is_html_element(child, "img") && images.unavailable.contains(&child);
                let fallback = failed_image.then(|| doc.get_attribute(child, "alt")).flatten()
                    .filter(|_| doc.quirks_mode != donnatella_dom::QuirksMode::Quirks
                        || (props.width.is_none() && props.height.is_none()));
                let text_fallback = fallback.filter(|text| !text.is_empty());
                let inline_svg = name == "svg"
                    && doc.element_namespace(child) == Some(&donnatella_dom::Namespace::Svg)
                    && doc.document_element() != Some(child);
                // Only text goes into a control's label.
                let dropdown_button = trigger == Some(child);
                let rich_button = dropdown_button || doc.is_html_element(child, "button")
                    && doc.children(child).iter().any(|node| {
                        styles.get(node).is_some_and(|style| style.get("display") != Some("none"))
                    });
                let kind = if inline_svg || loaded_object || (!rich_button && !dropdown && base_rows.is_none() && REPLACED.contains(&name.as_str())
                    && (!canvas || doc.scripting_enabled) && text_fallback.is_none())
                {
                    BoxKind::Replaced
                } else {
                    match props.display {
                        Display::Block | Display::ListItem | Display::TableRowGroup | Display::TableCaption | Display::Flex | Display::Grid => BoxKind::Block,
                        Display::InlineBlock | Display::InlineTable | Display::InlineFlex | Display::InlineGrid => BoxKind::InlineBlock, // shrink-to-fit box in inline flow
                        Display::Table => BoxKind::Table,
                        Display::TableRow => BoxKind::TableRow,
                        Display::TableCell => BoxKind::TableCell,
                        _ => BoxKind::Inline,
                    }
                };
                let native_select = base_rows.is_none() && !dropdown && doc.is_html_element(child, "select");
                let has_children = !is_gauge && !inline_svg && !embed && !native_select && matches!(
                    kind,
                    BoxKind::Block
                        | BoxKind::Inline
                        | BoxKind::InlineBlock
                        | BoxKind::Replaced
                        | BoxKind::Table
                        | BoxKind::TableRow
                        | BoxKind::TableCell
                );
                let is_img = kind == BoxKind::Replaced && name == "img";
                let is_cell = kind == BoxKind::TableCell;
                let is_table = matches!(props.display, Display::Table | Display::InlineTable);
                let mut b = BoxNode::new(kind, Some(child), props.clone());
                b.own_inline_color = style.color_declared;
                b.horizontal_marquee = doc.marquee(child).is_some_and(|settings| {
                    !settings.direction.is_vertical()
                });
                b.rendered_legend = rendered_legend;
                b.base_select_sizing = if let Some(rows) = base_rows {
                    b.focused = doc.has_attribute(child, "focused") && !doc.form_control_disabled(child);
                    Some(BaseSelectSizing::Listbox { rows, horizontal })
                } else if list_option {
                    b.focused = doc.has_attribute(child, "focused") && !doc.form_control_disabled(child);
                    Some(BaseSelectSizing::Option { horizontal })
                } else if list_legend {
                    Some(BaseSelectSizing::Legend { horizontal })
                } else {
                    None
                };
                if rich_button && !dropdown_button {
                    b.button = true;
                    button_defaults(&mut b.props, &style);
                }
                if dropdown {
                    b.focused = doc.has_attribute(child, "focused") && !doc.form_control_disabled(child);
                    b.custom_select_picker = picker_style.is_some();
                }
                if doc.is_html_element(child, "body") || doc.is_html_element(child, "html") {
                    b.props.overflow = b.props.overflow.map(|mode| {
                        if mode.user_scrollable() { Overflow::Visible } else { mode }
                    });
                }
                if style.get("appearance") != Some("none") {
                    if let Some(progress) = progress {
                        let accent = style.get("accent-color").and_then(|value| {
                            if value.eq_ignore_ascii_case("currentcolor") {
                                Some(props.color)
                            } else {
                                donnatella_css::parse_color(&Tokenizer::tokenize(value))
                            }
                        }).unwrap_or(Color { r: 26, g: 115, b: 232, a: 1.0 });
                        b.gauge = Some(GaugeAppearance { fraction: progress.position(), accent });
                    } else if let Some(meter) = meter {
                        let (r, g, blue) = match meter.region() {
                            MeterRegion::Optimum => (40, 128, 65),
                            MeterRegion::Suboptimal => (184, 115, 0),
                            MeterRegion::LeastGood => (182, 45, 51),
                        };
                        b.gauge = Some(GaugeAppearance {
                            fraction: Some(meter.position()),
                            accent: Color { r, g, b: blue, a: 1.0 },
                        });
                    }
                }
                if doc.is_popover_open(child) {
                    b.dialog_box = Some(DialogBox::Popover);
                } else if doc.is_html_element(child, "dialog") {
                    b.dialog_box = Some(DialogBox::Modeless);
                }

                if doc.is_html_element(child, "object") {
                    let media = doc.get_attribute(child, "type").is_some_and(|value| {
                        let mime = value.trim().to_ascii_lowercase();
                        mime.starts_with("video/") || mime.starts_with("audio/")
                    });
                    if style.get("width").is_none() {
                        b.props.width = doc.get_attribute(child, "width").and_then(parse_html_length)
                            .or_else(|| media.then_some(Length::Px(300.0)));
                    }
                    if style.get("height").is_none() {
                        b.props.height = doc.get_attribute(child, "height").and_then(parse_html_length)
                            .or_else(|| media.then_some(Length::Px(150.0)));
                    }
                }
                b.table_row_group_kind = TableRowGroupKind::from_style(&style);
                if is_cell {
                    let border_keys = [
                        "border",
                        "border-width",
                        "border-style",
                        "border-color",
                        "border-top",
                        "border-right",
                        "border-bottom",
                        "border-left",
                        "border-top-width",
                        "border-right-width",
                        "border-bottom-width",
                        "border-left-width",
                        "border-top-style",
                        "border-right-style",
                        "border-bottom-style",
                        "border-left-style",
                        "border-top-color",
                        "border-right-color",
                        "border-bottom-color",
                        "border-left-color",
                    ];
                    b.css_border = border_keys.iter().any(|k| style.get(k).is_some());
                    if let Some(cs) = doc.get_attribute(child, "colspan") {
                        b.colspan = parse_table_span(cs, 1000).max(1);
                    }
                    if let Some(rs) = doc.get_attribute(child, "rowspan") {
                        b.rowspan = parse_table_span(rs, 65534);
                    }
                }
                let image_button = b.kind == BoxKind::Replaced && doc.is_input_type(child, "image");
                b.props.inline_embedded_alignment = is_img || image_button || embed
                    || doc.is_html_element(child, "iframe") || doc.is_html_element(child, "object") || legacy_applet;
                if image_button && !images.unavailable.contains(&child) {
                    b.natural_size = images.replaced.get(&child).map(|&(w, h)| (f64::from(w), f64::from(h)));
                    b.attr_size = style.image_attr_size;
                }
                if b.kind == BoxKind::Replaced && canvas {
                    let (width, height) = doc.canvas_bitmap_dimensions(child);
                    b.natural_size = Some((f64::from(width), f64::from(height)));
                    b.alt_text = Some(String::new());
                } else if inline_svg {
                    b.inline_svg = Some(copy_inline_svg(doc, child, styles));
                    let (natural, attributes) = inline_svg_size(doc, child);
                    b.natural_size = Some(natural);
                    b.ratio_only = attributes == (0.0, 0.0) && doc.get_attribute(child, "width").is_none()
                        && doc.get_attribute(child, "height").is_none() && doc.has_attribute(child, "viewBox");
                    b.attr_size = Some(attributes);
                } else if b.kind == BoxKind::Replaced && name != "img" && !loaded_object && !embed {
                    apply_control_appearance(doc, child, name, &mut b);
                    if let Some(placeholder) = pseudo.get(&(child, PseudoElement::Placeholder)).filter(|_| {
                        b.control_appearance.placeholder
                            && matches!(b.control_appearance.kind, ControlKind::Field { .. } | ControlKind::Textarea { .. })
                    }) {
                        let props = resolve_props_inherited(placeholder, &b.props);
                        b.control_placeholder_style = Some(Box::new(ControlPlaceholderStyle {
                            font: props.font, color: props.color, background: props.background,
                            opacity: props.opacity,
                        }));
                    }
                    if b.control_appearance.kind == ControlKind::Range {
                        b.control_appearance.range_start = Some(style.inline_start());
                    }
                }
                if loaded_object || embed {
                    b.natural_size = images.replaced.get(&child).map(|&(w, h)| (f64::from(w), f64::from(h)));
                    if images.object_images.contains(&child) {
                        b.props.image_insets = Some([0.0; 4]);
                    }
                }
                if b.kind == BoxKind::Replaced
                    && (doc.is_html_element(child, "video") || doc.is_html_element(child, "audio"))
                {
                    if doc.is_html_element(child, "video") {
                        let dimension = |name| doc.get_attribute(child, name)
                            .and_then(|value| value.trim().parse::<u32>().ok()).map_or(0.0, f64::from);
                        let (width, height) = (dimension("width"), dimension("height"));
                        if let Some(&(poster_width, poster_height)) = images.replaced.get(&child) {
                            b.natural_size = Some((f64::from(poster_width), f64::from(poster_height)));
                            b.control_label = None;
                            if b.props.width.is_none() && !b.props.width_auto && width > 0.0 {
                                b.props.width = Some(Length::Px(width));
                            }
                            if b.props.height.is_none() && !b.props.height_auto && height > 0.0 {
                                b.props.height = Some(Length::Px(height));
                            }
                        } else {
                            b.attr_size = Some((width, height));
                        }
                    }
                    if doc.has_attribute(child, "controls") {
                        b.control_label = Some("▶".into());
                    }
                }
                if b.kind == BoxKind::Replaced
                    && (embed || doc.is_html_element(child, "iframe"))
                {
                    let dimension = |name| doc.get_attribute(child, name)
                        .and_then(|value| value.trim().parse::<u32>().ok()).map_or(0.0, f64::from);
                    b.attr_size = Some((dimension("width"), dimension("height")));
                    if !embed {
                        b.props.iframe_zoom = style.get("zoom")
                            .and_then(|value| donnatella_css::parse::parse_zoom(&Tokenizer::tokenize(value)))
                            .unwrap_or(1.0);
                    }
                }
                if is_img {
                    b.props.image_insets = Some([0.0; 4]);
                    b.props.is_html_image = true;
                    let fit = style.get("object-fit").and_then(ObjectFit::parse);
                    let position = style.get("object-position")
                        .and_then(|value| ObjectPosition::parse(&Tokenizer::tokenize(value)));
                    if fit.is_some() || position.is_some() {
                        b.image_object_style = Some(Arc::new(ImageObjectStyle {
                            fit: fit.unwrap_or_default(),
                            position: position.unwrap_or_default(),
                            root_font_size: doc.document_element().and_then(|root| styles.get(&root)).and_then(css_font_size).unwrap_or(16.0),
                        }));
                    }
                    if let Some(&(nw, nh)) = images.replaced.get(&child) {
                        b.natural_size = Some((nw as f64, nh as f64));
                    } else if fallback == Some("") || (doc.is_html_element(child, "img")
                        && doc.get_attribute(child, "alt").is_none_or(str::is_empty)
                        && !has_authored_image_source(doc, child))
                    {
                        b.natural_size = Some((0.0, 0.0));
                        b.alt_text = Some(String::new());
                    }
                    b.attr_size = style.image_attr_size;
                    if let Some(alt) = doc.get_attribute(child, "alt") {
                        if !alt.is_empty() {
                            b.alt_text = Some(alt.to_string());
                        }
                    }
                }
                let mut inside_marker = None;
                if b.props.is_list_item {
                    let key = (child, PseudoElement::Marker);
                    let style = pseudo.get(&key);
                    let ordinal = counters.ordinals.get(&child).copied().unwrap_or(1);
                    let generated = counters.generated_content.get(&key).map(String::as_str);
                    let inside = b.kind == BoxKind::Inline
                        || b.props.list_style_position == ListStylePosition::Inside;
                    let image_size = images.markers.get(&child).copied();
                    let marker = list_marker(&b, ordinal, style, generated, image_size, counter_styles);
                    if inside {
                        inside_marker = marker;
                    } else {
                        b.outside_marker = marker.map(Box::new);
                    }
                }
                if let Some(label) = list_option.then(|| doc.get_attribute(child, "label"))
                    .flatten().filter(|label| !label.is_empty())
                {
                    b.children.push(inline_text(child, label, &b.props, b.props.font.clone(), b.props.color));
                } else if has_children {
                    b.children = build_children_with(doc, child, styles, pseudo, &b.props, images, counters, counter_styles, legacy_basefonts, child_font);
                }
                if dropdown {
                    finish_dropdown(doc, child, &mut b, picker_style, pseudo, counters);
                }
                if let Some(alt) = text_fallback {
                    let mut text = BoxNode::new(BoxKind::TextRun, Some(child), b.props.clone());
                    text.text = alt.to_owned();
                    b.children = vec![text];
                }
                if list_group && listbox_legend(doc, child).is_none() {
                    if let Some(label) = doc.get_attribute(child, "label").filter(|label| !label.is_empty()) {
                        let mut props = ResolvedProps {
                            display: Display::Block, font: b.props.font.clone(), color: b.props.color,
                            line_height: b.props.line_height, visibility: b.props.visibility,
                            ..Default::default()
                        };
                        props.font.weight = 700;
                        listbox_inline_padding(&mut props, &ComputedStyle::default());
                        if doc.has_attribute(child, "disabled")
                            && !listbox_owner.is_some_and(|select| doc.form_control_disabled(select))
                        {
                            props.color.a *= 0.5;
                        }
                        let mut group_label = BoxNode::new(BoxKind::Block, None, props);
                        group_label.base_select_sizing = Some(BaseSelectSizing::Legend { horizontal });
                        let label = inline_text(child, label, &group_label.props, group_label.props.font.clone(), group_label.props.color);
                        group_label.children = group_inline_runs(vec![label], &group_label.props);
                        b.children.insert(0, group_label);
                    }
                }
                // Group generated and ordinary inline children together in
                // their document order, including the initial inside marker.
                if let Some(before) = generated_box(child, PseudoElement::Before, &b.props, pseudo, counters) {
                    b.children.insert(0, before);
                }
                if list_option {
                    if let Some(mut mark) = generated_box(child, PseudoElement::Checkmark, &b.props, pseudo, counters) {
                        for text in &mut mark.children {
                            text.props.visibility = mark.props.visibility;
                        }
                        mark.children = fixup_children(mark.children, mark.props.display, &mark.props);
                        b.children.insert(0, mark);
                    }
                }
                if let Some(after) = generated_box(child, PseudoElement::After, &b.props, pseudo, counters) {
                    b.children.push(after);
                }
                if let Some(marker) = inside_marker {
                    b.children.insert(0, marker);
                }
                let fieldset = fieldset && uses_fieldset_layout(&b.props);
                let mut legend = None;
                if skips_hidden_contents(doc, child, Some(&style), &b.props) {
                    b.children.clear();
                    b.outside_marker = None;
                } else if has_children {
                    if fieldset {
                        legend = take_rendered_legend(&mut b.children);
                    }
                    b.children = ruby::fixup(doc, child, b.children, &b.props, styles, rendered_legend);
                }
                let formatted_fieldset = fieldset_content_display(&b.props);
                if fieldset {
                    b.fieldset = Some(FieldsetLayout {
                        border_offset: 0.0,
                        border_bottom_offset: 0.0,
                        legend_at_bottom: legend.as_ref().is_some_and(|(node, _)| {
                            doc.legacy_html_compatibility && doc.get_attribute(*node, "align")
                                .is_some_and(|value| value.eq_ignore_ascii_case("bottom"))
                        }),
                        border_left_offset: 0.0,
                        border_right_offset: 0.0,
                        legend_side: legend.as_ref().and_then(|(node, _)| {
                            if !doc.legacy_html_compatibility { return None; }
                            match doc.get_attribute(*node, "align")?.to_ascii_lowercase().as_str() {
                                "left" => Some(LegacyLegendSide::Left),
                                "right" => Some(LegacyLegendSide::Right),
                                _ => None,
                            }
                        }),
                        legend_gap: None,
                        legend_reserve: [0.0; 4],
                        content_border: [0.0; 4],
                        content_end_padding: [0.0; 2],
                        legend_alignment: legend.as_ref().map(|(node, legend)| {
                            let style = styles.get(node).and_then(|style| style.get("justify-self"));
                            legend_alignment(style, doc.get_attribute(*node, "align"), &b.props, &legend.props)
                        }),
                        min_content: style.get(if b.props.writing_mode.is_vertical() { "min-height" } else { "min-width" })
                            == Some("min-content"),
                    });
                    b.children = fixup_children(b.children, b.props.display, &b.props);
                    if let Some(display) = formatted_fieldset {
                        let content = fieldset_formatted_content(std::mem::take(&mut b.children), &b.props, display);
                        b.children.push(content);
                    }
                    if let Some((_, legend)) = legend {
                        b.children.insert(0, legend);
                    }
                } else {
                    b.children = fixup_children(b.children, b.props.display, &b.props);
                }
                if let Some(first_letter) = pseudo.get(&(child, PseudoElement::FirstLetter)) {
                    crate::first_letter::apply_color(&mut b, first_letter);
                }
                if let Some(first_line) = pseudo.get(&(child, PseudoElement::FirstLine)) {
                    crate::first_line::apply_color(&mut b, first_line);
                }
                if doc.is_input_type(child, "file") {
                    file_control_content(doc, child, &mut b, pseudo);
                }
                if is_cell && b.props.empty_cells_hide {
                    b.table_cell_empty = cell_is_empty(&b);
                }
                // block-in-inline: CSS 2.1 §9.2.1.1 splits the inline box around
                // block children; we approximate by making the element
                // block-level so its block children are actually laid out
                // (previously they were dropped by inline flattening, e.g. all
                // of <center>'s content on google.com). Anonymous blocks
                // here only wrap inline runs and must not trigger promotion.
                if b.kind == BoxKind::Inline
                    && b.children.iter().any(|c| {
                        matches!(
                            c.kind,
                            BoxKind::Block | BoxKind::Table
                                | BoxKind::TableRow | BoxKind::TableCell
                        ) || (c.kind == BoxKind::AnonymousBlock
                            && c.children.iter().any(|image| {
                                image.kind == BoxKind::Replaced && image.props.display == Display::Block
                            }))
                    })
                {
                    b.kind = BoxKind::Block;
                    b.props.display = Display::Block;
                    // The promoted wrapper is not an inline fragment with
                    // a border box that can cast its own shadow.
                    b.props.box_shadows = None;
                }
                if name == "caption"
                    && doc.element_namespace(child) == Some(&donnatella_dom::Namespace::Html)
                    && style.get("caption-side").is_none()
                {
                    if let Some(align) = doc.get_attribute(child, "align") {
                        let hint = match align.to_ascii_lowercase().as_str() {
                            "bottom" => Some(CaptionSide::Bottom),
                            "left" if doc.legacy_html_compatibility => Some(CaptionSide::Left),
                            "right" if doc.legacy_html_compatibility => Some(CaptionSide::Right),
                            _ => None,
                        };
                        if let Some(hint) = hint { b.props.caption_side = hint; }
                    }
                }
                if is_table {
                    (b.col_widths, b.table_columns) = collect_table_columns(doc, child, styles, &b.props);
                    b.props.table_vertical_align = if doc.is_html_element(child, "table") {
                        legacy_table_vertical_align(doc, child)
                    } else {
                        None
                    };
                    let rules = doc.get_attribute(child, "rules").map(|value| value.to_ascii_lowercase());
                    b.table_rules = match rules.as_deref() {
                        Some("groups") => TableRules::Groups,
                        Some("rows") => TableRules::Rows,
                        Some("cols") => TableRules::Cols,
                        Some("all") => TableRules::All,
                        _ => TableRules::None,
                    };
                    if style.get("float").is_none() && b.props.float == FloatSide::None {
                        match doc.get_attribute(child, "align").map(|a| a.to_ascii_lowercase()) {
                            Some(a) if a == "left" => b.props.float = FloatSide::Left,
                            Some(a) if a == "right" => b.props.float = FloatSide::Right,
                            Some(a) if a == "center" => {
                                b.props.margin = [b.props.margin[0], Length::Auto, b.props.margin[2], Length::Auto];
                            }
                            _ => {}
                        }
                    }
                }
                out.push(b);
            }
            _ => {}
        }
    }
    if let Some(mut content) = content {
        if !skip_details_content {
            if let Some(before) = generated_box(node, PseudoElement::DetailsContentBefore, &content.props, pseudo, counters) {
                content.children.insert(0, before);
            }
            if let Some(after) = generated_box(node, PseudoElement::DetailsContentAfter, &content.props, pseudo, counters) {
                content.children.push(after);
            }
        }
        if details_style.and_then(|style| style.get("display")) == Some("contents") {
            out.extend(content.children);
        } else {
            content.children = fixup_children(content.children, content.props.display, &content.props);
            out.push(content);
        }
    }
    out
}

#[derive(Clone)]
struct LegacyBaseFont {
    size: Option<u8>,
    color: Option<Color>,
    face: Option<Arc<str>>,
}

/// Legacy HTML defaults in document order, separate from the CSS cascade.
#[derive(Default)]
pub struct LegacyBaseFonts(BTreeMap<NodeId, LegacyBaseFont>);

impl LegacyBaseFonts {
    pub fn collect(doc: &Document) -> Self {
        if !doc.legacy_html_compatibility {
            return Self::default();
        }
        // Each valid attribute independently updates the active default.
        let mut fonts = BTreeMap::new();
        let mut current = LegacyBaseFont { size: None, color: None, face: None };
        for &child in doc.children(DOCUMENT_NODE) {
            Self::visit(doc, child, &mut current, &mut fonts);
        }
        Self(fonts)
    }

    fn visit(doc: &Document, node: NodeId, current: &mut LegacyBaseFont, out: &mut BTreeMap<NodeId, LegacyBaseFont>) {
        if doc.is_dormant_object_declaration(node) {
            return;
        }
        out.insert(node, current.clone());
        if doc.is_html_element(node, "basefont") {
            if let Some(size) = doc.get_attribute(node, "size")
                .and_then(|value| value.trim().parse::<u8>().ok())
                .filter(|size| (1..=7).contains(size))
            {
                current.size = Some(size);
            }
            if let Some(color) = doc.get_attribute(node, "color").and_then(donnatella_css::parse_legacy_color) {
                current.color = Some(color);
            }
            if let Some(face) = doc.get_attribute(node, "face").map(donnatella_css::normalize_family_list) {
                if !face.is_empty() {
                    current.face = Some(face.into());
                }
            }
        }
        for &child in doc.children(node) {
            Self::visit(doc, child, current, out);
        }
    }

    fn size(&self, node: NodeId) -> u8 {
        self.0.get(&node).and_then(|defaults| defaults.size).unwrap_or(3)
    }

    fn size_ratio(&self, node: NodeId, parent: NodeId) -> f64 {
        legacy_font_size_px(self.size(node)) / legacy_font_size_px(self.size(parent))
    }

    pub fn color(&self, node: NodeId) -> Option<Color> {
        self.0.get(&node)?.color
    }

    pub fn face(&self, node: NodeId) -> Option<&str> {
        self.0.get(&node)?.face.as_deref()
    }

    /// Resolve the legacy size through the same inherited font rules as
    /// layout, including elements that have no box of their own.
    pub fn font_size(
        &self, doc: &Document, node: NodeId, styles: &BTreeMap<NodeId, ComputedStyle>,
    ) -> Option<f64> {
        self.0.get(&node)?.size?;
        let root = document_layout_root(doc, styles)?;
        let parent_of = |node| doc.flat_parent(node).or_else(|| doc.parent(node));
        let mut path: Vec<_> = std::iter::successors(Some(node), |&node| parent_of(node))
            .take_while(|&node| node != root && node != DOCUMENT_NODE)
            .collect();
        // The body shortcut can omit the root box and head entirely. Use the
        // document element as the starting point for elements outside the body.
        let root = if path.last().is_some_and(|&node| parent_of(node) == Some(DOCUMENT_NODE)) {
            path.pop()?
        } else {
            root
        };
        let mut context = LegacyFontContext {
            author: has_author_font_size_ancestor(doc, root, styles),
            ..Default::default()
        };
        let mut font_px = if context.author {
            styles.get(&root).and_then(css_font_size).unwrap_or(16.0)
        } else {
            legacy_font_size_px(self.size(root))
        };
        let mut parent = root;
        for child in path.into_iter().rev() {
            let style = styles.get(&child)?;
            let mut size = css_font_size(style).unwrap_or(font_px);
            context.apply_element(
                doc, child, self.size(child), self.size_ratio(child, parent), style,
                css_parent_font_size(styles, parent), font_px, &mut size,
            );
            font_px = size;
            parent = child;
        }
        Some(font_px)
    }
}

#[derive(Clone, Copy, Default)]
struct LegacyFontContext {
    author: bool,
    heading: bool,
    hint: bool,
}

impl LegacyFontContext {
    fn apply_element(
        &mut self, doc: &Document, node: NodeId, base: u8, ratio: f64, style: &ComputedStyle,
        css_parent_px: f64, parent_px: f64, font_px: &mut f64,
    ) {
        self.author |= style.author_font_size;
        self.heading |= ["h1", "h2", "h3", "h4", "h5", "h6"]
            .iter().any(|heading| doc.is_html_element(node, heading));
        if self.author {
            return;
        }
        let css_size = css_font_size(style).unwrap_or(css_parent_px);
        if self.hint {
            *font_px = css_size * parent_px / css_parent_px;
        } else if !self.heading {
            // UA sizes such as small and big are relative to the active baseline.
            *font_px = css_size * (parent_px / css_parent_px) * ratio;
        }
        if doc.is_html_element(node, "font") {
            if let Some(size) = doc.get_attribute(node, "size").and_then(|value| legacy_font_size(value, base)) {
                *font_px = legacy_font_size_px(size);
                self.hint = true;
            }
        }
    }
}

fn css_font_size(style: &ComputedStyle) -> Option<f64> {
    style.get("font-size")?.strip_suffix("px")?.parse().ok()
}

fn css_parent_font_size(styles: &BTreeMap<NodeId, ComputedStyle>, node: NodeId) -> f64 {
    styles.get(&node).and_then(css_font_size).filter(|size| *size > 0.0)
        .unwrap_or_else(|| FontSpec::default().size_px)
}

fn legacy_basefont_style(mut style: ComputedStyle, defaults: Option<&LegacyBaseFont>) -> ComputedStyle {
    if let Some(defaults) = defaults {
        if let Some(Color { r, g, b, .. }) = defaults.color {
            style.props.entry("color".into()).or_insert_with(|| format!("#{r:02x}{g:02x}{b:02x}"));
        }
        if let Some(face) = &defaults.face {
            style.props.entry("font-family".into()).or_insert_with(|| face.to_string());
        }
    }
    style
}

/// HTML4 leaves exact legacy font-size metrics to the user agent. Use the
/// common 1–7 browser scale, anchored at 16px for size 3.
fn legacy_font_size_px(size: u8) -> f64 {
    [10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0][usize::from(size.saturating_sub(1).min(6))]
}

fn legacy_font_size(value: &str, base: u8) -> Option<u8> {
    let value = value.trim();
    let size = if let Some(delta) = value.strip_prefix('+') {
        i64::from(base).saturating_add(delta.parse::<i64>().ok()?)
    } else if let Some(delta) = value.strip_prefix('-') {
        i64::from(base).saturating_sub(delta.parse::<i64>().ok()?)
    } else {
        return value.parse::<u8>().ok().filter(|size| (1..=7).contains(size));
    };
    Some(size.clamp(1, 7) as u8)
}

fn has_author_font_size_ancestor(doc: &Document, node: NodeId, styles: &BTreeMap<NodeId, ComputedStyle>) -> bool {
    let mut current = Some(node);
    while let Some(id) = current {
        if styles.get(&id).is_some_and(|style| style.author_font_size) {
            return true;
        }
        current = doc.parent(id);
    }
    false
}

fn uses_fieldset_layout(props: &ResolvedProps) -> bool {
    matches!(props.display, Display::Block | Display::InlineBlock | Display::ListItem)
        || fieldset_content_display(props).is_some()
}

fn fieldset_content_display(props: &ResolvedProps) -> Option<Display> {
    match props.display {
        Display::Flex | Display::InlineFlex => Some(Display::Flex),
        Display::Grid | Display::InlineGrid => Some(Display::Grid),
        _ => None,
    }
}

fn fieldset_formatted_content(children: Vec<BoxNode>, fieldset: &ResolvedProps, display: Display) -> BoxNode {
    let mut content = make_anonymous_block(children, fieldset);
    content.kind = BoxKind::Block;
    let props = &mut content.props;
    props.display = display;
    props.height = Some(Length::Percent(100.0));
    props.font = fieldset.font.clone();
    props.color = fieldset.color;
    props.line_height = fieldset.line_height;
    props.direction_rtl = fieldset.direction_rtl;
    props.flex_direction = fieldset.flex_direction;
    props.flex_wrap = fieldset.flex_wrap;
    props.justify_content = fieldset.justify_content;
    props.static_justify_content = fieldset.static_justify_content;
    props.align_content = fieldset.align_content;
    props.align_content_overflow = fieldset.align_content_overflow;
    props.align_items = fieldset.align_items;
    props.static_align_items = fieldset.static_align_items;
    props.justify_items = fieldset.justify_items;
    props.justify_items_safe = fieldset.justify_items_safe;
    props.grid_template_columns = fieldset.grid_template_columns.clone();
    props.grid_template_rows = fieldset.grid_template_rows.clone();
    props.grid_template_areas = fieldset.grid_template_areas.clone();
    props.grid_auto_columns = fieldset.grid_auto_columns.clone();
    props.grid_auto_rows = fieldset.grid_auto_rows.clone();
    props.grid_auto_flow = fieldset.grid_auto_flow;
    props.gap = fieldset.gap;
    props.gap_normal = fieldset.gap_normal;
    content
}

fn is_fieldset_legend(doc: &Document, fieldset: NodeId, node: NodeId, props: &ResolvedProps) -> bool {
    doc.parent(node) == Some(fieldset) && doc.is_html_element(node, "legend")
        && props.float == FloatSide::None
        && !matches!(props.position, Position::Absolute | Position::Fixed)
}

fn blockified_legend_display(display: Display) -> Display {
    match display {
        Display::Flex | Display::InlineFlex => Display::Flex,
        Display::Grid | Display::InlineGrid => Display::Grid,
        Display::Table | Display::InlineTable => Display::Table,
        Display::ListItem => Display::ListItem,
        _ => Display::Block,
    }
}

fn take_rendered_legend(children: &mut Vec<BoxNode>) -> Option<(NodeId, BoxNode)> {
    let index = children.iter().position(|child| child.rendered_legend)?;
    let mut legend = children.remove(index);
    legend.kind = BoxKind::Block;
    Some((legend.element?, legend))
}

fn legend_alignment(style: Option<&str>, hint: Option<&str>, fieldset: &ResolvedProps, legend: &ResolvedProps) -> LegendAlignment {
    use LegendAlignment::*;
    let start = |rtl| if fieldset.writing_mode.inline_reversed(rtl) { Right } else { Left };
    let Some(value) = style else {
        return match hint.map(str::to_ascii_lowercase).as_deref() {
            Some("left") => Left,
            Some("center") => Center,
            Some("right") => Right,
            _ => start(fieldset.direction_rtl),
        };
    };
    match value.split_ascii_whitespace().last() {
        Some("left") => Left,
        Some("center") => Center,
        Some("right") => Right,
        Some("end") => start(!fieldset.direction_rtl),
        Some("self-start") => start(legend.direction_rtl),
        Some("self-end") => start(!legend.direction_rtl),
        Some("stretch") => Stretch,
        _ => start(fieldset.direction_rtl),
    }
}

/// Fix up children of a box according to the parent's display type: inline
/// runs in normal containers become anonymous blocks; in tables, stray
/// children become anonymous rows/cells (CSS 2.1 §17.2.1).
fn fixup_children(boxes: Vec<BoxNode>, parent_display: Display, parent: &ResolvedProps) -> Vec<BoxNode> {
    let align = parent.text_align;
    match parent_display {
        Display::Table | Display::InlineTable | Display::TableRowGroup => {
            let mut out: Vec<BoxNode> = Vec::new();
            let mut run: Vec<BoxNode> = Vec::new();
            for b in boxes {
                if b.kind == BoxKind::TableRow
                    || b.props.display == Display::TableRowGroup
                    || b.props.display == Display::TableCaption
                {
                    let run = std::mem::take(&mut run);
                    if !only_collapsible_whitespace(&run) {
                        out.push(make_anonymous_row(run, parent));
                    }
                    out.push(b);
                } else {
                    run.push(b);
                }
            }
            if !only_collapsible_whitespace(&run) {
                out.push(make_anonymous_row(run, parent));
            }
            out
        }
        Display::TableRow => wrap_runs_into_cells(boxes, parent),
        _ => group_inline_runs(boxes, parent),
    }
}

fn parse_table_span(value: &str, maximum: usize) -> usize {
    let value = value.trim_start_matches(is_collapsible_space);
    let negative = value.starts_with('-');
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut digits = value.bytes().take_while(u8::is_ascii_digit);
    let Some(first) = digits.next() else {
        return 1;
    };
    let span = digits.fold(usize::from(first - b'0'), |span, digit| {
        (span * 10 + usize::from(digit - b'0')).min(maximum)
    });
    if negative && span != 0 {
        1
    } else {
        span
    }
}

/// Parse an HTML width attribute/value: "100", "100px" -> Px, "50%" -> Percent.
fn parse_html_length(a: &str) -> Option<Length> {
    let t = a.trim();
    if let Some(p) = t.strip_suffix('%') {
        return p.parse::<f64>().ok().map(Length::Percent);
    }
    t.trim_end_matches("px").parse::<f64>().ok().map(Length::Px)
}

fn legacy_table_vertical_align(doc: &Document, node: NodeId) -> Option<VAlign> {
    if !doc.legacy_html_compatibility {
        return None;
    }
    match doc.content_attribute(node, "valign")?.to_ascii_lowercase().as_str() {
        "top" => Some(VAlign::Top),
        "middle" => Some(VAlign::Middle),
        "bottom" => Some(VAlign::Bottom),
        "baseline" => Some(VAlign::Baseline),
        _ => None,
    }
}

fn set_table_character_hints(props: &mut ResolvedProps, doc: &Document, node: NodeId) {
    if !doc.legacy_html_compatibility || doc.element_namespace(node) != Some(&donnatella_dom::Namespace::Html) {
        return;
    }
    if !matches!(doc.element_name(node), Some("table" | "col" | "colgroup" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "p" | "div")) { return; }
    props.html_align_char = doc.content_attribute(node, "align").is_some_and(|value| value.eq_ignore_ascii_case("char"));
    props.html_char = doc.content_attribute(node, "char").and_then(|value| value.chars().next());
    props.html_charoff = doc.content_attribute(node, "charoff").and_then(parse_html_length).filter(|length| match length {
        Length::Px(value) | Length::Percent(value) => value.is_finite() && *value >= 0.0,
        _ => false,
    });
    let language = std::iter::successors(Some(node), |&id| doc.parent(id)).find_map(|id| {
        doc.attributes(id)?.iter().find(|attr| {
            (attr.name == "lang" && (attr.namespace.is_none() || attr.namespace == Some(donnatella_dom::Namespace::Xml))) || attr.name == "xml:lang"
        }).map(|attr| attr.value.as_str())
    }).unwrap_or("");
    let primary = language.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    props.html_default_char = if matches!(primary.as_str(), "fr" | "de" | "es" | "it" | "pt" | "nl" | "ru") { ',' } else { '.' };
}

fn table_horizontal_alignment(doc: &Document, node: NodeId) -> Option<TextAlign> {
    if doc.element_namespace(node) != Some(&donnatella_dom::Namespace::Html) {
        return None;
    }
    match doc.element_name(node) {
        Some("center") => return Some(TextAlign::Center),
        Some("td" | "th" | "tr" | "thead" | "tbody" | "tfoot" | "div") => {}
        Some("table" | "col" | "colgroup") if doc.legacy_html_compatibility => {}
        _ => return None,
    }
    match donnatella_css::html_align_keyword(doc.content_attribute(node, "align")?)? {
        "left" => Some(TextAlign::Left),
        "center" => Some(TextAlign::Center),
        "right" => Some(TextAlign::Right),
        "justify" => Some(TextAlign::Justify),
        _ => None,
    }
}

/// Collect the width hints and paint styles of explicit table columns.
fn collect_table_columns(
    doc: &Document,
    table: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    table_props: &ResolvedProps,
) -> (Vec<Length>, Vec<TableColumnStyle>) {
    use donnatella_css::{Token, Tokenizer, parse_length_raw};
    use std::sync::Arc;

    let legacy_track = |node| {
        matches!(doc.element_name(node), Some("col" | "colgroup"))
            && doc.element_namespace(node) == Some(&donnatella_dom::Namespace::Html)
    };
    let dimension_of = |node, property| {
        styles
            .get(&node)
            .and_then(|style| style.get(property))
            .and_then(|value| {
                let tokens = Tokenizer::tokenize(value);
                let width = parse_length_raw(&tokens)?;
                let mixes_units = tokens.iter().any(|token| matches!(token, Token::Percentage(_)))
                    && match width {
                        Length::Percent(_) => false,
                        Length::Linear(terms) => [terms.px, terms.em, terms.rem] != [0.0; 3],
                        Length::Math(_) => tokens.iter().any(|token| matches!(token, Token::Dimension(length, _) if *length != 0.0)),
                        _ => true,
                    };
                Some((if mixes_units { Length::Auto } else { width }, mixes_units))
            })
    };
    let width_of = |node| {
        dimension_of(node, "width").or_else(|| doc.get_attribute(node, "width")
            .filter(|_| legacy_track(node) && doc.element_name(node) == Some("colgroup"))
            .and_then(parse_html_length)
            .map(|width| (width, false)))
    };
    let height_of = |node| dimension_of(node, "height").map_or(Length::Auto, |(height, _)| height);
    let span_of = |node| {
        if !legacy_track(node) {
            return 1;
        }
        doc.get_attribute(node, "span")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 1000)
    };
    let track_style = |node| {
        let mut props = styles.get(&node)
            .map(|style| resolve_props_inherited(style, table_props))
            .unwrap_or_default();
        // A cyclic mixed column minimum stays automatic even if the
        // authored percentage simplifies to zero.
        if dimension_of(node, "min-width").is_some_and(|(_, mixed)| mixed) {
            props.min_width = None;
        }
        props.table_vertical_align = if legacy_track(node) {
            legacy_table_vertical_align(doc, node)
        } else {
            None
        };
        props.html_align_hint = table_horizontal_alignment(doc, node);
        set_table_character_hints(&mut props, doc, node);
        Arc::new(TableTrackStyle { node: Some(node), props })
    };
    let mut widths = Vec::new();
    let mut columns = Vec::new();
    let mut push_columns = |width, span, column, group, auto_width_fallback, heights: [Length; 2]| {
        let [column_height, group_height] = heights;
        widths.extend(std::iter::repeat_n(width, span));
        columns.extend(std::iter::repeat_n(TableColumnStyle {
            column, group, auto_width_fallback, column_height, group_height,
        }, span));
    };
    for &node in doc.children(table) {
        match styles.get(&node).map(display_of) {
            Some(Display::TableColumn) => push_columns(
                width_of(node).map_or(Length::Auto, |(width, _)| width),
                span_of(node),
                Some(track_style(node)),
                None,
                None,
                [height_of(node), Length::Auto],
            ),
            Some(Display::TableColumnGroup) => {
                let group = track_style(node);
                let group_height = height_of(node);
                let width = width_of(node).map_or(Length::Auto, |(width, _)| width);
                let mut children = doc.children(node).iter().copied()
                    .filter(|child| styles.get(child).is_some_and(|style| display_of(style) == Display::TableColumn))
                    .peekable();
                if children.peek().is_none() {
                    push_columns(width, span_of(node), None, Some(group), None, [Length::Auto, group_height]);
                } else {
                    for child in children {
                        let (child_width, mixed) = width_of(child).unwrap_or((width, false));
                        push_columns(
                            child_width,
                            span_of(child),
                            Some(track_style(child)),
                            Some(Arc::clone(&group)),
                            mixed.then_some(width),
                            [height_of(child), group_height],
                        );
                    }
                }
            }
            _ => {}
        }
    }
    (widths, columns)
}

fn wrap_runs_into_cells(boxes: Vec<BoxNode>, parent: &ResolvedProps) -> Vec<BoxNode> {
    let align = parent.text_align;
    let mut out: Vec<BoxNode> = Vec::new();
    let mut run: Vec<BoxNode> = Vec::new();
    for b in boxes {
        if b.kind == BoxKind::TableCell {
            let run = std::mem::take(&mut run);
            if !only_collapsible_whitespace(&run) {
                out.push(make_anonymous_cell(run, parent));
            }
            out.push(b);
        } else {
            run.push(b);
        }
    }
    if !only_collapsible_whitespace(&run) {
        out.push(make_anonymous_cell(run, parent));
    }
    out
}

fn make_anonymous_row(children: Vec<BoxNode>, parent: &ResolvedProps) -> BoxNode {
    let align = parent.text_align;
    let mut b = BoxNode::new(
        BoxKind::TableRow,
        None,
        ResolvedProps {
            display: Display::TableRow,
            writing_mode: parent.writing_mode,
            text_align: align,
            text_align_last: parent.text_align_last,
            direction: parent.direction,
            word_break: parent.word_break,
            line_break: parent.line_break,
            text_indent: parent.text_indent,
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            visibility: parent.visibility,
            white_space: parent.white_space,
            white_space_pre: parent.white_space_pre,
            tab_size: parent.tab_size,
            ..Default::default()
        },
    );
    b.children = wrap_runs_into_cells(children, parent);
    b
}

fn cell_is_empty(cell: &BoxNode) -> bool {
    fn has_content(child: &BoxNode) -> bool {
        if matches!(child.props.position, Position::Absolute | Position::Fixed) {
            return false;
        }
        match child.kind {
            BoxKind::AnonymousBlock => child.children.iter().any(has_content),
            BoxKind::TextRun => child.forced_break
                || !child.text.is_empty()
                    && (child.props.white_space_pre || !child.text.chars().all(is_collapsible_space)),
            _ => true,
        }
    }

    cell.props.visibility != Visibility::Visible || !cell.children.iter().any(has_content)
}

fn make_anonymous_cell(children: Vec<BoxNode>, parent: &ResolvedProps) -> BoxNode {
    let align = parent.text_align;
    let mut b = BoxNode::new(
        BoxKind::TableCell,
        None,
        ResolvedProps {
            display: Display::TableCell,
            writing_mode: parent.writing_mode,
            text_align: align,
            text_align_last: parent.text_align_last,
            direction: parent.direction,
            direction_rtl: parent.direction_rtl,
            word_break: parent.word_break,
            line_break: parent.line_break,
            text_indent: parent.text_indent,
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            visibility: parent.visibility,
            empty_cells_hide: parent.empty_cells_hide,
            white_space: parent.white_space,
            white_space_pre: parent.white_space_pre,
            tab_size: parent.tab_size,
            ..Default::default()
        },
    );
    if parent.writing_mode.is_vertical() {
        // The vertical inline formatter uses the cell's strut. An
        // anonymous cell inherits that typography from its table.
        b.props.font = parent.font.clone();
        b.props.line_height = parent.line_height;
        b.props.mixed_vertical_text = parent.mixed_vertical_text;
        b.props.upright_vertical_text = parent.upright_vertical_text;
    }
    b.children = group_inline_runs(children, parent);
    if b.props.empty_cells_hide {
        b.table_cell_empty = cell_is_empty(&b);
    }
    b
}

pub(crate) fn is_collapsible_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn only_collapsible_whitespace(run: &[BoxNode]) -> bool {
    run.iter().all(|b| {
        b.kind == BoxKind::TextRun && !b.forced_break && !b.soft_break && !b.props.white_space_pre
            && b.text.chars().all(is_collapsible_space)
    })
}

fn group_inline_runs(boxes: Vec<BoxNode>, parent: &ResolvedProps) -> Vec<BoxNode> {
    let mut out: Vec<BoxNode> = Vec::new();
    let mut run: Vec<BoxNode> = Vec::new();
    let flush = |run: Vec<BoxNode>, out: &mut Vec<BoxNode>| {
        // An inline wrapper containing only whitespace can still separate
        // neighboring content after flattening into the surrounding line.
        if !run.is_empty()
            && (parent.display == Display::Inline || !only_collapsible_whitespace(&run))
        {
            out.push(make_anonymous_block(run, parent));
        }
    };
    // Every element child of a flex/grid container is an item of its own;
    // only consecutive text runs share anonymous boxes.
    let item_container = matches!(
        parent.display,
        Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
    );
    for b in boxes {
        if item_container && b.kind != BoxKind::TextRun {
            flush(std::mem::take(&mut run), &mut out);
            out.push(b);
        } else if b.kind == BoxKind::Replaced && b.props.display == Display::Block && b.props.float == FloatSide::None {
            flush(std::mem::take(&mut run), &mut out);
            // auto side margins position a block-level image within its line
            let auto = |side: usize| matches!(b.props.margin[side], Length::Auto);
            let align = match (auto(3), auto(1)) {
                (true, true) => Some(TextAlign::Center),
                (true, false) => Some(TextAlign::Right),
                (false, true) => Some(TextAlign::Left),
                (false, false) => None,
            };
            let mut block = make_anonymous_block(vec![b], parent);
            if let Some(align) = align {
                block.props.text_align = align;
            }
            out.push(block);
        } else if is_inline_level(&b.kind) && b.props.float == FloatSide::None {
            run.push(b);
        } else {
            flush(std::mem::take(&mut run), &mut out);
            out.push(b);
        }
    }
    flush(run, &mut out);
    out
}

pub(crate) fn make_anonymous_block(run: Vec<BoxNode>, parent: &ResolvedProps) -> BoxNode {
    let align = parent.text_align;
    let mut b = BoxNode::new(BoxKind::AnonymousBlock, None, ResolvedProps {
        display: Display::Block,
        text_align: align,
        text_align_last: parent.text_align_last,
        direction: parent.direction,
        bidi_plaintext: parent.bidi_plaintext,
        word_break: parent.word_break,
        line_break: parent.line_break,
        text_indent: parent.text_indent,
        letter_spacing: parent.letter_spacing,
        word_spacing: parent.word_spacing,
        white_space: parent.white_space,
        white_space_pre: parent.white_space_pre,
        tab_size: parent.tab_size,
        visibility: parent.visibility,
        font: parent.font.clone(),
        line_height: parent.line_height,
        ..Default::default()
    });
    if parent.writing_mode.is_vertical() {
        b.props.writing_mode = parent.writing_mode;
        b.props.direction_rtl = parent.direction_rtl;
        b.props.mixed_vertical_text = parent.mixed_vertical_text;
        b.props.upright_vertical_text = parent.upright_vertical_text;
    }
    b.children = run;
    b
}
