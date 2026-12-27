//! Color well parsing and serialization.

use crate::color_space::{parse_function, serialize_function, to_byte, RgbColor, RgbSpace};
use crate::{parse_color, Color, Token, Tokenizer};
use donnatella_dom::{Document, NodeId};

fn parse(value: &str) -> RgbColor {
    if value.contains('\0') {
        return RgbColor::srgb(Color::BLACK);
    }
    let tokens = Tokenizer::tokenize(value.trim_ascii());
    match tokens.first() {
        Some(Token::Function(_)) => {
            parse_function(&tokens).unwrap_or_else(|| RgbColor::srgb(Color::BLACK))
        }
        _ => RgbColor::srgb(parse_color(&tokens).unwrap_or(Color::BLACK)),
    }
}

pub fn color_input_color(doc: &Document, node: NodeId) -> Option<Color> {
    let mut color = parse(doc.raw_color_input_value(node)?).paint_color();
    if !doc.has_attribute(node, "alpha") {
        color.a = 1.0;
    }
    Some(color)
}

pub fn color_input_value(doc: &Document, node: NodeId) -> Option<String> {
    Some(sanitize_color_input_value(
        doc,
        node,
        doc.raw_color_input_value(node)?,
    ))
}

pub fn sanitize_color_input_value(doc: &Document, node: NodeId, value: &str) -> String {
    serialize(doc, node, parse(value))
}

pub fn color_input_attribute_changed(doc: &mut Document, node: NodeId, attribute: &str) {
    if attribute.eq_ignore_ascii_case("alpha") || attribute.eq_ignore_ascii_case("colorspace") {
        if let Some(value) = doc.dirty_color_input_value(node) {
            let value = sanitize_color_input_value(doc, node, value);
            doc.set_color_input_value(node, &value);
        }
    }
}

pub fn serialize_color_input(doc: &Document, node: NodeId, color: Color) -> String {
    serialize(doc, node, RgbColor::srgb(color))
}

fn serialize(doc: &Document, node: NodeId, color: RgbColor) -> String {
    let alpha = doc.has_attribute(node, "alpha");
    let p3 = doc
        .get_attribute(node, "colorspace")
        .is_some_and(|value| value.eq_ignore_ascii_case("display-p3"));
    let (space, channels, opacity) = if p3 {
        let color = color.convert(RgbSpace::DisplayP3);
        (
            "display-p3",
            color.channels,
            if alpha { color.alpha } else { 1.0 },
        )
    } else {
        let srgb = color.convert(RgbSpace::Srgb);
        let [r, g, b] = srgb.channels.map(to_byte);
        if !alpha {
            return format!("#{r:02x}{g:02x}{b:02x}");
        }
        (
            "srgb",
            [r, g, b].map(|channel| f64::from(channel) / 255.0),
            f64::from(to_byte(srgb.alpha)) / 255.0,
        )
    };
    serialize_function(space, channels, opacity)
}
