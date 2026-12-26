//! CanvasGradient bindings and paint sources.

use std::cell::RefCell;
use std::f64::consts::TAU;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{Context, JsData, JsError, JsNativeError, JsResult, JsValue, js_string};
use cairo::{
    Context as Drawing, Extend, Filter, Format, ImageSurface, LinearGradient, RadialGradient,
    SurfacePattern,
};
use donnatella_css::{Color, Tokenizer, parse_color};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Linear,
    Radial,
    Conic,
}

#[derive(Clone, Copy)]
enum Geometry {
    Linear([f64; 4]),
    Radial([f64; 6]),
    Conic { angle: f64, x: f64, y: f64 },
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Gradient {
    #[unsafe_ignore_trace]
    geometry: Geometry,
    #[unsafe_ignore_trace]
    stops: RefCell<Vec<(f64, Color)>>,
}

#[derive(Trace, Finalize, JsData)]
struct Prototype(JsObject);

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let prototype = JsObject::with_object_proto(ctx.intrinsics());
    let constructor: JsObject = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, _, _| {
            Err(JsNativeError::typ()
                .with_message("Illegal constructor")
                .into())
        }),
    )
    .name(js_string!("CanvasGradient"))
    .constructor(true)
    .build()
    .into();
    let add_stop = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(add_stop))
        .name(js_string!("addColorStop"))
        .length(2)
        .build();
    for (object, key, value) in [
        (
            &prototype,
            js_string!("addColorStop"),
            JsValue::from(add_stop),
        ),
        (
            &constructor,
            js_string!("prototype"),
            JsValue::from(prototype.clone()),
        ),
        (
            &prototype,
            js_string!("constructor"),
            JsValue::from(constructor.clone()),
        ),
    ] {
        object.define_property_or_throw(
            key,
            PropertyDescriptor::builder()
                .value(value)
                .writable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    ctx.insert_data(Prototype(prototype));
    ctx.register_global_property(
        js_string!("CanvasGradient"),
        constructor,
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )
}

pub(super) fn factory(name: &str, kind: Kind, ctx: &mut Context) -> JsObject {
    let native = NativeFunction::from_copy_closure(move |_, args, ctx| create(args, kind, ctx));
    FunctionObjectBuilder::new(ctx.realm(), native)
        .name(js_string!(name))
        .length(count(kind))
        .build()
        .into()
}

fn count(kind: Kind) -> usize {
    match kind {
        Kind::Linear => 4,
        Kind::Radial => 6,
        Kind::Conic => 3,
    }
}

fn create(args: &[JsValue], kind: Kind, ctx: &mut Context) -> JsResult<JsValue> {
    if args.len() < count(kind) {
        return Err(JsNativeError::typ()
            .with_message("Missing gradient coordinates")
            .into());
    }
    let mut values = [0.0; 6];
    for (out, arg) in values.iter_mut().zip(&args[..count(kind)]) {
        *out = finite(arg, ctx)?;
    }
    let geometry = match (kind, values) {
        (Kind::Linear, [x0, y0, x1, y1, ..]) => Geometry::Linear([x0, y0, x1, y1]),
        (Kind::Radial, [_, _, r0, _, _, r1]) if r0 < 0.0 || r1 < 0.0 => {
            return Err(named_error(
                "IndexSizeError",
                "Gradient radius must not be negative",
                ctx,
            )?);
        }
        (Kind::Radial, circles) => Geometry::Radial(circles),
        (Kind::Conic, [angle, x, y, ..]) => Geometry::Conic {
            angle: angle.rem_euclid(TAU),
            x,
            y,
        },
    };
    let prototype = ctx
        .get_data::<Prototype>()
        .map(|prototype| prototype.0.clone());
    Ok(JsObject::from_proto_and_data(
        prototype,
        Gradient {
            geometry,
            stops: RefCell::new(Vec::new()),
        },
    )
    .into())
}

fn finite(arg: &JsValue, ctx: &mut Context) -> JsResult<f64> {
    let number = arg.to_number(ctx)?;
    if !number.is_finite() {
        return Err(JsNativeError::typ()
            .with_message("Expected a finite number")
            .into());
    }
    Ok(number)
}

fn add_stop(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a CanvasGradient"))?;
    if !object.is::<Gradient>() || args.len() < 2 {
        return Err(JsNativeError::typ()
            .with_message("Expected a CanvasGradient and two arguments")
            .into());
    }
    let offset = finite(&args[0], ctx)?;
    let value = args[1].to_string(ctx)?.to_std_string_escaped();
    if !(0.0..=1.0).contains(&offset) {
        return Err(named_error(
            "IndexSizeError",
            "Color stop offset is outside [0, 1]",
            ctx,
        )?);
    }
    let color = if value.trim().eq_ignore_ascii_case("currentcolor") {
        Some(Color::BLACK)
    } else {
        parse_color(&Tokenizer::tokenize(value.trim()))
    };
    let Some(color) = color else {
        return Err(named_error("SyntaxError", "Invalid gradient color", ctx)?);
    };
    let gradient = object
        .downcast_ref::<Gradient>()
        .expect("checked gradient receiver");
    let mut stops = gradient.stops.borrow_mut();
    let index = stops.partition_point(|&(previous, _)| previous <= offset);
    stops.insert(index, (offset, color));
    Ok(JsValue::undefined())
}

fn named_error(name: &str, message: &'static str, ctx: &mut Context) -> JsResult<JsError> {
    let error = JsNativeError::error()
        .with_message(message)
        .into_opaque(ctx);
    error.set(js_string!("name"), js_string!(name), true, ctx)?;
    Ok(JsError::from_opaque(error.into()))
}

impl Gradient {
    pub(super) fn set_source(
        &self,
        draw: &Drawing,
        size: (u32, u32),
        alpha: f64,
        stroke: bool,
    ) -> bool {
        let stops = self.stops.borrow();
        if stops.is_empty() {
            return false;
        }
        let configure = |pattern: &cairo::Gradient| {
            pattern.set_extend(Extend::Pad);
            for &(position, color) in stops.iter() {
                pattern.add_color_stop_rgba(
                    position,
                    f64::from(color.r) / 255.0,
                    f64::from(color.g) / 255.0,
                    f64::from(color.b) / 255.0,
                    color.a * alpha,
                );
            }
            pattern.status().is_ok() && draw.set_source(pattern).is_ok()
        };
        match self.geometry {
            Geometry::Linear([x0, y0, x1, y1]) if (x0, y0) != (x1, y1) => {
                configure(&LinearGradient::new(x0, y0, x1, y1))
            }
            Geometry::Radial([x0, y0, r0, x1, y1, r1]) if (x0, y0, r0) != (x1, y1, r1) => {
                configure(&RadialGradient::new(x0, y0, r0, x1, y1, r1))
            }
            Geometry::Conic { angle, x, y } => {
                conic_source(draw, size, stroke, (angle, x, y), &stops, alpha).is_some()
            }
            _ => false,
        }
    }
}

/// Rasterize only the device-space bounds of this draw, leaving Cairo to
/// apply the actual path coverage and clip.
fn conic_source(
    draw: &Drawing,
    size: (u32, u32),
    stroke: bool,
    (angle, x, y): (f64, f64, f64),
    stops: &[(f64, Color)],
    alpha: f64,
) -> Option<()> {
    let (left, top, right, bottom) = if stroke {
        draw.stroke_extents()
    } else {
        draw.fill_extents()
    }
    .ok()?;
    let (clip_left, clip_top, clip_right, clip_bottom) = draw.clip_extents().ok()?;
    let (left, top) = (left.max(clip_left), top.max(clip_top));
    let (right, bottom) = (right.min(clip_right), bottom.min(clip_bottom));
    if left >= right || top >= bottom {
        return None;
    }
    let mut matrix = draw.matrix();
    let inverse = matrix.try_invert().ok()?;
    let points = [(left, top), (left, bottom), (right, top), (right, bottom)]
        .map(|(x, y)| matrix.transform_point(x, y));
    let bounds = |axis: fn((f64, f64)) -> f64, limit: u32| {
        let low = points
            .iter()
            .copied()
            .map(axis)
            .fold(f64::INFINITY, f64::min);
        let high = points
            .iter()
            .copied()
            .map(axis)
            .fold(f64::NEG_INFINITY, f64::max);
        (
            low.floor().clamp(0.0, f64::from(limit)) as i32,
            high.ceil().clamp(0.0, f64::from(limit)) as i32,
        )
    };
    let (x0, x1) = bounds(|point| point.0, size.0);
    let (y0, y1) = bounds(|point| point.1, size.1);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let mut surface = ImageSurface::create(Format::ARgb32, x1 - x0, y1 - y0).ok()?;
    let stride = surface.stride() as usize;
    {
        let mut data = surface.data().ok()?;
        for (row, py) in data.chunks_exact_mut(stride).zip(y0..y1) {
            for (pixel, px) in row.chunks_exact_mut(4).zip(x0..x1) {
                let (ux, uy) = inverse.transform_point(f64::from(px) + 0.5, f64::from(py) + 0.5);
                let t = ((uy - y).atan2(ux - x) - angle).rem_euclid(TAU) / TAU;
                let pixel_value = sample(stops, t, alpha);
                pixel.copy_from_slice(&pixel_value.to_ne_bytes());
            }
        }
    }
    matrix.set_x0(matrix.x0() - f64::from(x0));
    matrix.set_y0(matrix.y0() - f64::from(y0));
    let pattern = SurfacePattern::create(&surface);
    pattern.set_matrix(matrix);
    pattern.set_filter(Filter::Nearest);
    draw.set_source(pattern).ok()
}

fn sample(stops: &[(f64, Color)], offset: f64, global_alpha: f64) -> u32 {
    let upper = stops.partition_point(|&(position, _)| position <= offset);
    let (from, to, t) = if upper == 0 {
        (stops[0].1, stops[0].1, 0.0)
    } else if upper == stops.len() {
        (stops[upper - 1].1, stops[upper - 1].1, 0.0)
    } else {
        let (start, from) = stops[upper - 1];
        let (end, to) = stops[upper];
        (from, to, (offset - start) / (end - start))
    };
    let mix = |a: f64, b: f64| a + (b - a) * t;
    let alpha = mix(from.a, to.a) * global_alpha;
    let channel = |a: u8, b: u8| (mix(f64::from(a), f64::from(b)) * alpha).round() as u32;
    ((alpha * 255.0).round() as u32) << 24
        | channel(from.r, to.r) << 16
        | channel(from.g, to.g) << 8
        | channel(from.b, to.b)
}
