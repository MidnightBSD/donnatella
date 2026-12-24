//! Box tree: built from the DOM + computed styles, then positioned by
//! [`crate::layout`].

use donnatella_css::{Color, ComputedStyle, FontSpec, Length, PseudoElement};
use donnatella_dom::{Document, NodeId, NodeKind};
use std::collections::BTreeMap;

/// Styles for `:before`/`:after` pseudo-elements, keyed by (element, pseudo).
pub type PseudoStyles = BTreeMap<(NodeId, PseudoElement), ComputedStyle>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    None,
    Table,
    TableRowGroup,
    TableRow,
    TableCell,
    TableCaption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
    Justify,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Number(f64),
    Length(Length),
}

/// Resolved (typed) properties for one box.
#[derive(Clone, Debug)]
pub struct ResolvedProps {
    pub display: Display,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub margin: [Length; 4],      // top right bottom left
    pub padding: [Length; 4],
    pub border_width: [Length; 4],
    pub background: Option<Color>,
    pub color: Color,
    pub font: FontSpec,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub white_space_pre: bool,
    pub float: FloatSide,
    pub position: Position,
    pub clear: ClearSide,
    /// top, right, bottom, left offsets (`position` != static)
    pub offset: [Option<Length>; 4],
    pub min_width: Option<Length>,
    pub max_width: Option<Length>,
    pub min_height: Option<Length>,
    pub max_height: Option<Length>,
    pub border_color: Color,
    /// `background-image` url + repeat mode (painted over background-color)
    pub background_image: Option<(String, BgRepeat)>,
    /// `border-collapse: collapse` (table boxes)
    pub border_collapse: bool,
    /// `border-spacing`: [horizontal, vertical] (table boxes)
    pub border_spacing: [Length; 2],
}

impl Default for ResolvedProps {
    fn default() -> Self {
        ResolvedProps {
            display: Display::Inline,
            width: None,
            height: None,
            margin: [Length::Px(0.0); 4],
            padding: [Length::Px(0.0); 4],
            border_width: [Length::Px(0.0); 4],
            background: None,
            color: Color::BLACK,
            font: FontSpec::default(),
            line_height: LineHeight::Normal,
            text_align: TextAlign::Left,
            white_space_pre: false,
            float: FloatSide::None,
            position: Position::Static,
            clear: ClearSide::None,
            offset: [None; 4],
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            border_color: Color::BLACK,
            background_image: None,
            border_collapse: false,
            border_spacing: [Length::Px(0.0); 2],
        }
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
    /// replaced content (img, input, …)
    Replaced,
    /// `display: table`
    Table,
    /// `display: table-row` (real or anonymous)
    TableRow,
    /// `display: table-cell` (real or anonymous)
    TableCell,
}

#[derive(Clone, Debug)]
pub struct BoxNode {
    pub kind: BoxKind,
    pub element: Option<NodeId>,
    pub children: Vec<BoxNode>,
    /// absolute position/size, filled in by layout
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub props: ResolvedProps,
    /// text content for TextRun boxes
    pub text: String,
    /// intrinsic (natural) size of replaced content, e.g. an <img>'s pixels
    pub natural_size: Option<(f64, f64)>,
    /// size from the HTML width/height attributes (px)
    pub attr_size: Option<(f64, f64)>,
    /// alt text of an <img> (rendered when the image is unavailable)
    pub alt_text: Option<String>,
    /// `colspan` of a table cell (1 = normal)
    pub colspan: usize,
    /// `rowspan` of a table cell (1 = normal)
    pub rowspan: usize,
    /// `<col>`/`<colgroup>` widths collected on a table box
    pub col_widths: Vec<Length>,
}

impl BoxNode {
    pub fn new(kind: BoxKind, element: Option<NodeId>, props: ResolvedProps) -> Self {
        BoxNode {
            kind,
            element,
            children: Vec::new(),
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            props,
            text: String::new(),
            natural_size: None,
            attr_size: None,
            alt_text: None,
            colspan: 1,
            rowspan: 1,
            col_widths: Vec::new(),
        }
    }
}

pub struct BoxTree {
    pub root: BoxNode,
}

/// Elements that are replaced content.
const REPLACED: &[&str] = &["img", "input", "select", "textarea", "button", "iframe", "video", "canvas", "embed", "object"];
/// Elements that never render.
const NEVER_RENDER: &[&str] = &["head", "script", "style", "meta", "link", "base", "title", "template", "noscript"];

fn display_of(style: &ComputedStyle) -> Display {
    match style.get("display").unwrap_or("inline") {
        "none" | "table-column" | "table-column-group" => Display::None,
        "block" | "list-item" | "flex" | "grid" => Display::Block,
        "inline-block" => Display::InlineBlock,
        "table" | "inline-table" => Display::Table,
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

/// Parse the `border` shorthand (`<width> <style> <color>` in any order).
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

/// Extract a `url(...)` and repeat mode from a `background` /
/// `background-image` value.
fn parse_bg_image(value: Option<&str>) -> Option<(String, BgRepeat)> {
    use donnatella_css::{Token, Tokenizer};
    let toks = Tokenizer::tokenize(value?);
    let mut url = None;
    let mut repeat = BgRepeat::Repeat;
    for t in &toks {
        match t {
            Token::Url(u) => url = Some(u.clone()),
            Token::Ident(id) => match id.to_ascii_lowercase().as_str() {
                "repeat" => repeat = BgRepeat::Repeat,
                "repeat-x" => repeat = BgRepeat::RepeatX,
                "repeat-y" => repeat = BgRepeat::RepeatY,
                "no-repeat" => repeat = BgRepeat::NoRepeat,
                _ => {}
            },
            _ => {}
        }
    }
    url.map(|u| (u, repeat))
}

/// Resolve a ComputedStyle into layout-ready props (lengths in px where
/// the base is known; percentages kept as Length for later resolution).
pub fn resolve_props(style: &ComputedStyle, parent_font: &FontSpec, parent_color: Color) -> ResolvedProps {
    use donnatella_css::{font_from_props, parse_color, parse_length_raw, Tokenizer};
    let get = |name: &str| style.get(name);
    let mut p = ResolvedProps::default();
    p.display = display_of(style);
    p.width = get("width").and_then(|v| parse_length_raw(&Tokenizer::tokenize(v)));
    p.height = get("height").and_then(|v| parse_length_raw(&Tokenizer::tokenize(v)));
    p.margin = length4(style, "margin");
    p.padding = length4(style, "padding");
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
    for i in 0..4 {
        if matches!(style4[i].as_str(), "none" | "hidden") {
            p.border_width[i] = Length::Px(0.0);
        }
    }
    p.border_color = ident4_opt(style, "border-color")
        .and_then(|cols| {
            cols.iter()
                .find_map(|c| parse_color(&Tokenizer::tokenize(c)))
        })
        .or(bc)
        .unwrap_or(Color::BLACK);
    p.background = get("background-color")
        .and_then(|v| parse_color(&Tokenizer::tokenize(v)))
        .or_else(|| {
            // `background` shorthand may mix color + url() + repeat etc.:
            // take the first token that parses as a color
            get("background").and_then(|v| {
                let toks = Tokenizer::tokenize(v);
                toks.iter().find_map(|t| parse_color(std::slice::from_ref(t)))
            })
        });
    p.background_image = parse_bg_image(get("background-image")).or_else(|| parse_bg_image(get("background")));
    p.border_collapse = matches!(get("border-collapse"), Some("collapse"));
    p.border_spacing = match get("border-spacing") {
        Some(v) => {
            let toks = Tokenizer::tokenize(v);
            let h = parse_length_raw(&toks).unwrap_or(Length::Px(0.0));
            let vv = if toks.len() > 1 { parse_length_raw(&toks[1..]).unwrap_or(h) } else { h };
            [h, vv]
        }
        None => [Length::Px(0.0); 2],
    };
    p.color = get("color")
        .and_then(|v| parse_color(&Tokenizer::tokenize(v)))
        .unwrap_or(parent_color);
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
    p.text_align = match get("text-align").unwrap_or("left") {
        "center" => TextAlign::Center,
        "right" => TextAlign::Right,
        "justify" => TextAlign::Justify,
        _ => TextAlign::Left,
    };
    p.white_space_pre = get("white-space") == Some("pre") || get("white-space") == Some("pre-wrap");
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
    p.clear = match get("clear").unwrap_or("none") {
        "left" => ClearSide::Left,
        "right" => ClearSide::Right,
        "both" => ClearSide::Both,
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
    p
}

fn is_inline_level(kind: &BoxKind) -> bool {
    matches!(kind, BoxKind::Inline | BoxKind::TextRun | BoxKind::Replaced)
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

/// Full version: also generates `:before`/`:after` pseudo-element boxes from
/// `pseudo` (their `content` text + styles).
pub fn build_box_tree_full(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    natural: &std::collections::HashMap<NodeId, (u32, u32)>,
) -> BoxTree {
    let root_props = ResolvedProps {
        display: Display::Block,
        ..Default::default()
    };
    let mut root = BoxNode::new(BoxKind::Block, None, root_props);
    // CSS 2.1 §14.2: the root element's (html) background propagates to the
    // canvas, so the renderer can fill the whole viewport with it.
    if let Some(html) = doc.document_element() {
        if let Some(style) = styles.get(&html) {
            if let Some(bg) = style
                .get("background-color")
                .or_else(|| style.get("background"))
                .and_then(|v| donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize(v)))
            {
                root.props.background = Some(bg);
            }
        }
    }
    if let Some(body) = doc.body().or_else(|| doc.document_element()) {
        // the body (or root element) box itself
        if let Some(style) = styles.get(&body) {
            let mut b = BoxNode::new(
                BoxKind::Block,
                Some(body),
                resolve_props(style, &FontSpec::default(), Color::BLACK),
            );
            b.children = build_children_with(
                doc,
                body,
                styles,
                pseudo,
                &b.props.font,
                b.props.color,
                b.props.text_align,
                natural,
            );
            root.children = vec![b];
        }
    }
    BoxTree { root }
}

/// Build a `:before`/`:after` box from its computed style + `content`.
fn pseudo_box(pcs: &ComputedStyle, parent_font: &FontSpec, parent_color: Color) -> Option<BoxNode> {
    let content = pcs.get("content")?;
    let c = content.trim();
    if c == "none" || c == "normal" {
        return None;
    }
    let props = resolve_props(pcs, parent_font, parent_color);
    if props.display == Display::None {
        return None;
    }
    let kind = match props.display {
        Display::Block | Display::TableRowGroup | Display::TableCaption => BoxKind::Block,
        Display::InlineBlock => BoxKind::Replaced,
        Display::Table => BoxKind::Table,
        Display::TableRow => BoxKind::TableRow,
        Display::TableCell => BoxKind::TableCell,
        _ => BoxKind::Inline,
    };
    let mut b = BoxNode::new(kind, None, props);
    // unquote a string literal; attr()/counter() are not supported
    let text = c
        .trim_matches('"')
        .trim_matches('\'')
        .replace("\\\"", "\"")
        .replace("\\\\", "\\");
    if !text.is_empty() && !text.contains("attr(") && !text.contains("counter(") {
        let mut t = BoxNode::new(
            BoxKind::TextRun,
            None,
            ResolvedProps {
                font: b.props.font.clone(),
                color: b.props.color,
                ..Default::default()
            },
        );
        t.text = text;
        b.children.push(t);
    }
    Some(b)
}

fn build_children_with(
    doc: &Document,
    node: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    font: &FontSpec,
    color: Color,
    align: TextAlign,
    natural: &std::collections::HashMap<NodeId, (u32, u32)>,
) -> Vec<BoxNode> {
    let mut out = Vec::new();
    for &child in doc.children(node) {
        match doc.kind(child) {
            NodeKind::Text { data } => {
                if data.chars().any(|c| !c.is_whitespace()) {
                    let mut b = BoxNode::new(BoxKind::TextRun, None, ResolvedProps {
                        font: font.clone(),
                        color,
                        text_align: align,
                        ..Default::default()
                    });
                    b.text = data.clone();
                    out.push(b);
                }
            }
            NodeKind::Comment { .. } | NodeKind::ProcessingInstruction { .. } => {}
            NodeKind::Element { name, .. } => {
                if NEVER_RENDER.contains(&name.as_str()) {
                    continue;
                }
                let style = styles.get(&child).cloned().unwrap_or_default();
                let props = resolve_props(&style, font, color);
                if props.display == Display::None {
                    continue;
                }
                if name == "br" {
                    // line break marker
                    let mut b = BoxNode::new(BoxKind::TextRun, Some(child), props);
                    b.text = "\n".to_string();
                    out.push(b);
                    continue;
                }
                let kind = if REPLACED.contains(&name.as_str()) {
                    BoxKind::Replaced
                } else {
                    match props.display {
                        Display::Block | Display::TableRowGroup | Display::TableCaption => BoxKind::Block,
                        Display::InlineBlock => BoxKind::Replaced, // sized box in inline flow
                        Display::Table => BoxKind::Table,
                        Display::TableRow => BoxKind::TableRow,
                        Display::TableCell => BoxKind::TableCell,
                        _ => BoxKind::Inline,
                    }
                };
                let has_children = matches!(
                    kind,
                    BoxKind::Block | BoxKind::Inline | BoxKind::Replaced | BoxKind::Table | BoxKind::TableRow | BoxKind::TableCell
                );
                let is_img = kind == BoxKind::Replaced && name == "img";
                let is_cell = kind == BoxKind::TableCell;
                let is_table = kind == BoxKind::Table;
                let mut b = BoxNode::new(kind, Some(child), props.clone());
                if is_cell {
                    if let Some(cs) = doc.get_attribute(child, "colspan") {
                        if let Ok(n) = cs.trim().parse::<usize>() {
                            b.colspan = n.max(1);
                        }
                    }
                    if let Some(rs) = doc.get_attribute(child, "rowspan") {
                        if let Ok(n) = rs.trim().parse::<usize>() {
                            b.rowspan = n.max(1);
                        }
                    }
                }
                if is_img {
                    if let Some(&(nw, nh)) = natural.get(&child) {
                        b.natural_size = Some((nw as f64, nh as f64));
                    }
                    let aw = doc
                        .get_attribute(child, "width")
                        .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok());
                    let ah = doc
                        .get_attribute(child, "height")
                        .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok());
                    if aw.is_some() || ah.is_some() {
                        b.attr_size = Some((aw.unwrap_or(0.0), ah.unwrap_or(0.0)));
                    }
                    if let Some(alt) = doc.get_attribute(child, "alt") {
                        if !alt.is_empty() {
                            b.alt_text = Some(alt.to_string());
                        }
                    }
                    // HTML presentational align="left|right" on images floats them
                    if b.props.float == FloatSide::None {
                        match doc.get_attribute(child, "align").map(|a| a.to_ascii_lowercase()) {
                            Some(a) if a == "left" => b.props.float = FloatSide::Left,
                            Some(a) if a == "right" => b.props.float = FloatSide::Right,
                            _ => {}
                        }
                    }
                }
                if has_children {
                    b.children = build_children_with(
                        doc,
                        child,
                        styles,
                        pseudo,
                        &props.font,
                        props.color,
                        props.text_align,
                        natural,
                    );
                }
                if is_table {
                    b.col_widths = collect_col_widths(doc, child, styles);
                    // HTML presentational attrs (CSS wins when present)
                    if style.get("border-spacing").is_none() {
                        if let Some(sp) = doc.get_attribute(child, "cellspacing") {
                            if let Ok(px) = sp.trim().trim_end_matches("px").parse::<f64>() {
                                b.props.border_spacing = [Length::Px(px), Length::Px(px)];
                            }
                        }
                    }
                    if style.get("border").is_none() && style.get("border-width").is_none() {
                        if let Some(bd) = doc.get_attribute(child, "border") {
                            if let Ok(n) = bd.trim().parse::<f64>() {
                                if n > 0.0 {
                                    b.props.border_width = [Length::Px(n); 4];
                                }
                            }
                        }
                    }
                }
                // generated content: :before prepends, :after appends
                if let Some(pcs) = pseudo.get(&(child, PseudoElement::Before)) {
                    if let Some(pb) = pseudo_box(pcs, &props.font, props.color) {
                        b.children.insert(0, pb);
                    }
                }
                if let Some(pcs) = pseudo.get(&(child, PseudoElement::After)) {
                    if let Some(pb) = pseudo_box(pcs, &props.font, props.color) {
                        b.children.push(pb);
                    }
                }
                out.push(b);
            }
            _ => {}
        }
    }
    // group inline-level runs inside block containers into anonymous blocks;
    // inside table parts, generate anonymous rows/cells instead
    let parent_display = styles.get(&node).map(display_of).unwrap_or(Display::Block);
    fixup_children(out, parent_display, align)
}

/// Fix up children of a box according to the parent's display type: inline
/// runs in normal containers become anonymous blocks; in tables, stray
/// children become anonymous rows/cells (CSS 2.1 §17.2.1).
fn fixup_children(boxes: Vec<BoxNode>, parent_display: Display, align: TextAlign) -> Vec<BoxNode> {
    match parent_display {
        Display::Table | Display::TableRowGroup => {
            let mut out: Vec<BoxNode> = Vec::new();
            let mut run: Vec<BoxNode> = Vec::new();
            for b in boxes {
                if b.kind == BoxKind::TableRow || b.props.display == Display::TableRowGroup {
                    if !run.is_empty() {
                        out.push(make_anonymous_row(std::mem::take(&mut run), align));
                    }
                    out.push(b);
                } else {
                    run.push(b);
                }
            }
            if !run.is_empty() {
                out.push(make_anonymous_row(run, align));
            }
            out
        }
        Display::TableRow => wrap_runs_into_cells(boxes, align),
        _ => group_inline_runs(boxes, align),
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

/// Collect `<col>`/`<colgroup>` widths (CSS `width` or `width` attr, with
/// `span`) in document order; entries are `Length::Auto` when unspecified.
fn collect_col_widths(doc: &Document, table: NodeId, styles: &BTreeMap<NodeId, ComputedStyle>) -> Vec<Length> {
    let width_of = |el: NodeId| -> Option<Length> {
        styles
            .get(&el)
            .and_then(|s| s.get("width"))
            .and_then(|v| donnatella_css::parse_length_raw(&donnatella_css::Tokenizer::tokenize(v)))
            .or_else(|| doc.get_attribute(el, "width").and_then(|a| parse_html_length(&a)))
    };
    let mut out = Vec::new();
    // NB: the HTML5 parser wraps a bare <col> in an implicit <colgroup>
    for &c in doc.children(table) {
        let name = match doc.kind(c) {
            NodeKind::Element { ref name, .. } => name.clone(),
            _ => continue,
        };
        let span_of = |el: NodeId| -> usize {
            doc.get_attribute(el, "span")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(1)
                .max(1)
        };
        if name == "col" {
            let w = width_of(c).unwrap_or(Length::Auto);
            for _ in 0..span_of(c) {
                out.push(w.clone());
            }
        } else if name == "colgroup" {
            let gw = width_of(c).unwrap_or(Length::Auto);
            let cols: Vec<NodeId> = doc
                .children(c)
                .iter()
                .copied()
                .filter(|&k| matches!(doc.kind(k), NodeKind::Element { ref name, .. } if name == "col"))
                .collect();
            if cols.is_empty() {
                for _ in 0..span_of(c) {
                    out.push(gw.clone());
                }
            } else {
                for &col in &cols {
                    let w = width_of(col).unwrap_or_else(|| gw.clone());
                    for _ in 0..span_of(col) {
                        out.push(w.clone());
                    }
                }
            }
        }
    }
    out
}

fn wrap_runs_into_cells(boxes: Vec<BoxNode>, align: TextAlign) -> Vec<BoxNode> {
    let mut out: Vec<BoxNode> = Vec::new();
    let mut run: Vec<BoxNode> = Vec::new();
    for b in boxes {
        if b.kind == BoxKind::TableCell {
            if !run.is_empty() {
                out.push(make_anonymous_cell(std::mem::take(&mut run), align));
            }
            out.push(b);
        } else {
            run.push(b);
        }
    }
    if !run.is_empty() {
        out.push(make_anonymous_cell(run, align));
    }
    out
}

fn make_anonymous_row(children: Vec<BoxNode>, align: TextAlign) -> BoxNode {
    let mut b = BoxNode::new(
        BoxKind::TableRow,
        None,
        ResolvedProps {
            display: Display::TableRow,
            text_align: align,
            ..Default::default()
        },
    );
    b.children = wrap_runs_into_cells(children, align);
    b
}

fn make_anonymous_cell(children: Vec<BoxNode>, align: TextAlign) -> BoxNode {
    let mut b = BoxNode::new(
        BoxKind::TableCell,
        None,
        ResolvedProps {
            display: Display::TableCell,
            text_align: align,
            ..Default::default()
        },
    );
    b.children = group_inline_runs(children, align);
    b
}

fn group_inline_runs(boxes: Vec<BoxNode>, align: TextAlign) -> Vec<BoxNode> {
    let mut out: Vec<BoxNode> = Vec::new();
    let mut run: Vec<BoxNode> = Vec::new();
    for b in boxes {
        // floated boxes are taken out of the inline flow entirely
        if is_inline_level(&b.kind) && b.props.float == FloatSide::None {
            run.push(b);
        } else {
            if !run.is_empty() {
                out.push(make_anonymous_block(std::mem::take(&mut run), align));
            }
            out.push(b);
        }
    }
    if !run.is_empty() {
        out.push(make_anonymous_block(run, align));
    }
    out
}

fn make_anonymous_block(run: Vec<BoxNode>, align: TextAlign) -> BoxNode {
    let mut b = BoxNode::new(BoxKind::AnonymousBlock, None, ResolvedProps {
        display: Display::Block,
        text_align: align,
        ..Default::default()
    });
    b.children = run;
    b
}
