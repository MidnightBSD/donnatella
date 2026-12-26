//! Serialize a canvas snapshot using the same pixels as page painting.

use boa_engine::class::Class;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::{Context, JsNativeError, JsObject, JsResult, JsString, JsValue};
use donnatella_net::client::base64_encode;
use image::codecs::jpeg::{JpegEncoder, PixelDensity};

use super::{Canvas, CanvasBitmap, ElCap};
use crate::blob::Blob;

#[derive(Clone, Copy)]
enum Format {
    Png,
    Jpeg(u8),
}

impl Format {
    fn from_args(args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let Some(mime) = args.first().filter(|value| !value.is_undefined()) else {
            return Ok(Self::Png);
        };
        let mime = mime.to_string(ctx)?.to_std_string_lossy();
        if !mime.eq_ignore_ascii_case("image/jpeg") {
            return Ok(Self::Png);
        }
        let quality = args
            .get(1)
            .and_then(JsValue::as_number)
            .filter(|quality| (0.0..=1.0).contains(quality))
            .map_or(92, |quality| (quality * 100.0).round() as u8);
        Ok(Self::Jpeg(quality))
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
    let (width, height) = cap.host.doc.borrow().canvas_dimensions(cap.node);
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
        callback,
        format,
        bitmap,
    });
    Ok(JsValue::undefined())
}

#[derive(Trace, Finalize)]
pub(crate) struct BlobTask {
    callback: JsObject,
    #[unsafe_ignore_trace]
    format: Format,
    #[unsafe_ignore_trace]
    bitmap: Option<CanvasBitmap>,
}

impl BlobTask {
    pub(crate) fn run(&mut self, ctx: &mut Context) -> JsResult<()> {
        let blob = match self
            .bitmap
            .take()
            .and_then(|bitmap| self.format.encode(&bitmap))
        {
            Some(bytes) => Blob::from_data(Blob::new(bytes, self.format.mime()), ctx)?.into(),
            None => JsValue::null(),
        };
        self.callback.call(&JsValue::undefined(), &[blob], ctx)?;
        Ok(())
    }
}
