use crate::parse::{parse_color, parse_length_raw, Color, Length};
use crate::tokenizer::Token;
use crate::values::{css_wide, top_level_components};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxShadow {
    pub offset_x: Length,
    pub offset_y: Length,
    pub blur: Length,
    pub spread: Length,
    pub color: Option<Color>,
    pub inset: bool,
}

pub fn parse_box_shadows(tokens: &[Token]) -> Option<Vec<BoxShadow>> {
    let components = top_level_components(tokens)?;
    if let [only] = components.as_slice() {
        if matches!(&tokens[only.clone()], [Token::Ident(word)] if word.eq_ignore_ascii_case("none")) {
            return Some(Vec::new());
        }
    }
    let mut shadows = Vec::new();
    for layer in components.split(|part| matches!(&tokens[part.clone()], [Token::Delim(',')])) {
        let mut lengths = [Length::Px(0.0); 4];
        let mut count = 0;
        let mut lengths_ended = false;
        let mut color = None;
        let mut inset = false;
        for part in layer {
            let part = &tokens[part.clone()];
            if matches!(part, [Token::Number(value)] if *value != 0.0) { return None; }
            if let Some(length) = parse_length_raw(part).filter(|l| *l != Length::Auto && !l.has_percent()) {
                if lengths_ended || count == lengths.len() { return None; }
                lengths[count] = length;
                count += 1;
                continue;
            }
            lengths_ended |= count > 0;
            match part {
                [Token::Ident(word)] if word.eq_ignore_ascii_case("inset") && !inset => inset = true,
                [Token::Ident(word)] if word.eq_ignore_ascii_case("currentcolor") && color.is_none() => {
                    color = Some(None);
                }
                _ if color.is_none() => color = Some(Some(parse_color(part)?)),
                _ => return None,
            }
        }
        let [offset_x, offset_y, blur, spread] = lengths;
        if count < 2 || (!matches!(blur, Length::Linear(_) | Length::Math(_)) && blur.to_px(1.0, 1.0, None) < 0.0) {
            return None;
        }
        shadows.push(BoxShadow { offset_x, offset_y, blur, spread, color: color.flatten(), inset });
    }
    Some(shadows)
}

pub(crate) fn valid_box_shadow(tokens: &[Token]) -> bool {
    if matches!(tokens, [Token::Ident(word)] if css_wide(&word.to_ascii_lowercase())) {
        return true;
    }
    // Validate viewport units before the cascade has a viewport to resolve
    // them against. The original declaration still carries its own units.
    let mut normalized = None;
    for (index, token) in tokens.iter().enumerate() {
        if let Token::Dimension(amount, unit) = token {
            if let Some(value) = crate::parse::viewport_length(*amount, unit, Some(100.0), Some(100.0)) {
                normalized.get_or_insert_with(|| tokens.to_vec())[index] = Token::Dimension(value, "px".into());
            }
        }
    }
    parse_box_shadows(normalized.as_deref().unwrap_or(tokens)).is_some()
}
