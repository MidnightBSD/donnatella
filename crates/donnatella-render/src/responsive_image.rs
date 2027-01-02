//! Select HTML image candidates for the current viewport.

use std::collections::HashMap;

pub use donnatella_css::{ImageSourceSize, ImageViewport};
use donnatella_css::{allows_auto_sizes, select_image_candidate_with_size, select_image_preload_candidate};
use donnatella_dom::{Document, Namespace, NodeId};
use donnatella_layout::{BoxKind, BoxNode, FontMetrics, Layout};
use donnatella_net::Url;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ImageRequestOptions {
    pub cors: Option<donnatella_net::CorsMode>,
    pub responsive: bool,
}

impl ImageRequestOptions {
    pub fn for_element(doc: &Document, node: NodeId) -> Self {
        let cors = cors_mode(doc.get_attribute(node, "crossorigin"));
        let responsive = is_html(doc, node, "link") && doc.has_attribute(node, "imagesrcset")
            || is_html(doc, node, "img") && (doc.has_attribute(node, "srcset")
            || doc.parent(node).is_some_and(|parent| is_html(doc, parent, "picture")));
        Self { cors, responsive }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedImage {
    pub url: String,
    pub density: f64,
    pub options: ImageRequestOptions,
}

impl SelectedImage {
    pub fn intrinsic_size(&self, width: u32, height: u32) -> (u32, u32) {
        if self.density == f64::INFINITY {
            return (0, 0);
        }
        let density = if self.density > 0.0 && self.density.is_finite() {
            self.density
        } else {
            1.0
        };
        let css_pixels = |pixels| {
            if pixels == 0 {
                return 0;
            }
            (f64::from(pixels) / density)
                .round()
                .clamp(1.0, f64::from(u32::MAX)) as u32
        };
        (css_pixels(width), css_pixels(height))
    }
}

pub(crate) fn cors_mode(value: Option<&str>) -> Option<donnatella_net::CorsMode> {
    value.map(|value| {
        if value.eq_ignore_ascii_case("use-credentials") {
            donnatella_net::CorsMode::UseCredentials
        } else {
            donnatella_net::CorsMode::Anonymous
        }
    })
}

fn is_html(doc: &Document, node: NodeId, tag: &str) -> bool {
    doc.element_name(node) == Some(tag) && doc.element_namespace(node) == Some(&Namespace::Html)
}

/// Resolve the selected requests without downloading unselected candidates.
pub fn select_image_sources(
    doc: &Document,
    viewport: ImageViewport,
) -> HashMap<NodeId, SelectedImage> {
    select_image_requests(doc, viewport, &[])
}

/// Select the URL of a connected image preload.
pub fn image_preload_url(doc: &Document, node: NodeId, viewport: ImageViewport) -> Option<String> {
    if !doc.is_connected(node) || doc.in_dormant_object_declaration(node)
        || ["integrity", "referrerpolicy"].into_iter().any(|name| {
            doc.get_attribute(node, name).is_some_and(|value| !value.trim().is_empty())
        })
    {
        return None;
    }
    let url = select_image_preload_candidate(doc, node, viewport)?;
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    let url = Url::parse_with_base_and_encoding(url, base.as_ref(), doc.character_encoding).ok()?;
    matches!(url.scheme(), "http" | "https" | "file" | "data").then(|| url.to_string())
}

pub fn image_preload_request(doc: &Document, node: NodeId, viewport: ImageViewport) -> Option<(String, ImageRequestOptions)> {
    Some((image_preload_url(doc, node, viewport)?, ImageRequestOptions::for_element(doc, node)))
}

/// Image preload links in document order, including links in a connected shadow tree.
pub fn image_preloads(doc: &Document, viewport: ImageViewport) -> Vec<(NodeId, (String, ImageRequestOptions))> {
    doc.shadow_including_elements().into_iter()
        .filter(|&node| doc.is_html_element(node, "link"))
        .filter_map(|node| Some((node, image_preload_request(doc, node, viewport)?)))
        .collect()
}

/// Select both document images and detached elements tracked by the script engine.
pub fn select_image_requests(
    doc: &Document,
    viewport: ImageViewport,
    script_images: &[NodeId],
) -> HashMap<NodeId, SelectedImage> {
    select_sized_image_requests(doc, viewport, script_images, &HashMap::new())
}

/// Resolve the source list with content sizes measured by layout.
pub fn select_sized_image_requests(
    doc: &Document,
    viewport: ImageViewport,
    script_images: &[NodeId],
    auto_sizes: &HashMap<NodeId, ImageSourceSize>,
) -> HashMap<NodeId, SelectedImage> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    let mut sources = HashMap::new();
    let mut elements = doc.shadow_including_elements();
    elements.retain(|&node| !doc.in_dormant_object_declaration(node));
    for node in elements
        .iter()
        .copied()
        .chain(script_images.iter().copied().filter(|&node| !doc.in_dormant_object_declaration(node)))
    {
        let candidate = if is_html(doc, node, "img") {
            select_image_candidate_with_size(doc, node, viewport, auto_sizes.get(&node).copied())
        } else if doc.is_input_type(node, "image") {
            doc.get_attribute(node, "src").map(str::trim).filter(|src| !src.is_empty())
                .map(|src| (src, 1.0))
        } else {
            None
        };
        if let Some((url, density)) = candidate {
            if let Some(url) = resolve_url(url, base.as_ref(), Some(doc.character_encoding)) {
                sources.insert(node, SelectedImage { url, density, options: ImageRequestOptions::for_element(doc, node) });
            }
        }
    }
    for node in elements {
        if doc.element_namespace(node) != Some(&Namespace::Svg)
            || !doc
                .element_name(node)
                .is_some_and(|name| name.eq_ignore_ascii_case("image"))
        {
            continue;
        }
        if let Some(url) = ["href", "xlink:href", "src"].into_iter().find_map(|name| {
            doc.get_attribute(node, name)
                .filter(|value| !value.is_empty())
        }) {
            if let Some(url) = resolve_url(url, base.as_ref(), None) {
                sources.insert(node, SelectedImage { url, density: 1.0, options: ImageRequestOptions::for_element(doc, node) });
            }
        }
    }
    sources
}

/// Measure auto-sized images without fetching their candidates. Size
/// containment keeps the measurement independent of the chosen bitmap.
pub fn auto_image_sizes(
    doc: &Document,
    css: &str,
    viewport: ImageViewport,
    metrics: &dyn FontMetrics,
    natural_sizes: &HashMap<NodeId, (u32, u32)>,
) -> HashMap<NodeId, ImageSourceSize> {
    fn collect(
        doc: &Document,
        page: &donnatella_layout::PageStyles,
        node: &BoxNode,
        sizes: &mut HashMap<NodeId, ImageSourceSize>,
    ) {
        if node.kind == BoxKind::Replaced {
            if let Some(id) = node.element.filter(|&id| allows_auto_sizes(doc, id)) {
                let [_, _, width, height] = node.image_content_rect()
                    .unwrap_or([node.x, node.y, node.width, node.height]);
                let object_fit = page.elements.get(&id).and_then(|style| style.get("object-fit"));
                sizes.insert(id, ImageSourceSize::from_content_box(width, height, object_fit));
            }
        }
        for child in &node.children {
            collect(doc, page, child, sizes);
        }
    }
    let page = donnatella_layout::style_page_for_layout(doc, css, viewport.width, viewport.height, metrics);
    let sizes = donnatella_layout::box_tree::ImageSizes {
        replaced: natural_sizes,
        unavailable: &Default::default(),
        markers: &Default::default(),
        objects: &Default::default(),
        object_images: &Default::default(),
    };
    let mut tree = page.build_box_tree(doc, sizes);
    Layout::new(metrics).run_with_viewport(&mut tree, viewport.width, viewport.height);
    let mut auto_sizes = HashMap::new();
    collect(doc, &page, &tree.root, &mut auto_sizes);
    auto_sizes
}

pub fn has_auto_sized_images(doc: &Document) -> bool {
    doc.shadow_including_elements().into_iter().any(|node| allows_auto_sizes(doc, node))
}

/// Select images in a static document that can load them without a viewport
/// intersection. The supplied author CSS is already resolved by the caller.
pub fn select_images_for_layout(
    doc: &Document,
    css: &str,
    viewport: ImageViewport,
    metrics: &dyn FontMetrics,
) -> HashMap<NodeId, SelectedImage> {
    if !has_auto_sized_images(doc) {
        return select_image_sources(doc, viewport);
    }
    let sizes = auto_image_sizes(doc, css, viewport, metrics, &HashMap::new());
    select_sized_image_requests(doc, viewport, &[], &sizes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_image_and_preload_share_the_document_query_encoding() {
        let mut doc = donnatella_html::parse(
            "<!doctype html><base href='/images/'>
             <link id=preload rel=preload as=image imagesrcset='picå.png?q=å 1x'>
             <picture><source srcset='picå.png?q=å 1x'><img id=picture src=fallback.png></picture>
             <img id=srcset srcset='imgå.png?q=å#å 1x'>",
        );
        doc.set_url(Some("https://example.test/page".into()));
        doc.character_encoding = "windows-1251";
        let viewport = ImageViewport { width: 800.0, height: None, device_pixel_ratio: 1.0 };
        let sources = select_image_sources(&doc, viewport);
        let source = |id| &sources[&doc.get_element_by_id(id).unwrap()].url;
        assert_eq!(source("picture"), "https://example.test/images/pic%C3%A5.png?q=%26%23229%3B");
        assert_eq!(source("srcset"), "https://example.test/images/img%C3%A5.png?q=%26%23229%3B#%C3%A5");
        let preload = image_preload_url(&doc, doc.get_element_by_id("preload").unwrap(), viewport);
        assert_eq!(preload.as_ref(), Some(source("picture")));
    }

    #[test]
    fn auto_sizes_uses_unrounded_content_edges_and_cascaded_fit() {
        let doc = donnatella_html::parse(
            "<img id=target loading=lazy sizes='auto, 1px'
                  srcset='small.png 100w 1h, large.png 1000w 10h'>",
        );
        let node = doc.get_element_by_id("target").unwrap();
        let viewport = ImageViewport { width: 800.0, height: Some(600.0), device_pixel_ratio: 1.0 };
        // The 9px border box leaves a 1px content width and a 1.25px height.
        let css = "img { box-sizing: border-box; width: 9px; height: 9.25px; padding: 2px; border: 2px solid; }";
        let cases = [("contain", "small.png", 100.0), ("cover", "large.png", 8.0)];
        for (fit, url, density) in cases {
            let css = format!("{css} #target {{ object-fit: {fit} }}");
            let selected = select_images_for_layout(&doc, &css, viewport, &donnatella_layout::MockMetrics);
            assert_eq!(selected[&node], SelectedImage { url: url.to_owned(), density, options: ImageRequestOptions::for_element(&doc, node) });
        }
    }
}

/// Resolve the first HTML base href, or keep the caller's fallback URL.
/// A rejected href does not allow a later base element to take its place.
pub fn resolve_document_base(doc: &Document, fallback: Option<&Url>) -> Option<Url> {
    resolve_document_base_before(doc, fallback, None)
}

/// Resolve the document base as of a parser-created node's insertion.
pub fn resolve_document_base_before(doc: &Document, fallback: Option<&Url>, before: Option<NodeId>) -> Option<Url> {
    let base = doc.first_base_href_before(before);
    let stored = doc.frozen_base_fallback()
        .filter(|_| before.is_none() || doc.first_base_href() == base)
        .or(doc.inherited_base_url.as_deref())
        .and_then(|url| Url::parse(url).ok());
    let fallback = stored.as_ref().or(fallback);
    base
        .and_then(|(_, href)| Url::parse_with_base_and_encoding(href, fallback, doc.character_encoding).ok())
        .filter(|url| !matches!(url.scheme(), "data" | "javascript"))
        .filter(|url| !doc.policy.active() || doc.policy.allows("base-uri", &url.to_string()))
        .or_else(|| fallback.cloned())
}

/// Resolve video posters separately from image-element requests and events.
pub fn select_video_posters(doc: &Document) -> HashMap<NodeId, SelectedImage> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    doc.get_elements_by_tag_name("video")
        .into_iter()
        .filter(|&node| is_html(doc, node, "video") && !doc.in_dormant_object_declaration(node))
        .filter_map(|node| {
            let raw = doc.get_attribute(node, "poster")?.trim();
            if raw.is_empty() {
                return None;
            }
            let url = Url::parse_with_base_and_encoding(raw, base.as_ref(), doc.character_encoding).ok()?;
            let allowed = matches!(url.scheme(), "http" | "https" | "data")
                || url.scheme() == "file"
                    && document_url
                        .as_ref()
                        .is_none_or(|page| page.scheme() == "file");
            allowed.then(|| {
                (
                    node,
                    SelectedImage {
                        url: url.to_string(),
                        density: 1.0,
                        options: Default::default(),
                    },
                )
            })
        })
        .collect()
}

fn resolve_url(url: &str, base: Option<&Url>, encoding: Option<&str>) -> Option<String> {
    let resolved = match encoding {
        Some(encoding) => Url::parse_with_base_and_encoding(url, base, encoding),
        None => Url::parse_with_base(url, base),
    };
    match resolved {
        Ok(url) => Some(url.to_string()),
        Err(donnatella_net::url::ParseError::RelativeWithoutBase) => Some(url.to_owned()),
        Err(_) => None,
    }
}

/// Placeholder srcset prefix used by lazy-load patterns (a 1x1 transparent
/// gif stood in until the real sources are swapped in).
const PLACEHOLDER_SRCSET: &str = "data:image/gif;base64,";

/// Hydrate lazy images the way page scripts do, natively. Two patterns:
///
/// 1. `<picture data-lazy>` followed by a `<noscript>` sibling (apple.com's
///    gallery): parse the noscript HTML, prepend its `<source>` elements to
///    the picture and remove the placeholder `data:image/gif;base64,`
///    source — exactly what apple's `loadPicture` does on scroll-enter.
/// 2. `<img>`/`<source>` elements carrying `data-src`/`data-srcset` instead
///    of `src`/`srcset`: copy the data attribute over when the real one is
///    absent (the common lazy-load library pattern).
///
/// Idempotent: only pictures still containing a placeholder source are
/// hydrated, so re-running after scripts or on re-render is safe. Returns
/// the number of pictures hydrated. Front ends call this after scripts run
/// and before image selection/layout.
pub fn hydrate_lazy_pictures(doc: &mut Document) -> usize {
    // Collect targets first so the walk does not fight the mutations.
    let mut pictures = Vec::new();
    let mut data_imgs = Vec::new();
    let mut stack = vec![donnatella_dom::DOCUMENT_NODE];
    while let Some(node) = stack.pop() {
        for &child in doc.children(node).iter().rev() {
            stack.push(child);
        }
        if !doc.is_element(node) {
            continue;
        }
        if is_html(doc, node, "picture") {
            // Lazy pictures carry a placeholder gif source until the page's
            // script swaps in the real ones (markers vary: data-lazy,
            // data-anim-lazy-image, ...). The placeholder plus a noscript
            // sibling is the reliable signal, and removing the placeholder
            // makes re-runs no-ops.
            let has_placeholder = doc.children(node).iter().any(|&child| {
                is_html(doc, child, "source")
                    && doc
                        .get_attribute(child, "srcset")
                        .is_some_and(|s| s.trim_start().starts_with(PLACEHOLDER_SRCSET))
            });
            if has_placeholder {
                pictures.push(node);
            }
        }
        if is_html(doc, node, "img") || is_html(doc, node, "source") {
            data_imgs.push(node);
        }
    }

    let mut hydrated = 0;
    for picture in pictures {
        if hydrate_picture(doc, picture) {
            hydrated += 1;
        }
    }
    for node in data_imgs {
        hydrate_data_attributes(doc, node);
    }
    hydrated
}

/// Hydrate one `<picture data-lazy>` from its `<noscript>` sibling.
/// Returns false when there is nothing to hydrate.
fn hydrate_picture(doc: &mut Document, picture: NodeId) -> bool {
    // Next element sibling must be a <noscript> (nextElementSibling skips
    // text nodes, as in the page scripts).
    let mut sibling = doc.next_sibling(picture);
    while let Some(node) = sibling {
        if doc.is_element(node) {
            if !is_html(doc, node, "noscript") {
                return false;
            }
            sibling = Some(node);
            break;
        }
        sibling = doc.next_sibling(node);
    }
    let Some(noscript) = sibling else { return false };
    // With scripting disabled the noscript children are real elements and
    // load on their own; only hydrate from raw text.
    if doc.children(noscript).iter().any(|&c| doc.is_element(c)) {
        return false;
    }
    let html = doc.text_content(noscript);
    if html.trim().is_empty() {
        return false;
    }
    // Parse the noscript HTML in a scratch document, like the page script's
    // `template.innerHTML = noscript.innerHTML`. A body context is used
    // rather than template so the parsed nodes are regular children (a
    // template's children live in its separate content fragment).
    let mut scratch = Document::new();
    let context = scratch.create_element("body", Namespace::Html);
    scratch.append_child(donnatella_dom::DOCUMENT_NODE, context);
    donnatella_html::parse_fragment_into(&mut scratch, context, "body", &html);
    // Collect the fragment's <source> attributes (the page script drops the
    // fragment's <img> and clones only the sources).
    let mut sources: Vec<Vec<(String, String)>> = Vec::new();
    let mut stack = vec![donnatella_dom::DOCUMENT_NODE];
    while let Some(node) = stack.pop() {
        for &child in scratch.children(node).iter().rev() {
            stack.push(child);
        }
        if is_html(&scratch, node, "source") {
            let attrs = ["srcset", "media", "type", "sizes"]
                .into_iter()
                .filter_map(|name| scratch.get_attribute(node, name).map(|v| (name.to_string(), v.to_string())))
                .collect::<Vec<_>>();
            if attrs.iter().any(|(name, _)| name == "srcset") {
                sources.push(attrs);
            }
        }
    }
    if sources.is_empty() {
        return false;
    }
    // Prepend the cloned sources before the picture's first child, keeping
    // document order, then remove the placeholder source (the page script's
    // `s && s.remove()`).
    let first = doc.children(picture).first().copied();
    for attrs in sources {
        let source = doc.create_element("source", Namespace::Html);
        for (name, value) in attrs {
            doc.set_attribute(source, &name, &value);
        }
        doc.insert_before(picture, source, first);
    }
    let placeholders: Vec<NodeId> = doc
        .children(picture)
        .iter()
        .copied()
        .filter(|&child| {
            is_html(doc, child, "source")
                && doc
                    .get_attribute(child, "srcset")
                    .is_some_and(|s| s.trim_start().starts_with(PLACEHOLDER_SRCSET))
        })
        .collect();
    for node in placeholders {
        doc.remove_child(picture, node);
    }
    true
}

/// Copy `data-src`/`data-srcset` over `src`/`srcset` when the real
/// attribute is absent (the common lazy-load library pattern).
fn hydrate_data_attributes(doc: &mut Document, node: NodeId) {
    let pairs: &[(&str, &str)] = if is_html(doc, node, "img") {
        &[("data-srcset", "srcset"), ("data-src", "src")]
    } else {
        &[("data-srcset", "srcset")]
    };
    for (data, real) in pairs {
        let has_real = doc.get_attribute(node, real).is_some_and(|v| !v.trim().is_empty());
        if has_real {
            continue;
        }
        if let Some(value) = doc.get_attribute(node, data).map(str::to_owned) {
            if !value.trim().is_empty() {
                doc.set_attribute(node, real, &value);
            }
        }
    }
}
