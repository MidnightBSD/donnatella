//! Text shaping and painting for CanvasRenderingContext2D.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::JsObject;
use boa_engine::{js_string, Context, JsResult, JsValue};
use donnatella_css::{parse_length, Token, Tokenizer};
use pango::prelude::*;
use pango::{Direction, FontDescription, Layout, SCALE};

use super::{Canvas, CanvasTarget, ContextBinding};

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Fill,
    Stroke,
    Measure,
}

#[derive(Trace, Finalize)]
pub(super) struct Binding {
    context: ContextBinding,
    #[unsafe_ignore_trace]
    operation: Operation,
}

impl Binding {
    pub(super) fn new(context: ContextBinding, operation: Operation) -> Self {
        Self { context, operation }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Property {
    Font,
    Align,
    Baseline,
    Direction,
}

#[derive(Clone)]
pub(super) struct TextStyle {
    font: String,
    description: FontDescription,
    align: &'static str,
    baseline: &'static str,
    direction: &'static str,
}

impl Default for TextStyle {
    fn default() -> Self {
        let mut description = FontDescription::new();
        description.set_family("sans-serif");
        description.set_absolute_size(10.0 * f64::from(SCALE));
        Self {
            font: "10px sans-serif".into(),
            description,
            align: "start",
            baseline: "alphabetic",
            direction: "inherit",
        }
    }
}

impl TextStyle {
    pub(super) fn get(&self, property: Property) -> &str {
        match property {
            Property::Font => &self.font,
            Property::Align => self.align,
            Property::Baseline => self.baseline,
            Property::Direction => self.direction,
        }
    }

    pub(super) fn set(&mut self, property: Property, value: &str) {
        let (setting, choices): (&mut &'static str, &[&'static str]) = match property {
            Property::Font => {
                if let Some((description, serialized)) = parse_font(value) {
                    self.font = serialized;
                    self.description = description;
                }
                return;
            }
            Property::Align => (
                &mut self.align,
                &["start", "end", "left", "right", "center"],
            ),
            Property::Baseline => (
                &mut self.baseline,
                &[
                    "top",
                    "hanging",
                    "middle",
                    "alphabetic",
                    "ideographic",
                    "bottom",
                ],
            ),
            Property::Direction => (&mut self.direction, &["inherit", "ltr", "rtl"]),
        };
        if let Some(choice) = choices.iter().find(|&&choice| choice == value) {
            *setting = choice;
        }
    }

    fn direction(&self, target: &CanvasTarget) -> Direction {
        if self.direction == "inherit" {
            let Some(cap) = target.element() else {
                return Direction::Ltr;
            };
            let doc = cap.host.doc.borrow();
            for node in std::iter::successors(Some(cap.node), |node| doc.parent(*node)) {
                if let Some(value) = doc.get_attribute(node, "dir") {
                    if value.eq_ignore_ascii_case("rtl") {
                        return Direction::Rtl;
                    }
                    if value.eq_ignore_ascii_case("ltr") {
                        break;
                    }
                }
            }
        } else if self.direction == "rtl" {
            return Direction::Rtl;
        }
        Direction::Ltr
    }

    fn position(&self, line: &TextLine, direction: Direction) -> (f64, f64) {
        let x = match self.align {
            "center" => line.width / 2.0,
            "right" => line.width,
            "start" if direction == Direction::Rtl => line.width,
            "end" if direction == Direction::Ltr => line.width,
            _ => 0.0,
        };
        let y = match self.baseline {
            "top" => 0.0,
            "hanging" => line.ascent * 0.2,
            "middle" => (line.ascent + line.descent) / 2.0,
            "bottom" | "ideographic" => line.ascent + line.descent,
            _ => line.ascent,
        };
        (x, y - line.ascent)
    }
}

fn parse_font(value: &str) -> Option<(FontDescription, String)> {
    let tokens = Tokenizer::tokenize(value);
    let mut tokens = tokens.iter().filter(|token| **token != Token::WhiteSpace);
    let mut description = FontDescription::new();
    let mut style = "";
    let mut weight = None;
    let mut small_caps = false;
    let size = loop {
        let token = tokens.next()?;
        let size = match token {
            Token::Ident(word) => match word.to_ascii_lowercase().as_str() {
                "normal" => continue,
                word @ ("italic" | "oblique") if style.is_empty() => {
                    style = if word == "italic" {
                        "italic "
                    } else {
                        "oblique "
                    };
                    description.set_style(if word == "italic" {
                        pango::Style::Italic
                    } else {
                        pango::Style::Oblique
                    });
                    continue;
                }
                "small-caps" if !small_caps => {
                    small_caps = true;
                    description.set_variant(pango::Variant::SmallCaps);
                    continue;
                }
                word @ ("bold" | "bolder" | "lighter") if weight.is_none() => {
                    weight = Some(if word == "lighter" { 300.0 } else { 700.0 });
                    continue;
                }
                "xx-small" => 9.0,
                "x-small" => 10.0,
                "small" => 13.0,
                "medium" => 16.0,
                "large" => 18.0,
                "x-large" => 24.0,
                "xx-large" => 32.0,
                "xxx-large" => 48.0,
                "smaller" => 13.0,
                "larger" => 19.2,
                _ => return None,
            },
            Token::Number(0.0) => 0.0,
            Token::Number(n) if weight.is_none() && (1.0..=1000.0).contains(n) => {
                weight = Some(*n);
                continue;
            }
            Token::Dimension(..) | Token::Percentage(_) => {
                parse_length(std::slice::from_ref(token), 16.0, 16.0, Some(16.0))?
            }
            _ => return None,
        };
        if !size.is_finite() || size < 0.0 {
            return None;
        }
        break size;
    };
    let mut first = tokens.next()?;
    if *first == Token::Delim('/') {
        let line_height = tokens.next()?;
        match line_height {
            Token::Ident(word) if word.eq_ignore_ascii_case("normal") => {}
            Token::Number(n) if n.is_finite() && *n >= 0.0 => {}
            Token::Dimension(..) | Token::Percentage(_)
                if parse_length(std::slice::from_ref(line_height), 16.0, 16.0, Some(size))
                    .is_some_and(|n| n.is_finite() && n >= 0.0) => {}
            _ => return None,
        }
        first = tokens.next()?;
    }
    let family_tokens: Vec<_> = std::iter::once(first).chain(tokens).collect();
    let mut families = Vec::new();
    let mut serialized_families = Vec::new();
    for family in family_tokens.split(|token| matches!(token, Token::Delim(','))) {
        match family {
            [Token::Str(name)] if !name.is_empty() && !name.contains('\0') => {
                families.push(name.clone());
                serialized_families.push(quote_family(name));
            }
            names if !names.is_empty() => {
                let names = names
                    .iter()
                    .map(|token| match token {
                        Token::Ident(name)
                            if !name.contains('\0')
                                && !matches!(
                                    name.to_ascii_lowercase().as_str(),
                                    "initial"
                                        | "inherit"
                                        | "unset"
                                        | "revert"
                                        | "revert-layer"
                                        | "default"
                                ) =>
                        {
                            Some(name.as_str())
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                let name = names.join(" ");
                let lowercase = name.to_ascii_lowercase();
                if matches!(
                    lowercase.as_str(),
                    "serif"
                        | "sans-serif"
                        | "monospace"
                        | "cursive"
                        | "fantasy"
                        | "system-ui"
                        | "ui-serif"
                        | "ui-sans-serif"
                        | "ui-monospace"
                        | "ui-rounded"
                        | "math"
                        | "fangsong"
                ) {
                    families.push(lowercase.clone());
                    serialized_families.push(lowercase);
                } else {
                    serialized_families.push(if names.len() == 1 {
                        name.clone()
                    } else {
                        quote_family(&name)
                    });
                    families.push(name);
                }
            }
            _ => return None,
        }
    }
    description.set_family(&families.join(", "));
    description.set_absolute_size(size.min(16384.0) * f64::from(SCALE));
    let weight = weight.unwrap_or(400.0);
    description.set_weight(match weight as u16 {
        1..=149 => pango::Weight::Thin,
        150..=249 => pango::Weight::Ultralight,
        250..=349 => pango::Weight::Light,
        350..=449 => pango::Weight::Normal,
        450..=549 => pango::Weight::Medium,
        550..=649 => pango::Weight::Semibold,
        650..=749 => pango::Weight::Bold,
        750..=849 => pango::Weight::Ultrabold,
        _ => pango::Weight::Heavy,
    });
    let variant = if small_caps { "small-caps " } else { "" };
    let weight = if weight == 400.0 {
        String::new()
    } else {
        format!("{weight} ")
    };
    let family = serialized_families.join(", ");
    Some((
        description,
        format!("{style}{variant}{weight}{size}px {family}"),
    ))
}

fn quote_family(name: &str) -> String {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

struct TextLine {
    layout: Layout,
    width: f64,
    ascent: f64,
    descent: f64,
    ink: pango::Rectangle,
}

impl TextLine {
    fn new(style: &TextStyle, text: &str, direction: Direction) -> Self {
        let context = pangocairo::FontMap::default().create_context();
        context.set_base_dir(direction);
        let layout = Layout::new(&context);
        layout.set_auto_dir(false);
        layout.set_single_paragraph_mode(true);
        layout.set_font_description(Some(&style.description));
        layout.set_text(text);
        let (ink, logical) = layout.extents();
        let baseline = layout.baseline();
        Self {
            layout,
            width: px(logical.width()),
            ascent: px(baseline),
            descent: px(logical.height() - baseline),
            ink,
        }
    }

    fn metrics(&self, x: f64, y: f64, ctx: &mut Context) -> JsResult<JsValue> {
        let metrics = JsObject::with_null_proto();
        let baseline = self.ascent + y;
        // An empty ink rectangle has no edges to offset from the alignment point.
        let (left, right, top, bottom) = if self.ink.width() == 0 || self.ink.height() == 0 {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            let left = px(self.ink.x());
            let top = px(self.ink.y());
            (
                x - left,
                left + px(self.ink.width()) - x,
                baseline - top,
                top + px(self.ink.height()) - baseline,
            )
        };
        for (name, value) in [
            ("width", self.width),
            ("actualBoundingBoxLeft", left),
            ("actualBoundingBoxRight", right),
            ("actualBoundingBoxAscent", top),
            ("actualBoundingBoxDescent", bottom),
            ("fontBoundingBoxAscent", baseline),
            ("fontBoundingBoxDescent", self.descent - y),
            ("emHeightAscent", baseline),
            ("emHeightDescent", self.descent - y),
            ("hangingBaseline", baseline - self.ascent * 0.2),
            ("alphabeticBaseline", y),
            ("ideographicBaseline", y - self.descent),
        ] {
            metrics.create_data_property_or_throw(js_string!(name), value, ctx)?;
        }
        Ok(metrics.into())
    }
}

fn px(pango_units: i32) -> f64 {
    f64::from(pango_units) / f64::from(SCALE)
}

fn paint(canvas: &Canvas, line: &TextLine, stroke: bool, x: f64, y: f64, scale: f64) {
    let draw = &canvas.draw;
    let Ok(path) = draw.copy_path() else {
        return;
    };
    if draw.save().is_err() {
        return;
    }
    draw.new_path();
    draw.translate(x, y);
    draw.scale(scale, 1.0);
    draw.move_to(0.0, 0.0);
    if stroke || !matches!(canvas.paint(false), super::Paint::Solid(..)) {
        pangocairo::functions::layout_path(draw, &line.layout);
        // Only the glyph outlines are condensed. The pen and paint source keep
        // the original canvas transform.
        let _ = draw.restore();
        if canvas.set_source(stroke) {
            if stroke {
                let _ = draw.stroke();
            } else {
                let _ = draw.fill();
            }
        }
    } else {
        if canvas.set_source(false) {
            pangocairo::functions::show_layout(draw, &line.layout);
        }
        let _ = draw.restore();
    }
    draw.new_path();
    draw.append_path(&path);
}

pub(super) fn run(
    this: &JsValue,
    args: &[JsValue],
    binding: &Binding,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let measure = matches!(binding.operation, Operation::Measure);
    if args.len() < if measure { 1 } else { 3 } {
        return Ok(JsValue::undefined());
    }
    let text = args[0]
        .to_string(ctx)?
        .to_std_string_lossy()
        .replace(['\t', '\n', '\x0C', '\r'], " ")
        .replace('\0', "\u{FFFD}");
    let (x, y, max_width) = if measure {
        (0.0, 0.0, f64::INFINITY)
    } else {
        let x = args[1].to_number(ctx)?;
        let y = args[2].to_number(ctx)?;
        let max_width = match args.get(3) {
            Some(value) if !value.is_undefined() => value.to_number(ctx)?,
            _ => f64::INFINITY,
        };
        if !x.is_finite() || !y.is_finite() || max_width.is_nan() || max_width <= 0.0 {
            return Ok(JsValue::undefined());
        }
        (x, y, max_width)
    };
    let target = binding.context.target(this)?;
    if !target.ensure() {
        return Ok(JsValue::undefined());
    }
    let painted = target
        .with_canvas(|canvas| {
            let style = &canvas.style.text;
            let direction = style.direction(&target);
            let line = TextLine::new(style, &text, direction);
            let (anchor_x, anchor_y) = style.position(&line, direction);
            if measure {
                return Some((line, anchor_x, anchor_y));
            }
            if line.width > 0.0 {
                let scale = (max_width / line.width).min(1.0);
                if scale > 0.0 && scale.recip().is_finite() {
                    paint(
                        canvas,
                        &line,
                        matches!(binding.operation, Operation::Stroke),
                        x - anchor_x * scale,
                        y - anchor_y - line.ascent,
                        scale,
                    );
                    target.mark_dirty();
                }
            }
            None
        })
        .flatten();
    if let Some((line, x, y)) = painted {
        return line.metrics(x, y, ctx);
    }
    Ok(JsValue::undefined())
}
