/// Parse the signed decimal prefix of an HTML attribute as a 32-bit integer.
pub fn parse_html_integer(value: &str) -> Option<i32> {
    let value = value.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let sign = usize::from(value.starts_with(['+', '-']));
    let digits = value[sign..].bytes().take_while(u8::is_ascii_digit).count();
    value[..sign + digits].parse().ok()
}

/// Parse the numeric prefix used by HTML's floating-point microsyntax.
pub(crate) fn parse_float(input: &str) -> Option<f64> {
    let input = input.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let bytes = input.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer_start = end;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let has_integer = end != integer_start;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let fraction_start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if !has_integer && end == fraction_start {
            return None;
        }
    } else if !has_integer {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exponent = end + 1;
        exponent += usize::from(matches!(bytes.get(exponent), Some(b'+' | b'-')));
        let exponent_start = exponent;
        while bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
            exponent += 1;
        }
        if exponent != exponent_start {
            end = exponent;
        }
    }
    input[..end]
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn coordinate_tokens(value: &str) -> impl Iterator<Item = &str> {
    value.split(['\t', '\n', '\x0C', '\r', ' ', ',', ';']).filter(|token| !token.is_empty())
}

fn coordinate_number(token: &str) -> f64 {
    let number = token.trim_start_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-');
    parse_float(number).unwrap_or(0.0)
}

/// Parse an HTML list of floating-point numbers, as used by image-map areas.
pub fn parse_html_float_list(value: &str) -> impl Iterator<Item = f64> + '_ {
    coordinate_tokens(value).map(coordinate_number)
}

pub enum ImageMapLength {
    Pixels(f64),
    Percent(f64),
}

/// Retain percentage units in legacy image-map coordinates. Keep the usual
/// pixel recovery for all other tokens.
pub fn parse_legacy_image_map_lengths(value: &str) -> impl Iterator<Item = ImageMapLength> + '_ {
    coordinate_tokens(value).map(|token| {
        let percent = token.strip_suffix('%').and_then(|number| number.parse::<f64>().ok())
            .filter(|number| number.is_finite());
        percent.map_or_else(|| ImageMapLength::Pixels(coordinate_number(token)), ImageMapLength::Percent)
    })
}
