//! Image snapshots used as repeating Canvas 2D paint sources.

use std::cell::Cell;
use std::rc::Rc;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsValue};
use cairo::{Context as Drawing, Extend, Filter, Format, ImageSurface, Matrix, SurfacePattern};

use crate::bindings::{ElCap, ElementData};
use crate::dom_exception::new_error;
use crate::host::DomHost;

use super::raster::{copy_image_surface, surface_from_rgba};
use super::{ensure_canvas, Canvas};

#[derive(Clone, Copy)]
enum Repetition {
    Both,
    Horizontal,
    Vertical,
    None,
}

impl Repetition {
    fn parse(value: &str, ctx: &mut Context) -> JsResult<Self> {
        Ok(match value {
            "" | "repeat" => Self::Both,
            "repeat-x" => Self::Horizontal,
            "repeat-y" => Self::Vertical,
            "no-repeat" => Self::None,
            _ => return Err(new_error("SyntaxError", "Invalid pattern repetition", ctx)),
        })
    }
}

#[derive(Trace, Finalize, JsData)]
struct Prototype(JsObject);

#[derive(Trace, Finalize, JsData)]
pub(super) struct Pattern {
    #[unsafe_ignore_trace]
    image: ImageSurface,
    #[unsafe_ignore_trace]
    scale: Matrix,
    #[unsafe_ignore_trace]
    transform: Cell<Matrix>,
    #[unsafe_ignore_trace]
    repetition: Repetition,
    origin_clean: bool,
}

pub(super) fn install(ctx: &mut Context) -> JsResult<()> {
    let prototype = JsObject::with_object_proto(ctx.intrinsics());
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, _, _| {
            Err(JsNativeError::typ()
                .with_message("Illegal constructor")
                .into())
        }),
    )
    .name(js_string!("CanvasPattern"))
    .constructor(true)
    .build();
    let transform =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(set_transform))
            .name(js_string!("setTransform"))
            .build();
    for (key, value) in [
        (js_string!("setTransform"), JsValue::from(transform)),
        (
            js_string!("constructor"),
            JsValue::from(constructor.clone()),
        ),
    ] {
        prototype.define_property_or_throw(
            key,
            PropertyDescriptor::builder()
                .value(value)
                .writable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    prototype.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!("CanvasPattern"))
            .configurable(true)
            .build(),
        ctx,
    )?;
    constructor.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder()
            .value(prototype.clone())
            .build(),
        ctx,
    )?;
    ctx.realm().host_defined_mut().insert(Prototype(prototype));
    ctx.register_global_property(
        js_string!("CanvasPattern"),
        constructor,
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )
}

pub(super) fn create(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let [source, repeat, ..] = args else {
        return Err(JsNativeError::typ()
            .with_message("Missing createPattern arguments")
            .into());
    };
    if super::bitmap::is_bitmap(source) {
        let repeat = repetition_string(repeat, ctx)?;
        let snapshot = super::bitmap::snapshot(source, ctx)?;
        let repetition = Repetition::parse(&repeat, ctx)?;
        return Ok(pattern_object(
            snapshot.surface,
            Matrix::identity(),
            repetition,
            snapshot.origin_clean,
            ctx,
        ));
    }
    let element = source
        .as_object()
        .and_then(|object| {
            object
                .downcast_ref::<ElementData>()
                .map(|element| element.identity.clone())
        })
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a canvas image source"))?;
    let repeat = repetition_string(repeat, ctx)?;
    let location = element.location();
    let (host, node) = (location.host, location.node);
    let doc = host.doc.borrow();
    let mut origin_clean;
    let repetition;
    let (image, logical_size) = if doc.is_html_element(node, "canvas") {
        let size = doc.canvas_dimensions(node);
        if size.0 == 0 || size.1 == 0 {
            return Err(new_error(
                "InvalidStateError",
                "Canvas source has no pixels",
                ctx,
            ));
        }
        drop(doc);
        repetition = Repetition::parse(&repeat, ctx)?;
        if !ensure_canvas(&host, node) {
            return Ok(JsValue::null());
        }
        let canvases = host.canvases.borrow();
        let source = &canvases[&node];
        origin_clean = source.origin_clean.get();
        let Some(copy) = copy_image_surface(&source.surface, size) else {
            return Ok(JsValue::null());
        };
        (copy, size)
    } else if doc.is_html_element(node, "img") {
        drop(doc);
        let requests = host.image_requests.borrow();
        let Some(request) = requests.get(&node) else {
            return Ok(JsValue::null());
        };
        let Some(size) = request.natural_size else {
            if request.url.is_empty() {
                return Ok(JsValue::null());
            }
            return Err(new_error(
                "InvalidStateError",
                "Image source failed to load",
                ctx,
            ));
        };
        let Some(bitmap) = &request.bitmap else {
            return Ok(JsValue::null());
        };
        if size.0 == 0 || size.1 == 0 || !Canvas::supports_size(bitmap.natural_size()) {
            return Ok(JsValue::null());
        }
        repetition = Repetition::parse(&repeat, ctx)?;
        let Ok(surface) = surface_from_rgba(
            (bitmap.width as i32, bitmap.height as i32),
            bitmap.rgba.chunks_exact(4),
        ) else {
            return Ok(JsValue::null());
        };
        origin_clean = request.origin_clean;
        (surface, size)
    } else if doc.is_html_element(node, "video")
        || doc.element_namespace(node) == Some(&donnatella_dom::Namespace::Svg)
            && doc.element_name(node) == Some("image")
    {
        return Ok(JsValue::null());
    } else {
        return Err(JsNativeError::typ()
            .with_message("Expected a canvas image source")
            .into());
    };
    if !Rc::ptr_eq(&host, &cap.host) {
        let origin = |host: &DomHost| {
            host.doc
                .borrow()
                .url
                .as_deref()
                .and_then(|url| donnatella_net::Url::parse(url).ok())
        };
        origin_clean &= !host.opaque_origin.get()
            && !cap.host.opaque_origin.get()
            && origin(&host)
                .zip(origin(&cap.host))
                .is_some_and(|(a, b)| a.same_http_origin(&b));
    }
    let scale = Matrix::new(
        f64::from(logical_size.0) / f64::from(image.width()),
        0.0,
        0.0,
        f64::from(logical_size.1) / f64::from(image.height()),
        0.0,
        0.0,
    );
    Ok(pattern_object(image, scale, repetition, origin_clean, ctx))
}

fn repetition_string(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    if value.is_null() {
        Ok(String::new())
    } else {
        Ok(value.to_string(ctx)?.to_std_string_escaped())
    }
}

fn pattern_object(
    image: ImageSurface,
    scale: Matrix,
    repetition: Repetition,
    origin_clean: bool,
    ctx: &Context,
) -> JsValue {
    let prototype = ctx
        .realm()
        .host_defined()
        .get::<Prototype>()
        .map(|prototype| prototype.0.clone());
    JsObject::from_proto_and_data(
        prototype,
        Pattern {
            image,
            scale,
            repetition,
            origin_clean,
            transform: Cell::new(Matrix::identity()),
        },
    )
    .into()
}

fn set_transform(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let pattern = this
        .as_object()
        .filter(|object| object.is::<Pattern>())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a CanvasPattern"))?;
    let mut values = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    if let Some(value) = args.first().filter(|value| !value.is_null_or_undefined()) {
        let dict = value
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("Expected a 2D matrix dictionary"))?;
        let names = [
            ("a", "m11"),
            ("b", "m12"),
            ("c", "m21"),
            ("d", "m22"),
            ("e", "m41"),
            ("f", "m42"),
        ];
        for (out, (short, long)) in values.iter_mut().zip(names) {
            let short = dict.get(js_string!(short), ctx)?;
            let long = dict.get(js_string!(long), ctx)?;
            let mut number = |value: JsValue| {
                if value.is_undefined() {
                    Ok(None)
                } else {
                    value.to_number(ctx).map(Some)
                }
            };
            let (short, long) = (number(short)?, number(long)?);
            if let (Some(first), Some(second)) = (short, long) {
                if first != second && !(first.is_nan() && second.is_nan()) {
                    return Err(JsNativeError::typ()
                        .with_message("Conflicting 2D matrix components")
                        .into());
                }
            }
            *out = short.or(long).unwrap_or(*out);
        }
    }
    if values.iter().all(|value| value.is_finite()) {
        let [a, b, c, d, e, f] = values;
        pattern
            .downcast_ref::<Pattern>()
            .expect("checked receiver")
            .transform
            .set(Matrix::new(a, b, c, d, e, f));
    }
    Ok(JsValue::undefined())
}

impl Pattern {
    pub(super) fn origin_clean(&self) -> bool {
        self.origin_clean
    }

    pub(super) fn set_source(
        &self,
        draw: &Drawing,
        size: (u32, u32),
        alpha: f64,
        smooth: bool,
    ) -> bool {
        let transform = Matrix::multiply(&self.scale, &self.transform.get());
        let Some(inverse) = invert(transform).filter(|_| alpha != 0.0) else {
            draw.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            return true;
        };
        let tile = SurfacePattern::create(&self.image);
        tile.set_filter(if smooth {
            Filter::Bilinear
        } else {
            Filter::Nearest
        });
        tile.set_extend(Extend::Repeat);
        if alpha == 1.0
            && (matches!(self.repetition, Repetition::Both)
                || matches!(self.repetition, Repetition::None) && !smooth)
        {
            if matches!(self.repetition, Repetition::None) {
                tile.set_extend(Extend::None);
            }
            tile.set_matrix(inverse);
            return draw.set_source(tile).is_ok();
        }
        // Cairo repeats in both axes or neither. Paint into device coordinates
        // to clip single-axis repetition without changing the destination path.
        self.raster_source(draw, size, transform, &tile, alpha)
            .is_some()
    }

    fn raster_source(
        &self,
        draw: &Drawing,
        size: (u32, u32),
        transform: Matrix,
        tile: &SurfacePattern,
        alpha: f64,
    ) -> Option<()> {
        let backing = ImageSurface::create(Format::ARgb32, size.0 as i32, size.1 as i32).ok()?;
        let layer = Drawing::new(&backing).ok()?;
        let matrix = Matrix::multiply(&transform, &draw.matrix());
        invert(matrix)?;
        layer.set_matrix(matrix);
        let (mut left, mut top, mut right, mut bottom) = layer.clip_extents().ok()?;
        if !matches!(self.repetition, Repetition::Both | Repetition::Horizontal) {
            left = left.max(0.0);
            right = right.min(f64::from(self.image.width()));
        }
        if !matches!(self.repetition, Repetition::Both | Repetition::Vertical) {
            top = top.max(0.0);
            bottom = bottom.min(f64::from(self.image.height()));
        }
        if left < right && top < bottom {
            layer.rectangle(left, top, right - left, bottom - top);
            layer.clip();
            layer.set_source(tile).ok()?;
            layer.paint_with_alpha(alpha).ok()?;
        }
        let result = SurfacePattern::create(&backing);
        result.set_matrix(draw.matrix());
        result.set_filter(Filter::Nearest);
        draw.set_source(result).ok()
    }
}

fn invert(matrix: Matrix) -> Option<Matrix> {
    let finite = |m: Matrix| {
        [m.xx(), m.xy(), m.yx(), m.yy(), m.x0(), m.y0()]
            .into_iter()
            .all(f64::is_finite)
    };
    if !finite(matrix) {
        return None;
    }
    matrix.try_invert().ok().filter(|inverse| finite(*inverse))
}
