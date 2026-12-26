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

/// Load renderable object resources. Failed and unsupported objects are not
/// returned, leaving their fallback children in the parent layout.
pub(crate) fn load_object_resources(
    parent: &Document,
    fetch: &dyn Fn(&str) -> Option<EmbeddedResponse>,
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> HashMap<NodeId, Image> {
    let base_url = parent.url.as_deref().unwrap_or("about:blank");
    let effective_base = parent.get_elements_by_tag_name("base").into_iter()
        .find_map(|node| parent.get_attribute(node, "href"))
        .and_then(|href| donnatella_net::Url::parse(base_url).ok()?.join(href).ok())
        .map(|url| url.to_string()).unwrap_or_else(|| base_url.to_owned());
    let mut images = HashMap::new();
    for node in parent.get_elements_by_tag_name("object") {
        if !parent.is_html_element(node, "object") { continue; }
        let mut ancestor = parent.parent(node);
        let mut hidden = false;
        while let Some(id) = ancestor {
            if images.contains_key(&id) { hidden = true; break; }
            ancestor = parent.parent(id);
        }
        if hidden { continue; }
        let declared = parent.get_attribute(node, "type").unwrap_or("")
            .split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        if !declared.is_empty() && !is_object_document(&declared) && !declared.starts_with("image/") {
            continue;
        }
        let Some(src) = parent.get_attribute(node, "data").filter(|src| !src.trim().is_empty()) else { continue };
        let Ok(url) = donnatella_net::Url::parse(&effective_base).and_then(|base| base.join(src.trim())) else { continue };
        let url = url.to_string();
        if !allowed_from(base_url, &url) { continue; }
        let Some(response) = fetch(&url) else { continue };
        if !allowed_from(base_url, &response.url) { continue; }
        let response_type = response.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let inferred = if declared.is_empty() && response_type.is_empty() {
            donnatella_net::Url::parse(&response.url).ok().and_then(|url| {
                let path = url.path.to_ascii_lowercase();
                if path.ends_with(".xhtml") { Some("application/xhtml+xml") }
                else if path.ends_with(".html") || path.ends_with(".htm") { Some("text/html") }
                else { None }
            }).unwrap_or("")
        } else { "" };
        let kind = if !declared.is_empty() { declared.as_str() }
            else if !response_type.is_empty() { response_type.as_str() } else { inferred };
        let image = if kind.starts_with("image/") || kind.is_empty() || kind == "application/octet-stream" {
            donnatella_render::decode_image(&response.body)
        } else if is_object_document(kind) {
            let source = String::from_utf8_lossy(&response.body);
            if kind == "application/xhtml+xml" && donnatella_xml::parse(&source).is_err() { None } else {
                render_embedded_document(&source, &response.url, kind,
                    dimension(parent.get_attribute(node, "width"), 300),
                    dimension(parent.get_attribute(node, "height"), 150), load).map(|child| child.image)
            }
        } else { None };
        if let Some(image) = image { images.insert(node, image); }
    }
    images
}

fn is_object_document(mime: &str) -> bool {
    matches!(mime, "text/html" | "application/xhtml+xml")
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

#[cfg(test)]
mod object_tests {
    use super::*;
    #[test]
    fn supported_documents_and_images_load_while_failures_keep_fallback() {
        let mut doc = donnatella_html::parse("<base href='/assets/'><object id='html' type='text/html' data='child.html' width='96' height='48'>fallback</object><object id='image' type='image/svg+xml' data='image.svg'>fallback</object><object id='bad' type='image/png' data='bad.png'><a href='fallback'>fallback</a></object><object id='xml' type='application/xhtml+xml' data='broken.xhtml'>bad xml fallback</object><object id='media' type='video/webm' data='movie.webm'>media</object><object id='file' type='text/html' data='file:///tmp/secret'>private</object>");
        doc.url = Some("https://example.test/path/page.html".into());
        let requested = std::cell::RefCell::new(Vec::new());
        let images = load_object_resources(&doc, &|url| {
            requested.borrow_mut().push(url.to_owned());
            let body = if url.ends_with("child.html") { b"<style>body{background:red}</style>child".to_vec() }
                else if url.ends_with("image.svg") { b"<svg xmlns='http://www.w3.org/2000/svg' width='7' height='5'><rect width='7' height='5' fill='red'/></svg>".to_vec() }
                else { b"not valid content".to_vec() };
            Some(EmbeddedResponse { url: url.into(), content_type: "application/octet-stream".into(), body })
        }, &|_| None);
        assert_eq!((images[&doc.get_element_by_id("html").unwrap()].width, images[&doc.get_element_by_id("html").unwrap()].height), (96, 48));
        assert_eq!((images[&doc.get_element_by_id("image").unwrap()].width, images[&doc.get_element_by_id("image").unwrap()].height), (7, 5));
        for id in ["bad", "xml", "media", "file"] { assert!(!images.contains_key(&doc.get_element_by_id(id).unwrap())); }
        assert!(!requested.borrow().iter().any(|url| url.contains("movie.webm") || url.contains("secret")));
        assert!(requested.borrow().iter().any(|url| url == "https://example.test/assets/child.html"));
    }
    #[test]
    fn inferred_content_type_and_failed_redirect_do_not_expose_local_files() {
        let mut doc = donnatella_html::parse("<object id='inferred' data='child.html'></object><object id='redirect' type='text/html' data='remote'></object>");
        doc.url = Some("https://example.test/page.html".into());
        let images = load_object_resources(&doc, &|url| Some(EmbeddedResponse {
            url: if url.ends_with("remote") { "file:///tmp/private".into() } else { url.into() },
            content_type: "text/html; charset=utf-8".into(), body: b"<p>hello</p>".to_vec(),
        }), &|_| None);
        assert!(images.contains_key(&doc.get_element_by_id("inferred").unwrap()));
        assert!(!images.contains_key(&doc.get_element_by_id("redirect").unwrap()));
    }
    #[test]
    fn xhtml_object_document_renders() {
        let mut doc = donnatella_html::parse("<object id='x' type='application/xhtml+xml' data='child.xhtml' width='50' height='30'>fallback</object>");
        doc.url = Some("https://example.test/page".into());
        let images = load_object_resources(&doc, &|url| Some(EmbeddedResponse {
            url: url.into(), content_type: "application/xhtml+xml".into(),
            body: b"<html xmlns='http://www.w3.org/1999/xhtml'><body><p>child</p></body></html>".to_vec(),
        }), &|_| None);
        let image = &images[&doc.get_element_by_id("x").unwrap()];
        assert_eq!((image.width, image.height), (50, 30));
    }
}
