//! Rendering for documents embedded by iframe and frameset browsing contexts.
//!
//! This module has no GTK state: callers provide the child viewport and a
//! resource loader, and receive a decoded bitmap suitable for compositing in
//! the embedding document.

use std::collections::HashMap;

use donnatella_dom::{Document, NodeId};
use donnatella_layout::BoxTree;
use donnatella_render::{Image, ImageResources, PangoMetrics};

/// Rendered state for one child browsing context. Callers retain the DOM and
/// box tree to route hit tests within the child instead of the parent page.
pub(crate) struct EmbeddedDocument {
    pub(crate) url: String,
    pub(crate) document: Document,
    pub(crate) tree: BoxTree,
    pub(crate) image: Image,
}

/// Fetched child source after redirects, with the response's effective URL
/// retained for the child document's base URL.
pub(crate) struct EmbeddedResponse {
    pub(crate) url: String,
    pub(crate) content_type: String,
    pub(crate) body: Vec<u8>,
}

/// Parse, style, lay out, and paint one embedded HTML or XHTML document.
/// Relative resources resolve against `base_url`, and layout uses the child
/// browsing context's viewport dimensions rather than the parent viewport.
pub(crate) fn render_embedded_document(
    source: &str,
    base_url: &str,
    content_type: &str,
    width: u32,
    height: u32,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Option<EmbeddedDocument> {
    let width = width.clamp(1, 4096);
    let height = height.clamp(1, 4096);
    let mut doc = if content_type.contains("xml")
        || base_url.ends_with(".xhtml")
        || source.trim_start().starts_with("<?xml")
    {
        donnatella_xml::parse(source).unwrap_or_else(|_| donnatella_html::parse(source))
    } else {
        donnatella_html::parse(source)
    };
    doc.url = Some(base_url.to_owned());
    let resource_allowed = |url: &str| allowed_from(base_url, url);
    let safe_load = |url: &str| resource_allowed(url).then(|| load(url)).flatten();

    let join = |base: &str, relative: &str| {
        donnatella_net::Url::parse(base)
            .and_then(|base| base.join(relative))
            .map(|url| url.to_string())
            .unwrap_or_else(|_| relative.to_owned())
    };
    let load_text = |url: &str| {
        safe_load(url).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    };
    let mut css = String::new();
    for &style in &doc.get_elements_by_tag_name("style") {
        css.push_str(&donnatella_css::expand_imports(
            &doc.text_content(style),
            base_url,
            &join,
            &load_text,
        ));
        css.push('\n');
    }
    for &link in &doc.get_elements_by_tag_name("link") {
        let stylesheet = doc
            .get_attribute(link, "rel")
            .is_some_and(|rel| rel.split_whitespace().any(|token| token.eq_ignore_ascii_case("stylesheet")));
        if !stylesheet {
            continue;
        }
        let Some(href) = doc.get_attribute(link, "href") else { continue };
        let stylesheet_url = join(base_url, href);
        if let Some(bytes) = safe_load(&stylesheet_url) {
            let text = String::from_utf8_lossy(&bytes);
            css.push_str(&donnatella_css::expand_imports(
                &text,
                &stylesheet_url,
                &join,
                &load_text,
            ));
            css.push('\n');
        }
    }

    let viewport = donnatella_render::ImageViewport {
        width: f64::from(width),
        height: Some(f64::from(height)),
        device_pixel_ratio: 1.0,
    };
    let sources = donnatella_render::select_image_sources(&doc, viewport);
    let images = donnatella_render::load_selected_images(&sources, &|url| {
        safe_load(url).and_then(|bytes| donnatella_render::decode_image(&bytes))
    });
    let mut images = images;
    for (node, image) in donnatella_render::collect_background_images(
        &doc,
        &css,
        f64::from(width),
        &|url| safe_load(url),
    ) {
        images.entry(node).or_insert(image);
    }

    let metrics = PangoMetrics::new();
    let posters = donnatella_render::load_selected_images(
        &donnatella_render::select_video_posters(&doc),
        &|url| safe_load(url).and_then(|bytes| donnatella_render::decode_image(&bytes)),
    );
    let mut natural = donnatella_render::image_intrinsic_sizes(&images, &sources);
    natural.retain(|&node, _| !doc.is_html_element(node, "video"));
    natural.extend(posters.iter().map(|(&node, poster)| (node, poster.natural_size())));
    let (tree, markers) = donnatella_render::layout_with_responsive_images(
        &doc,
        &css,
        f64::from(width),
        Some(f64::from(height)),
        &metrics,
        &natural,
        &|url| safe_load(url),
    );
    let resources = ImageResources { elements: &images, markers: &markers, posters: &posters };
    let mut surface = donnatella_render::render_to_surface_with_resources(
        width as i32,
        height as i32,
        &tree,
        resources,
        &metrics,
    )
    .ok()?;
    surface.flush();
    let stride = usize::try_from(surface.stride()).ok()?;
    let pixels = surface.data().ok()?;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for row in pixels.chunks_exact(stride).take(height as usize) {
        for px in row.chunks_exact(4).take(width as usize) {
            // Cairo ARGB32 is premultiplied BGRA in memory on our targets.
            let alpha = u16::from(px[3]);
            let unpremultiply = |channel: u8| -> u8 {
                if alpha == 0 { 0 } else { ((u16::from(channel) * 255 + alpha / 2) / alpha).min(255) as u8 }
            };
            rgba.extend_from_slice(&[
                unpremultiply(px[2]),
                unpremultiply(px[1]),
                unpremultiply(px[0]),
                px[3],
            ]);
        }
    }
    Some(EmbeddedDocument {
        url: base_url.to_owned(),
        document: doc,
        tree,
        image: Image { width, height, rgba },
    })
}

/// Load each iframe's independent source document and return its bitmap keyed
/// by the iframe element. `srcdoc` inherits the embedding document's URL;
/// ordinary `src` is resolved against that URL. Empty/missing sources use an
/// empty `about:blank` document.
pub(crate) fn load_iframe_documents(
    parent: &Document,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> HashMap<NodeId, EmbeddedDocument> {
    let parent_url = parent.url.as_deref().unwrap_or("about:blank");
    parent
        .get_elements_by_tag_name("iframe")
        .into_iter()
        .filter_map(|node| {
            let width = dimension(parent.get_attribute(node, "width"), 300);
            let height = dimension(parent.get_attribute(node, "height"), 150);
            let child = if let Some(srcdoc) = parent.get_attribute(node, "srcdoc") {
                render_embedded_document(srcdoc, parent_url, "text/html", width, height, load)?
            } else if let Some(src) = parent.get_attribute(node, "src").filter(|src| !src.is_empty()) {
                let url = donnatella_net::Url::parse(parent_url)
                    .and_then(|base| base.join(src))
                    .map(|url| url.to_string())
                    .unwrap_or_else(|_| src.to_owned());
                if !allowed_from(parent_url, &url) {
                    return None;
                }
                let response = fetch(&url)?;
                if !allowed_from(parent_url, &response.url) {
                    return None;
                }
                let source = String::from_utf8_lossy(&response.body);
                render_embedded_document(
                    &source,
                    &response.url,
                    &response.content_type,
                    width,
                    height,
                    load,
                )?
            } else {
                render_embedded_document(
                    "<!doctype html><html><body></body></html>",
                    "about:blank",
                    "text/html",
                    width,
                    height,
                    load,
                )?
            };
            Some((node, child))
        })
        .collect()
}

fn dimension(value: Option<&str>, default: u32) -> u32 {
    value
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
        .clamp(1, 4096)
}

fn allowed_from(base_url: &str, target_url: &str) -> bool {
    let Ok(target) = donnatella_net::Url::parse(target_url) else { return false };
    if target.scheme() != "file" {
        return matches!(target.scheme(), "http" | "https" | "data" | "about");
    }
    donnatella_net::Url::parse(base_url).is_ok_and(|base| base.scheme() == "file")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iframe_srcdoc_is_rendered_at_its_own_viewport() {
        let mut parent = donnatella_html::parse(
            "<iframe width='96' height='48' srcdoc='<style>body{background:#ff0000}</style><p>child</p>'></iframe>",
        );
        parent.url = Some("https://example.test/page.html".into());
        let images = load_iframe_documents(
            &parent,
            &|_| None,
            &|_| None,
        );
        let frame = parent.get_elements_by_tag_name("iframe")[0];
        let child = images.get(&frame).expect("srcdoc child document");
        let image = &child.image;
        assert_eq!((image.width, image.height), (96, 48));
        assert!(image.rgba.chunks_exact(4).any(|pixel| pixel[0] > 220 && pixel[1] < 50));
        assert_eq!(child.url, "https://example.test/page.html");
        assert!(child.document.get_elements_by_tag_name("p").len() == 1);
        assert_eq!(child.tree.root.width, 96.0);
    }

    #[test]
    fn iframe_src_is_resolved_against_parent_document_url() {
        let mut parent = donnatella_html::parse("<iframe src='child.html'></iframe>");
        parent.url = Some("https://example.test/dir/page.html".into());
        let requested = std::cell::RefCell::new(Vec::new());
        let _documents = load_iframe_documents(&parent, &|url| {
            requested.borrow_mut().push(url.to_owned());
            Some(EmbeddedResponse {
                url: url.to_owned(),
                content_type: "text/html".into(),
                body: b"<p>child</p>".to_vec(),
            })
        }, &|_| None);
        assert!(requested.borrow().iter().any(|url| url == "https://example.test/dir/child.html"));
    }

    #[test]
    fn remote_iframe_cannot_load_local_file_sources() {
        let mut parent = donnatella_html::parse("<iframe src='file:///tmp/private.html'></iframe>");
        parent.url = Some("https://example.test/page.html".into());
        let requested = std::cell::Cell::new(false);
        let documents = load_iframe_documents(&parent, &|_| {
            requested.set(true);
            None
        }, &|_| None);
        assert!(documents.is_empty());
        assert!(!requested.get());
    }
}
