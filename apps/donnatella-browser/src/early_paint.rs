//! The first look at a page, painted before its scripts run.
//!
//! A full render needs every script, image and font, which on a large site
//! takes many seconds. This one needs only the markup and the stylesheets.
//! It is a picture: the document and hit-testing slots stay empty until the
//! full render replaces it, because scripts may still move or replace
//! anything a click would refer to.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use donnatella_dom::Document;
use donnatella_render::{ImageViewport, PangoMetrics};

use crate::frame_scroll;

pub(crate) struct EarlyPaint {
    pub(crate) pixels: Vec<u8>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) title: String,
}

/// Whether anything other than stylesheets can hold up the full render.
pub(crate) fn is_useful(doc: &Document) -> bool {
    ["script", "img", "iframe", "object", "embed"].iter()
        .any(|tag| !doc.get_elements_by_tag_name(tag).is_empty())
}

/// Paint `doc` without images, webfonts or embedded documents. Images that
/// are still loading take the space their attributes and styles give them.
pub(crate) fn paint(
    doc: &Document,
    viewport: ImageViewport,
    metrics: &PangoMetrics,
    load_stylesheet: &dyn Fn(&str) -> Option<String>,
) -> Option<EarlyPaint> {
    let mut doc = doc.clone();
    donnatella_render::hydrate_lazy_pictures(&mut doc);
    let css = donnatella_render::collect_author_css(&doc, viewport, load_stylesheet);
    let styles = donnatella_layout::style_page(&doc, &css, Some(viewport.width), viewport.height);
    let loading: HashMap<_, _> = donnatella_render::select_image_sources(&doc, viewport)
        .into_keys().map(|node| (node, (0, 0))).collect();
    let mut unavailable = donnatella_render::image::unavailable_images(&doc, &HashMap::new());
    unavailable.retain(|node| !loading.contains_key(node));
    let (tree, markers) = donnatella_render::layout_styled_page(
        &doc, &styles, viewport.width, viewport.height, metrics,
        &loading, &unavailable, &HashSet::new(), &HashSet::new(), &|_| None,
    );
    let height = (donnatella_render::content_height(&tree).ceil() as i32).clamp(8, 16384);
    let width = (donnatella_render::content_width(&tree).ceil() as i32).max(viewport.width as i32).min(16384);
    let scene = frame_scroll::Scene {
        width,
        height,
        dividers: Vec::new(),
        page: Some(frame_scroll::PagePaint {
            tree: Arc::new(tree),
            blink: None,
            images: HashMap::new(),
            markers,
            posters: HashMap::new(),
            focus: Vec::new(),
            blink_focus: Vec::new(),
        }),
    };
    let (surface, _) = scene.render(&[], metrics).ok()?;
    let width = surface.width();
    Some(EarlyPaint { pixels: crate::packed_pixels(surface), width, height, title: doc.document_title() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: ImageViewport = ImageViewport { width: 200.0, height: Some(100.0), device_pixel_ratio: 1.0 };

    fn pixel(paint: &EarlyPaint, x: i32, y: i32) -> &[u8] {
        let at = ((y * paint.width + x) * 4) as usize;
        &paint.pixels[at..at + 4]
    }

    #[test]
    fn shows_styled_content_and_leaves_room_for_images() {
        let doc = donnatella_html::parse_document(
            "<title>T</title><link rel=stylesheet href=http://example.test/a.css>\
             <img src=http://example.test/a.png width=20 height=50><p></p>\
             <noscript><div style='height:500px'></div></noscript><script>document.title='x'</script>",
        );
        assert!(is_useful(&doc));
        let paint = paint(&doc, VIEWPORT, &PangoMetrics::new(), &|url| {
            assert_eq!(url, "http://example.test/a.css");
            Some("body{margin:0} img{display:block} p{margin:0;height:20px;background:#f00}".into())
        }).unwrap();
        assert_eq!(paint.title, "T");
        assert_eq!(pixel(&paint, 5, 60), [0, 0, 255, 255]);
        assert_ne!(pixel(&paint, 5, 40), [0, 0, 255, 255]);
        assert!(paint.height < 500);
    }

    #[test]
    fn a_plain_page_is_only_painted_once() {
        assert!(!is_useful(&donnatella_html::parse_document("<p>text</p>")));
    }
}
