//! Typed value parsing: lengths, colors, font specs — from token runs
//! produced by [`crate::parser`] into values usable by layout and paint.

use crate::values::tokens_to_string;
use crate::colors;
use crate::tokenizer::Token;

/// A preferred ratio, optionally superseded by the replaced object's intrinsic ratio.
#[derive(Clone, Copy, Debug)]
pub struct AspectRatio {
    pub auto: bool,
    ratio: Option<(f64, f64)>,
}

impl AspectRatio {
    pub fn height_over_width(self) -> Option<f64> {
        let (width, height) = self.ratio?;
        let ratio = height / width;
        (ratio.is_finite() && ratio > 0.0).then_some(ratio)
    }
}

impl std::fmt::Display for AspectRatio {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.auto, self.ratio) {
            (true, Some((width, height))) => write!(formatter, "auto {width} / {height}"),
            (false, Some((width, height))) => write!(formatter, "{width} / {height}"),
            (_, None) => formatter.write_str("auto"),
        }
    }
}

pub fn parse_aspect_ratio(tokens: &[Token]) -> Option<AspectRatio> {
    let tokens: Vec<_> = tokens.iter().filter(|token| **token != Token::WhiteSpace).collect();
    let auto_token = |token: &&Token| matches!(token, Token::Ident(word) if word.eq_ignore_ascii_case("auto"));
    let (auto, ratio) = if tokens.first().is_some_and(auto_token) {
        (true, &tokens[1..])
    } else if tokens.last().is_some_and(auto_token) {
        (true, &tokens[..tokens.len() - 1])
    } else {
        (false, tokens.as_slice())
    };
    let valid = |number: f64| number.is_finite() && number >= 0.0;
    let ratio = match ratio {
        [] if auto => None,
        [Token::Number(width)] if valid(*width) => Some((*width, 1.0)),
        [Token::Number(width), Token::Delim('/'), Token::Number(height)] if valid(*width) && valid(*height) => {
            Some((*width, *height))
        }
        _ => return None,
    };
    Some(AspectRatio { auto, ratio })
}

pub(crate) fn viewport_length(
    value: f64, unit: &str, width: Option<f64>, height: Option<f64>,
) -> Option<f64> {
    // Desktop chrome leaves a single viewport size for the page, so the
    // small, large, and dynamic variants share the same physical dimensions.
    let base = match unit.to_ascii_lowercase().as_str() {
        "vw" | "svw" | "lvw" | "dvw" => width?,
        "vh" | "svh" | "lvh" | "dvh" => height?,
        "vmin" | "svmin" | "lvmin" | "dvmin" => width?.min(height?),
        "vmax" | "svmax" | "lvmax" | "dvmax" => width?.max(height?),
        _ => return None,
    };
    let pixels = value / 100.0 * base;
    pixels.is_finite().then_some(pixels)
}

/// Parse a finite CSS zoom factor within the range supported by layout.
pub fn parse_zoom(tokens: &[Token]) -> Option<f64> {
    let factor = match tokens {
        [Token::Number(value)] => *value,
        [Token::Percentage(value)] => value / 100.0,
        [Token::Ident(value)] if value.eq_ignore_ascii_case("normal") => 1.0,
        _ => return None,
    };
    if !factor.is_finite() || factor < 0.0 {
        return None;
    }
    // A zero value means normal zoom. Keep the used lengths and subsequent
    // embedding transforms in the range that the renderer can represent.
    Some(if factor == 0.0 { 1.0 } else { factor.clamp(0.0001, 10000.0) })
}

/// A CSS length with its unit; `Percent` is resolved by the caller against
/// the relevant base (containing block width for width/margins, font size
/// for line-height, etc.).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Px(f64),
    Em(f64),
    Rem(f64),
    Ex(f64),
    Pt(f64),
    Pc(f64),
    In(f64),
    Cm(f64),
    Mm(f64),
    Percent(f64),
    /// `auto` / `0` without unit
    Auto,
    /// A `calc()` with more than one unit.
    Linear(crate::math::Linear),
    /// A `min()`, `max()` or `clamp()` that depends on layout.
    Math(&'static crate::math::Math),
}

pub fn parse_gap_component(tokens: &[Token]) -> Option<Length> {
    if matches!(tokens, [Token::Ident(keyword)] if keyword.eq_ignore_ascii_case("normal")) {
        return Some(Length::Px(0.0));
    }
    let length = parse_length_raw(tokens)?;
    (length != Length::Auto && length.to_px(1.0, 1.0, Some(100.0)) >= 0.0).then_some(length)
}

impl Length {
    /// Resolve to pixels. `em_base` is the element font size, `rem_base` the
    /// root font size, `percent_base` the base for percentages (None →
    /// percentage unresolvable → 0).
    pub fn to_px(&self, em_base: f64, rem_base: f64, percent_base: Option<f64>) -> f64 {
        match *self {
            Length::Px(v) => v,
            Length::Em(v) => v * em_base,
            Length::Rem(v) => v * rem_base,
            Length::Ex(v) => v * em_base * 0.5,
            Length::Pt(v) => v * 96.0 / 72.0,
            Length::Pc(v) => v * 16.0,
            Length::In(v) => v * 96.0,
            Length::Cm(v) => v * 96.0 / 2.54,
            Length::Mm(v) => v * 96.0 / 25.4,
            Length::Percent(v) => percent_base.unwrap_or(0.0) * v / 100.0,
            Length::Auto => 0.0,
            Length::Linear(linear) => linear.to_px(em_base, rem_base, percent_base.unwrap_or(0.0)),
            Length::Math(math) => math.to_px(em_base, rem_base, percent_base.unwrap_or(0.0)),
        }
    }

    /// Whether the length depends on a percentage base.
    pub fn has_percent(&self) -> bool {
        match self {
            Length::Percent(_) => true,
            Length::Linear(linear) => linear.percent != 0.0,
            Length::Math(math) => math.has_percent(),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f64, // 0..=1
}

impl Color {
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 1.0 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 1.0 };
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0.0 };
}

/// Parse a single length from a token run (e.g. `12px`, `1.5em`, `50%`,
/// `auto`, `0`).
pub fn parse_length(tokens: &[Token], em_base: f64, rem_base: f64, percent_base: Option<f64>) -> Option<f64> {
    let l = parse_length_raw(tokens)?;
    Some(l.to_px(em_base, rem_base, percent_base))
}

pub fn parse_length_raw(tokens: &[Token]) -> Option<Length> {
    match tokens {
        [Token::Number(0.0)] => Some(Length::Px(0.0)),
        [Token::Number(n)] => Some(Length::Px(*n)),
        [Token::Percentage(p)] => Some(Length::Percent(*p)),
        [Token::Dimension(v, unit)] => Some(match unit.to_ascii_lowercase().as_str() {
            "px" => Length::Px(*v),
            "em" => Length::Em(*v),
            "rem" => Length::Rem(*v),
            "ex" => Length::Ex(*v),
            "pt" => Length::Pt(*v),
            "pc" => Length::Pc(*v),
            "in" => Length::In(*v),
            "cm" => Length::Cm(*v),
            "mm" => Length::Mm(*v),
            _ => return None,
        }),
        [Token::Ident(id)] if id.eq_ignore_ascii_case("auto") => Some(Length::Auto),
        [Token::Function(name), .., Token::Delim(')')] if crate::math::is_math_function(name) => crate::math::parse(tokens),
        _ => None,
    }
}

pub fn accepts_inline_fit_content_limit(property: &str) -> bool {
    matches!(property, "width" | "min-width" | "max-width" | "inline-size" | "min-inline-size" | "max-inline-size")
}

/// Parse the nonnegative length-percentage inside a fit-content sizing function.
pub fn parse_fit_content_limit(tokens: &[Token]) -> Option<Length> {
    let [Token::Function(name), argument @ .., Token::Delim(')')] = tokens else {
        return None;
    };
    if !name.eq_ignore_ascii_case("fit-content") {
        return None;
    }
    let first = argument.iter().position(|token| *token != Token::WhiteSpace)?;
    let last = argument.iter().rposition(|token| *token != Token::WhiteSpace)?;
    let argument = &argument[first..=last];
    if matches!(argument, [Token::Number(number)] if *number != 0.0)
        || matches!(argument, [Token::Dimension(number, _) | Token::Percentage(number)] if *number < 0.0)
    {
        return None;
    }
    parse_length_raw(argument).filter(|length| *length != Length::Auto)
}

/// Validate a fit-content sizing expression before viewport units resolve.
pub fn valid_fit_content_limit(tokens: &[Token]) -> bool {
    if crate::inset::pending(tokens) || parse_fit_content_limit(tokens).is_some() {
        return true;
    }
    let normalized: Vec<_> = tokens.iter().map(|token| match token {
        Token::Dimension(value, unit)
            if viewport_length(*value, unit, Some(100.0), Some(100.0)).is_some() =>
                Token::Dimension(*value, "px".into()),
        token => token.clone(),
    }).collect();
    parse_fit_content_limit(&normalized).is_some()
}

/// Parse a CSS color for sRGB painting, including functional and system colors.
pub fn parse_color(tokens: &[Token]) -> Option<Color> {
    match tokens {
        [Token::Hash(h)] => parse_hex_color(h),
        [Token::Ident(id)] => {
            let l = id.to_ascii_lowercase();
            if l == "transparent" {
                return Some(Color::TRANSPARENT);
            }
            if l == "currentcolor" {
                return None; // caller resolves against `color`
            }
            colors::system_color(&l).or_else(|| colors::NAMED_COLORS
                .binary_search_by(|(n, _, _, _)| (*n).cmp(l.as_str()))
                .ok()
                .map(|i| {
                    let (_, r, g, b) = colors::NAMED_COLORS[i];
                    Color { r, g, b, a: 1.0 }
                }))
        }
        [Token::Function(_), ..] => crate::color_space::parse_function(tokens).map(|color| color.paint_color()),
        _ => None,
    }
}

/// Serialize a resolved relative RGB color without rounding its components to bytes.
pub fn computed_relative_rgb(tokens: &[Token]) -> Option<String> {
    use crate::color_space::{parse_function, relative_rgb_tokens, serialize_function};
    if !relative_rgb_tokens(tokens) {
        return None;
    }
    let color = parse_function(tokens)?;
    Some(serialize_function("srgb", color.channels, color.alpha))
}

fn parse_hex_color(h: &str) -> Option<Color> {
    if !h.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let v = h;
    let hex = |c: char| c.to_digit(16).map(|d| d as u8);
    match v.len() {
        3 => {
            let r = hex(v.chars().nth(0)?)?;
            let g = hex(v.chars().nth(1)?)?;
            let b = hex(v.chars().nth(2)?)?;
            Some(Color { r: r * 17, g: g * 17, b: b * 17, a: 1.0 })
        }
        4 => {
            let r = hex(v.chars().nth(0)?)?;
            let g = hex(v.chars().nth(1)?)?;
            let b = hex(v.chars().nth(2)?)?;
            let a = hex(v.chars().nth(3)?)?;
            Some(Color { r: r * 17, g: g * 17, b: b * 17, a: a as f64 / 255.0 })
        }
        6 => {
            let r = u8::from_str_radix(&v[0..2], 16).ok()?;
            let g = u8::from_str_radix(&v[2..4], 16).ok()?;
            let b = u8::from_str_radix(&v[4..6], 16).ok()?;
            Some(Color { r, g, b, a: 1.0 })
        }
        8 => {
            let r = u8::from_str_radix(&v[0..2], 16).ok()?;
            let g = u8::from_str_radix(&v[2..4], 16).ok()?;
            let b = u8::from_str_radix(&v[4..6], 16).ok()?;
            let a = u8::from_str_radix(&v[6..8], 16).ok()?;
            Some(Color { r, g, b, a: a as f64 / 255.0 })
        }
        _ => None,
    }
}

/// Split a shorthand (margin/padding/border-width) into 1-4 raw token runs.
pub fn split_shorthand(tokens: &[Token]) -> Vec<Vec<Token>> {
    // Split on whitespace outside functions, and after a function that is
    // directly followed by another value: `calc(1px + 2px)3px`.
    let mut parts: Vec<Vec<Token>> = Vec::new();
    let mut cur: Vec<Token> = Vec::new();
    let mut depth = 0usize;
    for t in tokens {
        if depth == 0 && matches!(cur.last(), Some(Token::Delim(')'))) && !matches!(t, Token::Delim(_) | Token::WhiteSpace) {
            parts.push(std::mem::take(&mut cur));
        }
        match t {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.saturating_sub(1),
            _ => {}
        }
        match t {
            Token::WhiteSpace if depth == 0 => {
                if !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                }
            }
            t => cur.push(t.clone()),
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

/// Expand 1-4 values to [top, right, bottom, left] per CSS shorthand rules.
pub fn expand_box<T: Clone>(v: &[T]) -> [T; 4] {
    match v.len() {
        1 => [v[0].clone(), v[0].clone(), v[0].clone(), v[0].clone()],
        2 => [v[0].clone(), v[1].clone(), v[0].clone(), v[1].clone()],
        3 => [v[0].clone(), v[1].clone(), v[2].clone(), v[1].clone()],
        _ => [v[0].clone(), v[1].clone(), v[2].clone(), v[3].clone()],
    }
}

/// Font specification for text measurement/painting.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub size_px: f64,
    pub weight: u16, // 100..=900
    pub italic: bool,
}

impl Default for FontSpec {
    fn default() -> Self {
        FontSpec {
            family: "sans-serif".into(),
            size_px: 16.0,
            weight: 400,
            italic: false,
        }
    }
}

/// Normalize a `font-family` value into a comma-separated family list with
/// quotes stripped: `"Macondo", cursive` -> `Macondo, cursive`.
pub fn normalize_family_list(s: &str) -> String {
    s.split(',')
        .map(|f| f.trim().trim_matches('"').trim_matches('\''))
        // collapse runs of white space within a name
        .map(|f| f.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|f| !f.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The parts of a `font` shorthand value.
pub struct FontShorthand {
    pub italic: bool,
    pub small_caps: bool,
    pub weight: u16,
    pub size: crate::tokenizer::Token,
    pub line_height: Option<crate::tokenizer::Token>,
    /// The family list as written, with its quoting intact.
    pub family: Vec<crate::tokenizer::Token>,
}

/// Pixel size of a `font-size` keyword, relative to the parent's size.
pub(crate) fn font_size_keyword(value: &str, parent_px: f64) -> Option<f64> {
    Some(match value.to_ascii_lowercase().as_str() {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => parent_px * 0.85,
        "larger" => parent_px * 1.2,
        _ => return None,
    })
}

/// Split `[style] [variant] [weight] size[/line-height] family`.
pub fn parse_font_shorthand(value: &str) -> Option<FontShorthand> {
    use crate::tokenizer::{Token, Tokenizer};
    // Tokenize once: `25px/1 Ahem` is Dimension Delim('/') Number Ident, so
    // splitting on whitespace cannot see the size.
    let tokens: Vec<Token> = Tokenizer::tokenize(value)
        .into_iter()
        .filter(|token| !matches!(token, Token::WhiteSpace | Token::Eof))
        .collect();
    let pos = tokens.iter().position(|token| match token {
        Token::Dimension(..) | Token::Percentage(_) => true,
        Token::Ident(ident) => font_size_keyword(ident, 16.0).is_some(),
        _ => false,
    })?;
    let mut italic = false;
    let mut small_caps = false;
    let mut weight = 400;
    for token in &tokens[..pos] {
        match token {
            Token::Ident(ident) => match ident.to_ascii_lowercase().as_str() {
                "italic" | "oblique" => italic = true,
                "small-caps" => small_caps = true,
                "bold" | "bolder" => weight = 700,
                "lighter" => weight = 300,
                _ => {}
            },
            Token::Number(number) => weight = *number as u16,
            _ => {}
        }
    }
    let mut family = pos + 1;
    let line_height = if matches!(tokens.get(family), Some(Token::Delim('/'))) {
        let height = match tokens.get(family + 1)? {
            token @ Token::Ident(keyword) if keyword.eq_ignore_ascii_case("normal") => token,
            token @ (Token::Number(value) | Token::Percentage(value) | Token::Dimension(value, _))
                if *value >= 0.0 => token,
            _ => return None,
        };
        family += 2;
        Some(height.clone())
    } else {
        None
    };
    Some(FontShorthand {
        italic,
        small_caps,
        weight,
        size: tokens[pos].clone(),
        line_height,
        family: tokens.get(family..).filter(|family| !family.is_empty())?.to_vec(),
    })
}

/// Extract a font spec from computed-style properties.
pub fn font_from_props<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> FontSpec {
    let mut f = FontSpec::default();
    if let Some(short) = get("font").and_then(parse_font_shorthand) {
        f.italic = short.italic;
        f.weight = short.weight;
        let px = match &short.size {
            crate::tokenizer::Token::Ident(keyword) => font_size_keyword(keyword, f.size_px),
            size => parse_length(std::slice::from_ref(size), f.size_px, 16.0, Some(f.size_px)),
        };
        if let Some(px) = px {
            f.size_px = px;
        }
        let family = normalize_family_list(&tokens_to_string(&short.family));
        if !family.is_empty() {
            f.family = family;
        }
    }
    // longhands still win if also present
    if let Some(fam) = get("font-family") {
        // keep the whole comma-separated list (pango resolves fallbacks)
        let fam = normalize_family_list(fam);
        if !fam.is_empty() {
            f.family = fam;
        }
    }
    if let Some(size) = get("font-size") {
        let tokens = crate::tokenizer::Tokenizer::tokenize(size);
        f.size_px = font_size_keyword(size, f.size_px)
            .or_else(|| parse_length(&tokens, f.size_px, 16.0, Some(f.size_px)))
            .unwrap_or(f.size_px);
    }
    if let Some(w) = get("font-weight") {
        f.weight = match w.to_ascii_lowercase().as_str() {
            "bold" => 700,
            "bolder" => 700,
            "lighter" => 300,
            "normal" => 400,
            n => n.parse().unwrap_or(400),
        };
    }
    if let Some(s) = get("font-style") {
        f.italic = s.eq_ignore_ascii_case("italic") || s.eq_ignore_ascii_case("oblique");
    }
    f
}
