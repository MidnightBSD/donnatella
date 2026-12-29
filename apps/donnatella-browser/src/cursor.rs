//! Resolve CSS cursors on the page worker and turn them into GDK cursors on GTK.

use donnatella_css::cursor::CursorValue;
use donnatella_net::Url;
use donnatella_render::{decode_favicon, image_dimensions, Image};
use gtk4::{gdk, glib};

const MAX_CURSOR_SIDE: u32 = 128;

#[derive(Clone)]
pub(crate) struct ResolvedCursor {
    fallback: &'static str,
    image: Option<(Image, [i32; 2])>,
}

/// Fetch and decode the first usable candidate using the page's paint loader.
/// The result contains no GTK objects and can be sent to the frontend.
pub(crate) fn resolve(
    value: Option<&str>,
    document_base: &str,
    allow_local_files: bool,
    is_link: bool,
    mut fetch: impl FnMut(&str) -> Option<Vec<u8>>,
) -> ResolvedCursor {
    let contextual = if is_link { "pointer" } else { "default" };
    let Some(cursor) = value.and_then(CursorValue::parse) else {
        return ResolvedCursor {
            fallback: contextual,
            image: None,
        };
    };
    let fallback = if cursor.fallback == "auto" {
        contextual
    } else {
        cursor.fallback
    };
    let base = Url::parse(document_base).ok();
    let image = cursor.images.into_iter().find_map(|candidate| {
        if candidate.url.is_empty() {
            return None;
        }
        let url = Url::parse_with_base(&candidate.url, base.as_ref()).ok()?;
        match url.scheme() {
            "http" | "https" | "data" | "blob" => {}
            "file" if allow_local_files => {}
            _ => return None,
        }
        let bytes = fetch(&url.to_string())?;
        // This shared decoder bounds input, raster allocation and output size.
        let image = decode_favicon(&bytes, MAX_CURSOR_SIDE)?;
        let (width, height) = image_dimensions(&bytes).unwrap_or_else(|| image.natural_size());
        let [x, y] = candidate.hotspot.unwrap_or([0.0, 0.0]);
        let pixel = |point: f64, natural: u32, realized: u32| {
            let point = point.clamp(0.0, f64::from(natural.saturating_sub(1)));
            (point * f64::from(realized) / f64::from(natural.max(1)))
                .round()
                .clamp(0.0, f64::from(realized - 1)) as i32
        };
        let hotspot = [pixel(x, width, image.width), pixel(y, height, image.height)];
        Some((image, hotspot))
    });
    ResolvedCursor { fallback, image }
}

impl ResolvedCursor {
    /// Realize the cursor on the GTK main thread. The keyword also serves as
    /// the GDK fallback if the display cannot use the image texture.
    pub(crate) fn into_gdk(self) -> Option<gdk::Cursor> {
        let fallback = gdk::Cursor::from_name(self.fallback, None);
        if let Some((image, [x, y])) = self.image {
            let bytes = glib::Bytes::from_owned(image.rgba);
            let texture = gdk::MemoryTexture::new(
                image.width as i32,
                image.height as i32,
                gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                image.width as usize * 4,
            );
            Some(gdk::Cursor::from_texture(&texture, x, y, fallback.as_ref()))
        } else {
            fallback
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::prelude::TextureExt;

    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="lime"/></svg>"#;

    #[test]
    fn cursor_loader_tries_candidates_in_order_and_clamps_hotspots() {
        let mut attempts = Vec::new();
        let cursor = resolve(
            Some("url(file:///local.png), url(missing.png), url(../good.svg) 12 -1, crosshair"),
            "https://example.test/dir/page.html",
            false,
            true,
            |url| {
                attempts.push(url.to_owned());
                url.ends_with("good.svg").then(|| SVG.to_vec())
            },
        );
        assert_eq!(
            attempts,
            [
                "https://example.test/dir/missing.png",
                "https://example.test/good.svg"
            ]
        );
        assert_eq!(cursor.fallback, "crosshair");
        let (image, hotspot) = cursor.image.unwrap();
        assert_eq!(image.natural_size(), (4, 3));
        assert_eq!(hotspot, [3, 0]);
        assert_eq!(&image.rgba[..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn cursor_uses_context_for_auto_and_respects_an_explicit_keyword() {
        let style = Some("url(bad.png), auto");
        let cursor =
            |value, is_link| resolve(value, "https://example.test/", false, is_link, |_| None);
        assert_eq!(cursor(style, true).fallback, "pointer");
        assert_eq!(cursor(style, false).fallback, "default");
        assert_eq!(cursor(Some("none"), true).fallback, "none");
        assert_eq!(cursor(Some("default"), true).fallback, "default");
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn gtk_cursor_keeps_image_dimensions_hotspot_and_named_fallback() {
        gtk4::init().unwrap();
        let cursor = resolve(
            Some("url(cursor.svg) 2 1, pointer"),
            "https://example.test/",
            false,
            true,
            |_| Some(SVG.to_vec()),
        )
        .into_gdk()
        .unwrap();
        let texture = cursor.texture().unwrap();
        assert_eq!((texture.width(), texture.height()), (4, 3));
        assert_eq!((cursor.hotspot_x(), cursor.hotspot_y()), (2, 1));
        assert_eq!(
            cursor.fallback().unwrap().name().as_deref(),
            Some("pointer")
        );
    }
}
