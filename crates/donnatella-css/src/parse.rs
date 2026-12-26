//! Typed value parsing: lengths, colors, font specs — from token runs
//! produced by [`crate::parser`] into values usable by layout and paint.

use crate::colors;
use crate::tokenizer::Token;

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
        _ => None,
    }
}

/// Parse a color value: `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`,
/// `rgb()`/`rgba()`, or a named color. `currentcolor`/`transparent` handled.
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
            colors::NAMED_COLORS
                .binary_search_by(|(n, _, _, _)| (*n).cmp(l.as_str()))
                .ok()
                .map(|i| {
                    let (_, r, g, b) = colors::NAMED_COLORS[i];
                    Color { r, g, b, a: 1.0 }
                })
        }
        [Token::Function(f), rest @ .., Token::Delim(')')] if f.eq_ignore_ascii_case("rgb") || f.eq_ignore_ascii_case("rgba") => {
            let args = split_args(rest);
            let parse_component = |t: &[Token]| -> Option<f64> {
                match t {
                    [Token::Number(n)] => Some(*n),
                    [Token::Percentage(p)] => Some(p * 255.0 / 100.0),
                    _ => None,
                }
            };
            let alpha = if f.eq_ignore_ascii_case("rgba") {
                args.get(3)
                    .and_then(|t| match &t[..] {
                        [Token::Number(n)] => Some(*n),
                        [Token::Percentage(p)] => Some(p / 100.0),
                        _ => None,
                    })
                    .unwrap_or(1.0)
            } else {
                1.0
            };
            let r = parse_component(args.get(0)?)?;
            let g = parse_component(args.get(1)?)?;
            let b = parse_component(args.get(2)?)?;
            Some(Color {
                r: r.clamp(0.0, 255.0) as u8,
                g: g.clamp(0.0, 255.0) as u8,
                b: b.clamp(0.0, 255.0) as u8,
                a: alpha.clamp(0.0, 1.0),
            })
        }
        _ => None,
    }
}

fn parse_hex_color(h: &str) -> Option<Color> {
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

fn split_args(tokens: &[Token]) -> Vec<Vec<Token>> {
    let mut args = Vec::new();
    let mut cur = Vec::new();
    for t in tokens {
        match t {
            Token::Delim(',') => {
                args.push(std::mem::take(&mut cur));
            }
            Token::WhiteSpace => {}
            t => cur.push(t.clone()),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

/// Split a shorthand (margin/padding/border-width) into 1-4 raw token runs.
pub fn split_shorthand(tokens: &[Token]) -> Vec<Vec<Token>> {
    // split on whitespace runs
    let mut parts: Vec<Vec<Token>> = Vec::new();
    let mut cur = Vec::new();
    for t in tokens {
        match t {
            Token::WhiteSpace => {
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
        .map(|f| f.trim().trim_matches('"').trim_matches('\'').trim())
        .filter(|f| !f.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Extract a font spec from computed-style properties.
pub fn font_from_props<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> FontSpec {
    let mut f = FontSpec::default();
    // `font` shorthand: [style] [variant] [weight] size[/line-height] family
    if let Some(short) = get("font") {
        let t = short.trim();
        if !t.is_empty() && !t.eq_ignore_ascii_case("inherit") && !t.eq_ignore_ascii_case("initial") {
            // tokenize once: `25px/1 Ahem` is Dimension(25,px) Delim('/')
            // Number(1) Ident(Ahem) — whitespace splitting can't see the size
            let toks: Vec<crate::tokenizer::Token> = crate::tokenizer::Tokenizer::tokenize(t)
                .into_iter()
                .filter(|tk| !matches!(tk, crate::tokenizer::Token::WhiteSpace))
                .collect();
            let size_kw = |s: &str| matches!(
                s.to_ascii_lowercase().as_str(),
                "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large" | "smaller" | "larger"
            );
            let is_size_tok = |tk: &crate::tokenizer::Token| match tk {
                crate::tokenizer::Token::Dimension(..) | crate::tokenizer::Token::Percentage(_) => true,
                crate::tokenizer::Token::Ident(s) => size_kw(s),
                _ => false,
            };
            if let Some(pos) = toks.iter().position(is_size_tok) {
                for tk in &toks[..pos] {
                    if let crate::tokenizer::Token::Ident(s) = tk {
                        match s.to_ascii_lowercase().as_str() {
                            "italic" | "oblique" => f.italic = true,
                            "bold" | "bolder" => f.weight = 700,
                            "lighter" => f.weight = 300,
                            "normal" => {}
                            n => {
                                if let Ok(n) = n.parse::<u16>() {
                                    f.weight = n;
                                }
                            }
                        }
                    }
                }
                // size, optionally followed by Delim('/') + line-height
                let mut idx = pos + 1;
                if idx + 1 < toks.len() && matches!(toks[idx], crate::tokenizer::Token::Delim('/')) {
                    idx += 2; // skip '/' and the line-height value
                }
                match &toks[pos] {
                    crate::tokenizer::Token::Ident(kw) => {
                        f.size_px = match kw.to_ascii_lowercase().as_str() {
                            "xx-small" => 9.0, "x-small" => 10.0, "small" => 13.0, "medium" => 16.0,
                            "large" => 18.0, "x-large" => 24.0, "xx-large" => 32.0,
                            "smaller" => f.size_px * 0.85, "larger" => f.size_px * 1.2,
                            _ => f.size_px,
                        };
                    }
                    _ => {
                        if let Some(px) = parse_length(&[toks[pos].clone()], f.size_px, 16.0, None) {
                            f.size_px = px;
                        }
                    }
                }
                // family = remaining tokens as text
                let fam_raw: Vec<String> = toks[idx..]
                    .iter()
                    .map(|tk| match tk {
                        crate::tokenizer::Token::Ident(s) => s.clone(),
                        crate::tokenizer::Token::Str(s) => format!("\"{}\"", s),
                        crate::tokenizer::Token::Delim(c) => c.to_string(),
                        other => format!("{:?}", other),
                    })
                    .collect();
                let fam = normalize_family_list(&fam_raw.join(" "));
                if !fam.is_empty() {
                    f.family = fam;
                }
            }
            // longhands still win if also present
        }
    }
    if let Some(fam) = get("font-family") {
        // keep the whole comma-separated list (pango resolves fallbacks)
        let fam = normalize_family_list(fam);
        if !fam.is_empty() {
            f.family = fam;
        }
    }
    if let Some(size) = get("font-size") {
        // keywords
        let px = match size.to_ascii_lowercase().as_str() {
            "xx-small" => 9.0, "x-small" => 10.0, "small" => 13.0, "medium" => 16.0,
            "large" => 18.0, "x-large" => 24.0, "xx-large" => 32.0,
            "smaller" => f.size_px * 0.85, "larger" => f.size_px * 1.2,
            other => {
                let toks = crate::tokenizer::Tokenizer::tokenize(other);
                parse_length(&toks, f.size_px, 16.0, None).unwrap_or(f.size_px)
            }
        };
        f.size_px = px;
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
