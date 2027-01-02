//! Image decoding and painting support for `donnatella-render`.
//!
//! Decoding uses the `image` crate's codecs (PNG/JPEG/GIF first frame/
//! WebP/BMP/ICO). Fetching is *not* done here: callers hand us a loader closure
//! (e.g. `donnatella_net::fetch`), so this crate stays usable offline and in tests.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use cairo::{Context, Format, ImageSurface};
use donnatella_dom::{Document, NodeId};

/// A decoded image in RGBA8 byte order.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    svg: Option<Arc<crate::svg::SvgImage>>,
}

impl Image {
    pub fn from_rgba(width: u32, height: u32, rgba: impl Into<Arc<[u8]>>) -> Self {
        Self { width, height, rgba: rgba.into(), svg: None }
    }

    pub(crate) fn with_svg(mut self, svg: crate::svg::SvgImage) -> Self {
        self.svg = Some(Arc::new(svg));
        self
    }

    pub(crate) fn svg(&self) -> Option<&crate::svg::SvgImage> {
        self.svg.as_deref()
    }

    /// Whether this vector resource supplies both natural dimensions.
    pub fn svg_has_natural_dimensions(&self) -> Option<bool> {
        let size = self.svg()?.intrinsic_size();
        Some(size.width.is_some() && size.height.is_some())
    }

    /// Paint a decoded vector resource in the caller's SVG viewport.
    pub fn paint_svg(&self, draw: &Context, width: f64, height: f64) -> Option<()> {
        self.svg()?.paint(draw, 0.0, 0.0, width, height);
        draw.status().ok()
    }

    pub fn natural_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Decode image bytes (PNG/JPEG/GIF/WebP/BMP/ICO via the `image` codecs, or SVG
/// via our own rasterizer) into RGBA8.
pub fn decode_image(bytes: &[u8]) -> Option<Image> {
    if looks_like_svg(bytes) {
        return crate::svg::rasterize_svg(bytes);
    }
    match image::load_from_memory(bytes) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            Some(Image::from_rgba(w, h, rgba.into_raw()))
        }
        Err(_) => decode_lenient_gif(bytes),
    }
}

/// Fallback for GIFs the `image` crate rejects — notably the color-table-less
/// 1x1 transparent placeholders sites use for lazy loading (Apple's
/// `data:image/gif;base64,R0lGODlh…` among them). There is no color table to
/// map pixels through, so the only faithful rendering is a fully transparent
/// bitmap of the logical screen size.
fn decode_lenient_gif(bytes: &[u8]) -> Option<Image> {
    if bytes.len() < 13 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if len > 64 * 1024 * 1024 {
        return None;
    }
    Some(Image::from_rgba(width, height, vec![0; len]))
}

/// Decode a tab icon into a small, aspect-preserving bitmap. Bound raster
/// allocation and draw SVG directly at icon size.
pub fn decode_favicon(bytes: &[u8], size: u32) -> Option<Image> {
    if size == 0 || bytes.len() > 4 * 1024 * 1024 {
        return None;
    }
    if looks_like_svg(bytes) {
        return crate::svg::rasterize_svg_thumbnail(bytes, Some(size));
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let rgba = if image.width().max(image.height()) > size {
        image.thumbnail(size, size).into_rgba8()
    } else {
        image.into_rgba8()
    };
    let (width, height) = rgba.dimensions();
    (width > 0 && height > 0).then(|| Image::from_rgba(width, height, rgba.into_raw()))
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
    let sources = crate::select_image_sources(doc, crate::ImageViewport {
        width: 800.0,
        height: None,
        device_pixel_ratio: 1.0,
    });
    load_selected_image_requests(&sources, &|source| {
        // A byte-only callback cannot verify CORS.
        source.options.cors.is_none().then(|| loader(&source.url)).flatten().and_then(|bytes| decode_image(&bytes))
    })
}

/// Fetch a paint resource while keeping HTTP redirects within HTTP(S).
pub fn fetch_paint_resource(client: &donnatella_net::Client, url: &str) -> Option<Vec<u8>> {
    let response = fetch_paint_response(client, url)?;
    (200..300).contains(&response.status).then_some(response.body)
}

/// Fetch bytes for an image request that will be decoded before presentation.
pub fn fetch_image_resource(client: &donnatella_net::Client, url: &str) -> Option<Vec<u8>> {
    fetch_paint_response(client, url).map(|response| response.body)
}

fn fetch_paint_response(client: &donnatella_net::Client, url: &str) -> Option<donnatella_net::FetchResponse> {
    let parsed = donnatella_net::Url::parse(url).ok()?;
    match parsed.scheme() {
        "http" | "https" => donnatella_net::fetch_http_with(client, url),
        "file" | "data" => donnatella_net::fetch_with(client, url),
        _ => return None,
    }.ok()
}

/// Shared pixels and fetch provenance for painting and canvas imports.
#[derive(Clone)]
pub struct DecodedImageResource {
    cors_origin: Option<donnatella_net::Url>,
    cors_opaque: bool,
    pub image: Image,
    final_url: donnatella_net::Url,
    crossed_origin: bool,
}

impl DecodedImageResource {
    /// The decoded body of a navigation belongs to the new document's final
    /// URL. Reusing it as the document's image does not make a second request.
    pub fn from_navigation(image: Image, final_url: donnatella_net::Url) -> Self {
        Self { image, final_url, crossed_origin: false, cors_origin: None, cors_opaque: false }
    }

    pub fn origin_clean(&self, document_url: Option<&donnatella_net::Url>) -> bool {
        self.cors_opaque && document_url.is_none()
            || document_url.zip(self.cors_origin.as_ref()).is_some_and(|(document, initiator)| document.same_http_origin(initiator))
            || !self.crossed_origin && (self.final_url.scheme() == "data"
            || document_url.is_some_and(|document| document.same_http_origin(&self.final_url)))
    }
}

pub fn fetch_decoded_image(
    client: &donnatella_net::Client,
    url: &str,
    allow_file: bool,
) -> Option<DecodedImageResource> {
    fetch_image_request(client, url, allow_file, None, false, Default::default())
}

/// Fetch a selected image using its CORS mode and mixed-content policy.
pub fn fetch_image_request(
    client: &donnatella_net::Client,
    url: &str,
    allow_file: bool,
    initiator: Option<&donnatella_net::Url>,
    opaque_origin: bool,
    options: crate::ImageRequestOptions,
) -> Option<DecodedImageResource> {
    let response = fetch_image_request_response(client, url, allow_file, initiator, opaque_origin, options)?;
    let cors = options.cors.is_some() && matches!(response.final_url.scheme(), "http" | "https");
    Some(DecodedImageResource {
        cors_origin: cors.then_some(initiator).flatten().filter(|_| !opaque_origin).cloned(),
        cors_opaque: cors && opaque_origin,
        image: decode_image(&response.body)?,
        final_url: response.final_url,
        crossed_origin: response.crossed_origin,
    })
}

/// Fetch encoded pixels for preview caches with the selected request policy.
pub fn fetch_image_request_response(
    client: &donnatella_net::Client,
    url: &str,
    allow_file: bool,
    initiator: Option<&donnatella_net::Url>,
    opaque_origin: bool,
    options: crate::ImageRequestOptions,
) -> Option<donnatella_net::FetchResponse> {
    let parsed = donnatella_net::Url::parse(url).ok()?;
    if parsed.scheme() == "file" && (!allow_file || options.cors.is_some()) {
        return None;
    }
    let mut client = client.clone();
    client.policy = client.policy.destination("img-src");
    if options.responsive {
        client.policy = client.policy.block_mixed_upgrade();
    }
    let cors = options.cors.filter(|_| matches!(parsed.scheme(), "http" | "https"));
    if let Some(mode) = cors {
        donnatella_net::fetch_cors_with(&client, &parsed, initiator, mode, opaque_origin).ok()
    } else {
        fetch_paint_response(&client, url)
    }
}

/// Origin fallback for static documents. An authored base resolves image
/// URLs without changing this origin.
pub fn image_origin_for_document(doc: &donnatella_dom::Document) -> Option<donnatella_net::Url> {
    let url = doc.inherited_referrer_url().or(doc.url.as_deref())?;
    let parsed = donnatella_net::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(parsed)
}

/// Load only the winning resource for each element. The loader may reuse
/// decoded resources across elements and viewport changes.
pub fn load_selected_images(
    sources: &HashMap<NodeId, crate::SelectedImage>,
    loader: &dyn Fn(&str) -> Option<Image>,
) -> HashMap<NodeId, Image> {
    load_selected_image_requests(sources, &|source| loader(&source.url))
}

/// Load the selected requests with their element-specific fetch options.
pub fn load_selected_image_requests(
    sources: &HashMap<NodeId, crate::SelectedImage>,
    loader: &dyn Fn(&crate::SelectedImage) -> Option<Image>,
) -> HashMap<NodeId, Image> {
    let mut requests: Vec<_> = sources.iter().collect();
    requests.sort_unstable_by_key(|&(node, _)| *node);
    requests.into_iter().filter_map(|(&node, source)| {
        loader(source).map(|image| (node, image))
    }).collect()
}

/// CSS-pixel intrinsic sizes. Keep decoded bitmaps at their original
/// resolution for paint, even when a density descriptor shrinks layout.
pub fn image_intrinsic_sizes(
    images: &HashMap<NodeId, Image>,
    sources: &HashMap<NodeId, crate::SelectedImage>,
) -> HashMap<NodeId, (u32, u32)> {
    images.iter().map(|(&node, image)| {
        let size = sources.get(&node).map_or_else(
            || image.natural_size(),
            |source| source.intrinsic_size(image.width, image.height),
        );
        (node, size)
    }).collect()
}

/// Images for which a completed paint attempt could not supply pixels.
pub fn unavailable_images(doc: &Document, images: &HashMap<NodeId, Image>) -> std::collections::HashSet<NodeId> {
    doc.shadow_including_elements().into_iter()
        .filter(|&node| (doc.is_html_element(node, "img") || doc.is_input_type(node, "image")) && !images.contains_key(&node))
        .collect()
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

pub(crate) fn paint_fitted_image(
    cr: &Context,
    img: &Image,
    box_node: &donnatella_layout::BoxNode,
    content: [f64; 4],
    style: &donnatella_layout::box_tree::ImageObjectStyle,
) {
    use donnatella_css::ObjectFit;

    let [_, _, width, height] = content;
    let raster = [f64::from(img.width), f64::from(img.height)];
    if width <= 0.0 || height <= 0.0 || raster.contains(&0.0) {
        return;
    }
    let (natural_width, natural_height) = box_node.natural_size.unwrap_or((raster[0], raster[1]));
    let (x_scale, y_scale) = (width / raster[0], height / raster[1]);
    let contain_scale = x_scale.min(y_scale);
    let cover_scale = x_scale.max(y_scale);
    let (object_width, object_height) = match style.fit {
        ObjectFit::Fill => (width, height),
        ObjectFit::None => (natural_width, natural_height),
        ObjectFit::Contain => (raster[0] * contain_scale, raster[1] * contain_scale),
        ObjectFit::Cover => (raster[0] * cover_scale, raster[1] * cover_scale),
        ObjectFit::ScaleDown | ObjectFit::CoverScaleDown => {
            let fit_scale = if style.fit == ObjectFit::ScaleDown { contain_scale } else { cover_scale };
            if fit_scale * raster[0] < natural_width {
                (raster[0] * fit_scale, raster[1] * fit_scale)
            } else {
                (natural_width, natural_height)
            }
        }
    };
    let object = positioned_image(content, [object_width, object_height], box_node, Some(style));
    if let Some(surface) = background_surface(img) {
        paint_background_pattern(
            cr, surface.as_ref(), raster, object, content, donnatella_layout::BgRepeat::NoRepeat,
        );
    }
}

fn positioned_image(
    [left, top, width, height]: [f64; 4],
    [object_width, object_height]: [f64; 2],
    box_node: &donnatella_layout::BoxNode,
    style: Option<&donnatella_layout::box_tree::ImageObjectStyle>,
) -> [f64; 4] {
    let free = [width - object_width, height - object_height];
    let offset = style.map_or_else(|| [free[0] / 2.0, free[1] / 2.0], |style| {
        let [x, y] = style.position.0;
        let em = box_node.props.font.size_px;
        [x.resolve(free[0], em, style.root_font_size), y.resolve(free[1], em, style.root_font_size)]
    });
    [left + offset[0], top + offset[1], object_width, object_height]
}

pub(crate) fn paint_svg_image(
    cr: &Context,
    svg: &crate::svg::SvgImage,
    box_node: &donnatella_layout::BoxNode,
    content: [f64; 4],
) {
    use donnatella_css::ObjectFit;

    let [_, _, width, height] = content;
    if ![width, height].into_iter().all(|side| side > 0.0 && side.is_finite()) {
        return;
    }
    let natural = svg.intrinsic_size();
    let natural_width = natural.width.map(|value| box_node.natural_size.map_or(value, |size| size.0));
    let natural_height = natural.height.map(|value| box_node.natural_size.map_or(value, |size| size.1));
    let constraint = |cover| match natural.ratio {
        Some(ratio) if (width / height < ratio) == cover => [height * ratio, height],
        Some(ratio) => [width, width / ratio],
        None => [width, height],
    };
    let default_size = || match (natural_width, natural_height) {
        (Some(width), Some(height)) => [width, height],
        (Some(width), None) => [width, natural.ratio.map_or(height, |ratio| width / ratio)],
        (None, Some(height)) => [natural.ratio.map_or(width, |ratio| height * ratio), height],
        (None, None) => constraint(false),
    };
    let style = box_node.image_object_style.as_deref();
    let fit = style.map_or(ObjectFit::Fill, |style| style.fit);
    let size = match fit {
        ObjectFit::Fill => [width, height],
        ObjectFit::Contain => constraint(false),
        ObjectFit::Cover => constraint(true),
        ObjectFit::None => default_size(),
        ObjectFit::ScaleDown | ObjectFit::CoverScaleDown => {
            let bounded = constraint(fit == ObjectFit::CoverScaleDown);
            let natural = default_size();
            if bounded[0] <= natural[0] && bounded[1] <= natural[1] { bounded } else { natural }
        }
    };
    svg.paint_clipped(cr, positioned_image(content, size, box_node, style), content);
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
    use donnatella_css::Length;
    if let Some(surface) = background_surface(img) {
        let area = [x, y, w, h];
        paint_positioned_background(
            cr, &surface, area, area, repeat, [Length::Percent(0.0); 2], Default::default(), 16.0,
        );
    }
}

pub(crate) fn background_surface(image: &Image) -> Option<ImageSurface> {
    ImageSurface::create_for_data(
        rgba_to_premultiplied_argb32(&image.rgba),
        Format::ARgb32,
        i32::try_from(image.width).ok()?,
        i32::try_from(image.height).ok()?,
        i32::try_from(image.width).ok()?.checked_mul(4)?,
    ).ok()
}

pub(crate) fn paint_element_background_image(
    cr: &Context,
    image: &Image,
    area: [f64; 4],
    clip: [f64; 4],
    repeat: donnatella_layout::BgRepeat,
    position: [donnatella_css::Length; 2],
    size: donnatella_layout::box_tree::BackgroundSize,
    em: f64,
) {
    if let Some(svg) = image.svg().filter(|_| repeat == donnatella_layout::BgRepeat::NoRepeat) {
        let natural = [f64::from(image.width), f64::from(image.height)];
        if natural[0] > 0.0 && natural[1] > 0.0 {
            if let Some(tile) = background_tile(area, position, size, em, Some(natural)) {
                svg.paint_clipped(cr, tile, clip);
            }
        }
    } else if let Some(surface) = background_surface(image) {
        paint_positioned_background(cr, &surface, area, clip, repeat, position, size, em);
    }
}

pub(crate) fn paint_positioned_background(
    cr: &Context,
    surface: &ImageSurface,
    area: [f64; 4],
    clip: [f64; 4],
    repeat: donnatella_layout::BgRepeat,
    position: [donnatella_css::Length; 2],
    size: donnatella_layout::box_tree::BackgroundSize,
    em: f64,
) {
    let natural = [f64::from(surface.width()), f64::from(surface.height())];
    if natural[0] <= 0.0 || natural[1] <= 0.0 {
        return;
    }
    if let Some(tile) = background_tile(area, position, size, em, Some(natural)) {
        paint_background_pattern(cr, surface.as_ref(), natural, tile, clip, repeat);
    }
}

pub(crate) fn paint_background_gradient(
    cr: &Context,
    gradient: &crate::gradient::Gradient,
    area: [f64; 4],
    clip: [f64; 4],
    repeat: donnatella_layout::BgRepeat,
    position: [donnatella_css::Length; 2],
    size: donnatella_layout::box_tree::BackgroundSize,
    em: f64,
) {
    use cairo::{Content, RecordingSurface, Rectangle};
    use donnatella_layout::BgRepeat;

    let Some(tile) = background_tile(area, position, size, em, None) else { return };
    let [x, y, width, height] = tile;
    let [left, top, clip_width, clip_height] = clip;
    let tile_contains_clip = left >= x && top >= y
        && left + clip_width <= x + width && top + clip_height <= y + height;
    if repeat == BgRepeat::NoRepeat || tile_contains_clip {
        cr.save().unwrap();
        cr.rectangle(left, top, clip_width, clip_height);
        cr.clip();
        gradient.paint(cr, x, y, width, height, em);
        cr.restore().unwrap();
    } else {
        let Ok(surface) = RecordingSurface::create(
            Content::ColorAlpha, Some(Rectangle::new(0.0, 0.0, width, height)),
        ) else {
            return;
        };
        let Ok(tile_context) = Context::new(&surface) else { return };
        gradient.paint(&tile_context, 0.0, 0.0, width, height, em);
        paint_background_pattern(cr, surface.as_ref(), [width, height], tile, clip, repeat);
    }
}

fn background_tile(
    area: [f64; 4],
    position: [donnatella_css::Length; 2],
    size: donnatella_layout::box_tree::BackgroundSize,
    em: f64,
    natural: Option<[f64; 2]>,
) -> Option<[f64; 4]> {
    use donnatella_css::Length;
    use donnatella_layout::box_tree::BackgroundSize;
    let [x, y, width, height] = area;
    let (tile_width, tile_height) = match size {
        BackgroundSize::Dimensions([w, h]) => {
            let specified = |value: Length, base| {
                (value != Length::Auto).then(|| value.to_px(em, 16.0, Some(base)))
            };
            let w = specified(w, width);
            let h = specified(h, height);
            match natural {
                Some([natural_width, natural_height]) => {
                    let ratio = natural_width / natural_height;
                    (
                        w.or_else(|| h.map(|h| h * ratio)).unwrap_or(natural_width),
                        h.or_else(|| w.map(|w| w / ratio)).unwrap_or(natural_height),
                    )
                }
                None => (w.unwrap_or(width), h.unwrap_or(height)),
            }
        }
        BackgroundSize::Contain | BackgroundSize::Cover => match natural {
            Some([natural_width, natural_height]) => {
                let sx = width / natural_width;
                let sy = height / natural_height;
                let scale = if size == BackgroundSize::Contain { sx.min(sy) } else { sx.max(sy) };
                (natural_width * scale, natural_height * scale)
            }
            None => (width, height),
        },
    };
    let tile_x = x + position[0].to_px(em, 16.0, Some(width - tile_width));
    let tile_y = y + position[1].to_px(em, 16.0, Some(height - tile_height));
    let tile = [tile_x, tile_y, tile_width, tile_height];
    (tile.into_iter().all(f64::is_finite) && tile_width > 0.0 && tile_height > 0.0).then_some(tile)
}

fn paint_background_pattern(
    cr: &Context,
    surface: &cairo::Surface,
    natural: [f64; 2],
    tile: [f64; 4],
    clip: [f64; 4],
    repeat: donnatella_layout::BgRepeat,
) {
    use cairo::{Extend, Matrix, SurfacePattern};
    use donnatella_layout::BgRepeat;
    let [tile_x, tile_y, tile_width, tile_height] = tile;
    let [natural_width, natural_height] = natural;
    let sx = natural_width / tile_width;
    let sy = natural_height / tile_height;
    let transform = [sx, sy, -tile_x * sx, -tile_y * sy];
    if !transform.into_iter().all(f64::is_finite) {
        return;
    }

    let pattern = SurfacePattern::create(surface);
    pattern.set_matrix(Matrix::new(sx, 0.0, 0.0, sy, transform[2], transform[3]));
    pattern.set_extend(if repeat == BgRepeat::NoRepeat { Extend::Pad } else { Extend::Repeat });

    let [mut left, mut top, clip_width, clip_height] = clip;
    let mut right = left + clip_width;
    let mut bottom = top + clip_height;
    if matches!(repeat, BgRepeat::RepeatY | BgRepeat::NoRepeat) {
        left = left.max(tile_x);
        right = right.min(tile_x + tile_width);
    }
    if matches!(repeat, BgRepeat::RepeatX | BgRepeat::NoRepeat) {
        top = top.max(tile_y);
        bottom = bottom.min(tile_y + tile_height);
    }
    if left >= right || top >= bottom {
        return;
    }

    cr.save().unwrap();
    cr.set_source(&pattern).unwrap();
    cr.rectangle(left, top, right - left, bottom - top);
    cr.fill().unwrap();
    cr.restore().unwrap();
}

fn css_document_base(doc: &Document) -> Option<donnatella_net::Url> {
    let fallback = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
    crate::resolve_document_base(doc, fallback.as_ref())
        .filter(|url| url.scheme() != "file" || allows_file_backgrounds(doc))
        .or(fallback)
}

fn allows_file_backgrounds(doc: &Document) -> bool {
    doc.url.as_deref().is_none_or(|url| url.starts_with("file:"))
}

fn resolve_background_image_url(
    source: &str, base: Option<&donnatella_net::Url>, doc: &Document, html_hint: bool,
) -> Option<String> {
    let url = if html_hint {
        donnatella_net::Url::parse_with_base_and_encoding(source, base, doc.character_encoding)
    } else {
        donnatella_net::Url::parse_with_base(source, base)
    };
    url.ok().map(|url| url.to_string())
}

/// Serialize the winning background image for the computed CSSOM view.
pub fn computed_background_image(doc: &Document, style: Option<&donnatella_css::ComputedStyle>) -> String {
    use donnatella_css::{Token, Tokenizer, values::tokens_to_string_with_quoted_urls};
    let Some(style) = style else { return "none".into() };
    let Some(value) = style.get("background-image") else {
        return "none".into();
    };
    let fallback = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
    let base = crate::resolve_document_base(doc, fallback.as_ref());
    let mut serialized = Vec::new();
    for token in Tokenizer::tokenize(value) {
        if let Token::Url(url) = token {
            let url = resolve_background_image_url(&url, base.as_ref(), doc, style.html_background_image);
            let Some(url) = url else { return "none".into() };
            serialized.push(Token::Url(url));
        } else {
            serialized.push(token);
        }
    }
    tokens_to_string_with_quoted_urls(&serialized)
}

/// Collect CSS `background-image: url(...)` images for every element:
/// returns element `NodeId` -> decoded image (painted by `paint_box`).
pub fn collect_background_images(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> HashMap<NodeId, Image> {
    let styles = donnatella_layout::style_document_with_viewport(doc, author_css, viewport_width);
    collect_styled_background_images(doc, &styles, loader)
}

/// Like [`collect_background_images`], for a document that is already styled.
pub fn collect_styled_background_images(
    doc: &Document,
    styles: &BTreeMap<NodeId, donnatella_css::ComputedStyle>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> HashMap<NodeId, Image> {
    let mut out = HashMap::new();
    // Elements often share a sprite or tile; decode each resource once.
    let mut decoded = HashMap::<String, Option<Image>>::new();
    let base = css_document_base(doc);
    let html_base = if styles.values().any(|style| style.html_background_image) {
        let fallback = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
        crate::resolve_document_base(doc, fallback.as_ref())
    } else {
        None
    };
    for (&el, cs) in styles {
        if doc.in_dormant_object_declaration(el) { continue; }
        let src = cs.get("background-image").or_else(|| cs.get("background")).and_then(|v| {
            let toks = donnatella_css::Tokenizer::tokenize(v);
            toks.iter().find_map(|t| match t {
                donnatella_css::Token::Url(u) => Some(u.clone()),
                _ => None,
            })
        });
        let Some(src) = src else { continue };
        let url_base = if cs.html_background_image { html_base.as_ref() } else { base.as_ref() };
        let abs = resolve_background_image_url(&src, url_base, doc, cs.html_background_image)
            .or_else(|| (url_base.is_none() || !cs.html_background_image).then_some(src));
        let Some(abs) = abs else { continue };
        if cs.html_background_image && abs.starts_with("file:") && !allows_file_backgrounds(doc) {
            continue;
        }
        let image = decoded.entry(abs)
            .or_insert_with_key(|url| loader(url).and_then(|bytes| decode_image(&bytes)));
        if let Some(image) = image {
            out.insert(el, image.clone());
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

    /// Natural dimensions used when rebuilding layout from decoded resources.
    pub fn intrinsic_size(&self) -> donnatella_layout::box_tree::MarkerImageSize {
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
    let base = css_document_base(doc);
    let mut images = HashMap::new();
    let mut urls = HashMap::new();
    let mut gradients = HashMap::new();
    for (&id, style) in styles {
        if doc.in_dormant_object_declaration(id) { continue; }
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
