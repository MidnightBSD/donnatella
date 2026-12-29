//! `oklab()`, `oklch()`, `lab()`, `lch()` and `hwb()`, converted to sRGB.
//! Colors outside the sRGB gamut are clipped when painted.

use super::{RgbColor, RgbSpace, component, hue_in_degrees};
use crate::Token;

pub(super) fn parse(name: &str, args: &[&Token]) -> Option<RgbColor> {
    let (channels, alpha) = match args {
        [a, b, c] => ([*a, *b, *c], 1.0),
        [a, b, c, Token::Delim('/'), alpha] => ([*a, *b, *c], component(alpha, 1.0)?),
        _ => return None,
    };
    let [a, b, c] = channels;
    // a number, or a percentage of `full`
    let value = |token: &Token, full: f64| match token {
        Token::Percentage(value) if value.is_finite() => Some(value / 100.0 * full),
        token => component(token, 1.0),
    };
    let polar = |chroma: f64, hue: f64| {
        let hue = hue.to_radians();
        [chroma * hue.cos(), chroma * hue.sin()]
    };
    let channels = match name {
        "oklab" => from_oklab([value(a, 1.0)?, value(b, 0.4)?, value(c, 0.4)?]),
        "oklch" => {
            let [x, y] = polar(value(b, 0.4)?.max(0.0), hue_in_degrees(c)?);
            from_oklab([value(a, 1.0)?, x, y])
        }
        "lab" => from_lab([value(a, 100.0)?, value(b, 125.0)?, value(c, 125.0)?]),
        "lch" => {
            let [x, y] = polar(value(b, 150.0)?.max(0.0), hue_in_degrees(c)?);
            from_lab([value(a, 100.0)?, x, y])
        }
        _ => {
            let hue = hue_in_degrees(a)?.rem_euclid(360.0) / 60.0;
            let (white, black) = (component(b, 100.0)?, component(c, 100.0)?);
            if white + black >= 1.0 {
                [white / (white + black); 3]
            } else {
                [5.0, 3.0, 1.0].map(|offset| {
                    let k = (offset + hue) % 6.0;
                    let pure = 1.0 - k.min(4.0 - k).clamp(0.0, 1.0);
                    pure * (1.0 - white - black) + white
                })
            }
        }
    };
    Some(RgbColor { space: RgbSpace::Srgb, channels, alpha: alpha.clamp(0.0, 1.0) })
}

pub(super) fn encode(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude <= 0.0031308 {
        value * 12.92
    } else {
        (1.055 * magnitude.powf(1.0 / 2.4) - 0.055).copysign(value)
    }
}

pub(super) fn decode(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude <= 0.04045 {
        value / 12.92
    } else {
        ((magnitude + 0.055) / 1.055).powf(2.4).copysign(value)
    }
}

pub(super) fn from_oklab([l, a, b]: [f64; 3]) -> [f64; 3] {
    let long = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let medium = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let short = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    [
        4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
        -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
        -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701 * short,
    ]
    .map(encode)
}

pub(super) fn to_oklab(srgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = srgb.map(decode);
    let long = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let medium = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let short = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * long + 0.793_617_785 * medium - 0.004_072_046_8 * short,
        1.977_998_495_1 * long - 2.428_592_205 * medium + 0.450_593_709_9 * short,
        0.025_904_037_1 * long + 0.782_771_766_2 * medium - 0.808_675_766 * short,
    ]
}

/// CIE Lab (D50 white) to sRGB, through XYZ adapted to D65.
fn from_lab([l, a, b]: [f64; 3]) -> [f64; 3] {
    const EPSILON: f64 = 216.0 / 24389.0;
    const KAPPA: f64 = 24389.0 / 27.0;
    let y = (l + 16.0) / 116.0;
    let (x, z) = (a / 500.0 + y, y - b / 200.0);
    let inverse = |f: f64| if f.powi(3) > EPSILON { f.powi(3) } else { (116.0 * f - 16.0) / KAPPA };
    let x = inverse(x) * 0.964_295_7;
    let y = if l > KAPPA * EPSILON { y.powi(3) } else { l / KAPPA };
    let z = inverse(z) * 0.825_104_6;
    [
        3.133_856_1 * x - 1.616_866_7 * y - 0.490_614_6 * z,
        -0.978_768_4 * x + 1.916_141_5 * y + 0.033_454 * z,
        0.071_945_3 * x - 0.228_991_4 * y + 1.405_242_7 * z,
    ]
    .map(encode)
}
