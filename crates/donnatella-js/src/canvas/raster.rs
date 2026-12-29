//! Canvas bitmap readback, pixel writes and drawing from canvas or image sources.

use std::rc::Rc;

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::{JsArrayBuffer, JsUint8ClampedArray};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::Attribute;
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsValue};
use cairo::{
    Context as Drawing, Extend, Filter, Format, ImageSurface, Matrix, Operator, SurfacePattern,
};

use super::{ensure_canvas, named_error, Canvas, CanvasTarget};
use crate::bindings::ElementData;

#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct ImageData {
    size: (u32, u32),
    data: JsObject,
}

impl ImageData {
    fn pixel_buffer(&self, ctx: &mut Context) -> JsResult<(JsArrayBuffer, usize)> {
        let data = JsUint8ClampedArray::from_object(self.data.clone())?;
        let offset = data.byte_offset(ctx)?;
        let buffer = data
            .buffer(ctx)?
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid ImageData data"))?;
        let buffer = JsArrayBuffer::from_object(buffer)?;
        Ok((buffer, offset))
    }

    pub(super) fn snapshot(&self, ctx: &mut Context) -> JsResult<Option<ImageSurface>> {
        if !Canvas::supports_size(self.size) {
            return Ok(None);
        }
        let (buffer, offset) = self.pixel_buffer(ctx)?;
        let len = image_data_len(self.size, ctx)?;
        let contents = buffer.data();
        let Some(rgba) = contents
            .as_deref()
            .and_then(|bytes| bytes.get(offset..offset.saturating_add(len)))
        else {
            return Ok(None);
        };
        Ok(surface_from_rgba(
            (self.size.0 as i32, self.size.1 as i32),
            rgba.chunks_exact(4),
        )
        .ok())
    }
}

impl Class for ImageData {
    const NAME: &'static str = "ImageData";
    const LENGTH: usize = 2;

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        for (name, getter) in [
            ("width", width as Getter),
            ("height", height as Getter),
            ("data", data as Getter),
            ("colorSpace", color_space as Getter),
            ("pixelFormat", pixel_format as Getter),
        ] {
            let function = FunctionObjectBuilder::new(
                class.context().realm(),
                NativeFunction::from_fn_ptr(getter),
            )
            .name(js_string!(format!("get {name}")))
            .build();
            class.accessor(
                js_string!(name),
                Some(function),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            );
        }
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("ImageData"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        if args.len() < 2 {
            return Err(JsNativeError::typ()
                .with_message("ImageData needs two arguments")
                .into());
        }
        if let Some(object) = args[0].as_object() {
            if let Ok(data) = JsUint8ClampedArray::from_object(object.clone()) {
                let width = args[1].to_u32(ctx)?;
                let height = args
                    .get(2)
                    .filter(|value| !value.is_undefined())
                    .map(|value| value.to_u32(ctx))
                    .transpose()?;
                check_settings(args.get(3), ctx)?;
                let len = data.length(ctx)?;
                if len == 0 || len % 4 != 0 {
                    return Err(named_error(
                        "InvalidStateError",
                        "Invalid ImageData array length",
                        ctx,
                    )?);
                }
                if width == 0 || (len / 4) % width as usize != 0 {
                    return Err(named_error(
                        "IndexSizeError",
                        "Array does not match ImageData width",
                        ctx,
                    )?);
                }
                let rows = u32::try_from(len / 4 / width as usize).unwrap_or(u32::MAX);
                if height.is_some_and(|height| height != rows) {
                    return Err(named_error(
                        "IndexSizeError",
                        "Array does not match ImageData height",
                        ctx,
                    )?);
                }
                image_data_len((width, rows), ctx)?;
                return Ok(Self {
                    size: (width, rows),
                    data: object,
                });
            }
        }
        let size = (args[0].to_u32(ctx)?, args[1].to_u32(ctx)?);
        check_settings(args.get(2), ctx)?;
        Self::blank(size, ctx)
    }
}

type Getter = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

impl ImageData {
    fn blank(size: (u32, u32), ctx: &mut Context) -> JsResult<Self> {
        let len = image_data_len(size, ctx)?;
        let buffer = JsArrayBuffer::new(len, ctx)?;
        let data = JsUint8ClampedArray::from_array_buffer(buffer, ctx)?;
        Ok(Self {
            size,
            data: data.into(),
        })
    }
}

fn image_data_len((width, height): (u32, u32), ctx: &mut Context) -> JsResult<usize> {
    if width == 0 || height == 0 {
        return Err(named_error(
            "IndexSizeError",
            "ImageData dimensions must be nonzero",
            ctx,
        )?);
    }
    if u64::from(width) * u64::from(height) > 16_777_216 {
        return Err(JsNativeError::range()
            .with_message("ImageData is too large")
            .into());
    }
    Ok(width as usize * height as usize * 4)
}

fn image_data(value: &JsValue) -> JsResult<ImageData> {
    value
        .as_object()
        .and_then(|object| object.downcast_ref::<ImageData>().map(|data| data.clone()))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected an ImageData object")
                .into()
        })
}

fn width(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(image_data(this)?.size.0.into())
}

fn height(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(image_data(this)?.size.1.into())
}

fn data(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(image_data(this)?.data.clone().into())
}

fn color_space(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    image_data(this)?;
    Ok(js_string!("srgb").into())
}

fn pixel_format(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    image_data(this)?;
    Ok(js_string!("rgba-unorm8").into())
}

fn check_settings(value: Option<&JsValue>, ctx: &mut Context) -> JsResult<()> {
    let Some(value) = value.filter(|value| !value.is_null_or_undefined()) else {
        return Ok(());
    };
    let object = value
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected ImageData settings"))?;
    for (name, supported) in [("colorSpace", "srgb"), ("pixelFormat", "rgba-unorm8")] {
        let value = object.get(js_string!(name), ctx)?;
        if !value.is_undefined() && value.to_string(ctx)?.to_std_string_lossy() != supported {
            return Err(JsNativeError::typ()
                .with_message("Unsupported ImageData settings")
                .into());
        }
    }
    Ok(())
}

/// Convert WebIDL [EnforceRange] long inputs before working with coordinates.
fn integers<const N: usize>(args: &[JsValue], ctx: &mut Context) -> JsResult<[i32; N]> {
    if args.len() < N {
        return Err(JsNativeError::typ()
            .with_message("Missing pixel coordinates")
            .into());
    }
    let mut result = [0; N];
    for (result, value) in result.iter_mut().zip(args) {
        let number = value.to_number(ctx)?.trunc();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number) {
            return Err(JsNativeError::typ()
                .with_message("Pixel coordinate is out of range")
                .into());
        }
        *result = number as i32;
    }
    Ok(result)
}

pub(super) fn create_pixels(
    _: &JsValue,
    args: &[JsValue],
    _: &CanvasTarget,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let size = if let [source] = args {
        image_data(source)?.size
    } else {
        let [w, h] = integers::<2>(args, ctx)?;
        check_settings(args.get(2), ctx)?;
        (w.unsigned_abs(), h.unsigned_abs())
    };
    Ok(ImageData::from_data(ImageData::blank(size, ctx)?, ctx)?.into())
}

pub(super) fn read_pixels(
    _: &JsValue,
    args: &[JsValue],
    target: &CanvasTarget,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let [x, y, w, h] = integers::<4>(args, ctx)?;
    check_settings(args.get(4), ctx)?;
    let size = (w.unsigned_abs(), h.unsigned_abs());
    let len = image_data_len(size, ctx)?;
    let mut rgba = vec![0; len];
    if target.ensure() {
        let clean = target.with_canvas(|canvas| {
            if !canvas.origin_clean.get() {
                return false;
            }
            canvas.read_region(
                i64::from(x) + i64::from(w.min(0)),
                i64::from(y) + i64::from(h.min(0)),
                size,
                &mut rgba,
            );
            true
        });
        if clean == Some(false) {
            return Err(named_error(
                "SecurityError",
                "Canvas contains cross-origin pixels",
                ctx,
            )?);
        }
    }
    let data = JsUint8ClampedArray::from_iter(rgba, ctx)?.into();
    Ok(ImageData::from_data(ImageData { size, data }, ctx)?.into())
}

impl Canvas {
    pub(super) fn read_region(&self, x: i64, y: i64, (w, h): (u32, u32), rgba: &mut [u8]) {
        let stride = self.surface.stride() as usize;
        let opaque = self.surface.format() == Format::Rgb24;
        let left = x.max(0);
        let right = (x + i64::from(w)).min(i64::from(self.size.0));
        let top = y.max(0);
        let bottom = (y + i64::from(h)).min(i64::from(self.size.1));
        if left >= right || top >= bottom {
            return;
        }
        let width = (right - left) as usize;
        let _ = self.surface.with_data(|data| {
            for row in top..bottom {
                let from = row as usize * stride + left as usize * 4;
                let to = ((row - y) as usize * w as usize + (left - x) as usize) * 4;
                let src = data[from..from + width * 4].chunks_exact(4);
                let dst = rgba[to..to + width * 4].chunks_exact_mut(4);
                for (src, dst) in src.zip(dst) {
                    let argb = u32::from_ne_bytes([src[0], src[1], src[2], src[3]]);
                    let alpha = if opaque { 255 } else { argb >> 24 };
                    if alpha != 0 {
                        let straight =
                            |shift: u32| (((argb >> shift) & 255) * 255 + alpha / 2) / alpha;
                        dst.copy_from_slice(&[
                            straight(16).min(255) as u8,
                            straight(8).min(255) as u8,
                            straight(0).min(255) as u8,
                            alpha as u8,
                        ]);
                    }
                }
            }
        });
    }
}

pub(super) fn put_pixels(
    _: &JsValue,
    args: &[JsValue],
    target: &CanvasTarget,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let Some((first, rest)) = args.split_first() else {
        return Err(JsNativeError::typ()
            .with_message("Missing ImageData")
            .into());
    };
    let image = image_data(first)?;
    let (width, height) = (i64::from(image.size.0), i64::from(image.size.1));
    let [x, y, left, top, dirty_width, dirty_height] = if rest.len() >= 6 {
        integers::<6>(rest, ctx)?.map(i64::from)
    } else {
        let [x, y] = integers::<2>(rest, ctx)?.map(i64::from);
        [x, y, 0, 0, width, height]
    };

    let (buffer, offset) = image.pixel_buffer(ctx)?;
    let len = image_data_len(image.size, ctx)?;
    let contents = buffer.data();
    let Some(rgba) = contents
        .as_deref()
        .and_then(|bytes| bytes.get(offset..offset.saturating_add(len)))
    else {
        return Err(named_error(
            "InvalidStateError",
            "ImageData buffer is detached or resized",
            ctx,
        )?);
    };

    if !target.ensure() {
        return Ok(JsValue::undefined());
    }
    target.with_canvas(|canvas| {
        let right = left + dirty_width.max(0);
        let bottom = top + dirty_height.max(0);
        let left = (left + dirty_width.min(0)).max(0).max(-x);
        let top = (top + dirty_height.min(0)).max(0).max(-y);
        let right = right.min(width).min(i64::from(canvas.size.0) - x);
        let bottom = bottom.min(height).min(i64::from(canvas.size.1) - y);
        if left >= right || top >= bottom {
            return;
        }
        let size = ((right - left) as i32, (bottom - top) as i32);
        let image = surface_from_rgba(
            size,
            (top..bottom).flat_map(|row| {
                let from = (row * width + left) as usize * 4;
                rgba[from..from + size.0 as usize * 4].chunks_exact(4)
            }),
        );
        if let Ok(image) = image {
            let draw = &canvas.draw;
            if draw.save().is_ok() {
                draw.identity_matrix();
                draw.reset_clip();
                draw.set_operator(Operator::Source);
                if draw
                    .set_source_surface(image, (x + left) as f64, (y + top) as f64)
                    .is_ok()
                {
                    // A transparent source outside the image must not clear that part of the canvas.
                    let Ok(path) = draw.copy_path() else {
                        let _ = draw.restore();
                        return;
                    };
                    draw.new_path();
                    draw.rectangle(
                        (x + left) as f64,
                        (y + top) as f64,
                        f64::from(size.0),
                        f64::from(size.1),
                    );
                    let _ = draw.fill();
                    draw.append_path(&path);
                    target.mark_dirty();
                }
                let _ = draw.restore();
            }
        }
    });
    Ok(JsValue::undefined())
}

pub(super) fn surface_from_rgba<'a>(
    (width, height): (i32, i32),
    pixels: impl Iterator<Item = &'a [u8]>,
) -> Result<ImageSurface, cairo::Error> {
    let mut bytes = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in pixels {
        let alpha = u32::from(pixel[3]);
        let premultiply = |channel| (u32::from(channel) * alpha + 127) / 255;
        let argb = alpha << 24
            | premultiply(pixel[0]) << 16
            | premultiply(pixel[1]) << 8
            | premultiply(pixel[2]);
        bytes.extend(argb.to_ne_bytes());
    }
    ImageSurface::create_for_data(bytes, Format::ARgb32, width, height, width * 4)
}

#[derive(Clone, Copy)]
struct Rectangle {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl From<[f64; 4]> for Rectangle {
    fn from([x, y, width, height]: [f64; 4]) -> Self {
        Self {
            x: x + width.min(0.0),
            y: y + height.min(0.0),
            width: width.abs(),
            height: height.abs(),
        }
    }
}

pub(super) fn draw_image(
    _: &JsValue,
    args: &[JsValue],
    target: &CanvasTarget,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let count = match args.len() {
        3..=4 => 2,
        5..=8 => 4,
        9.. => 8,
        _ => {
            return Err(JsNativeError::typ()
                .with_message("Missing drawImage arguments")
                .into());
        }
    };
    let bitmap_source = super::bitmap::is_bitmap(&args[0]);
    let offscreen = super::offscreen::backing(&args[0]);
    let element = args[0].as_object().and_then(|object| {
        object
            .downcast_ref::<ElementData>()
            .map(|source| source.identity.clone())
    });
    if !bitmap_source && offscreen.is_none() && element.is_none() {
        return Err(JsNativeError::typ()
            .with_message("Expected a canvas image source")
            .into());
    }
    let mut coordinates = [0.0; 8];
    for (coordinate, value) in coordinates.iter_mut().zip(&args[1..=count]) {
        *coordinate = value.to_number(ctx)?;
    }
    if coordinates.iter().any(|coordinate| !coordinate.is_finite()) {
        return Ok(JsValue::undefined());
    }
    if bitmap_source || offscreen.is_some() {
        let source = if let Some(backing) = offscreen {
            let freeze = matches!(target, CanvasTarget::Offscreen(dest)
                if boa_engine::gc::Gc::ptr_eq(dest, &backing));
            super::offscreen::image_source(&backing, target.owner().as_ref(), freeze, ctx)?
        } else {
            Some(super::bitmap::snapshot(&args[0], ctx)?)
        };
        if let Some(source) = source {
            if let Some((rect, matrix)) = image_rectangles(count, coordinates, source.size()) {
                paint_source(target, &source.surface, rect, matrix, source.origin_clean);
            }
        }
        return Ok(JsValue::undefined());
    }
    let location = element.expect("checked element source").location();
    let (source_host, source_node) = (location.host, location.node);
    let doc = source_host.doc.borrow();
    let (size, raster, mut clean) = if doc.is_html_element(source_node, "canvas") {
        let size = doc.canvas_bitmap_dimensions(source_node);
        if size.0 == 0 || size.1 == 0 {
            return Err(named_error(
                "InvalidStateError",
                "Canvas source has no pixels",
                ctx,
            )?);
        }
        (size, None, true)
    } else if super::is_image_source(&doc, source_node) {
        let requests = source_host.image_requests.borrow();
        let Some(request) = requests.get(&source_node) else {
            return Ok(JsValue::undefined());
        };
        let Some(size) = request.natural_size else {
            return Err(named_error(
                "InvalidStateError",
                "Image source failed to load",
                ctx,
            )?);
        };
        let Some(bitmap) = &request.bitmap else {
            return Ok(JsValue::undefined());
        };
        if size.0 == 0 || size.1 == 0 || !Canvas::supports_size(bitmap.natural_size()) {
            return Ok(JsValue::undefined());
        }
        (size, Some(bitmap.clone()), request.origin_clean)
    } else if doc.is_html_element(source_node, "video") {
        return Ok(JsValue::undefined());
    } else {
        return Err(JsNativeError::typ()
            .with_message("Expected a canvas image source")
            .into());
    };
    drop(doc);
    let same_canvas = target
        .element()
        .is_some_and(|dest| Rc::ptr_eq(&source_host, &dest.host) && source_node == dest.node);
    clean &= target.shares_origin_with(Some(&source_host));
    let Some((rect, mut matrix)) = image_rectangles(count, coordinates, size) else {
        return Ok(JsValue::undefined());
    };
    if !target.ensure() {
        return Ok(JsValue::undefined());
    }
    let source = if let Some(bitmap) = raster {
        let raster_x = f64::from(bitmap.width) / f64::from(size.0);
        let raster_y = f64::from(bitmap.height) / f64::from(size.1);
        matrix = Matrix::new(
            matrix.xx() * raster_x,
            0.0,
            0.0,
            matrix.yy() * raster_y,
            matrix.x0() * raster_x,
            matrix.y0() * raster_y,
        );
        let Ok(surface) = surface_from_rgba(
            (bitmap.width as i32, bitmap.height as i32),
            bitmap.rgba.chunks_exact(4),
        ) else {
            return Ok(JsValue::undefined());
        };
        surface
    } else {
        if !ensure_canvas(&source_host, source_node) {
            return Ok(JsValue::undefined());
        }
        let canvases = source_host.canvases.borrow();
        let canvas = &canvases[&source_node];
        clean &= canvas.origin_clean.get();
        let source = canvas.surface.clone();
        if same_canvas {
            let Some(copy) = copy_image_surface(&source, size) else {
                return Ok(JsValue::undefined());
            };
            copy
        } else {
            source
        }
    };
    paint_source(target, &source, rect, matrix, clean);
    Ok(JsValue::undefined())
}

fn image_rectangles(
    count: usize,
    coordinates: [f64; 8],
    size: (u32, u32),
) -> Option<(Rectangle, Matrix)> {
    let default_source = [0.0, 0.0, f64::from(size.0), f64::from(size.1)];
    let (src, dst) = match (count, coordinates) {
        (2, [x, y, ..]) => (default_source, [x, y, default_source[2], default_source[3]]),
        (4, [x, y, w, h, ..]) => (default_source, [x, y, w, h]),
        (_, [x, y, w, h, dx, dy, dw, dh]) => ([x, y, w, h], [dx, dy, dw, dh]),
    };
    let src = Rectangle::from(src);
    let dst = Rectangle::from(dst);
    mapped_rect(src, dst, size)
}

fn paint_source(
    target: &CanvasTarget,
    source: &ImageSurface,
    rect: Rectangle,
    matrix: Matrix,
    clean: bool,
) {
    if target.ensure() {
        target.with_canvas(|canvas| {
            if paint_image(canvas, source, rect, matrix) {
                canvas.origin_clean.set(canvas.origin_clean.get() && clean);
                target.mark_dirty();
            }
        });
    }
}

pub(super) fn copy_image_surface(source: &ImageSurface, size: (u32, u32)) -> Option<ImageSurface> {
    // Freeze overlapping self-copies before writing to the destination.
    let copy = ImageSurface::create(Format::ARgb32, size.0 as i32, size.1 as i32).ok()?;
    let draw = Drawing::new(&copy).ok()?;
    draw.set_source_surface(source, 0.0, 0.0).ok()?;
    draw.paint().ok()?;
    Some(copy)
}

fn mapped_rect(src: Rectangle, dst: Rectangle, size: (u32, u32)) -> Option<(Rectangle, Matrix)> {
    if src.width == 0.0 || src.height == 0.0 || dst.width == 0.0 || dst.height == 0.0 {
        return None;
    }
    let left = src.x.max(0.0);
    let top = src.y.max(0.0);
    let right = (src.x + src.width).min(f64::from(size.0));
    let bottom = (src.y + src.height).min(f64::from(size.1));
    if left >= right || top >= bottom {
        return None;
    }
    let sx = dst.width / src.width;
    let sy = dst.height / src.height;
    let rect = Rectangle {
        x: dst.x + (left - src.x) * sx,
        y: dst.y + (top - src.y) * sy,
        width: (right - left) * sx,
        height: (bottom - top) * sy,
    };
    let matrix = Matrix::new(
        sx.recip(),
        0.0,
        0.0,
        sy.recip(),
        src.x - dst.x / sx,
        src.y - dst.y / sy,
    );
    if ![
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        matrix.xx(),
        matrix.yy(),
        matrix.x0(),
        matrix.y0(),
    ]
    .iter()
    .all(|value| value.is_finite())
        || matrix.try_invert().is_err()
    {
        return None;
    }
    Some((rect, matrix))
}

fn paint_image(canvas: &Canvas, image: &ImageSurface, rect: Rectangle, matrix: Matrix) -> bool {
    let draw = &canvas.draw;
    let Ok(path) = draw.copy_path() else {
        return false;
    };
    if draw.save().is_err() {
        return false;
    }
    let pattern = SurfacePattern::create(image);
    pattern.set_extend(Extend::Pad);
    pattern.set_matrix(matrix);
    pattern.set_filter(if canvas.style.smoothing {
        Filter::Bilinear
    } else {
        Filter::Nearest
    });
    let ok = if pattern.status().is_ok() && draw.set_source(pattern).is_ok() {
        draw.new_path();
        draw.rectangle(rect.x, rect.y, rect.width, rect.height);
        draw.clip();
        draw.paint_with_alpha(canvas.style.alpha).is_ok()
    } else {
        false
    };
    let _ = draw.restore();
    draw.new_path();
    draw.append_path(&path);
    ok
}
