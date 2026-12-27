//! Color well parsing and limited-sRGB serialization.

use crate::{Color, Token, Tokenizer, parse_color};
use donnatella_dom::{Document, NodeId};

fn parse(value: &str) -> Color {
    if value.contains('\0') {
        return Color::BLACK;
    }
    let tokens = Tokenizer::tokenize(value.trim_ascii());
    if let Some(color) = parse_color(&tokens) {
        return color;
    }
    let tokens: Vec<_> = tokens.iter().filter(|token| **token != Token::WhiteSpace).collect();
    let [Token::Function(function), Token::Ident(space), Token::Number(red),
        Token::Number(green), Token::Number(blue), suffix @ .., Token::Delim(')')] = tokens.as_slice()
    else { return Color::BLACK };
    if !function.eq_ignore_ascii_case("color") || !space.eq_ignore_ascii_case("srgb") {
        return Color::BLACK;
    }
    let alpha = match suffix {
        [] => 1.0,
        [Token::Delim('/'), Token::Number(value)] => value.clamp(0.0, 1.0),
        _ => return Color::BLACK,
    };
    let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color { r: channel(*red), g: channel(*green), b: channel(*blue), a: alpha }
}

pub fn color_input_color(doc: &Document, node: NodeId) -> Option<Color> {
    let mut color = parse(doc.raw_color_input_value(node)?);
    if !doc.has_attribute(node, "alpha") {
        color.a = 1.0;
    }
    Some(color)
}

pub fn color_input_value(doc: &Document, node: NodeId) -> Option<String> {
    Some(serialize_color_input(color_input_color(doc, node)?, doc.has_attribute(node, "alpha")))
}

pub fn sanitize_color_input_value(doc: &Document, node: NodeId, value: &str) -> String {
    serialize_color_input(parse(value), doc.has_attribute(node, "alpha"))
}

pub fn serialize_color_input(color: Color, alpha: bool) -> String {
    let Color { r, g, b, a } = color;
    if !alpha {
        return format!("#{r:02x}{g:02x}{b:02x}");
    }
    let fraction = |value: f64| {
        format!("{value:.6}").trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    let [r, g, b] = [r, g, b].map(|channel| fraction(f64::from(channel) / 255.0));
    if a < 1.0 {
        format!("color(srgb {r} {g} {b} / {})", fraction(a))
    } else {
        format!("color(srgb {r} {g} {b})")
    }
}
