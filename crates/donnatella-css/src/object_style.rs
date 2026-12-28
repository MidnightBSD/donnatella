use crate::{Length, Token, parse_length_raw, split_shorthand};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
    CoverScaleDown,
}

impl ObjectFit {
    pub fn parse(value: &str) -> Option<Self> {
        let mut words = value.split_ascii_whitespace();
        let first = words.next()?.to_ascii_lowercase();
        let second = words.next().map(str::to_ascii_lowercase);
        if words.next().is_some() {
            return None;
        }
        Some(match (first.as_str(), second.as_deref()) {
            ("fill", None) => Self::Fill,
            ("contain", None) => Self::Contain,
            ("cover", None) => Self::Cover,
            ("none", None) => Self::None,
            ("scale-down", None | Some("contain")) | ("contain", Some("scale-down")) => Self::ScaleDown,
            ("cover", Some("scale-down")) | ("scale-down", Some("cover")) => Self::CoverScaleDown,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectPositionAxis {
    from_end: bool,
    offset: Length,
}

impl ObjectPositionAxis {
    const CENTER: Self = Self { from_end: false, offset: Length::Percent(50.0) };

    pub fn resolve(self, available: f64, em: f64, rem: f64) -> f64 {
        let offset = self.offset.to_px(em, rem, Some(available));
        if self.from_end { available - offset } else { offset }
    }
}

#[derive(Clone, Copy)]
enum PositionComponent {
    Edge { axis: usize, from_end: bool },
    Center,
    Length(Length),
}

impl PositionComponent {
    fn parse(tokens: &[Token]) -> Option<Self> {
        if let [Token::Ident(keyword)] = tokens {
            let (axis, from_end) = match keyword.to_ascii_lowercase().as_str() {
                "left" => (0, false),
                "right" => (0, true),
                "top" => (1, false),
                "bottom" => (1, true),
                "center" => return Some(Self::Center),
                _ => return None,
            };
            return Some(Self::Edge { axis, from_end });
        }
        if matches!(tokens, [Token::Number(number)] if *number != 0.0) {
            return None;
        }
        parse_length_raw(tokens).map(Self::Length)
    }

    fn is_keyword(self) -> bool {
        !matches!(self, Self::Length(_))
    }

    fn on_axis(self, axis: usize) -> Option<ObjectPositionAxis> {
        Some(match self {
            Self::Center => ObjectPositionAxis::CENTER,
            Self::Length(offset) => ObjectPositionAxis { from_end: false, offset },
            Self::Edge { axis: true_axis, from_end } if axis == true_axis => {
                ObjectPositionAxis { from_end, offset: Length::Px(0.0) }
            }
            Self::Edge { .. } => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectPosition(pub [ObjectPositionAxis; 2]);

impl Default for ObjectPosition {
    fn default() -> Self {
        Self([ObjectPositionAxis::CENTER; 2])
    }
}

impl ObjectPosition {
    pub(crate) fn valid_syntax(tokens: &[Token]) -> bool {
        // Validate viewport lengths before the actual viewport is known.
        let tokens: Vec<_> = tokens.iter().map(|token| {
            if let Token::Dimension(value, unit) = token {
                if let Some(pixels) = crate::parse::viewport_length(*value, unit, Some(100.0), Some(100.0)) {
                    return Token::Dimension(pixels, "px".into());
                }
            }
            token.clone()
        }).collect();
        Self::parse(&tokens).is_some()
    }

    pub fn parse(tokens: &[Token]) -> Option<Self> {
        use PositionComponent::{Edge, Length as Offset};
        let parts = split_shorthand(tokens);
        let parts = parts.iter().map(|part| PositionComponent::parse(part)).collect::<Option<Vec<_>>>()?;
        let center = ObjectPositionAxis::CENTER;
        let axes = match parts.as_slice() {
            [first] => match first.on_axis(0) {
                Some(x) => [x, center],
                None => [center, first.on_axis(1)?],
            },
            [first, second] => match (first.on_axis(0), second.on_axis(1)) {
                (Some(x), Some(y)) => [x, y],
                _ if first.is_keyword() && second.is_keyword() => [second.on_axis(0)?, first.on_axis(1)?],
                _ => return None,
            },
            [Edge { axis: a, from_end: a_end }, Offset(a_offset), Edge { axis: b, from_end: b_end }, Offset(b_offset)] if a != b => {
                let mut axes = [center; 2];
                axes[*a] = ObjectPositionAxis { from_end: *a_end, offset: *a_offset };
                axes[*b] = ObjectPositionAxis { from_end: *b_end, offset: *b_offset };
                axes
            }
            _ => return None,
        };
        Some(Self(axes))
    }
}
