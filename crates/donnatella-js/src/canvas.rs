//! Backing surfaces and bindings for HTML canvas 2D.
use std::cell::Cell;
use std::rc::Rc;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::PropertyDescriptor;
use boa_engine::{js_string, Context, JsError, JsNativeError, JsResult, JsString, JsValue};
use cairo::{Context as Drawing, Format, ImageSurface, Matrix, Operator};
use donnatella_css::{parse_color, Color, Tokenizer};
use donnatella_dom::{Document, Namespace, NodeId};

use crate::bindings::{element_obj, ElCap, ElementCapture};
use crate::host::DomHost;

pub(crate) mod bitmap;
pub(crate) mod export;
pub(crate) mod offscreen;
mod gradient;
mod pattern;
pub(crate) mod raster;
mod text;

pub(crate) fn install_paints(ctx: &mut Context) -> JsResult<()> {
    gradient::install(ctx)?;
    pattern::install(ctx)
}

fn is_image_source(doc: &Document, node: NodeId) -> bool {
    doc.is_html_element(node, "img")
        || (doc.element_namespace(node) == Some(&Namespace::Svg)
            && doc.element_name(node) == Some("image"))
}

fn same_source_origin(source: &Rc<DomHost>, destination: &Rc<DomHost>) -> bool {
    let origin = |host: &DomHost| {
        host.doc
            .borrow()
            .url
            .as_deref()
            .and_then(|url| donnatella_net::Url::parse(url).ok())
    };
    Rc::ptr_eq(source, destination)
        || (!source.opaque_origin.get()
            && !destination.opaque_origin.get()
            && origin(source)
                .zip(origin(destination))
                .is_some_and(|(a, b)| a.same_http_origin(&b)))
}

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
    Pattern(JsObject),
}

impl Paint {
    fn value(&self) -> JsValue {
        match self {
            Self::Solid(text, _) => JsString::from(text.as_str()).into(),
            Self::Gradient(object) | Self::Pattern(object) => object.clone().into(),
        }
    }
}

#[derive(Clone, Trace, Finalize)]
struct Style {
    fill: Paint,
    stroke: Paint,
    alpha: f64,
    smoothing: bool,
    #[unsafe_ignore_trace]
    text: text::TextStyle,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            fill: Paint::Solid("#000000".into(), Color::BLACK),
            stroke: Paint::Solid("#000000".into(), Color::BLACK),
            alpha: 1.0,
            smoothing: true,
            text: text::TextStyle::default(),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct BackingBudget(Rc<Cell<u64>>);

static SNAPSHOT_LEASE: cairo::UserDataKey<BackingLease> = cairo::UserDataKey::new();

struct BackingLease {
    budget: BackingBudget,
    pixels: u64,
}

impl BackingBudget {
    fn reserve(&self, (width, height): (u32, u32)) -> Option<BackingLease> {
        let pixels = u64::from(width) * u64::from(height);
        let allocated = self.0.get() + pixels;
        if allocated > 33_554_432 {
            return None;
        }
        self.0.set(allocated);
        Some(BackingLease { budget: self.clone(), pixels })
    }

    fn copy_surface(&self, surface: &ImageSurface, size: (u32, u32)) -> Option<ImageSurface> {
        let lease = self.reserve(size)?;
        let copy = raster::copy_image_surface(surface, size)?;
        copy.set_user_data(&SNAPSHOT_LEASE, Rc::new(lease)).ok()?;
        Some(copy)
    }

    fn resize_surface(&self, size: (u32, u32)) -> Option<ImageSurface> {
        let lease = self.reserve(size)?;
        let surface = ImageSurface::create(Format::ARgb32, size.0 as i32, size.1 as i32).ok()?;
        surface.set_user_data(&SNAPSHOT_LEASE, Rc::new(lease)).ok()?;
        Some(surface)
    }
}

impl Drop for BackingLease {
    fn drop(&mut self) {
        self.budget.0.set(self.budget.0.get() - self.pixels);
    }
}

#[derive(Clone, Trace, Finalize)]
enum CanvasTarget {
    Element(ElementCapture),
    Offscreen(offscreen::Backing),
}

impl CanvasTarget {
    fn element(&self) -> Option<ElCap> {
        match self {
            Self::Element(element) => Some(element.resolved()),
            Self::Offscreen(_) => None,
        }
    }

    fn owner(&self) -> Option<Rc<DomHost>> {
        match self {
            Self::Element(element) => Some(element.resolved().host.clone()),
            Self::Offscreen(backing) => backing.borrow().owner(),
        }
    }

    fn shares_origin_with(&self, source: Option<&Rc<DomHost>>) -> bool {
        source.zip(self.owner()).is_some_and(|(source, target)| same_source_origin(source, &target))
    }

    fn ensure(&self) -> bool {
        match self {
            Self::Element(element) => {
                let cap = element.resolved();
                ensure_canvas(&cap.host, cap.node)
            }
            Self::Offscreen(backing) => backing.borrow_mut().ensure(),
        }
    }

    fn with_canvas<T>(&self, read: impl FnOnce(&Canvas) -> T) -> Option<T> {
        match self {
            Self::Element(element) => {
                let cap = element.resolved();
                let canvases = cap.host.canvases.borrow();
                canvases.get(&cap.node).map(read)
            }
            Self::Offscreen(backing) => backing.borrow().canvas().map(read),
        }
    }

    fn with_canvas_mut<T>(&self, edit: impl FnOnce(&mut Canvas) -> T) -> Option<T> {
        match self {
            Self::Element(element) => {
                let cap = element.resolved();
                let mut canvases = cap.host.canvases.borrow_mut();
                canvases.get_mut(&cap.node).map(edit)
            }
            Self::Offscreen(backing) => backing.borrow_mut().canvas_mut().map(edit),
        }
    }

    fn mark_dirty(&self) {
        match self {
            Self::Element(element) => element.resolved().host.mark_dirty(),
            Self::Offscreen(backing) => offscreen::schedule_publication(backing),
        }
    }
}

#[derive(Trace, Finalize)]
pub(crate) struct Canvas {
    #[unsafe_ignore_trace]
    lease: BackingLease,
    origin_clean: Cell<bool>,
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

    fn new(size: (u32, u32), budget: &BackingBudget) -> Option<Self> {
        Self::with_alpha(size, budget, true)
    }

    fn with_alpha(size: (u32, u32), budget: &BackingBudget, alpha: bool) -> Option<Self> {
        if !Self::supports_size(size) {
            return None;
        }
        let lease = budget.reserve(size)?;
        let (width, height) = size;
        let format = if alpha { Format::ARgb32 } else { Format::Rgb24 };
        let surface = ImageSurface::create(format, width as i32, height as i32).ok()?;
        let draw = Drawing::new(&surface).ok()?;
        Some(Self {
            lease,
            origin_clean: Cell::new(true),
            size,
            surface,
            draw,
            style: Style::default(),
            saved: Vec::new(),
        })
    }

    pub(crate) fn rehome(&mut self, budget: &BackingBudget) -> bool {
        if Rc::ptr_eq(&self.lease.budget.0, &budget.0) {
            return true;
        }
        let Some(lease) = budget.reserve(self.size) else {
            return false;
        };
        self.lease = lease;
        true
    }

    fn bitmap(&self) -> Option<CanvasBitmap> {
        let (width, height) = self.size;
        if width == 0 || height == 0 {
            return None;
        }
        let mut rgba = vec![0; width as usize * height as usize * 4];
        self.read_region(0, 0, self.size, &mut rgba);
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
            Paint::Pattern(object) => object.downcast_ref::<pattern::Pattern>().is_some_and(|pattern| {
                self.origin_clean.set(self.origin_clean.get() && pattern.origin_clean());
                pattern.set_source(&self.draw, self.size, self.style.alpha, self.style.smoothing)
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
    let size = host.doc.borrow().canvas_bitmap_dimensions(node);
    let mut canvases = host.canvases.borrow_mut();
    if canvases
        .get(&node)
        .is_some_and(|canvas| canvas.size == size)
    {
        return true;
    }
    canvases.remove(&node);
    let Some(canvas) = Canvas::new(size, &host.canvas_budget) else {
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
    let cap = cap.current();
    if cap.host.doc.borrow().is_canvas_placeholder(cap.node) {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError", "A placeholder canvas is sized by its OffscreenCanvas", ctx));
    }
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
    if name.eq_ignore_ascii_case("width") || name.eq_ignore_ascii_case("height") {
        let doc = cap.host.doc.borrow();
        if doc.is_html_element(cap.node, "canvas") && !doc.is_canvas_placeholder(cap.node) {
            reset(&cap.host, cap.node);
        }
    }
}

fn require_origin_clean(cap: &ElCap, ctx: &mut Context) -> JsResult<()> {
    let size = cap.host.doc.borrow().canvas_bitmap_dimensions(cap.node);
    if cap.host.canvases.borrow().get(&cap.node)
        .is_some_and(|canvas| canvas.size == size && !canvas.origin_clean.get())
    {
        return Err(named_error("SecurityError", "Canvas contains cross-origin pixels", ctx)?);
    }
    Ok(())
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
    let cap = cap.current();
    if cap.host.doc.borrow().is_canvas_placeholder(cap.node) {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError", "The canvas has transferred rendering to an OffscreenCanvas", ctx));
    }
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
    install_context_methods(&object, ContextBinding::Bound(cap.capture()), ctx)?;
    cap.host.canvas_contexts.borrow_mut().push((cap.node, object.clone()));
    Ok(object.into())
}

#[derive(Clone, Trace, Finalize)]
enum ContextBinding {
    Bound(ElementCapture),
    Offscreen,
}

impl ContextBinding {
    fn target(&self, receiver: &JsValue) -> JsResult<CanvasTarget> {
        match self {
            Self::Bound(cap) => Ok(CanvasTarget::Element(cap.clone())),
            Self::Offscreen => offscreen::context_target(receiver),
        }
    }
}

fn install_context_methods(object: &JsObject, binding: ContextBinding, ctx: &mut Context) -> JsResult<()> {
    type RasterMethod = fn(&JsValue, &[JsValue], &CanvasTarget, &mut Context) -> JsResult<JsValue>;
    for (name, length, method) in [
        ("getImageData", 4, raster::read_pixels as RasterMethod),
        ("createImageData", 1, raster::create_pixels as RasterMethod),
        ("putImageData", 3, raster::put_pixels as RasterMethod),
        ("drawImage", 3, raster::draw_image as RasterMethod),
        ("createPattern", 2, pattern::create as RasterMethod),
    ] {
        let native = NativeFunction::from_copy_closure_with_captures(
            move |this, args, binding: &ContextBinding, ctx| {
                let target = binding.target(this)?;
                let result = method(this, args, &target, ctx);
                if let Some(element) = target.element() {
                    crate::bindings::finish_dom_operation(&element.host, ctx);
                }
                result
            },
            binding.clone(),
        );
        object.create_data_property_or_throw(
            js_string!(name),
            FunctionObjectBuilder::new(ctx.realm(), native)
                .name(js_string!(name))
                .length(length)
                .build(),
            ctx,
        )?;
    }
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
            |this, args, binding: &text::Binding, ctx| text::run(this, args, binding, ctx),
            text::Binding::new(binding.clone(), operation),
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
            |this, args, c: &Command, ctx| run(args, &c.binding.target(this)?, c.action, ctx),
            Command {
                binding: binding.clone(),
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
        ("imageSmoothingEnabled", StyleProperty::Smoothing),
        ("lineWidth", StyleProperty::LineWidth),
        ("font", StyleProperty::Text(text::Property::Font)),
        ("textAlign", StyleProperty::Text(text::Property::Align)),
        ("textBaseline", StyleProperty::Text(text::Property::Baseline)),
        ("direction", StyleProperty::Text(text::Property::Direction)),
    ] {
        let captures = Property {
            binding: binding.clone(),
            property,
        };
        let get = NativeFunction::from_copy_closure_with_captures(
            |this, _, c: &Property, _| Ok(get_style(&c.binding.target(this)?, c.property)),
            captures.clone(),
        );
        let set = NativeFunction::from_copy_closure_with_captures(
            |this, args, c: &Property, ctx| set_style(args, &c.binding.target(this)?, c.property, ctx),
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
    Ok(())
}

fn named_error(name: &str, message: &'static str, ctx: &mut Context) -> JsResult<JsError> {
    let error = JsNativeError::error().with_message(message).into_opaque(ctx);
    error.set(js_string!("name"), js_string!(name), true, ctx)?;
    Ok(JsError::from_opaque(error.into()))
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
    binding: ContextBinding,
    #[unsafe_ignore_trace]
    action: Action,
}

#[derive(Clone, Copy)]
enum StyleProperty {
    Fill,
    Stroke,
    Alpha,
    Smoothing,
    LineWidth,
    Text(text::Property),
}

#[derive(Clone, Trace, Finalize)]
struct Property {
    binding: ContextBinding,
    #[unsafe_ignore_trace]
    property: StyleProperty,
}

fn get_style(target: &CanvasTarget, property: StyleProperty) -> JsValue {
    if !target.ensure() {
        return JsValue::undefined();
    }
    target.with_canvas(|canvas| match property {
        StyleProperty::Fill => canvas.style.fill.value(),
        StyleProperty::Stroke => canvas.style.stroke.value(),
        StyleProperty::Alpha => canvas.style.alpha.into(),
        StyleProperty::Smoothing => canvas.style.smoothing.into(),
        StyleProperty::LineWidth => canvas.draw.line_width().into(),
        StyleProperty::Text(property) => JsString::from(canvas.style.text.get(property)).into(),
    }).unwrap_or_default()
}

fn set_style(
    args: &[JsValue],
    target: &CanvasTarget,
    property: StyleProperty,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let Some(value) = args.first() else {
        return Ok(JsValue::undefined());
    };
    if !target.ensure() {
        return Ok(JsValue::undefined());
    }
    match property {
        StyleProperty::Fill | StyleProperty::Stroke => {
            let paint = if let Some(object) = value.as_object().filter(|object| object.is::<pattern::Pattern>()) {
                Some(Paint::Pattern(object))
            } else if let Some(object) = value.as_object().filter(|object| object.is::<gradient::Gradient>()) {
                Some(Paint::Gradient(object))
            } else {
                let text = value.to_string(ctx)?.to_std_string_escaped();
                parse_color(&Tokenizer::tokenize(text.trim())).map(|color| Paint::Solid(text, color))
            };
            if let Some(paint) = paint {
                target.with_canvas_mut(|canvas| {
                    if matches!(property, StyleProperty::Fill) {
                        canvas.style.fill = paint;
                    } else {
                        canvas.style.stroke = paint;
                    }
                });
            }
        }
        StyleProperty::Alpha | StyleProperty::LineWidth => {
            let number = value.to_number(ctx)?;
            target.with_canvas_mut(|canvas| match property {
                StyleProperty::Alpha if (0.0..=1.0).contains(&number) => {
                    canvas.style.alpha = number
                }
                StyleProperty::LineWidth if number.is_finite() && number > 0.0 => {
                    canvas.draw.set_line_width(number)
                }
                _ => {}
            });
        }
        StyleProperty::Smoothing => {
            target.with_canvas_mut(|canvas| {
                canvas.style.smoothing = value.to_boolean();
            });
        }
        StyleProperty::Text(property) => {
            let value = value.to_string(ctx)?.to_std_string_escaped();
            target.with_canvas_mut(|canvas| {
                canvas.style.text.set(property, &value);
            });
        }
    }
    Ok(JsValue::undefined())
}

fn run(args: &[JsValue], target: &CanvasTarget, action: Action, ctx: &mut Context) -> JsResult<JsValue> {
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
    if !target.ensure() {
        return Ok(JsValue::undefined());
    }
    target.with_canvas_mut(|canvas| {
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
    });
    target.mark_dirty();
    Ok(JsValue::undefined())
}
