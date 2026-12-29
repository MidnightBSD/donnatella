//! Serialize a canvas snapshot using the same pixels as page painting.

use boa_engine::builtins::promise::ResolvingFunctions;
use boa_engine::class::Class;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::realm::Realm;
use boa_engine::{js_string, Context, JsNativeError, JsObject, JsResult, JsString, JsValue};
use donnatella_net::client::base64_encode;
use image::codecs::jpeg::{JpegEncoder, PixelDensity};

use super::{BackingLease, Canvas, CanvasBitmap, ElCap};
use crate::blob::Blob;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Png,
    Jpeg(u8),
}

impl Format {
    fn from_args(args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let Some(mime) = args.first().filter(|value| !value.is_undefined()) else {
            return Ok(Self::Png);
        };
        let mime = mime.to_string(ctx)?.to_std_string_lossy();
        Ok(Self::from_mime(
            &mime,
            args.get(1).and_then(JsValue::as_number),
        ))
    }

    pub(super) fn from_options(options: Option<&JsValue>, ctx: &mut Context) -> JsResult<Self> {
        let Some(options) = options.filter(|value| !value.is_null_or_undefined()) else {
            return Ok(Self::Png);
        };
        let dict = options.as_object().ok_or_else(|| {
            JsNativeError::typ().with_message("Expected Canvas image encode options")
        })?;
        let quality = dict.get(js_string!("quality"), ctx)?;
        let quality = if quality.is_undefined() {
            None
        } else {
            Some(quality.to_number(ctx)?)
        };
        let mime = dict.get(js_string!("type"), ctx)?;
        if mime.is_undefined() {
            return Ok(Self::Png);
        }
        Ok(Self::from_mime(
            &mime.to_string(ctx)?.to_std_string_lossy(),
            quality,
        ))
    }

    fn from_mime(mime: &str, quality: Option<f64>) -> Self {
        if !mime.eq_ignore_ascii_case("image/jpeg") {
            return Self::Png;
        }
        let quality = quality
            .filter(|quality| (0.0..=1.0).contains(quality))
            .map_or(92, |quality| (quality * 100.0).round() as u8);
        Self::Jpeg(quality)
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg(_) => "image/jpeg",
        }
    }

    fn encode(self, bitmap: &CanvasBitmap) -> Option<Vec<u8>> {
        let CanvasBitmap {
            width,
            height,
            rgba,
        } = bitmap;
        let mut bytes = Vec::new();
        match self {
            Self::Png => {
                let mut encoder = png::Encoder::new(&mut bytes, *width, *height);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
                // The pHYs chunk measures pixels per meter. 96 dpi rounds to 3780.
                encoder.set_pixel_dims(Some(png::PixelDimensions {
                    xppu: 3780,
                    yppu: 3780,
                    unit: png::Unit::Meter,
                }));
                let mut writer = encoder.write_header().ok()?;
                writer.write_image_data(rgba).ok()?;
                writer.finish().ok()?;
            }
            Self::Jpeg(quality) => {
                // JPEG has no alpha. Composite the straight-alpha pixels over black.
                let rgb: Vec<_> = rgba
                    .chunks_exact(4)
                    .flat_map(|pixel| {
                        let alpha = u16::from(pixel[3]);
                        (0..3).map(move |channel| {
                            ((u16::from(pixel[channel]) * alpha + 127) / 255) as u8
                        })
                    })
                    .collect();
                let mut encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
                encoder.set_pixel_density(PixelDensity::dpi(96));
                encoder
                    .encode(&rgb, *width, *height, image::ExtendedColorType::Rgb8)
                    .ok()?;
            }
        }
        Some(bytes)
    }
}

fn snapshot(cap: &ElCap) -> Option<CanvasBitmap> {
    let (width, height) = cap.host.doc.borrow().canvas_bitmap_dimensions(cap.node);
    if width == 0 || height == 0 || !Canvas::supports_size((width, height)) {
        return None;
    }
    let canvases = cap.host.canvases.borrow();
    if let Some(canvas) = canvases
        .get(&cap.node)
        .filter(|canvas| canvas.size == (width, height))
    {
        return canvas.bitmap();
    }
    // An untouched or reset canvas has a transparent bitmap without a 2D context.
    Some(CanvasBitmap {
        width,
        height,
        rgba: vec![0; width as usize * height as usize * 4],
    })
}

pub(crate) fn data_url(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let format = Format::from_args(args, ctx)?;
    super::require_origin_clean(cap, ctx)?;
    let url = snapshot(cap)
        .and_then(|bitmap| format.encode(&bitmap))
        .map_or_else(
            || "data:,".to_owned(),
            |bytes| format!("data:{};base64,{}", format.mime(), base64_encode(&bytes)),
        );
    Ok(JsString::from(url).into())
}

pub(crate) fn to_blob(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let callback = args
        .first()
        .and_then(JsValue::as_callable)
        .ok_or_else(|| JsNativeError::typ().with_message("Canvas toBlob expects a callback"))?;
    let format = Format::from_args(&args[1..], ctx)?;
    super::require_origin_clean(cap, ctx)?;
    let bitmap = snapshot(cap);
    cap.host.canvas_blob_tasks.borrow_mut().push(BlobTask {
        completion: Completion::Callback(callback),
        format,
        bitmap,
        lease: None,
    });
    Ok(JsValue::undefined())
}

#[derive(Trace, Finalize)]
enum Completion {
    Callback(JsObject),
    Promise {
        resolver: ResolvingFunctions,
        realm: Realm,
    },
}

#[derive(Trace, Finalize)]
pub(crate) struct BlobTask {
    completion: Completion,
    #[unsafe_ignore_trace]
    format: Format,
    #[unsafe_ignore_trace]
    bitmap: Option<CanvasBitmap>,
    #[unsafe_ignore_trace]
    lease: Option<BackingLease>,
}

impl BlobTask {
    pub(super) fn promise(
        resolver: ResolvingFunctions,
        realm: Realm,
        format: Format,
        bitmap: CanvasBitmap,
        lease: BackingLease,
    ) -> Self {
        Self {
            completion: Completion::Promise { resolver, realm },
            format,
            bitmap: Some(bitmap),
            lease: Some(lease),
        }
    }

    pub(crate) fn run(&mut self, ctx: &mut Context) -> JsResult<()> {
        let bytes = self
            .bitmap
            .take()
            .and_then(|bitmap| self.format.encode(&bitmap));
        drop(self.lease.take());
        match &self.completion {
            Completion::Callback(callback) => {
                let blob = match bytes {
                    Some(bytes) => {
                        Blob::from_data(Blob::new(bytes, self.format.mime()), ctx)?.into()
                    }
                    None => JsValue::null(),
                };
                callback.call(&JsValue::undefined(), &[blob], ctx)?;
            }
            Completion::Promise { resolver, realm } => {
                let previous = ctx.enter_realm(realm.clone());
                let result = match bytes {
                    Some(bytes) => Blob::from_data(Blob::new(bytes, self.format.mime()), ctx)
                        .and_then(|blob| {
                            resolver
                                .resolve
                                .call(&JsValue::undefined(), &[blob.into()], ctx)
                        }),
                    None => {
                        let error = crate::dom_exception::new_error(
                            "EncodingError",
                            "Canvas could not be encoded",
                            ctx,
                        );
                        error.into_opaque(ctx).and_then(|value| {
                            resolver.reject.call(&JsValue::undefined(), &[value], ctx)
                        })
                    }
                };
                ctx.enter_realm(previous);
                result?;
            }
        }
        Ok(())
    }
}
