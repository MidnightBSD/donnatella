//! Immutable ImageBitmap snapshots and their asynchronous creation tasks.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::builtins::promise::ResolvingFunctions;
use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsPromise;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::Attribute;
use boa_engine::realm::Realm;
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsValue};
use cairo::{Context as Drawing, Extend, Filter, Format, ImageSurface};
use donnatella_render::image::{decode_image, image_dimensions, Image};

use crate::bindings::{Cap, ElementData};
use crate::blob::{with_blob, Blob};
use crate::dom_exception::new_error;
use crate::host::DomHost;

use super::raster::{surface_from_rgba, ImageData};
use super::{ensure_canvas, Canvas};

#[derive(Clone)]
pub(super) struct Snapshot {
    pub(super) surface: ImageSurface,
    pub(super) origin_clean: bool,
}

impl Snapshot {
    pub(super) fn size(&self) -> (u32, u32) {
        (self.surface.width() as u32, self.surface.height() as u32)
    }

    fn from_image(image: &Image, origin_clean: bool) -> Option<Self> {
        if !valid_size(image.natural_size()) {
            return None;
        }
        let surface = surface_from_rgba(
            (image.width as i32, image.height as i32),
            image.rgba.chunks_exact(4),
        )
        .ok()?;
        Some(Self {
            surface,
            origin_clean,
        })
    }
}

#[derive(Trace, Finalize, JsData)]
struct ImageBitmap {
    #[unsafe_ignore_trace]
    snapshot: RefCell<Option<Snapshot>>,
    #[unsafe_ignore_trace]
    transfer_target: Cell<bool>,
}

impl Class for ImageBitmap {
    const NAME: &'static str = "ImageBitmap";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        for (name, getter) in [
            (
                "width",
                (|this, _, _| Ok(bitmap_size(this)?.0.into()))
                    as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
            ),
            ("height", |this, _, _| Ok(bitmap_size(this)?.1.into())),
        ] {
            let getter = FunctionObjectBuilder::new(
                class.context().realm(),
                NativeFunction::from_fn_ptr(getter),
            )
            .name(js_string!(format!("get {name}")))
            .build();
            class.accessor(
                js_string!(name),
                Some(getter),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            );
        }
        class.method(
            js_string!("close"),
            0,
            NativeFunction::from_fn_ptr(|this, _, _| {
                let object = receiver(this)?;
                object
                    .downcast_ref::<ImageBitmap>()
                    .expect("checked receiver")
                    .snapshot
                    .borrow_mut()
                    .take();
                Ok(JsValue::undefined())
            }),
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("ImageBitmap"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("Illegal constructor")
            .into())
    }
}

fn receiver(value: &JsValue) -> JsResult<boa_engine::JsObject> {
    value
        .as_object()
        .filter(|object| object.is::<ImageBitmap>())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected an ImageBitmap")
                .into()
        })
}

fn bitmap_size(value: &JsValue) -> JsResult<(u32, u32)> {
    let object = receiver(value)?;
    let data = object
        .downcast_ref::<ImageBitmap>()
        .expect("checked receiver");
    let size = data
        .snapshot
        .borrow()
        .as_ref()
        .map_or((0, 0), Snapshot::size);
    Ok(size)
}

pub(crate) fn is_bitmap(value: &JsValue) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.is::<ImageBitmap>())
}

pub(super) fn snapshot(value: &JsValue, ctx: &mut Context) -> JsResult<Snapshot> {
    let object = receiver(value)?;
    let data = object
        .downcast_ref::<ImageBitmap>()
        .expect("checked receiver");
    let snapshot = data.snapshot.borrow().clone();
    snapshot.ok_or_else(|| invalid(ctx))
}

fn clone_error(ctx: &mut Context) -> boa_engine::JsError {
    new_error(
        "DataCloneError",
        "ImageBitmap is detached or contains cross-origin pixels",
        ctx,
    )
}

pub(crate) fn clone_bitmap(value: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    let object = receiver(value)?;
    let data = object
        .downcast_ref::<ImageBitmap>()
        .expect("checked receiver");
    let snapshot = data
        .snapshot
        .borrow()
        .as_ref()
        .filter(|snapshot| snapshot.origin_clean)
        .cloned()
        .ok_or_else(|| clone_error(ctx))?;
    // Snapshots have no pixel mutation API. Sharing the surface keeps the
    // allocation reservation alive while each ImageBitmap can close independently.
    Ok(into_object(snapshot, ctx)?.into())
}

pub(crate) fn stage_transfer(ctx: &mut Context) -> JsResult<JsValue> {
    Ok(ImageBitmap::from_data(
        ImageBitmap {
            snapshot: RefCell::new(None),
            transfer_target: Cell::new(true),
        },
        ctx,
    )?
    .into())
}

pub(crate) fn transfer(
    sender: &JsValue,
    receiver_value: &JsValue,
    ctx: &mut Context,
) -> JsResult<()> {
    let source = receiver(sender)?;
    let target = receiver(receiver_value)?;
    let source = source
        .downcast_ref::<ImageBitmap>()
        .expect("checked source");
    let destination = target
        .downcast_ref::<ImageBitmap>()
        .expect("checked destination");
    if !destination.transfer_target.get() {
        return Err(clone_error(ctx));
    }
    let mut current = source.snapshot.borrow_mut();
    if !current
        .as_ref()
        .is_some_and(|snapshot| snapshot.origin_clean)
    {
        return Err(clone_error(ctx));
    }
    *destination.snapshot.borrow_mut() = current.take();
    destination.transfer_target.set(false);
    Ok(())
}

fn invalid(ctx: &mut Context) -> boa_engine::JsError {
    new_error(
        "InvalidStateError",
        "ImageBitmap source or dimensions are invalid",
        ctx,
    )
}

fn valid_size(size: (u32, u32)) -> bool {
    size.0 != 0 && size.1 != 0 && Canvas::supports_size(size)
}

pub(crate) fn install(cap: &Cap, ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<ImageBitmap>()?;
    ctx.register_global_builtin_callable(
        js_string!("createImageBitmap"),
        1,
        NativeFunction::from_copy_closure_with_captures(
            |_, args, cap, ctx| create(args, &cap.host, ctx),
            cap.clone(),
        ),
    )
}

#[derive(Default)]
struct Options {
    crop: Option<[i32; 4]>,
    width: Option<u32>,
    height: Option<u32>,
    flip: bool,
    filter: Option<Filter>,
}

impl Options {
    fn parse(args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let mut options = Self::default();
        let dict = if args.len() >= 5 {
            let mut crop = [0; 4];
            for (dimension, arg) in crop.iter_mut().zip(&args[1..5]) {
                *dimension = arg.to_i32(ctx)?;
            }
            options.crop = Some(crop);
            args.get(5)
        } else {
            args.get(1)
        };
        if let Some(dict) = dict.filter(|value| !value.is_null_or_undefined()) {
            let dict = dict
                .as_object()
                .ok_or_else(|| JsNativeError::typ().with_message("Expected ImageBitmap options"))?;
            for (name, allowed) in [
                ("colorSpaceConversion", &["default", "none"][..]),
                ("imageOrientation", &["from-image", "flipY", "none"][..]),
                ("premultiplyAlpha", &["default", "none", "premultiply"][..]),
                ("resizeQuality", &["pixelated", "low", "medium", "high"][..]),
            ] {
                let value = dict.get(js_string!(name), ctx)?;
                if value.is_undefined() {
                    continue;
                }
                let value = value.to_string(ctx)?.to_std_string_escaped();
                if !allowed.contains(&value.as_str()) {
                    return Err(JsNativeError::typ()
                        .with_message(format!("Invalid ImageBitmap {name}"))
                        .into());
                }
                match name {
                    "imageOrientation" => options.flip = value == "flipY",
                    "resizeQuality" => {
                        options.filter = Some(match value.as_str() {
                            "pixelated" => Filter::Nearest,
                            "high" => Filter::Best,
                            _ => Filter::Bilinear,
                        })
                    }
                    _ => {}
                }
            }
            for (name, dimension) in [
                ("resizeWidth", &mut options.width),
                ("resizeHeight", &mut options.height),
            ] {
                let value = dict.get(js_string!(name), ctx)?;
                if value.is_undefined() {
                    continue;
                }
                let value = value.to_number(ctx)?.trunc();
                if !(0.0..=f64::from(u32::MAX)).contains(&value) {
                    return Err(JsNativeError::typ()
                        .with_message("Invalid ImageBitmap resize")
                        .into());
                }
                *dimension = Some(value as u32);
            }
        }
        if options.crop.is_some_and(|[_, _, w, h]| w == 0 || h == 0) {
            return Err(JsNativeError::range()
                .with_message("ImageBitmap crop is empty")
                .into());
        }
        if options.width == Some(0) || options.height == Some(0) {
            return Err(invalid(ctx));
        }
        Ok(options)
    }

    fn format(self, source: Snapshot) -> Option<Snapshot> {
        let mut size = source.size();
        let budget = source
            .surface
            .user_data(&super::SNAPSHOT_LEASE)
            .map(|lease| lease.budget.clone());
        let make_surface = |size| {
            if !valid_size(size) {
                return None;
            }
            match &budget {
                Some(budget) => budget.resize_surface(size),
                None => make_surface(size),
            }
        };
        let mut surface = source.surface;
        if let Some([x, y, w, h]) = self.crop {
            size = (w.unsigned_abs(), h.unsigned_abs());
            let crop = make_surface(size)?;
            let left = i64::from(x) + i64::from(w.min(0));
            let top = i64::from(y) + i64::from(h.min(0));
            if left < i64::from(surface.width())
                && top < i64::from(surface.height())
                && left + i64::from(size.0) > 0
                && top + i64::from(size.1) > 0
            {
                let draw = Drawing::new(&crop).ok()?;
                draw.set_source_surface(surface, -left as f64, -top as f64)
                    .ok()?;
                draw.paint().ok()?;
            }
            surface = crop;
        }
        let out = self.output_size(size)?;
        if self.flip || out != size {
            let formatted = make_surface(out)?;
            let draw = Drawing::new(&formatted).ok()?;
            if self.flip {
                draw.translate(0.0, f64::from(out.1));
                draw.scale(1.0, -1.0);
            }
            draw.scale(
                f64::from(out.0) / f64::from(size.0),
                f64::from(out.1) / f64::from(size.1),
            );
            draw.set_source_surface(surface, 0.0, 0.0).ok()?;
            let pattern = draw.source();
            pattern.set_extend(Extend::Pad);
            pattern.set_filter(self.filter.unwrap_or(Filter::Bilinear));
            draw.paint().ok()?;
            surface = formatted;
        }
        Some(Snapshot {
            surface,
            origin_clean: source.origin_clean,
        })
    }

    fn output_size(&self, size: (u32, u32)) -> Option<(u32, u32)> {
        let proportional = |new, old, other| {
            u32::try_from((u64::from(new) * u64::from(old)).div_ceil(u64::from(other))).ok()
        };
        Some(match (self.width, self.height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, proportional(w, size.1, size.0)?),
            (None, Some(h)) => (proportional(h, size.0, size.1)?, h),
            (None, None) => size,
        })
    }

    fn format_image(self, image: &Image, origin_clean: bool) -> Option<Snapshot> {
        let Some(has_natural_dimensions) = image.svg_has_natural_dimensions() else {
            return self.format(Snapshot::from_image(image, origin_clean)?);
        };
        let natural_size = image.natural_size();
        if !valid_size(natural_size) {
            return None;
        }
        if !has_natural_dimensions {
            // With no natural viewport, the resize options establish the viewport
            // before applying the crop and any output formatting.
            let (width, height) = (self.width?, self.height?);
            let surface = make_surface((width, height))?;
            let draw = Drawing::new(&surface).ok()?;
            image.paint_svg(&draw, f64::from(width), f64::from(height))?;
            return self.format(Snapshot {
                surface,
                origin_clean,
            });
        }
        if self.width.is_none() && self.height.is_none() {
            return self.format(Snapshot::from_image(image, origin_clean)?);
        }
        // Render at the final pixel density while preserving the SVG's natural
        // viewport and source coordinates, including transparent crop padding.
        let (left, top, source_size) = self.crop.map_or((0, 0, natural_size), |[x, y, w, h]| {
            (
                i64::from(x) + i64::from(w.min(0)),
                i64::from(y) + i64::from(h.min(0)),
                (w.unsigned_abs(), h.unsigned_abs()),
            )
        });
        if !valid_size(source_size) {
            return None;
        }
        let (width, height) = self.output_size(source_size)?;
        let surface = make_surface((width, height))?;
        if left < i64::from(natural_size.0)
            && top < i64::from(natural_size.1)
            && left + i64::from(source_size.0) > 0
            && top + i64::from(source_size.1) > 0
        {
            let draw = Drawing::new(&surface).ok()?;
            if self.flip {
                draw.translate(0.0, f64::from(height));
                draw.scale(1.0, -1.0);
            }
            draw.scale(
                f64::from(width) / f64::from(source_size.0),
                f64::from(height) / f64::from(source_size.1),
            );
            draw.translate(-left as f64, -top as f64);
            image.paint_svg(&draw, f64::from(natural_size.0), f64::from(natural_size.1))?;
        }
        Some(Snapshot {
            surface,
            origin_clean,
        })
    }
}

fn make_surface(size: (u32, u32)) -> Option<ImageSurface> {
    if !valid_size(size) {
        return None;
    }
    ImageSurface::create(Format::ARgb32, size.0 as i32, size.1 as i32).ok()
}

enum Source {
    Captured(Snapshot),
    Image(Image, bool),
    Blob(Arc<[u8]>),
}

impl Source {
    fn from_js(value: &JsValue, target: &Rc<DomHost>, ctx: &mut Context) -> JsResult<Self> {
        if is_bitmap(value) {
            return Ok(Self::Captured(snapshot(value, ctx)?));
        }
        if let Some(backing) = super::offscreen::backing(value) {
            return super::offscreen::image_source(&backing, Some(target), true, ctx)?
                .map(Self::Captured)
                .ok_or_else(|| invalid(ctx));
        }
        if let Ok((bytes, _)) = with_blob(value, Blob::resource) {
            return Ok(Self::Blob(bytes));
        }
        if let Some(data) = value
            .as_object()
            .and_then(|object| object.downcast_ref::<ImageData>().map(|data| data.clone()))
        {
            let surface = data.snapshot(ctx)?.ok_or_else(|| invalid(ctx))?;
            return Ok(Self::Captured(Snapshot {
                surface,
                origin_clean: true,
            }));
        }
        let element = value.as_object().and_then(|object| {
            object
                .downcast_ref::<ElementData>()
                .map(|element| element.identity.clone())
        });
        let Some(element) = element else {
            return Err(JsNativeError::typ()
                .with_message("Expected an image source")
                .into());
        };
        let location = element.location();
        let (host, node) = (location.host, location.node);
        let doc = host.doc.borrow();
        let canvas = doc.is_html_element(node, "canvas");
        let img = super::is_image_source(&doc, node);
        let size = canvas.then(|| doc.canvas_bitmap_dimensions(node));
        drop(doc);

        let same_origin = super::same_source_origin(&host, target);
        let source = if let Some(size) = size {
            if !valid_size(size) || !ensure_canvas(&host, node) {
                return Err(invalid(ctx));
            }
            let canvases = host.canvases.borrow();
            let source = &canvases[&node];
            super::raster::copy_image_surface(&source.surface, size).map(|surface| {
                Self::Captured(Snapshot {
                    surface,
                    origin_clean: source.origin_clean.get() && same_origin,
                })
            })
        } else if img {
            let requests = host.image_requests.borrow();
            requests.get(&node).and_then(|request| {
                let image = request.bitmap.as_ref()?;
                valid_size(image.natural_size())
                    .then(|| Self::Image(image.clone(), request.origin_clean && same_origin))
            })
        } else {
            None
        };
        source.ok_or_else(|| invalid(ctx))
    }

    fn format(self, options: Options) -> Option<Snapshot> {
        match self {
            Self::Captured(snapshot) => options.format(snapshot),
            Self::Image(image, clean) => options.format_image(&image, clean),
            Self::Blob(bytes) => {
                // The response MIME can be absent or wrong. Use the existing raster
                // decoder's sniffing and apply the canvas limits before allocating.
                if !valid_size(image_dimensions(&bytes)?) {
                    return None;
                }
                options.format(Snapshot::from_image(&decode_image(&bytes)?, true)?)
            }
        }
    }
}

fn create(args: &[JsValue], host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<JsValue> {
    let (promise, resolver) = JsPromise::new_pending(ctx);
    let input = Options::parse(args, ctx).and_then(|options| {
        let value = args.first().cloned().unwrap_or_default();
        Ok((Source::from_js(&value, host, ctx)?, options))
    });
    match input {
        Ok((source, options)) => {
            // Capture mutable inputs before returning to script, regardless of when
            // the promise settles. Blob decoding can wait for its bitmap task.
            host.image_bitmap_tasks.borrow_mut().push(BitmapTask {
                source: Some(source),
                options: Some(options),
                resolver,
                realm: ctx.realm().clone(),
            });
        }
        Err(error) => {
            resolver
                .reject
                .call(&JsValue::undefined(), &[error.into_opaque(ctx)?], ctx)?;
        }
    }
    Ok(promise.into())
}

#[derive(Trace, Finalize)]
pub(crate) struct BitmapTask {
    #[unsafe_ignore_trace]
    source: Option<Source>,
    #[unsafe_ignore_trace]
    options: Option<Options>,
    resolver: ResolvingFunctions,
    realm: Realm,
}

impl BitmapTask {
    pub(crate) fn run(mut self, ctx: &mut Context) -> JsResult<()> {
        let previous = ctx.enter_realm(self.realm.clone());
        let result = self.settle(ctx);
        ctx.enter_realm(previous);
        result
    }

    fn settle(&mut self, ctx: &mut Context) -> JsResult<()> {
        let result = self
            .source
            .take()
            .expect("queued source")
            .format(self.options.take().expect("queued options"))
            .ok_or_else(|| invalid(ctx))
            .and_then(|snapshot| into_object(snapshot, ctx));
        match result {
            Ok(bitmap) => {
                self.resolver
                    .resolve
                    .call(&JsValue::undefined(), &[bitmap.into()], ctx)?
            }
            Err(error) => {
                self.resolver
                    .reject
                    .call(&JsValue::undefined(), &[error.into_opaque(ctx)?], ctx)?
            }
        };
        Ok(())
    }
}

pub(super) fn into_object(snapshot: Snapshot, ctx: &mut Context) -> JsResult<boa_engine::JsObject> {
    ImageBitmap::from_data(
        ImageBitmap {
            snapshot: RefCell::new(Some(snapshot)),
            transfer_target: Cell::new(false),
        },
        ctx,
    )
}
