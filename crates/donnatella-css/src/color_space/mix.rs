//! `color-mix()` in the `srgb`, `srgb-linear`, `oklab` and `oklch` spaces.
//! Other spaces are mixed in `srgb`.

use super::perceptual::{decode, encode, from_oklab, to_oklab};
use super::{RgbColor, RgbSpace};
use crate::Token;

#[derive(Clone, Copy)]
enum Space {
    Srgb,
    Linear,
    Oklab,
    Oklch,
}

/// `args` are the tokens between the function's parentheses.
/// The deepest nesting of functions and parentheses accepted: each level of
/// `color-mix()` recurses, and stylesheets are not to be trusted.
const MAX_DEPTH: usize = 32;

fn too_deep(tokens: &[Token]) -> bool {
    let mut depth = 0usize;
    tokens.iter().any(|token| {
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth > MAX_DEPTH
    })
}

pub(super) fn parse(args: &[Token]) -> Option<RgbColor> {
    // a nested mix is checked again, which is cheap: it is shallower still
    if too_deep(args) {
        return None;
    }
    let parts = split(args);
    let [method, first, second] = parts.as_slice() else {
        return None;
    };
    let words: Vec<_> = method.iter().filter(|token| **token != Token::WhiteSpace).collect();
    let space = match words.as_slice() {
        [Token::Ident(word), Token::Ident(space), ..] if word.eq_ignore_ascii_case("in") => {
            match space.to_ascii_lowercase().as_str() {
                "oklab" | "lab" => Space::Oklab,
                "oklch" | "lch" => Space::Oklch,
                "srgb-linear" | "xyz" | "xyz-d65" | "xyz-d50" => Space::Linear,
                _ => Space::Srgb,
            }
        }
        _ => return None,
    };
    let (first, p1) = operand(first)?;
    let (second, p2) = operand(second)?;
    let (p1, p2) = match (p1, p2) {
        (None, None) => (50.0, 50.0),
        (Some(p1), None) => (p1, 100.0 - p1),
        (None, Some(p2)) => (100.0 - p2, p2),
        (Some(p1), Some(p2)) => (p1, p2),
    };
    let sum = p1 + p2;
    if p1 < 0.0 || p2 < 0.0 || sum <= 0.0 {
        return None;
    }
    let weights = [p1 / sum, p2 / sum];
    let multiplier = (sum / 100.0).min(1.0);
    let colors = [first, second];
    let channels = colors.map(|color| convert(color.channels, space));
    let alpha = weights[0] * colors[0].alpha + weights[1] * colors[1].alpha;
    let mixed = [0, 1, 2].map(|i| {
        // hue is an angle: it is not premultiplied, and takes the short way
        if matches!(space, Space::Oklch) && i == 2 {
            let (a, b) = (channels[0][2], channels[1][2]);
            // an achromatic color has no hue of its own
            if channels[0][1] < 1e-4 {
                return b;
            }
            if channels[1][1] < 1e-4 {
                return a;
            }
            let turn = (b - a + 180.0).rem_euclid(360.0) - 180.0;
            return a + turn * weights[1];
        }
        if alpha == 0.0 {
            return 0.0;
        }
        (0..2).map(|side| channels[side][i] * colors[side].alpha * weights[side]).sum::<f64>() / alpha
    });
    let channels = match space {
        Space::Srgb => mixed,
        Space::Linear => mixed.map(encode),
        Space::Oklab => from_oklab(mixed),
        Space::Oklch => {
            let hue = mixed[2].to_radians();
            from_oklab([mixed[0], mixed[1] * hue.cos(), mixed[1] * hue.sin()])
        }
    };
    Some(RgbColor { space: RgbSpace::Srgb, channels, alpha: (alpha * multiplier).clamp(0.0, 1.0) })
}

fn convert(srgb: [f64; 3], space: Space) -> [f64; 3] {
    match space {
        Space::Srgb => srgb,
        Space::Linear => srgb.map(decode),
        Space::Oklab => to_oklab(srgb),
        Space::Oklch => {
            let [l, a, b] = to_oklab(srgb);
            [l, a.hypot(b), b.atan2(a).to_degrees()]
        }
    }
}

/// Split on the commas that are not inside a function or parentheses.
fn split(tokens: &[Token]) -> Vec<&[Token]> {
    let (mut parts, mut start, mut depth) = (Vec::new(), 0, 0usize);
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.saturating_sub(1),
            Token::Delim(',') if depth == 0 => {
                parts.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&tokens[start..]);
    parts
}

/// A color with an optional percentage before or after it.
fn operand(tokens: &[Token]) -> Option<(RgbColor, Option<f64>)> {
    let mut tokens = tokens;
    while let [Token::WhiteSpace, rest @ ..] = tokens {
        tokens = rest;
    }
    while let [rest @ .., Token::WhiteSpace] = tokens {
        tokens = rest;
    }
    let mut percentage = None;
    if let [Token::Percentage(value), rest @ ..] | [rest @ .., Token::Percentage(value)] = tokens {
        percentage = Some(*value);
        tokens = rest;
    }
    while let [Token::WhiteSpace, rest @ ..] = tokens {
        tokens = rest;
    }
    while let [rest @ .., Token::WhiteSpace] = tokens {
        tokens = rest;
    }
    let color = match tokens {
        [Token::Function(_), ..] => super::parse_function(tokens)?,
        _ => {
            let color = crate::parse::parse_color(tokens)?;
            RgbColor {
                space: RgbSpace::Srgb,
                channels: [color.r, color.g, color.b].map(|channel| f64::from(channel) / 255.0),
                alpha: f64::from(color.a),
            }
        }
    };
    Some((color.convert(RgbSpace::Srgb), percentage))
}
