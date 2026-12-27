//! Select HTML image candidates for the current viewport.

use std::collections::HashMap;

pub use donnatella_css::ImageViewport;
use donnatella_css::{allows_auto_sizes, select_image_candidate_with_width};
use donnatella_dom::{Document, Namespace, NodeId};
use donnatella_layout::{BoxKind, BoxNode, FontMetrics, Layout};
use donnatella_net::Url;

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedImage {
    pub url: String,
    pub density: f64,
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

/// Select both document images and detached elements tracked by the script engine.
pub fn select_image_requests(
    doc: &Document,
    viewport: ImageViewport,
    script_images: &[NodeId],
) -> HashMap<NodeId, SelectedImage> {
    select_sized_image_requests(doc, viewport, script_images, &HashMap::new())
}

/// Resolve the source list with content widths measured by layout.
pub fn select_sized_image_requests(
    doc: &Document,
    viewport: ImageViewport,
    script_images: &[NodeId],
    auto_widths: &HashMap<NodeId, f64>,
) -> HashMap<NodeId, SelectedImage> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    let mut sources = HashMap::new();
    let elements = doc.shadow_including_elements();
    for node in elements
        .iter()
        .copied()
        .chain(script_images.iter().copied())
    {
        let candidate = if is_html(doc, node, "img") {
            select_image_candidate_with_width(doc, node, viewport, auto_widths.get(&node).copied())
        } else if doc.is_input_type(node, "image") {
            doc.get_attribute(node, "src").map(str::trim).filter(|src| !src.is_empty())
                .map(|src| (src, 1.0))
        } else {
            None
        };
        if let Some((url, density)) = candidate {
            if let Some(url) = resolve_url(url, base.as_ref()) {
                sources.insert(node, SelectedImage { url, density });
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
            if let Some(url) = resolve_url(url, base.as_ref()) {
                sources.insert(node, SelectedImage { url, density: 1.0 });
            }
        }
    }
    sources
}

/// Measure auto-sized images without fetching their candidates. Size
/// containment keeps the measurement independent of the chosen bitmap.
pub fn auto_image_widths(
    doc: &Document,
    css: &str,
    viewport: ImageViewport,
    metrics: &dyn FontMetrics,
    natural_sizes: &HashMap<NodeId, (u32, u32)>,
) -> HashMap<NodeId, f64> {
    fn collect(doc: &Document, node: &BoxNode, widths: &mut HashMap<NodeId, f64>) {
        if node.kind == BoxKind::Replaced {
            if let Some(id) = node.element.filter(|&id| allows_auto_sizes(doc, id)) {
                widths.insert(id, node.width);
            }
        }
        for child in &node.children {
            collect(doc, child, widths);
        }
    }
    let page = donnatella_layout::style_page(doc, css, Some(viewport.width), viewport.height);
    let sizes = donnatella_layout::box_tree::ImageSizes {
        replaced: natural_sizes,
        unavailable: &Default::default(),
        markers: &Default::default(),
        objects: &Default::default(),
    };
    let mut tree = page.build_box_tree(doc, sizes);
    Layout::new(metrics).run_with_viewport(&mut tree, viewport.width, viewport.height);
    let mut widths = HashMap::new();
    collect(doc, &tree.root, &mut widths);
    widths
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
    let widths = auto_image_widths(doc, css, viewport, metrics, &HashMap::new());
    select_sized_image_requests(doc, viewport, &[], &widths)
}

/// Resolve the first HTML base href, or keep the caller's fallback URL.
/// A rejected href does not allow a later base element to take its place.
pub fn resolve_document_base(doc: &Document, fallback: Option<&Url>) -> Option<Url> {
    let inherited = doc
        .inherited_base_url
        .as_deref()
        .and_then(|url| Url::parse(url).ok());
    let fallback = inherited.as_ref().or(fallback);
    doc.get_elements_by_tag_name("base")
        .into_iter()
        .filter(|&node| is_html(doc, node, "base"))
        .find_map(|node| doc.get_attribute(node, "href"))
        .and_then(|href| Url::parse_with_base(href, fallback).ok())
        .filter(|url| !matches!(url.scheme(), "data" | "javascript"))
        .or_else(|| fallback.cloned())
}

/// Resolve video posters separately from image-element requests and events.
pub fn select_video_posters(doc: &Document) -> HashMap<NodeId, SelectedImage> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    doc.get_elements_by_tag_name("video")
        .into_iter()
        .filter(|&node| is_html(doc, node, "video"))
        .filter_map(|node| {
            let raw = doc.get_attribute(node, "poster")?.trim();
            if raw.is_empty() {
                return None;
            }
            let url = Url::parse_with_base(raw, base.as_ref()).ok()?;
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
                    },
                )
            })
        })
        .collect()
}

fn resolve_url(url: &str, base: Option<&Url>) -> Option<String> {
    match Url::parse_with_base(url, base) {
        Ok(url) => Some(url.to_string()),
        Err(donnatella_net::url::ParseError::RelativeWithoutBase) => Some(url.to_owned()),
        Err(_) => None,
    }
}
