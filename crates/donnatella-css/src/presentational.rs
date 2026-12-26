//! HTML attributes that supply low-priority presentational hints.

use donnatella_dom::{Document, Namespace, NodeId};

use crate::{colors::NAMED_COLORS, tokenizer::Token, values::Declaration};

pub(crate) fn for_element(doc: &Document, node: NodeId) -> Vec<Declaration> {
    if doc.element_namespace(node) != Some(&Namespace::Html) {
        return Vec::new();
    }
    let (property, keyword) = match doc.element_name(node) {
        Some("body") => return page_margins(doc, node),
        Some("hr") => return horizontal_rule(doc, node),
        Some("br") => {
            let value = doc.get_attribute(node, "clear").unwrap_or_default().to_ascii_lowercase();
            match value.as_str() {
                "left" | "right" => ("clear", value),
                "all" | "both" => ("clear", "both".into()),
                _ => return Vec::new(),
            }
        }
        Some("p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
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
    if let Some([red, green, blue]) = color.and_then(legacy_color) {
        add(
            "color",
            Token::Hash(format!("{red:02x}{green:02x}{blue:02x}")),
        );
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
