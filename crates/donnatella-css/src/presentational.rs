//! HTML attributes that supply low-priority presentational hints.

use donnatella_dom::{Document, Namespace, NodeId, QuirksMode};

use crate::{Color, colors::NAMED_COLORS, tokenizer::{Token, Tokenizer}, values::{Declaration, tokens_to_string}};

pub(crate) fn for_element(
    doc: &Document, node: NodeId, viewport_width: f64, viewport_height: Option<f64>,
) -> Vec<Declaration> {
    if doc.element_namespace(node) != Some(&Namespace::Html) {
        return Vec::new();
    }
    let (property, keyword) = match doc.element_name(node) {
        Some("body") => return body_hints(doc, node),
        Some("img") => {
            let source = crate::responsive_image::image_dimension_source(doc, node, viewport_width, viewport_height);
            let mut hints = image_dimensions(doc, source);
            hints.extend(embedded_hints(doc, node, "img"));
            return hints;
        }
        Some("input") if doc.is_input_type(node, "image") => {
            let mut hints = image_dimensions(doc, node);
            hints.extend(embedded_hints(doc, node, "input"));
            return hints;
        }
        Some("iframe") => {
            let mut hints = iframe_frameborder(doc, node);
            hints.extend(embedded_hints(doc, node, "iframe"));
            return hints;
        }
        Some(tag @ ("object" | "embed")) => return embedded_hints(doc, node, tag),
        Some("applet") if doc.legacy_html_compatibility => return embedded_hints(doc, node, "applet"),
        Some("font") => return font_hints(doc, node),
        Some("marquee") => return marquee_hints(doc, node),
        Some("hr") => return horizontal_rule(doc, node),
        Some(tag @ ("ol" | "ul" | "li")) => return list_hints(doc, node, tag),
        Some("table") => {
            let mut hints = table_border_hints(doc, node);
            hints.extend(table_background_color_hint(doc, node));
            hints.extend(table_dimension_hints(doc, node, true, false));
            hints.extend(background_image_hint(doc, node));
            if let Some(spacing) = doc.content_attribute(node, "cellspacing").and_then(nonnegative_integer) {
                hints.push(Declaration {
                    name: "border-spacing".into(),
                    value: vec![Token::Dimension(spacing, "px".into())],
                    important: false,
                });
            }
            return hints;
        }
        Some("col") => return table_dimension_hints(doc, node, false, true),
        Some("textarea") if doc.content_attribute(node, "wrap")
            .is_some_and(|value| value.eq_ignore_ascii_case("off")) =>
        {
            ("white-space", "pre".into())
        }
        Some("pre") if doc.has_attribute(node, "wrap") => ("white-space", "pre-wrap".into()),
        Some("td" | "th" | "tr" | "thead" | "tbody" | "tfoot") => {
            let mut hints = Vec::new();
            let mut add = |name: &str, keyword: &str| hints.push(Declaration {
                name: name.into(), value: vec![Token::Ident(keyword.into())], important: false,
            });
            let align = doc.content_attribute(node, "align").unwrap_or_default();
            if let Some(keyword) = html_align_keyword(align) {
                add("text-align", keyword);
            } else if align.eq_ignore_ascii_case("absmiddle") {
                add("text-align", "center");
            }
            if let Some(value) = doc.content_attribute(node, "valign") {
                let keyword = value.to_ascii_lowercase();
                if matches!(keyword.as_str(), "top" | "middle" | "bottom" | "baseline") {
                    add("vertical-align", &keyword);
                }
            }
            if matches!(doc.element_name(node), Some("td" | "th")) && doc.has_attribute(node, "nowrap") {
                let fixed_width_quirk = doc.quirks_mode == QuirksMode::Quirks
                    && doc.content_attribute(node, "width").and_then(dimension)
                        .is_some_and(|value| matches!(value, Token::Dimension(width, _) if width > 0.0));
                add("white-space", if fixed_width_quirk { "normal" } else { "nowrap" });
            }
            hints.extend(table_background_color_hint(doc, node));
            if matches!(doc.element_name(node), Some("td" | "th")) {
                if let Some(table) = table_for_cell(doc, node) {
                    hints.extend(table_cell_border_hints(doc, table));
                    if let Some(padding) = doc.content_attribute(table, "cellpadding").and_then(nonnegative_integer) {
                        for side in ["top", "right", "bottom", "left"] {
                            hints.push(Declaration {
                                name: format!("padding-{side}"),
                                value: vec![Token::Dimension(padding, "px".into())],
                                important: false,
                            });
                        }
                    }
                }
                hints.extend(table_dimension_hints(doc, node, true, true));
            }
            if matches!(doc.element_name(node), Some("tr" | "thead" | "tbody" | "tfoot")) {
                if let Some(height) = doc.content_attribute(node, "height").and_then(dimension) {
                    hints.push(Declaration { name: "height".into(), value: vec![height], important: false });
                }
            }
            hints.extend(background_image_hint(doc, node));
            return hints;
        }
        Some("br") => {
            let value = doc.get_attribute(node, "clear").unwrap_or_default().to_ascii_lowercase();
            match value.as_str() {
                "left" | "right" => ("clear", value),
                "all" | "both" => ("clear", "both".into()),
                _ => return Vec::new(),
            }
        }
        Some("div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
            let Some(value) = doc.content_attribute(node, "align")
                .filter(|value| !value.eq_ignore_ascii_case("middle") || doc.is_html_element(node, "div"))
                .and_then(html_align_keyword)
            else {
                return Vec::new();
            };
            ("text-align", value.into())
        }
        _ => return Vec::new(),
    };
    vec![Declaration { name: property.into(), value: vec![Token::Ident(keyword)], important: false }]
}

fn list_hints(doc: &Document, node: NodeId, tag: &str) -> Vec<Declaration> {
    use crate::counters::{CounterProperty, html_counter_hint};

    let mut hints = Vec::new();
    if let Some(marker) = doc.content_attribute(node, "type").and_then(|value| list_type_marker(tag, value)) {
        hints.push(Declaration {
            name: "list-style-type".into(), value: vec![Token::Ident(marker.into())], important: false,
        });
    }
    let property = if tag == "ol" { CounterProperty::Reset } else { CounterProperty::Set };
    if let Some(value) = html_counter_hint(doc, node, property) {
        hints.push(Declaration { name: property.name().into(), value, important: false });
    }
    hints
}

fn list_type_marker(tag: &str, value: &str) -> Option<&'static str> {
    match (tag, value) {
        ("ol" | "li", "1") => Some("decimal"),
        ("ol" | "li", "a") => Some("lower-alpha"),
        ("ol" | "li", "A") => Some("upper-alpha"),
        ("ol" | "li", "i") => Some("lower-roman"),
        ("ol" | "li", "I") => Some("upper-roman"),
        ("ul" | "li", value) => ["none", "disc", "circle", "square"].into_iter()
            .find(|keyword| value.eq_ignore_ascii_case(keyword)),
        _ => None,
    }
}

/// HTML table and cell dimensions use the nonzero dimension parser for
/// widths, and cells also ignore zero heights. Column widths include zero.
fn table_dimension_hints(doc: &Document, node: NodeId, zero_width_is_auto: bool, zero_height_is_auto: bool) -> Vec<Declaration> {
    let mut hints = Vec::new();
    for (name, ignore_zero) in [("width", zero_width_is_auto), ("height", zero_height_is_auto)] {
        if name == "height" && doc.is_html_element(node, "col") { continue; }
        let Some(value) = doc.content_attribute(node, name).and_then(dimension) else { continue };
        if ignore_zero && matches!(&value, Token::Dimension(number, _) | Token::Percentage(number) if *number == 0.0) {
            continue;
        }
        hints.push(Declaration { name: name.into(), value: vec![value], important: false });
    }
    hints
}

fn table_background_color_hint(doc: &Document, node: NodeId) -> Option<Declaration> {
    let color = doc.content_attribute(node, "bgcolor").and_then(parse_legacy_color)?;
    Some(Declaration {
        name: "background-color".into(),
        value: vec![color_token(color)],
        important: false,
    })
}

fn table_border_width(doc: &Document, table: NodeId) -> Option<f64> {
    doc.content_attribute(table, "border").map(|value| nonnegative_integer(value).unwrap_or(1.0))
}

fn table_rules(doc: &Document, table: NodeId) -> bool {
    doc.content_attribute(table, "rules").is_some_and(|value| {
        ["none", "groups", "rows", "cols", "all"].iter().any(|rule| value.eq_ignore_ascii_case(rule))
    })
}

fn table_border_hints(doc: &Document, table: NodeId) -> Vec<Declaration> {
    let border = table_border_width(doc, table);
    let color = doc.content_attribute(table, "bordercolor").and_then(parse_legacy_color);
    let frame = doc.content_attribute(table, "frame").map(str::to_ascii_lowercase);
    let frame = match frame.as_deref() {
        Some("void") => Some([false; 4]),
        Some("above") => Some([true, false, false, false]),
        Some("below") => Some([false, false, true, false]),
        Some("lhs") => Some([false, false, false, true]),
        Some("rhs") => Some([false, true, false, false]),
        Some("hsides") => Some([true, false, true, false]),
        Some("vsides") => Some([false, true, false, true]),
        Some("box" | "border") => Some([true; 4]),
        _ => None,
    };
    let sides = frame.or_else(|| border.filter(|&width| width > 0.0).map(|_| [true; 4]))
        .or_else(|| table_rules(doc, table).then_some([false; 4]));
    let mut hints = Vec::new();
    for (index, side) in ["top", "right", "bottom", "left"].into_iter().enumerate() {
        if let Some(color) = color {
            hints.push(Declaration {
                name: format!("border-{side}-color"),
                value: vec![color_token(color)],
                important: false,
            });
        }
        if let Some(width) = border.or_else(|| frame.map(|_| 1.0)) {
            hints.push(Declaration { name: format!("border-{side}-width"), value: vec![Token::Dimension(width, "px".into())], important: false });
        }
        if let Some(sides) = sides {
            hints.push(Declaration { name: format!("border-{side}-style"), value: vec![Token::Ident(if sides[index] { "outset" } else { "hidden" }.into())], important: false });
        }
    }
    hints
}

fn table_for_cell(doc: &Document, cell: NodeId) -> Option<NodeId> {
    let row = doc.parent(cell).filter(|&node| doc.is_html_element(node, "tr"))?;
    let parent = doc.parent(row)?;
    if doc.is_html_element(parent, "table") {
        Some(parent)
    } else if ["thead", "tbody", "tfoot"].iter().any(|name| doc.is_html_element(parent, name)) {
        doc.parent(parent).filter(|&node| doc.is_html_element(node, "table"))
    } else {
        None
    }
}

fn table_cell_border_hints(doc: &Document, table: NodeId) -> Vec<Declaration> {
    if table_rules(doc, table) || !table_border_width(doc, table).is_some_and(|width| width > 0.0) {
        return Vec::new();
    }
    let mut hints = Vec::new();
    for side in ["top", "right", "bottom", "left"] {
        hints.push(Declaration { name: format!("border-{side}-width"), value: vec![Token::Dimension(1.0, "px".into())], important: false });
        hints.push(Declaration { name: format!("border-{side}-style"), value: vec![Token::Ident("inset".into())], important: false });
    }
    hints
}

/// The body attributes define document-level system colors.
pub(crate) struct BodyLinkColors([Option<Color>; 3]);

impl BodyLinkColors {
    pub(crate) fn new(doc: &Document) -> Self {
        let body = doc.body().filter(|&body| doc.is_html_element(body, "body"));
        Self(["link", "vlink", "alink"].map(|attribute| {
            body.and_then(|node| doc.get_attribute(node, attribute)).and_then(parse_legacy_color)
        }))
    }

    pub(crate) fn resolve(&self, style: &mut crate::ComputedStyle) {
        if self.0.iter().all(Option::is_none) {
            return;
        }
        for (property, value) in &mut style.props {
            if !(property == "color" || property.ends_with("-color")
                || matches!(property.as_str(), "background" | "background-image" | "fill" | "stroke"
                    | "box-shadow" | "text-shadow" | "text-decoration" | "filter"))
            {
                continue;
            }
            let mut replaced = false;
            let mut tokens = Tokenizer::tokenize(value);
            for token in &mut tokens {
                let Token::Ident(name) = token else { continue };
                let color = match name.to_ascii_lowercase().as_str() {
                    "linktext" => self.0[0],
                    "visitedtext" => self.0[1],
                    "activetext" => self.0[2],
                    _ => None,
                };
                if let Some(color) = color {
                    *token = color_token(color);
                    replaced = true;
                }
            }
            if replaced {
                *value = tokens_to_string(&tokens);
            }
        }
    }
}

/// Normalize the ASCII case-insensitive legacy horizontal alignment keywords.
pub fn html_align_keyword(value: &str) -> Option<&'static str> {
    match value.to_ascii_lowercase().as_str() {
        "left" => Some("left"),
        "right" => Some("right"),
        "center" | "middle" => Some("center"),
        "justify" => Some("justify"),
        _ => None,
    }
}

fn embedded_hints(doc: &Document, node: NodeId, tag: &str) -> Vec<Declaration> {
    let mut hints = Vec::new();
    let mut add = |name: &str, value: Token| {
        hints.push(Declaration { name: name.into(), value: vec![value], important: false });
    };
    let pixels = |value| Token::Dimension(value, "px".into());
    let ident = |keyword: &str| Token::Ident(keyword.into());
    let space = |name| {
        if tag == "iframe" {
            None
        } else {
            doc.content_attribute(node, name).and_then(dimension)
        }
    };
    let hspace = space("hspace");
    let quirks_float_gap = tag == "img" && doc.quirks_mode == QuirksMode::Quirks && hspace.is_none();

    if let Some(align) = doc.content_attribute(node, "align") {
        match align.to_ascii_lowercase().as_str() {
            "left" => {
                add("float", ident("left"));
                if quirks_float_gap {
                    add("margin-right", pixels(3.0));
                }
            }
            "right" => {
                add("float", ident("right"));
                if quirks_float_gap {
                    add("margin-left", pixels(3.0));
                }
            }
            "top" => add("vertical-align", ident("top")),
            "baseline" => add("vertical-align", ident("baseline")),
            "bottom" if tag == "img" || doc.legacy_html_compatibility => {
                add("vertical-align", ident("baseline"));
            }
            "texttop" => add("vertical-align", ident("text-top")),
            "absmiddle" | "abscenter" => add("vertical-align", ident("middle")),
            "bottom" | "absbottom" => add("vertical-align", ident("bottom")),
            // Legacy middle aligns to the baseline without the x-height offset.
            "middle" | "center" => add("vertical-align", ident("-webkit-baseline-middle")),
            _ => {}
        }
    }
    for (value, first, second) in [
        (hspace, "margin-left", "margin-right"),
        (space("vspace"), "margin-top", "margin-bottom"),
    ] {
        if let Some(value) = value {
            add(first, value.clone());
            add(second, value);
        }
    }
    if let Some(width) = doc.content_attribute(node, "border")
        .filter(|_| matches!(tag, "img" | "object" | "input"))
        .and_then(nonnegative_integer)
        .filter(|&width| width > 0.0)
    {
        for side in ["top", "right", "bottom", "left"] {
            add(&format!("border-{side}-width"), pixels(width));
            add(&format!("border-{side}-style"), ident("solid"));
        }
    }
    hints
}

fn image_dimensions(doc: &Document, source: NodeId) -> Vec<Declaration> {
    let mut hints = Vec::new();
    let width_height = ["width", "height"].map(|name| {
        let value = doc.get_attribute(source, name).and_then(dimension)?;
        let pixels = match value {
            Token::Dimension(pixels, _) => Some(pixels),
            _ => None,
        };
        hints.push(Declaration { name: name.into(), value: vec![value], important: false });
        pixels
    });
    if let [Some(width), Some(height)] = width_height {
        hints.push(Declaration {
            name: "aspect-ratio".into(),
            value: vec![
                Token::Ident("auto".into()), Token::Number(width), Token::WhiteSpace,
                Token::Delim('/'), Token::WhiteSpace, Token::Number(height),
            ],
            important: false,
        });
    }
    hints
}

fn iframe_frameborder(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let Some(value) = doc.get_attribute(node, "frameborder") else { return Vec::new() };
    let value = value.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let count = digit_count(digits);
    // The current HTML rendering hint is deliberately permissive: zero and
    // invalid integer values suppress the iframe's default border.
    let integer_is_valid = count > 0 && digits[count..].trim_matches(|ch: char| ch.is_ascii_whitespace()).is_empty();
    if integer_is_valid && digits[..count].bytes().any(|byte| byte != b'0') { return Vec::new(); }
    ["top", "right", "bottom", "left"].into_iter().map(|side| Declaration {
        name: format!("border-{side}-width"),
        value: vec![Token::Dimension(0.0, "px".into())],
        important: false,
    }).collect()
}

fn font_hints(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut hints = Vec::new();
    if let Some(color) = doc.get_attribute(node, "color").and_then(parse_legacy_color) {
        hints.push(Declaration {
            name: "color".into(), value: vec![color_token(color)], important: false,
        });
    }
    if let Some(face) = doc.get_attribute(node, "face") {
        let value = Tokenizer::tokenize(face.trim());
        let valid = value.split(|token| *token == Token::Delim(',')).all(|family| {
            let mut tokens = family.iter().filter(|token| **token != Token::WhiteSpace);
            match tokens.next() {
                Some(Token::Ident(_)) => tokens.all(|token| matches!(token, Token::Ident(_))),
                Some(Token::Str(_)) => tokens.next().is_none(),
                _ => false,
            }
        });
        if valid {
            hints.push(Declaration { name: "font-family".into(), value, important: false });
        }
    }
    if !doc.legacy_html_compatibility {
        if let Some(size) = doc.get_attribute(node, "size").and_then(modern_font_size) {
            hints.push(Declaration {
                name: "font-size".into(), value: vec![Token::Ident(size.into())], important: false,
            });
        }
    }
    hints
}

fn modern_font_size(input: &str) -> Option<&'static str> {
    let input = input.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let digits = input.strip_prefix(['+', '-']).unwrap_or(input);
    let length = digit_count(digits);
    if length == 0 {
        return None;
    }
    let value = digits[..length].bytes().fold(0, |size: i32, digit| (size * 10 + i32::from(digit - b'0')).min(7));
    let size = match input.as_bytes().first() {
        Some(b'+') => 3 + value,
        Some(b'-') => 3 - value,
        _ => value,
    };
    let keywords = ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];
    Some(keywords[size.clamp(1, 7) as usize - 1])
}

fn page_margins(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut hints = Vec::with_capacity(4);
    for (property, primary, fallback, container) in [
        ("margin-top", "marginheight", "topmargin", doc.container_frame_margin_height.as_deref()),
        ("margin-right", "marginwidth", "leftmargin", doc.container_frame_margin_width.as_deref()),
        ("margin-bottom", "marginheight", "topmargin", doc.container_frame_margin_height.as_deref()),
        ("margin-left", "marginwidth", "leftmargin", doc.container_frame_margin_width.as_deref()),
    ] {
        let body_value = doc.get_attribute(node, primary).or_else(|| doc.get_attribute(node, fallback));
        let value = match body_value {
            Some(value) => nonnegative_integer(&value),
            None => container.and_then(nonnegative_integer),
        }.unwrap_or(8.0);
        hints.push(Declaration {
            name: property.into(),
            value: vec![Token::Dimension(value, "px".into())],
            important: false,
        });
    }
    hints
}

fn body_hints(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut hints = page_margins(doc, node);
    for (attribute, property) in [("bgcolor", "background-color"), ("text", "color")] {
        if let Some(color) = doc.get_attribute(node, attribute).and_then(parse_legacy_color) {
            hints.push(Declaration {
                name: property.into(), value: vec![color_token(color)], important: false,
            });
        }
    }
    hints.extend(background_image_hint(doc, node));
    hints
}

fn background_image_hint(doc: &Document, node: NodeId) -> Option<Declaration> {
    let url = doc.content_attribute(node, "background").filter(|url| !url.is_empty())?;
    Some(Declaration {
        name: "background-image".into(),
        value: vec![Token::Url(url.to_owned())],
        important: false,
    })
}

fn marquee_hints(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut hints = Vec::new();
    let mut add = |name: &str, value| hints.push(Declaration {
        name: name.into(), value: vec![value], important: false,
    });
    for (attribute, properties) in [
        ("width", &["width"][..]),
        ("height", &["height"][..]),
        ("hspace", &["margin-left", "margin-right"][..]),
        ("vspace", &["margin-top", "margin-bottom"][..]),
    ] {
        if let Some(value) = doc.content_attribute(node, attribute).and_then(dimension) {
            for property in properties {
                add(property, value.clone());
            }
        }
    }
    if let Some(color) = doc.content_attribute(node, "bgcolor").and_then(parse_legacy_color) {
        add("background-color", color_token(color));
    }
    hints
}

fn horizontal_rule(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut hints = Vec::new();
    let mut add = |name: &str, value| {
        hints.push(Declaration {
            name: name.into(),
            value: vec![value],
            important: false,
        });
    };
    let px = |value| Token::Dimension(value, "px".into());
    let auto = || Token::Ident("auto".into());
    if let Some(align) = doc.get_attribute(node, "align") {
        if align.eq_ignore_ascii_case("left") {
            add("margin-left", px(0.0));
            add("margin-right", auto());
        } else if align.eq_ignore_ascii_case("right") {
            add("margin-left", auto());
            add("margin-right", px(0.0));
        } else if align.eq_ignore_ascii_case("center") {
            add("margin-left", auto());
            add("margin-right", auto());
        }
    }
    if let Some(width) = doc.get_attribute(node, "width").and_then(dimension) {
        add("width", width);
    }
    let color = doc.get_attribute(node, "color");
    let solid = color.is_some() || doc.has_attribute(node, "noshade");
    let size = doc
        .get_attribute(node, "size")
        .and_then(nonnegative_integer);
    if solid {
        for side in ["top", "right", "bottom", "left"] {
            add(
                &format!("border-{side}-style"),
                Token::Ident("solid".into()),
            );
            if let Some(size) = size {
                add(&format!("border-{side}-width"), px(size / 2.0));
            }
        }
    } else if let Some(size) = size {
        if size == 1.0 {
            add("border-bottom-width", px(0.0));
        } else if size > 1.0 {
            add("height", px(size - 2.0));
        }
    }
    if let Some(color) = color.and_then(parse_legacy_color) {
        add("color", color_token(color));
    }
    hints
}

fn digit_count(input: &str) -> usize {
    input.bytes().take_while(u8::is_ascii_digit).count()
}

pub(crate) fn nonnegative_integer(input: &str) -> Option<f64> {
    let input = input.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let digits = input.strip_prefix(['+', '-']).unwrap_or(input);
    let number = digits[..digit_count(digits)].parse::<f64>().ok()?;
    (number.is_finite() && (!input.starts_with('-') || number == 0.0)).then_some(number)
}

fn dimension(input: &str) -> Option<Token> {
    let input = input.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let whole = digit_count(input);
    if whole == 0 {
        return None;
    }
    let rest = &input[whole..];
    let end = rest
        .strip_prefix('.')
        .map_or(whole, |fraction| whole + 1 + digit_count(fraction));
    let value = input[..end]
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())?;
    if input[end..].starts_with('%') {
        Some(Token::Percentage(value))
    } else {
        Some(Token::Dimension(value, "px".into()))
    }
}

fn color_token(Color { r, g, b, .. }: Color) -> Token {
    Token::Hash(format!("{r:02x}{g:02x}{b:02x}"))
}

/// Parse an HTML legacy color attribute into an opaque RGB color.
pub fn parse_legacy_color(input: &str) -> Option<Color> {
    let [r, g, b] = legacy_color(input)?;
    Some(Color { r, g, b, a: 1.0 })
}

fn legacy_color(input: &str) -> Option<[u8; 3]> {
    if input.is_empty() {
        return None;
    }
    let input = input.trim_matches(|ch: char| ch.is_ascii_whitespace());
    let keyword = input.to_ascii_lowercase();
    if keyword == "transparent" {
        return None;
    }
    if let Ok(index) = NAMED_COLORS.binary_search_by_key(&keyword.as_str(), |entry| entry.0) {
        let (_, red, green, blue) = NAMED_COLORS[index];
        return Some([red, green, blue]);
    }
    if let Some(short) = input
        .strip_prefix('#')
        .filter(|hex| hex.len() == 3 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        let mut digits = short
            .chars()
            .map(|digit| 17 * digit.to_digit(16).unwrap() as u8);
        return Some(std::array::from_fn(|_| digits.next().unwrap()));
    }
    // A UTF-16 surrogate pair contributes two zero digits, as required for
    // non-BMP input. Truncation comes before removing an initial '#'.
    let mut digits: Vec<u8> = input
        .encode_utf16()
        .take(128)
        .skip(usize::from(input.starts_with('#')))
        .map(|unit| {
            char::from_u32(u32::from(unit))
                .and_then(|ch| ch.to_digit(16))
                .unwrap_or(0) as u8
        })
        .collect();
    digits.resize(digits.len().max(1).div_ceil(3) * 3, 0);
    let length = digits.len() / 3;
    let mut start = length.saturating_sub(8);
    while length - start > 2 && (0..3).all(|i| digits[i * length + start] == 0) {
        start += 1;
    }
    Some(std::array::from_fn(|i| {
        let component = &digits[i * length + start..(i + 1) * length];
        component
            .iter()
            .take(2)
            .fold(0, |value, digit| value * 16 + digit)
    }))
}

#[cfg(test)]
mod image_hint_tests {
    use super::*;

    #[test]
    fn table_dimension_hints_distinguish_zero_and_author_css() {
        let doc = donnatella_html::parse(concat!(
            "<!doctype html><table id=t width=0 height=0><col id=col width=0>",
            "<tr><td id=c width=0 height=0>x</td><th id=h width='100junk' height='25%'>x</th></tr></table>",
        ));
        let styles = crate::compute_styles(&doc, "#h {width:37px} #t {height:42px}");
        let t = &styles[&doc.get_element_by_id("t").unwrap()];
        let col = &styles[&doc.get_element_by_id("col").unwrap()];
        let cell = &styles[&doc.get_element_by_id("c").unwrap()];
        let header = &styles[&doc.get_element_by_id("h").unwrap()];
        assert_eq!(t.get("width"), None, "table width zero is automatic");
        assert_eq!(t.get("height"), Some("42px"), "author height wins over zero hint");
        assert_eq!(col.get("width"), Some("0px"), "column width zero is a hint");
        assert_eq!(cell.get("width"), None, "cell width zero is automatic");
        assert_eq!(cell.get("height"), None, "cell height zero is automatic");
        assert_eq!(header.get("width"), Some("37px"), "author width wins");
        assert_eq!(header.get("height"), Some("25%"));
        let explicit_zero = crate::compute_styles(&doc, "#t, #c {width:0}");
        assert_eq!(explicit_zero[&doc.get_element_by_id("t").unwrap()].get("width"), Some("0"));
        assert_eq!(explicit_zero[&doc.get_element_by_id("c").unwrap()].get("width"), Some("0"));
    }

    #[test]
    fn table_background_color_hints_and_shorthands_follow_the_cascade() {
        let doc = donnatella_html::parse(concat!(
            "<!doctype html><table id=table bgcolor=red>",
            "<thead id=head bgcolor=red><tr><th id=th bgcolor=red></th></tr></thead>",
            "<tbody id=bodygroup bgcolor=red><tr id=row bgcolor=red><td id=td bgcolor=red></td></tr></tbody>",
            "<tfoot id=foot bgcolor=red><tr><td></td></tr></tfoot></table>",
        ));
        let css = "#head { background-color: blue } #th { background-color: blue; background: lime }
                   #bodygroup { background:none } #row { --paint: rgb(1, 2, 3); background: var(--paint) }
                   #td { background: linear-gradient(white, black), yellow }
                   #foot { background-color: purple !important; background: orange }";
        let styles = crate::compute_styles(&doc, css);
        for (id, expected) in [
            ("table", "#ff0000"), ("head", "blue"), ("th", "lime"), ("bodygroup", "transparent"),
            ("row", "rgb(1, 2, 3)"), ("td", "yellow"), ("foot", "purple"),
        ] {
            let style = &styles[&doc.get_element_by_id(id).unwrap()];
            let color = style.get("background-color").unwrap();
            let parse = |value| crate::parse_color(&Tokenizer::tokenize(value));
            assert!(parse(color).is_some(), "{id} must have a valid computed color");
            assert_eq!(parse(color), parse(expected), "{id} computed color {color}");
        }
    }

    #[test]
    fn table_row_and_group_height_hints_apply_independently_of_display() {
        for tag in ["tr", "thead", "tbody", "tfoot"] {
            for (value, expected) in [("0", Some("0px")), ("100junk", Some("100px")), ("25%", Some("25%")), ("-1", None), ("invalid", None)] {
                let html = format!("<!doctype html><table><{tag} id=x height='{value}' style='display:block'></{tag}></table>");
                let doc = donnatella_html::parse(&html);
                let node = doc.get_element_by_id("x").unwrap();
                let styles = crate::compute_styles(&doc, "");
                assert_eq!(styles[&node].get("height"), expected, "{tag} height={value}");
                let styles = crate::compute_styles(&doc, "#x {height:37px}");
                assert_eq!(styles[&node].get("height"), Some("37px"), "{tag} author override");
            }
        }
    }

    #[test]
    fn table_border_attributes_use_html_integer_rules_and_author_cascade() {
        for (attribute, width, style) in [
            ("border", "1px", Some("outset")),
            ("border=''", "1px", Some("outset")),
            ("border=foo", "1px", Some("outset")),
            ("border=-1", "1px", Some("outset")),
            ("border=1foo", "1px", Some("outset")),
            ("border='  +5px'", "5px", Some("outset")),
            ("border='-0foo'", "0px", None),
            ("border='0foo'", "0px", None),
        ] {
            let html = format!("<!doctype html><table id=t {attribute}><tr><td id=c>x</td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let styles = crate::compute_styles(&doc, "");
            let table = &styles[&doc.get_element_by_id("t").unwrap()];
            let cell = &styles[&doc.get_element_by_id("c").unwrap()];
            assert_eq!(table.get("border-top-width"), Some(width), "{attribute}");
            assert_eq!(table.get("border-top-style"), style, "{attribute}");
            assert_eq!(cell.get("border-top-style"), style.map(|_| "inset"), "{attribute}");
        }
        let doc = donnatella_html::parse("<!doctype html><table id=t border=5 frame=above><tr><td id=c>x</td></tr></table>");
        let styles = crate::compute_styles(&doc, "table {border-top-style:dashed} td {border-right:3px solid red}");
        let table = &styles[&doc.get_element_by_id("t").unwrap()];
        let cell = &styles[&doc.get_element_by_id("c").unwrap()];
        assert_eq!(table.get("border-top-width"), Some("5px"));
        assert_eq!(table.get("border-top-style"), Some("dashed"));
        assert_eq!(table.get("border-right-style"), Some("hidden"));
        assert_eq!(cell.get("border-right-width"), Some("3px"));
        assert_eq!(cell.get("border-left-style"), Some("inset"));
    }

    #[test]
    fn embedded_image_hints_are_ascii_case_insensitive_and_author_overridable() {
        let doc = donnatella_html::parse(
            "<!doctype html><img id=first align=LeFt hspace='8%' vspace='3' border='2%'>\
            <img id=second align=AbSbOtToM><img id=third align=abſmiddle>",
        );
        let styles = crate::compute_styles(&doc, "#first { float: none; margin-left: 1px; border-top-style: dashed }");
        let first = &styles[&doc.get_element_by_id("first").unwrap()];
        assert_eq!(first.get("float"), Some("none"));
        assert_eq!(first.get("margin-left"), Some("1px"));
        assert_eq!(first.get("margin-right"), Some("8%"));
        assert_eq!(first.get("margin-top"), Some("3px"));
        assert_eq!(first.get("margin-bottom"), Some("3px"));
        assert_eq!(first.get("border-top-width"), Some("2px"));
        assert_eq!(first.get("border-top-style"), Some("dashed"));
        assert_eq!(first.get("border-right-style"), Some("solid"));
        let second = &styles[&doc.get_element_by_id("second").unwrap()];
        assert_eq!(second.get("vertical-align"), Some("bottom"));
        let third = &styles[&doc.get_element_by_id("third").unwrap()];
        assert_ne!(third.get("vertical-align"), Some("middle"));
    }

    #[test]
    fn quirks_image_float_gap_yields_to_hspace() {
        let doc = donnatella_html::parse("<img align=left><img align=right hspace=0>");
        let images = doc.get_elements_by_tag_name("img");
        let styles = crate::compute_styles(&doc, "");
        assert_eq!(styles[&images[0]].get("margin-right"), Some("3px"));
        assert_eq!(styles[&images[1]].get("margin-left"), Some("0px"));
    }
}

#[cfg(test)]
mod frameborder_tests {
    use super::*;

    fn hints(input: &str) -> Vec<Declaration> {
        let doc = donnatella_html::parse(input);
        let iframe = doc.get_elements_by_tag_name("iframe")[0];
        for_element(&doc, iframe, 800.0, None)
    }

    #[test]
    fn iframe_frameborder_zero_or_invalid_disables_all_border_sides() {
        for attr in ["frameborder='0'", "frameborder='  +00  '", "frameborder='invalid'", "frameborder=''"] {
            let declarations = hints(&format!("<iframe {attr}></iframe>"));
            assert_eq!(declarations.len(), 4, "{attr}");
            assert!(declarations.iter().all(|decl| decl.name.ends_with("-width")
                && decl.value == vec![Token::Dimension(0.0, "px".into())]));
        }
        for attr in ["frameborder='1'", "frameborder='2'", "frameborder='-1'", "frameborder='1 '", "frameborder='999999999999999999999999999'"] {
            assert!(hints(&format!("<iframe {attr}></iframe>")).is_empty(), "{attr}");
        }
        assert!(hints("<iframe></iframe>").is_empty());
    }

    #[test]
    fn author_css_overrides_the_frameborder_presentational_hint() {
        let doc = donnatella_html::parse("<iframe frameborder='0'></iframe>");
        let iframe = doc.get_elements_by_tag_name("iframe")[0];
        let styles = crate::compute_styles(&doc, "iframe { border-top-width: 5px }");
        assert_eq!(styles[&iframe].get("border-top-width"), Some("5px"));
        assert_eq!(styles[&iframe].get("border-right-width"), Some("0px"));
    }
}
