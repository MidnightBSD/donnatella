//! RGB color spaces used by CSS colors and HTML color wells.

use crate::{Color, Token};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RgbSpace {
    Srgb,
    DisplayP3,
}

#[derive(Clone, Copy)]
pub(crate) struct RgbColor {
    pub space: RgbSpace,
    pub channels: [f64; 3],
    pub alpha: f64,
}

type Matrix = [[f64; 3]; 3];

// Both spaces use a D65 white point. The matrices are from CSS Color 4.
const SRGB_TO_XYZ: Matrix = [
    [506752.0 / 1228815.0, 87881.0 / 245763.0, 12673.0 / 70218.0],
    [87098.0 / 409605.0, 175762.0 / 245763.0, 12673.0 / 175545.0],
    [7918.0 / 409605.0, 87881.0 / 737289.0, 1001167.0 / 1053270.0],
];
const XYZ_TO_SRGB: Matrix = [
    [12831.0 / 3959.0, -329.0 / 214.0, -1974.0 / 3959.0],
    [
        -851781.0 / 878810.0,
        1648619.0 / 878810.0,
        36519.0 / 878810.0,
    ],
    [705.0 / 12673.0, -2585.0 / 12673.0, 705.0 / 667.0],
];
const P3_TO_XYZ: Matrix = [
    [
        608311.0 / 1250200.0,
        189793.0 / 714400.0,
        198249.0 / 1000160.0,
    ],
    [
        35783.0 / 156275.0,
        247089.0 / 357200.0,
        198249.0 / 2500400.0,
    ],
    [0.0, 32229.0 / 714400.0, 5220557.0 / 5000800.0],
];
const XYZ_TO_P3: Matrix = [
    [
        446124.0 / 178915.0,
        -333277.0 / 357830.0,
        -72051.0 / 178915.0,
    ],
    [-14852.0 / 17905.0, 63121.0 / 35810.0, 423.0 / 17905.0],
    [11844.0 / 330415.0, -50337.0 / 660830.0, 316169.0 / 330415.0],
];

impl RgbColor {
    pub fn srgb(color: Color) -> Self {
        Self {
            space: RgbSpace::Srgb,
            channels: [color.r, color.g, color.b].map(|channel| f64::from(channel) / 255.0),
            alpha: color.a,
        }
    }

    pub fn convert(self, space: RgbSpace) -> Self {
        if self.space == space {
            return self;
        }
        let decode = |value: f64| {
            let magnitude = value.abs();
            if magnitude <= 0.04045 {
                value / 12.92
            } else {
                ((magnitude + 0.055) / 1.055).powf(2.4).copysign(value)
            }
        };
        let encode = |value: f64| {
            let magnitude = value.abs();
            if magnitude <= 0.0031308 {
                value * 12.92
            } else {
                (1.055 * magnitude.powf(1.0 / 2.4) - 0.055).copysign(value)
            }
        };
        let (from, to) = match self.space {
            RgbSpace::Srgb => (SRGB_TO_XYZ, XYZ_TO_P3),
            RgbSpace::DisplayP3 => (P3_TO_XYZ, XYZ_TO_SRGB),
        };
        let multiply = |matrix: Matrix, vector: [f64; 3]| {
            matrix.map(|row| row.into_iter().zip(vector).map(|(a, b)| a * b).sum())
        };
        let xyz = multiply(from, self.channels.map(decode));
        let channels = multiply(to, xyz).map(encode);
        Self {
            space,
            channels,
            alpha: self.alpha,
        }
    }

    pub fn paint_color(self) -> Color {
        let srgb = self.convert(RgbSpace::Srgb);
        let [r, g, b] = srgb.channels.map(to_byte);
        Color {
            r,
            g,
            b,
            a: srgb.alpha,
        }
    }
}

mod mix;
mod perceptual;

pub(crate) fn to_byte(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub(crate) fn parse_function(tokens: &[Token]) -> Option<RgbColor> {
    let [Token::Function(name), args @ .., Token::Delim(')')] = tokens else {
        return None;
    };
    let args: Vec<_> = args
        .iter()
        .filter(|token| **token != Token::WhiteSpace)
        .collect();
    let name = name.to_ascii_lowercase();
    if name == "color-mix" {
        return mix::parse(&tokens[1..tokens.len() - 1]);
    }
    if matches!(name.as_str(), "rgb" | "rgba")
        && matches!(args.first(), Some(Token::Ident(keyword)) if keyword.eq_ignore_ascii_case("from"))
    {
        return relative_rgb(&args[1..]);
    }
    absolute_function(&name, &args)
}

fn absolute_function(name: &str, args: &[&Token]) -> Option<RgbColor> {
    if matches!(name, "oklab" | "oklch" | "lab" | "lch" | "hwb") {
        return perceptual::parse(name, args);
    }
    let (space, args) = if name == "color" {
        let (Token::Ident(profile), args) = args.split_first()? else {
            return None;
        };
        let space = if profile.eq_ignore_ascii_case("srgb") {
            RgbSpace::Srgb
        } else if profile.eq_ignore_ascii_case("display-p3") {
            RgbSpace::DisplayP3
        } else {
            return None;
        };
        (space, args)
    } else {
        (RgbSpace::Srgb, args)
    };
    let ([a, b, c], alpha) = match args {
        [a, b, c] => ([*a, *b, *c], 1.0),
        [a, b, c, Token::Delim('/'), alpha] => ([*a, *b, *c], component(alpha, 1.0)?),
        [a, Token::Delim(','), b, Token::Delim(','), c] if name != "color" => ([*a, *b, *c], 1.0),
        [a, Token::Delim(','), b, Token::Delim(','), c, Token::Delim(','), alpha]
            if name != "color" =>
        {
            ([*a, *b, *c], component(alpha, 1.0)?)
        }
        _ => return None,
    };
    let channels = match name {
        "color" => [component(a, 1.0)?, component(b, 1.0)?, component(c, 1.0)?],
        "rgb" | "rgba" => [
            component(a, 255.0)?,
            component(b, 255.0)?,
            component(c, 255.0)?,
        ]
        .map(|value| value.clamp(0.0, 1.0)),
        "hsl" | "hsla" => {
            let hue = hue_in_degrees(a)?.rem_euclid(360.0) / 30.0;
            let saturation = component(b, 100.0)?.clamp(0.0, 1.0);
            let lightness = component(c, 100.0)?.clamp(0.0, 1.0);
            let chroma = saturation * lightness.min(1.0 - lightness);
            [0.0, 8.0, 4.0].map(|offset| {
                let k = (offset + hue) % 12.0;
                lightness - chroma * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
            })
        }
        _ => return None,
    };
    Some(RgbColor {
        space,
        channels,
        alpha: alpha.clamp(0.0, 1.0),
    })
}

pub(crate) fn relative_rgb_tokens(tokens: &[Token]) -> bool {
    let [Token::Function(name), args @ .., Token::Delim(')')] = tokens else {
        return false;
    };
    (name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba"))
        && matches!(args.iter().find(|token| **token != Token::WhiteSpace),
            Some(Token::Ident(keyword)) if keyword.eq_ignore_ascii_case("from"))
}

fn relative_rgb(args: &[&Token]) -> Option<RgbColor> {
    let (origin, channels) = match args.split_first()? {
        (Token::Function(name), tokens) => {
            let mut depth = 1;
            let end = tokens.iter().position(|token| {
                match token {
                    Token::Function(_) | Token::Delim('(') => depth += 1,
                    Token::Delim(')') => depth -= 1,
                    _ => {}
                }
                depth == 0
            })?;
            (
                absolute_function(&name.to_ascii_lowercase(), &tokens[..end])?,
                &tokens[end + 1..],
            )
        }
        (token, tokens) => (
            RgbColor::srgb(crate::parse_color(std::slice::from_ref(*token))?),
            tokens,
        ),
    };
    let origin = origin.convert(RgbSpace::Srgb);
    let channel = |token: &Token, scale| match token {
        Token::Ident(name) if name.eq_ignore_ascii_case("r") => {
            Some(origin.channels[0] * 255.0 / scale)
        }
        Token::Ident(name) if name.eq_ignore_ascii_case("g") => {
            Some(origin.channels[1] * 255.0 / scale)
        }
        Token::Ident(name) if name.eq_ignore_ascii_case("b") => {
            Some(origin.channels[2] * 255.0 / scale)
        }
        Token::Ident(name) if name.eq_ignore_ascii_case("alpha") => Some(origin.alpha / scale),
        _ => component(token, scale),
    };
    let ([r, g, b], alpha) = match channels {
        [r, g, b] => ([*r, *g, *b], origin.alpha),
        [r, g, b, Token::Delim('/'), alpha] => ([*r, *g, *b], channel(alpha, 1.0)?),
        _ => return None,
    };
    let channels = [channel(r, 255.0)?, channel(g, 255.0)?, channel(b, 255.0)?];
    Some(RgbColor {
        space: RgbSpace::Srgb,
        channels,
        alpha: alpha.clamp(0.0, 1.0),
    })
}

pub(crate) fn serialize_function(space: &str, channels: [f64; 3], alpha: f64) -> String {
    let fraction = |value: f64| {
        if value.abs() < 0.000_000_5 {
            "0".into()
        } else {
            format!("{value:.6}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        }
    };
    let [r, g, b] = channels.map(fraction);
    if alpha < 1.0 {
        format!("color({space} {r} {g} {b} / {})", fraction(alpha))
    } else {
        format!("color({space} {r} {g} {b})")
    }
}

fn component(token: &Token, scale: f64) -> Option<f64> {
    match token {
        Token::Number(value) if value.is_finite() => Some(value / scale),
        Token::Percentage(value) if value.is_finite() => Some(value / 100.0),
        Token::Ident(name) if name.eq_ignore_ascii_case("none") => Some(0.0),
        _ => None,
    }
}

fn hue_in_degrees(token: &Token) -> Option<f64> {
    let degrees = match token {
        Token::Dimension(value, unit) => match unit.to_ascii_lowercase().as_str() {
            "deg" => *value,
            "grad" => value * 0.9,
            "rad" => value.to_degrees(),
            "turn" => value * 360.0,
            _ => return None,
        },
        Token::Number(value) => *value,
        Token::Ident(name) if name.eq_ignore_ascii_case("none") => 0.0,
        _ => return None,
    };
    degrees.is_finite().then_some(degrees)
}
