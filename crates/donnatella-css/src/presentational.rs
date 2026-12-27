//! HTML attributes that supply low-priority presentational hints.

use donnatella_dom::{Document, Namespace, NodeId};

use crate::{Color, colors::NAMED_COLORS, tokenizer::{Token, Tokenizer}, values::Declaration};

pub(crate) fn for_element(
    doc: &Document, node: NodeId, viewport_width: f64, viewport_height: Option<f64>,
) -> Vec<Declaration> {
    if doc.element_namespace(node) != Some(&Namespace::Html) {
        return Vec::new();
    }
    let (property, keyword) = match doc.element_name(node) {
        Some("body") => return body_hints(doc, node),
        Some("a" | "area") if doc.has_attribute(node, "href") => {
            let color = doc.body().filter(|&body| doc.is_html_element(body, "body"))
                .and_then(|body| doc.get_attribute(body, "link"))
                .and_then(parse_legacy_color);
            return color.map_or_else(Vec::new, |color| vec![Declaration {
                name: "color".into(), value: vec![color_token(color)], important: false,
            }]);
        }
        Some("img") => {
            let source = crate::responsive_image::image_dimension_source(doc, node, viewport_width, viewport_height);
            return image_dimensions(doc, source);
        }
        Some("input") if doc.is_input_type(node, "image") => return image_dimensions(doc, node),
        Some("iframe") => return iframe_frameborder(doc, node),
        Some("font") => return font_hints(doc, node),
        Some("hr") => return horizontal_rule(doc, node),
        Some("br") => {
            let value = doc.get_attribute(node, "clear").unwrap_or_default().to_ascii_lowercase();
            match value.as_str() {
                "left" | "right" => ("clear", value),
                "all" | "both" => ("clear", "both".into()),
                _ => return Vec::new(),
            }
        }
        Some("div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
            let value = doc.get_attribute(node, "align").unwrap_or_default().to_ascii_lowercase();
            match value.as_str() {
                "left" | "right" | "center" | "justify" => ("text-align", value),
                _ => return Vec::new(),
            }
        }
        _ => return Vec::new(),
    };
    vec![Declaration { name: property.into(), value: vec![Token::Ident(keyword)], important: false }]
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
    if let Some(url) = doc.get_attribute(node, "background").map(str::trim).filter(|url| !url.is_empty()) {
        hints.push(Declaration {
            name: "background-image".into(), value: vec![Token::Url(url.to_owned())], important: false,
        });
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

fn nonnegative_integer(input: &str) -> Option<f64> {
    let input = input.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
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
