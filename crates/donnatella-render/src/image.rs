//! Image decoding and painting support for `donnatella-render`.
//!
//! Decoding uses the `image` crate's codecs (PNG/JPEG/GIF first frame/
//! WebP/BMP). Fetching is *not* done here: callers hand us a loader closure
//! (e.g. `donnatella_net::fetch`), so this crate stays usable offline and in tests.

use std::collections::HashMap;

use cairo::{Context, Format, ImageSurface};
use donnatella_dom::{Document, NodeId};

/// A decoded image in RGBA8 byte order.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn natural_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Decode image bytes (PNG/JPEG/GIF/WebP/BMP via the `image` codecs, or SVG
/// via our own rasterizer) into RGBA8.
pub fn decode_image(bytes: &[u8]) -> Option<Image> {
    if looks_like_svg(bytes) {
        return crate::svg::rasterize_svg(bytes);
    }
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(Image {
        width: w,
        height: h,
        rgba: rgba.into_raw(),
    })
}

/// SVG detection: leading whitespace/XML decl followed by an `<svg` tag
/// within the first 1 KiB.
fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let s = String::from_utf8_lossy(head);
    let s = s.trim_start().trim_start_matches('\u{feff}');
    s.starts_with("<svg")
        || (s.starts_with("<?xml") && s.contains("<svg"))
        || s.starts_with("<!DOCTYPE svg")
}

/// Just the dimensions of an image, without full decode (fast path for
/// layout intrinsic sizes).
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()
}

/// Collect and decode all image elements (`<img>`, SVG `<image>`) in `doc`
/// using `loader` to fetch each source. The source attribute may be `src`,
/// `href` or `xlink:href`; relative URLs are resolved against `doc.url`.
/// Returns a map from the element's `NodeId` to the decoded image.
pub fn collect_images(
    doc: &Document,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> HashMap<NodeId, Image> {
    let mut out = HashMap::new();
    let base = doc.url.as_deref();
    let mut els = doc.get_elements_by_tag_name("img");
    els.extend(doc.get_elements_by_tag_name("image"));
    for &img in &els {
        let src = ["src", "href", "xlink:href"]
            .iter()
            .find_map(|a| doc.get_attribute(img, a).filter(|s| !s.is_empty()))
            .map(|s| s.to_string());
        let src = match src {
            Some(s) => s,
            None => continue,
        };
        let abs = match base {
            Some(b) => donnatella_net::Url::parse(b)
                .and_then(|u| u.join(&src))
                .map(|u| u.to_string())
                .unwrap_or(src.clone()),
            None => src.clone(),
        };
        if let Some(bytes) = loader(&abs) {
            if let Some(image) = decode_image(&bytes) {
                out.insert(img, image);
            }
        }
    }
    out
}

/// Convert RGBA8 to cairo's native ARGB32 premultiplied format
/// (little-endian byte order in memory: B, G, R, A).
pub fn rgba_to_premultiplied_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        let (r, g, b, a) = (px[0] as u32, px[1] as u32, px[2] as u32, px[3] as u32);
        let (r, g, b) = (
            (r * a + 127) / 255,
            (g * a + 127) / 255,
            (b * a + 127) / 255,
        );
        out.extend_from_slice(&[b as u8, g as u8, r as u8, a as u8]);
    }
    out
}

/// Paint `img` scaled into the rect (x, y, w, h), preserving nothing
/// (stretch to fit — CSS object-fit: fill semantics).
pub fn paint_image(cr: &Context, img: &Image, x: f64, y: f64, w: f64, h: f64) {
    if w <= 0.0 || h <= 0.0 || img.width == 0 || img.height == 0 {
        return;
    }
    let argb = rgba_to_premultiplied_argb32(&img.rgba);
    let surface = match ImageSurface::create_for_data(
        argb,
        Format::ARgb32,
        img.width as i32,
        img.height as i32,
        img.width as i32 * 4,
    ) {
        Ok(s) => s,
        Err(_) => return,
    };
    cr.save().unwrap();
    cr.rectangle(x, y, w, h);
    cr.clip();
    cr.translate(x, y);
    cr.scale(w / img.width as f64, h / img.height as f64);
    cr.set_source_surface(&surface, 0.0, 0.0).unwrap();
    cr.paint().unwrap();
    cr.restore().unwrap();
}

/// Paint `img` as a CSS background inside (x, y, w, h) with the given
/// repeat mode, at the image's natural size.
pub fn paint_background(
    cr: &Context,
    img: &Image,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    repeat: donnatella_layout::BgRepeat,
) {
    use cairo::{Extend, SurfacePattern};
    if w <= 0.0 || h <= 0.0 || img.width == 0 || img.height == 0 {
        return;
    }
    let argb = rgba_to_premultiplied_argb32(&img.rgba);
    let surface = match ImageSurface::create_for_data(
        argb,
        Format::ARgb32,
        img.width as i32,
        img.height as i32,
        img.width as i32 * 4,
    ) {
        Ok(s) => s,
        Err(_) => return,
    };
    let pattern = SurfacePattern::create(&surface);
    let iw = img.width as f64;
    let ih = img.height as f64;
    cr.save().unwrap();
    match repeat {
        donnatella_layout::BgRepeat::Repeat => {
            pattern.set_extend(Extend::Repeat);
            cr.set_source(&pattern).unwrap();
            cr.rectangle(x, y, w, h);
            cr.fill().unwrap();
        }
        donnatella_layout::BgRepeat::RepeatX => {
            pattern.set_extend(Extend::Repeat);
            cr.set_source(&pattern).unwrap();
            cr.rectangle(x, y, w, ih.min(h));
            cr.fill().unwrap();
        }
        donnatella_layout::BgRepeat::RepeatY => {
            pattern.set_extend(Extend::Repeat);
            cr.set_source(&pattern).unwrap();
            cr.rectangle(x, y, iw.min(w), h);
            cr.fill().unwrap();
        }
        donnatella_layout::BgRepeat::NoRepeat => {
            pattern.set_extend(Extend::None);
            cr.translate(x, y);
            cr.set_source(&pattern).unwrap();
            cr.rectangle(0.0, 0.0, iw.min(w), ih.min(h));
            cr.fill().unwrap();
        }
    }
    cr.restore().unwrap();
}

/// Collect CSS `background-image: url(...)` images for every element:
/// returns element `NodeId` -> decoded image (painted by `paint_box`).
pub fn collect_background_images(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> HashMap<NodeId, Image> {
    let mut out = HashMap::new();
    let styles = donnatella_layout::style_document_with_viewport(doc, author_css, viewport_width);
    let base = doc.url.as_deref();
    for el in doc.get_elements_by_tag_name("*") {
        let Some(cs) = styles.get(&el) else { continue };
        let src = ["background-image", "background"].iter().find_map(|p| {
            let v = cs.get(p)?;
            let toks = donnatella_css::Tokenizer::tokenize(v);
            toks.iter().find_map(|t| match t {
                donnatella_css::Token::Url(u) => Some(u.clone()),
                _ => None,
            })
        });
        let Some(src) = src else { continue };
        let abs = match base {
            Some(b) => donnatella_net::Url::parse(b)
                .and_then(|u| u.join(&src))
                .map(|u| u.to_string())
                .unwrap_or(src.clone()),
            None => src.clone(),
        };
        if let Some(bytes) = loader(&abs) {
            if let Some(image) = decode_image(&bytes) {
                out.insert(el, image);
            }
        }
    }
    out
}

/// A CSS marker image, ready for painting at its used size.
pub struct MarkerImage(MarkerSource);

enum MarkerSource {
    Bitmap(Image),
    Svg(crate::svg::SvgImage),
    Gradient(crate::gradient::Gradient),
}

impl MarkerImage {
    fn decode(bytes: &[u8]) -> Option<Self> {
        if looks_like_svg(bytes) {
            return Some(Self(MarkerSource::Svg(crate::svg::SvgImage::parse(bytes)?)));
        }
        let image = decode_image(bytes)?;
        (image.width > 0 && image.height > 0).then_some(Self(MarkerSource::Bitmap(image)))
    }

    pub(crate) fn intrinsic_size(&self) -> donnatella_layout::box_tree::MarkerImageSize {
        use donnatella_layout::box_tree::MarkerImageSize;
        match &self.0 {
            MarkerSource::Bitmap(image) => MarkerImageSize {
                width: Some(f64::from(image.width)),
                height: Some(f64::from(image.height)),
                ratio: None,
            },
            MarkerSource::Svg(svg) => svg.intrinsic_size(),
            MarkerSource::Gradient(_) => MarkerImageSize::default(),
        }
    }

    pub(crate) fn paint(&self, cr: &Context, box_node: &donnatella_layout::BoxNode) {
        let (x, y, w, h) = (box_node.x, box_node.y, box_node.width, box_node.height);
        match &self.0 {
            MarkerSource::Bitmap(image) => paint_image(cr, image, x, y, w, h),
            MarkerSource::Svg(svg) => svg.paint(cr, x, y, w, h),
            MarkerSource::Gradient(gradient) => gradient.paint(cr, x, y, w, h, box_node.props.font.size_px),
        }
    }
}

/// CSS marker images keyed by the originating list item.
pub type MarkerImages = HashMap<NodeId, std::sync::Arc<MarkerImage>>;

/// Resolve marker images using the same computed styles as layout.
/// Items using the same URL or gradient share one image resource.
pub(crate) fn collect_marker_images(
    doc: &Document,
    styles: &std::collections::BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> MarkerImages {
    let base = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
    let mut images = HashMap::new();
    let mut urls = HashMap::new();
    let mut gradients = HashMap::new();
    for (&id, style) in styles {
        if !style.get("display").is_some_and(|display| {
            display.split_ascii_whitespace().any(|part| part.eq_ignore_ascii_case("list-item"))
        }) {
            continue;
        }
        let Some(value) = style.get("list-style-image") else { continue };
        let tokens = donnatella_css::Tokenizer::tokenize(value);
        let decoded = match tokens.as_slice() {
            [donnatella_css::Token::Url(url)] if !url.is_empty() => {
                let absolute = base.as_ref()
                    .and_then(|base| base.join(url).ok())
                    .map_or_else(|| url.clone(), |url| url.to_string());
                urls.entry(absolute).or_insert_with_key(|url| {
                    loader(url).and_then(|bytes| MarkerImage::decode(&bytes)).map(std::sync::Arc::new)
                })
            }
            [donnatella_css::Token::Function(_), ..] => gradients.entry(value).or_insert_with(|| {
                crate::gradient::Gradient::parse(&tokens).map(|gradient| {
                    std::sync::Arc::new(MarkerImage(MarkerSource::Gradient(gradient)))
                })
            }),
            _ => continue,
        };
        if let Some(image) = decoded {
            images.insert(id, image.clone());
        }
    }
    images
}
