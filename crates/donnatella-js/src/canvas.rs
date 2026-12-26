//! Backing surfaces and bindings for HTML canvas 2D.
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsUint8ClampedArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::PropertyDescriptor;
use boa_engine::{js_string, Context, JsNativeError, JsResult, JsString, JsValue};
use cairo::{Context as Drawing, Format, ImageSurface, Matrix, Operator};
use donnatella_css::{parse_color, Color, Tokenizer};
use donnatella_dom::NodeId;

use crate::bindings::{element_obj, ElCap};
use crate::host::DomHost;

pub(crate) mod export;
mod gradient;
mod text;

pub(crate) use gradient::install as install_gradient;

pub struct CanvasBitmap {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Trace, Finalize)]
enum Paint {
    Solid(String, #[unsafe_ignore_trace] Color),
    Gradient(JsObject),
}

impl Paint {
    fn value(&self) -> JsValue {
        match self {
            Self::Solid(text, _) => JsString::from(text.as_str()).into(),
            Self::Gradient(object) => object.clone().into(),
        }
    }
}

#[derive(Clone, Trace, Finalize)]
struct Style {
    fill: Paint,
    stroke: Paint,
    alpha: f64,
    #[unsafe_ignore_trace]
    text: text::TextStyle,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            fill: Paint::Solid("#000000".into(), Color::BLACK),
            stroke: Paint::Solid("#000000".into(), Color::BLACK),
            alpha: 1.0,
            text: text::TextStyle::default(),
        }
    }
}

#[derive(Trace, Finalize)]
pub(crate) struct Canvas {
    size: (u32, u32),
    #[unsafe_ignore_trace]
    surface: ImageSurface,
    #[unsafe_ignore_trace]
    draw: Drawing,
    style: Style,
    saved: Vec<Style>,
}

impl Canvas {
    fn supports_size((width, height): (u32, u32)) -> bool {
        const MAX_PIXELS: u32 = 16_777_216;
        width <= 16384 && height <= 16384 && width * height <= MAX_PIXELS
    }

    fn new(size: (u32, u32)) -> Option<Self> {
        if !Self::supports_size(size) {
            return None;
        }
        let (width, height) = size;
        let surface = ImageSurface::create(Format::ARgb32, width as i32, height as i32).ok()?;
        let draw = Drawing::new(&surface).ok()?;
        Some(Self {
            size,
            surface,
            draw,
            style: Style::default(),
            saved: Vec::new(),
        })
    }

    fn bitmap(&self) -> Option<CanvasBitmap> {
        let (width, height) = self.size;
        if width == 0 || height == 0 {
            return None;
        }
        let stride = usize::try_from(self.surface.stride()).ok()?;
        let row_size = width as usize * 4;
        let mut rgba = Vec::with_capacity(row_size * height as usize);
        self.surface
            .with_data(|data| {
                for row in data.chunks_exact(stride).take(height as usize) {
                    for pixel in row[..row_size].chunks_exact(4) {
                        let argb = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                        let alpha = argb >> 24;
                        let straight = |shift: u32| {
                            let channel = (argb >> shift) & 0xffu32;
                            if alpha == 0 {
                                0
                            } else {
                                ((channel * 255 + alpha / 2) / alpha).min(255) as u8
                            }
                        };
                        rgba.extend([straight(16), straight(8), straight(0), alpha as u8]);
                    }
                }
            })
            .ok()?;
        Some(CanvasBitmap {
            width,
            height,
            rgba,
        })
    }

    fn paint(&self, stroke: bool) -> &Paint {
        if stroke { &self.style.stroke } else { &self.style.fill }
    }

    fn set_source(&self, stroke: bool) -> bool {
        match self.paint(stroke) {
            Paint::Solid(_, color) => {
                self.draw.set_source_rgba(
                    f64::from(color.r) / 255.0,
                    f64::from(color.g) / 255.0,
                    f64::from(color.b) / 255.0,
                    color.a * self.style.alpha,
                );
                true
            }
            Paint::Gradient(object) => object.downcast_ref::<gradient::Gradient>().is_some_and(|gradient| {
                gradient.set_source(&self.draw, self.size, self.style.alpha, stroke)
            }),
        }
    }

    fn rectangle(&self, action: Action, [x, y, width, height]: [f64; 4]) {
        let Ok(path) = self.draw.copy_path() else {
            return;
        };
        self.draw.new_path();
        self.draw.rectangle(x, y, width, height);
        match action {
            Action::FillRect => {
                if self.set_source(false) {
                    let _ = self.draw.fill();
                }
            }
            Action::StrokeRect => {
                if self.set_source(true) {
                    let _ = self.draw.stroke();
                }
            }
            Action::ClearRect => {
                let op = self.draw.operator();
                self.draw.set_operator(Operator::Clear);
                let _ = self.draw.fill();
                self.draw.set_operator(op);
            }
            _ => unreachable!(),
        }
        self.draw.new_path();
        self.draw.append_path(&path);
    }
}

fn ensure_canvas(host: &DomHost, node: NodeId) -> bool {
    let size = host.doc.borrow().canvas_dimensions(node);
    let mut canvases = host.canvases.borrow_mut();
    if canvases
        .get(&node)
        .is_some_and(|canvas| canvas.size == size)
    {
        return true;
    }
    canvases.remove(&node);
    // Limit backing storage per document in addition to the individual size.
    let allocated = canvases
        .values()
        .map(|canvas| u64::from(canvas.size.0) * u64::from(canvas.size.1))
        .sum::<u64>();
    if allocated.saturating_add(u64::from(size.0) * u64::from(size.1)) > 33_554_432 {
        return false;
    }
    let Some(canvas) = Canvas::new(size) else {
        return false;
    };
    canvases.insert(node, canvas);
    true
}

pub(crate) fn width(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    Ok(cap.host.doc.borrow().canvas_dimensions(cap.node).0.into())
}

pub(crate) fn height(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    Ok(cap.host.doc.borrow().canvas_dimensions(cap.node).1.into())
}

pub(crate) fn set_width(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    set_dimension(args, cap, ctx, "width", 300)
}

pub(crate) fn set_height(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    set_dimension(args, cap, ctx, "height", 150)
}

fn set_dimension(
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
    name: &str,
    fallback: u32,
) -> JsResult<JsValue> {
    let value = args.first().cloned().unwrap_or_default().to_u32(ctx)?;
    let value = if value > i32::MAX as u32 {
        fallback
    } else {
        value
    };
    cap.host
        .doc
        .borrow_mut()
        .set_attribute(cap.node, name, &value.to_string());
    reset(&cap.host, cap.node);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

pub(crate) fn attribute_changed(cap: &ElCap, name: &str) {
    if (name.eq_ignore_ascii_case("width") || name.eq_ignore_ascii_case("height"))
        && cap.host.doc.borrow().is_html_element(cap.node, "canvas")
    {
        reset(&cap.host, cap.node);
    }
}

fn reset(host: &DomHost, node: NodeId) {
    host.canvases.borrow_mut().remove(&node);
}

pub(crate) fn bitmaps(host: &DomHost) -> Vec<(NodeId, CanvasBitmap)> {
    host.canvases
        .borrow()
        .iter()
        .filter_map(|(&node, canvas)| canvas.bitmap().map(|bitmap| (node, bitmap)))
        .collect()
}

pub(crate) fn get_context(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let kind = args.first().cloned().unwrap_or_default().to_string(ctx)?;
    if kind.to_std_string_escaped() != "2d" || !ensure_canvas(&cap.host, cap.node) {
        return Ok(JsValue::null());
    }
    if let Some((_, object)) = cap
        .host
        .canvas_contexts
        .borrow()
        .iter()
        .find(|(node, _)| *node == cap.node)
    {
        return Ok(object.clone().into());
    }

    let object = JsObject::with_null_proto();
    let canvas = element_obj(&cap.host, cap.node, ctx)?;
    object.define_property_or_throw(
        js_string!("canvas"),
        PropertyDescriptor::builder().value(canvas).build(),
        ctx,
    )?;
    let read = NativeFunction::from_copy_closure_with_captures(read_pixels, cap.clone());
    object.create_data_property_or_throw(
        js_string!("getImageData"),
        FunctionObjectBuilder::new(ctx.realm(), read).build(),
        ctx,
    )?;
    for (name, kind) in [
        ("createLinearGradient", gradient::Kind::Linear),
        ("createRadialGradient", gradient::Kind::Radial),
        ("createConicGradient", gradient::Kind::Conic),
    ] {
        let function = gradient::factory(name, kind, ctx);
        object.create_data_property_or_throw(js_string!(name), function, ctx)?;
    }
    for (name, operation) in [
        ("fillText", text::Operation::Fill),
        ("strokeText", text::Operation::Stroke),
        ("measureText", text::Operation::Measure),
    ] {
        let native = NativeFunction::from_copy_closure_with_captures(
            |_, args, binding: &text::Binding, ctx| text::run(args, binding, ctx),
            text::Binding::new(cap.clone(), operation),
        );
        object.create_data_property_or_throw(
            js_string!(name),
            FunctionObjectBuilder::new(ctx.realm(), native).build(),
            ctx,
        )?;
    }
    for (name, action) in [
        ("fillRect", Action::FillRect),
        ("strokeRect", Action::StrokeRect),
        ("clearRect", Action::ClearRect),
        ("beginPath", Action::BeginPath),
        ("closePath", Action::ClosePath),
        ("moveTo", Action::MoveTo),
        ("lineTo", Action::LineTo),
        ("rect", Action::Rect),
        ("quadraticCurveTo", Action::Quadratic),
        ("bezierCurveTo", Action::Bezier),
        ("arc", Action::Arc),
        ("fill", Action::Fill),
        ("stroke", Action::Stroke),
        ("clip", Action::Clip),
        ("save", Action::Save),
        ("restore", Action::Restore),
        ("translate", Action::Translate),
        ("scale", Action::Scale),
        ("rotate", Action::Rotate),
        ("setTransform", Action::SetTransform),
        ("transform", Action::Transform),
        ("resetTransform", Action::ResetTransform),
    ] {
        let native = NativeFunction::from_copy_closure_with_captures(
            |_, args, c: &Command, ctx| run(args, &c.cap, c.action, ctx),
            Command {
                cap: cap.clone(),
                action,
            },
        );
        object.create_data_property_or_throw(
            js_string!(name),
            FunctionObjectBuilder::new(ctx.realm(), native).build(),
            ctx,
        )?;
    }
    for (name, property) in [
        ("fillStyle", StyleProperty::Fill),
        ("strokeStyle", StyleProperty::Stroke),
        ("globalAlpha", StyleProperty::Alpha),
        ("lineWidth", StyleProperty::LineWidth),
        ("font", StyleProperty::Text(text::Property::Font)),
        ("textAlign", StyleProperty::Text(text::Property::Align)),
        ("textBaseline", StyleProperty::Text(text::Property::Baseline)),
        ("direction", StyleProperty::Text(text::Property::Direction)),
    ] {
        let captures = Property {
            cap: cap.clone(),
            property,
        };
        let get = NativeFunction::from_copy_closure_with_captures(
            |_, _, c: &Property, _| Ok(get_style(&c.cap, c.property)),
            captures.clone(),
        );
        let set = NativeFunction::from_copy_closure_with_captures(
            |_, args, c: &Property, ctx| set_style(args, &c.cap, c.property, ctx),
            captures,
        );
        let descriptor = PropertyDescriptor::builder()
            .get(FunctionObjectBuilder::new(ctx.realm(), get).build())
            .set(FunctionObjectBuilder::new(ctx.realm(), set).build())
            .enumerable(true)
            .configurable(true)
            .build();
        object.define_property_or_throw(js_string!(name), descriptor, ctx)?;
    }
    cap.host
        .canvas_contexts
        .borrow_mut()
        .push((cap.node, object.clone()));
    Ok(object.into())
}

fn read_pixels(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let mut dimensions = [0i32; 4];
    for (value, dimension) in args.iter().zip(&mut dimensions) {
        *dimension = value.to_i32(ctx)?;
    }
    let [x, y, w, h] = dimensions;
    let (width, height) = (w.unsigned_abs(), h.unsigned_abs());
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > 16_777_216 {
        return Err(JsNativeError::range()
            .with_message("invalid canvas image data dimensions")
            .into());
    }
    let mut rgba = vec![0; pixels as usize * 4];
    if ensure_canvas(&cap.host, cap.node) {
        if let Some(bitmap) = cap.host.canvases.borrow()[&cap.node].bitmap() {
            let left = i64::from(x) + i64::from(w.min(0));
            let top = i64::from(y) + i64::from(h.min(0));
            let right = (left + i64::from(width)).min(i64::from(bitmap.width));
            let start = left.max(0);
            if let Ok(copy_pixels) = usize::try_from(right - start) {
                let bottom = (top + i64::from(height)).min(i64::from(bitmap.height));
                for row in top.max(0)..bottom {
                    let from = (row as usize * bitmap.width as usize + start as usize) * 4;
                    let to = ((row - top) as usize * width as usize + (start - left) as usize) * 4;
                    let length = copy_pixels * 4;
                    rgba[to..to + length].copy_from_slice(&bitmap.rgba[from..from + length]);
                }
            }
        }
    }
    let data = JsUint8ClampedArray::from_iter(rgba, ctx)?;
    let image = JsObject::with_null_proto();
    image.create_data_property_or_throw(js_string!("data"), JsValue::from(data), ctx)?;
    image.create_data_property_or_throw(js_string!("width"), JsValue::from(width), ctx)?;
    image.create_data_property_or_throw(js_string!("height"), JsValue::from(height), ctx)?;
    image.create_data_property_or_throw(js_string!("colorSpace"), js_string!("srgb"), ctx)?;
    Ok(image.into())
}

#[derive(Clone, Copy)]
enum Action {
    FillRect,
    StrokeRect,
    ClearRect,
    BeginPath,
    ClosePath,
    MoveTo,
    LineTo,
    Rect,
    Quadratic,
    Bezier,
    Arc,
    Fill,
    Stroke,
    Clip,
    Save,
    Restore,
    Translate,
    Scale,
    Rotate,
    SetTransform,
    Transform,
    ResetTransform,
}

#[derive(Clone, Trace, Finalize)]
struct Command {
    cap: ElCap,
    #[unsafe_ignore_trace]
    action: Action,
}

#[derive(Clone, Copy)]
enum StyleProperty {
    Fill,
    Stroke,
    Alpha,
    LineWidth,
    Text(text::Property),
}

#[derive(Clone, Trace, Finalize)]
struct Property {
    cap: ElCap,
    #[unsafe_ignore_trace]
    property: StyleProperty,
}

fn get_style(cap: &ElCap, property: StyleProperty) -> JsValue {
    if !ensure_canvas(&cap.host, cap.node) {
        return JsValue::undefined();
    }
    let canvases = cap.host.canvases.borrow();
    let canvas = &canvases[&cap.node];
    match property {
        StyleProperty::Fill => canvas.style.fill.value(),
        StyleProperty::Stroke => canvas.style.stroke.value(),
        StyleProperty::Alpha => canvas.style.alpha.into(),
        StyleProperty::LineWidth => canvas.draw.line_width().into(),
        StyleProperty::Text(property) => JsString::from(canvas.style.text.get(property)).into(),
    }
}

fn set_style(
    args: &[JsValue],
    cap: &ElCap,
    property: StyleProperty,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let Some(value) = args.first() else {
        return Ok(JsValue::undefined());
    };
    if !ensure_canvas(&cap.host, cap.node) {
        return Ok(JsValue::undefined());
    }
    match property {
        StyleProperty::Fill | StyleProperty::Stroke => {
            let paint = if let Some(object) = value.as_object().filter(|object| object.is::<gradient::Gradient>()) {
                Some(Paint::Gradient(object))
            } else {
                let text = value.to_string(ctx)?.to_std_string_escaped();
                parse_color(&Tokenizer::tokenize(text.trim())).map(|color| Paint::Solid(text, color))
            };
            if let Some(paint) = paint {
                if let Some(canvas) = cap.host.canvases.borrow_mut().get_mut(&cap.node) {
                    if matches!(property, StyleProperty::Fill) {
                        canvas.style.fill = paint;
                    } else {
                        canvas.style.stroke = paint;
                    }
                }
            }
        }
        StyleProperty::Alpha | StyleProperty::LineWidth => {
            let number = value.to_number(ctx)?;
            let mut canvases = cap.host.canvases.borrow_mut();
            let Some(canvas) = canvases.get_mut(&cap.node) else {
                return Ok(JsValue::undefined());
            };
            match property {
                StyleProperty::Alpha if (0.0..=1.0).contains(&number) => {
                    canvas.style.alpha = number
                }
                StyleProperty::LineWidth if number.is_finite() && number > 0.0 => {
                    canvas.draw.set_line_width(number)
                }
                _ => {}
            }
        }
        StyleProperty::Text(property) => {
            let value = value.to_string(ctx)?.to_std_string_escaped();
            if let Some(canvas) = cap.host.canvases.borrow_mut().get_mut(&cap.node) {
                canvas.style.text.set(property, &value);
            }
        }
    }
    Ok(JsValue::undefined())
}

fn run(args: &[JsValue], cap: &ElCap, action: Action, ctx: &mut Context) -> JsResult<JsValue> {
    let count = match action {
        Action::Rotate => 1,
        Action::MoveTo | Action::LineTo | Action::Translate | Action::Scale => 2,
        Action::FillRect
        | Action::StrokeRect
        | Action::ClearRect
        | Action::Rect
        | Action::Quadratic => 4,
        Action::Arc => 5,
        Action::Bezier | Action::Transform | Action::SetTransform => 6,
        _ => 0,
    };
    if args.len() < count {
        return Ok(JsValue::undefined());
    }
    let mut numbers = [0.0; 6];
    for (value, out) in args.iter().take(count).zip(&mut numbers) {
        *out = value.to_number(ctx)?;
        if !out.is_finite() {
            return Ok(JsValue::undefined());
        }
    }
    if !ensure_canvas(&cap.host, cap.node) {
        return Ok(JsValue::undefined());
    }
    let mut canvases = cap.host.canvases.borrow_mut();
    let canvas = canvases.get_mut(&cap.node).unwrap();
    let draw = &canvas.draw;
    let [a, b, c, d, e, f] = numbers;
    match action {
        Action::FillRect | Action::StrokeRect | Action::ClearRect => {
            canvas.rectangle(action, [a, b, c, d])
        }
        Action::BeginPath => draw.new_path(),
        Action::ClosePath => draw.close_path(),
        Action::MoveTo => draw.move_to(a, b),
        Action::LineTo => draw.line_to(a, b),
        Action::Rect => draw.rectangle(a, b, c, d),
        Action::Quadratic => {
            let (x, y) = draw.current_point().unwrap_or((a, b));
            if !draw.has_current_point().unwrap_or(false) {
                draw.move_to(a, b);
            }
            draw.curve_to(
                x + (a - x) * 2.0 / 3.0,
                y + (b - y) * 2.0 / 3.0,
                c + (a - c) * 2.0 / 3.0,
                d + (b - d) * 2.0 / 3.0,
                c,
                d,
            );
        }
        Action::Bezier => draw.curve_to(a, b, c, d, e, f),
        Action::Arc if c >= 0.0 => {
            let counterclockwise = args.get(5).is_some_and(JsValue::to_boolean);
            let turn = std::f64::consts::TAU;
            let start = d.rem_euclid(turn);
            let sweep = e - d;
            if counterclockwise {
                let sweep = if sweep <= -turn {
                    -turn
                } else {
                    -(-sweep).rem_euclid(turn)
                };
                draw.arc_negative(a, b, c, start, start + sweep);
            } else {
                let sweep = if sweep >= turn {
                    turn
                } else {
                    sweep.rem_euclid(turn)
                };
                draw.arc(a, b, c, start, start + sweep);
            }
        }
        Action::Fill => {
            if canvas.set_source(false) {
                let _ = draw.fill_preserve();
            }
        }
        Action::Stroke => {
            if canvas.set_source(true) {
                let _ = draw.stroke_preserve();
            }
        }
        Action::Clip => draw.clip_preserve(),
        Action::Save => {
            if draw.save().is_ok() {
                canvas.saved.push(canvas.style.clone());
            }
        }
        Action::Restore => {
            if let Some(style) = canvas.saved.pop() {
                let _ = draw.restore();
                canvas.style = style;
            }
        }
        Action::Translate => draw.translate(a, b),
        Action::Scale if a != 0.0 && b != 0.0 => draw.scale(a, b),
        Action::Rotate => draw.rotate(a),
        Action::ResetTransform => draw.identity_matrix(),
        Action::SetTransform | Action::Transform
            if (a * d - b * c).is_finite() && a * d != b * c =>
        {
            let matrix = Matrix::new(a, b, c, d, e, f);
            if matches!(action, Action::SetTransform) {
                draw.set_matrix(matrix);
            } else {
                draw.transform(matrix);
            }
        }
        _ => {}
    }
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}
