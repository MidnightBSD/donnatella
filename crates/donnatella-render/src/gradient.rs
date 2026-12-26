//! Linear gradients and centered radial gradients for CSS image painting.

use cairo::{Context, Extend, LinearGradient, Matrix, RadialGradient};
use donnatella_css::{parse_color, parse_length_raw, Color, Length, Token};

pub(crate) struct Gradient {
    shape: Shape,
    repeating: bool,
    stops: Vec<(Color, Option<Length>)>,
}

enum Shape {
    Angle(f64),
    Side(i8, i8),
    Radial {
        circle: bool,
        farthest: bool,
        corner: bool,
    },
}

impl Gradient {
    pub(crate) fn parse(tokens: &[Token]) -> Option<Self> {
        let [Token::Function(name), rest @ .., Token::Delim(')')] = tokens else {
            return None;
        };
        let (radial, repeating) = match name.to_ascii_lowercase().as_str() {
            "linear-gradient" => (false, false),
            "repeating-linear-gradient" => (false, true),
            "radial-gradient" => (true, false),
            "repeating-radial-gradient" => (true, true),
            _ => return None,
        };
        let terms = split_terms(rest)?;
        let mut stops = Vec::new();
        let mut terms = terms.iter();
        let first = terms.next()?;
        let direction = if stop(first, &mut stops).is_some() {
            &[][..]
        } else {
            first.as_slice()
        };
        let shape = if radial {
            radial_shape(direction)?
        } else {
            linear_shape(direction)?
        };
        for term in terms {
            stop(term, &mut stops)?;
        }
        (stops.len() >= 2).then_some(Self {
            shape,
            repeating,
            stops,
        })
    }

    pub(crate) fn paint(&self, cr: &Context, x: f64, y: f64, w: f64, h: f64, em: f64) {
        if w <= 0.0 || h <= 0.0 || ![x, y, w, h, em].into_iter().all(f64::is_finite) {
            return;
        }
        let cx = x + w / 2.0;
        let cy = y + h / 2.0;
        cr.save().unwrap();
        cr.rectangle(x, y, w, h);
        cr.clip();
        match self.shape {
            Shape::Radial {
                circle,
                farthest,
                corner,
            } => {
                let (mut rx, mut ry) = (w / 2.0, h / 2.0);
                if circle {
                    let radius = match (farthest, corner) {
                        (_, true) => rx.hypot(ry),
                        (true, false) => rx.max(ry),
                        (false, false) => rx.min(ry),
                    };
                    (rx, ry) = (radius, radius);
                } else if corner {
                    (rx, ry) = (rx * 2.0_f64.sqrt(), ry * 2.0_f64.sqrt());
                }
                let mut stops = self.resolved_stops(rx, em);
                let (first, last) = (stops[0].0, stops[stops.len() - 1].0);
                if self.repeating && last > first && first < 0.0 {
                    // Cairo requires nonnegative radii. Shift whole periods
                    // forward; the repeated pattern still extends to r=0.
                    let period = last - first;
                    let shift = (-first / period).ceil() * period;
                    for (position, _) in &mut stops {
                        *position += shift;
                    }
                } else if !self.repeating && first < 0.0 {
                    clip_radial_stops(&mut stops);
                }
                let (first, last) = (stops[0].0, stops[stops.len() - 1].0);
                if last <= first && (self.repeating || last == 0.0) {
                    self.paint_constant(cr, &stops);
                } else {
                    let end = if last <= first {
                        first + rx * 1e-9
                    } else {
                        last
                    };
                    let pattern = RadialGradient::new(0.0, 0.0, first.max(0.0), 0.0, 0.0, end);
                    let scale = rx / ry;
                    pattern.set_matrix(Matrix::new(1.0, 0.0, 0.0, scale, -cx, -cy * scale));
                    self.paint_pattern(cr, &pattern, &stops);
                }
            }
            _ => {
                let (dx, dy) = match self.shape {
                    Shape::Angle(angle) => (angle.sin(), -angle.cos()),
                    Shape::Side(side_x, side_y) if side_x != 0 && side_y != 0 => {
                        let magnitude = w.hypot(h);
                        (
                            f64::from(side_x) * h / magnitude,
                            f64::from(side_y) * w / magnitude,
                        )
                    }
                    Shape::Side(side_x, side_y) => (f64::from(side_x), f64::from(side_y)),
                    Shape::Radial { .. } => unreachable!(),
                };
                let length = dx.abs() * w + dy.abs() * h;
                let stops = self.resolved_stops(length, em);
                let (first, last) = (
                    stops[0].0 - length / 2.0,
                    stops[stops.len() - 1].0 - length / 2.0,
                );
                if self.repeating && last <= first {
                    self.paint_constant(cr, &stops);
                } else {
                    // A collapsed nonrepeating interval is a hard color edge.
                    let end = if last <= first {
                        first + f64::EPSILON.max(length * 1e-9)
                    } else {
                        last
                    };
                    let pattern = LinearGradient::new(
                        cx + dx * first,
                        cy + dy * first,
                        cx + dx * end,
                        cy + dy * end,
                    );
                    self.paint_pattern(cr, &pattern, &stops);
                }
            }
        }
        cr.restore().unwrap();
    }

    fn resolved_stops(&self, length: f64, em: f64) -> Vec<(f64, Color)> {
        let mut positions: Vec<_> = self
            .stops
            .iter()
            .map(|(_, position)| {
                position.map(|length_value| length_value.to_px(em, 16.0, Some(length)))
            })
            .collect();
        let last = positions.len() - 1;
        positions[0].get_or_insert(0.0);
        positions[last].get_or_insert(length);
        let mut previous = 0;
        for current in 1..=last {
            let Some(end) = positions[current] else {
                continue;
            };
            let start = positions[previous].unwrap();
            let end = end.max(start);
            let steps = current - previous;
            for offset in 1..=steps {
                positions[previous + offset] =
                    Some(start + (end - start) * offset as f64 / steps as f64);
            }
            previous = current;
        }
        positions
            .into_iter()
            .zip(&self.stops)
            .map(|(position, &(color, _))| (position.unwrap(), color))
            .collect()
    }

    fn paint_pattern(&self, cr: &Context, pattern: &cairo::Gradient, stops: &[(f64, Color)]) {
        let (first, last) = (stops[0].0, stops[stops.len() - 1].0);
        for (index, &(position, color)) in stops.iter().enumerate() {
            let offset = if last <= first {
                if index == 0 {
                    0.0
                } else {
                    1.0
                }
            } else {
                (position - first) / (last - first)
            };
            let (r, g, b, a) = color_components(color);
            pattern.add_color_stop_rgba(offset, r, g, b, a);
        }
        pattern.set_extend(if self.repeating {
            Extend::Repeat
        } else {
            Extend::Pad
        });
        cr.set_source(pattern).unwrap();
        cr.paint().unwrap();
    }

    fn paint_constant(&self, cr: &Context, stops: &[(f64, Color)]) {
        let color = if self.repeating && stops.len() > 1 {
            // A zero-length repeating gradient is the average of its color
            // stops as if they were spaced evenly along the gradient line.
            let mut average = stops[0].1;
            let last = stops.len() - 1;
            for (index, &(_, color)) in stops.iter().enumerate().skip(1) {
                let weight = if index == last { 1.0 } else { 2.0 };
                average = blend(average, color, weight / (2.0 * index as f64 - 1.0 + weight));
            }
            average
        } else {
            stops[stops.len() - 1].1
        };
        let (r, g, b, a) = color_components(color);
        cr.set_source_rgba(r, g, b, a);
        cr.paint().unwrap();
    }
}

fn color_components(color: Color) -> (f64, f64, f64, f64) {
    (
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        color.a,
    )
}

fn blend(first: Color, second: Color, weight: f64) -> Color {
    let a = first.a * (1.0 - weight) + second.a * weight;
    if a == 0.0 {
        return Color::TRANSPARENT;
    }
    let channel = |x: u8, y: u8| {
        ((f64::from(x) * first.a * (1.0 - weight) + f64::from(y) * second.a * weight) / a).round()
            as u8
    };
    Color {
        r: channel(first.r, second.r),
        g: channel(first.g, second.g),
        b: channel(first.b, second.b),
        a,
    }
}

fn clip_radial_stops(stops: &mut Vec<(f64, Color)>) {
    let Some(first_visible) = stops.iter().position(|(position, _)| *position >= 0.0) else {
        let color = stops[stops.len() - 1].1;
        *stops = vec![(0.0, color)];
        return;
    };
    let (from, to) = (stops[first_visible - 1], stops[first_visible]);
    let color = blend(from.1, to.1, -from.0 / (to.0 - from.0));
    stops[first_visible - 1] = (0.0, color);
    stops.drain(..first_visible - 1);
}

fn split_terms(tokens: &[Token]) -> Option<Vec<Vec<Token>>> {
    let mut terms = vec![Vec::new()];
    let mut depth = 0usize;
    for token in tokens {
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.checked_sub(1)?,
            Token::Delim(',') if depth == 0 => {
                terms.push(Vec::new());
                continue;
            }
            Token::WhiteSpace => continue,
            _ => {}
        }
        terms.last_mut()?.push(token.clone());
    }
    (depth == 0 && terms.iter().all(|term| !term.is_empty())).then_some(terms)
}

fn stop(tokens: &[Token], stops: &mut Vec<(Color, Option<Length>)>) -> Option<()> {
    for count in 0..=2.min(tokens.len().checked_sub(1)?) {
        let (color, positions) = tokens.split_at(tokens.len() - count);
        let Some(color) = parse_color(color) else {
            continue;
        };
        match positions {
            [] => stops.push((color, None)),
            [position] => stops.push((color, Some(stop_position(std::slice::from_ref(position))?))),
            [from, to] => stops.extend([
                (color, Some(stop_position(std::slice::from_ref(from))?)),
                (color, Some(stop_position(std::slice::from_ref(to))?)),
            ]),
            _ => unreachable!(),
        }
        return Some(());
    }
    None
}

fn stop_position(tokens: &[Token]) -> Option<Length> {
    if matches!(tokens, [Token::Number(value)] if *value != 0.0) {
        return None;
    }
    let value = parse_length_raw(tokens)?;
    (value != Length::Auto && value.to_px(1.0, 1.0, Some(1.0)).is_finite()).then_some(value)
}

fn linear_shape(tokens: &[Token]) -> Option<Shape> {
    match tokens {
        [] => Some(Shape::Side(0, 1)),
        [Token::Dimension(angle, unit)] => {
            let radians = match unit.to_ascii_lowercase().as_str() {
                "deg" => angle.to_radians(),
                "grad" => angle * std::f64::consts::PI / 200.0,
                "rad" => *angle,
                "turn" => angle * std::f64::consts::TAU,
                _ => return None,
            };
            radians.is_finite().then_some(Shape::Angle(radians))
        }
        [Token::Ident(to), sides @ ..]
            if to.eq_ignore_ascii_case("to") && (1..=2).contains(&sides.len()) =>
        {
            let (mut x, mut y) = (0, 0);
            for side in sides {
                let Token::Ident(side) = side else {
                    return None;
                };
                match side.to_ascii_lowercase().as_str() {
                    "left" if x == 0 => x = -1,
                    "right" if x == 0 => x = 1,
                    "top" if y == 0 => y = -1,
                    "bottom" if y == 0 => y = 1,
                    _ => return None,
                }
            }
            Some(Shape::Side(x, y))
        }
        _ => None,
    }
}

fn radial_shape(tokens: &[Token]) -> Option<Shape> {
    let mut circle = None;
    let mut extent = None;
    for token in tokens {
        let Token::Ident(name) = token else {
            return None;
        };
        match name.to_ascii_lowercase().as_str() {
            "circle" if circle.is_none() => circle = Some(true),
            "ellipse" if circle.is_none() => circle = Some(false),
            "farthest-corner" if extent.is_none() => extent = Some((true, true)),
            "closest-corner" if extent.is_none() => extent = Some((false, true)),
            "farthest-side" if extent.is_none() => extent = Some((true, false)),
            "closest-side" if extent.is_none() => extent = Some((false, false)),
            _ => return None,
        }
    }
    let (farthest, corner) = extent.unwrap_or((true, true));
    Some(Shape::Radial {
        circle: circle.unwrap_or(false),
        farthest,
        corner,
    })
}

#[cfg(test)]
mod tests {
    use super::Gradient;
    use cairo::{Context, Format, ImageSurface};
    use donnatella_css::Tokenizer;

    fn sample(css: &str, points: &[(usize, usize)]) -> Vec<[u8; 4]> {
        let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
        let context = Context::new(&surface).unwrap();
        Gradient::parse(&Tokenizer::tokenize(css))
            .unwrap()
            .paint(&context, 0.0, 0.0, 20.0, 20.0, 20.0);
        drop(context);
        let stride = surface.stride() as usize;
        let pixels = surface.data().unwrap();
        points
            .iter()
            .map(|&(x, y)| {
                let offset = y * stride + x * 4;
                pixels[offset..offset + 4].try_into().unwrap()
            })
            .collect()
    }

    #[test]
    fn linear_direction_and_unspecified_stop_offsets() {
        let values = sample(
            "linear-gradient(to right, red, lime, blue)",
            &[(1, 10), (10, 10), (18, 10)],
        );
        assert!(values[0][2] > 190 && values[0][0] == 0);
        assert!(values[1][1] > 225 && values[1][2] == 0);
        assert!(values[2][0] > 190 && values[2][2] == 0);
    }

    #[test]
    fn repeating_linear_and_radial_color_bands() {
        let red = [0, 0, 255, 255];
        let blue = [255, 0, 0, 255];
        assert_eq!(
            sample(
                "repeating-linear-gradient(90deg, red 0 2px, blue 2px 4px)",
                &[(0, 0), (2, 0), (4, 0)]
            ),
            [red, blue, red],
        );
        assert_eq!(
            sample(
                "repeating-radial-gradient(circle, red 0 .1em, blue .1em .2em)",
                &[(10, 10), (13, 10), (14, 10)]
            ),
            [red, blue, red],
        );
    }
}
