//! Select HTML image candidates for the current viewport.

use std::cmp::Ordering;
use std::collections::HashMap;

use donnatella_css::{Token, Tokenizer, matches_screen_media, parse_length_raw};
use donnatella_dom::{Document, Namespace, NodeId};
use donnatella_net::Url;

#[derive(Clone, Copy, Debug)]
pub struct ImageViewport {
    pub width: f64,
    pub height: Option<f64>,
    pub device_pixel_ratio: f64,
}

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

#[derive(Clone, Copy)]
enum Descriptor {
    Width(u32),
    Density(f64),
}

struct Candidate<'a> {
    url: &'a str,
    descriptor: Descriptor,
}

fn descriptors(value: &str) -> Option<Descriptor> {
    let mut width = None;
    let mut height = None;
    let mut density = None;
    for value in value.split_ascii_whitespace() {
        if !value.is_ascii() {
            return None;
        }
        let (number, suffix) = value.split_at(value.len().checked_sub(1)?);
        match suffix {
            "w" if width.is_none() && density.is_none() => width = Some(positive_integer(number)?),
            "h" if height.is_none() && density.is_none() => {
                height = Some(positive_integer(number)?)
            }
            "x" if width.is_none() && height.is_none() && density.is_none() => {
                // HTML floating-point descriptors do not allow a leading '+'.
                let value = number.parse::<f64>().ok()?;
                if number.starts_with('+')
                    || number.ends_with('.')
                    || !value.is_finite()
                    || value < 0.0
                {
                    return None;
                }
                density = Some(value);
            }
            _ => return None,
        }
    }
    if let Some(width) = width {
        Some(Descriptor::Width(width))
    } else if height.is_none() {
        Some(Descriptor::Density(density.unwrap_or(1.0)))
    } else {
        None
    }
}

fn positive_integer(value: &str) -> Option<u32> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok().filter(|&value| value > 0)
}

fn parse_srcset(mut input: &str) -> Vec<Candidate<'_>> {
    let mut candidates = Vec::new();
    while !input.is_empty() {
        input = input.trim_start_matches(|ch: char| ch == ',' || ch.is_ascii_whitespace());
        if input.is_empty() {
            break;
        }
        let url_end = input
            .find(|ch: char| ch.is_ascii_whitespace())
            .unwrap_or(input.len());
        let (url, rest) = input.split_at(url_end);
        input = rest;
        // Commas within a URL, including in data URLs, are part of the URL.
        // Trailing commas delimit a candidate with no descriptors.
        if url.ends_with(',') {
            candidates.push(Candidate {
                url: url.trim_end_matches(','),
                descriptor: Descriptor::Density(1.0),
            });
            continue;
        }
        let mut parens = false;
        let boundary = input
            .char_indices()
            .find_map(|(index, ch)| match ch {
                '(' => {
                    parens = true;
                    None
                }
                ')' => {
                    parens = false;
                    None
                }
                ',' if !parens => Some(index),
                _ => None,
            })
            .unwrap_or(input.len());
        if let Some(descriptor) = descriptors(&input[..boundary]) {
            candidates.push(Candidate { url, descriptor });
        }
        input = &input[boundary..];
    }
    candidates
}

fn source_length(tokens: &[Token], viewport: ImageViewport) -> Option<f64> {
    let length = match tokens {
        [Token::Dimension(value, unit)] => match unit.to_ascii_lowercase().as_str() {
            "vw" => value * viewport.width / 100.0,
            "vh" => value * viewport.height? / 100.0,
            "vmin" => value * viewport.width.min(viewport.height?) / 100.0,
            "vmax" => value * viewport.width.max(viewport.height?) / 100.0,
            _ => parse_length_raw(tokens)?.to_px(16.0, 16.0, None),
        },
        [Token::Number(0.0)] => 0.0,
        _ => return None,
    };
    length.is_finite().then_some(length)
}

fn calc_size(tokens: &[Token], viewport: ImageViewport) -> Option<f64> {
    let mut tokens = tokens
        .iter()
        .filter(|token| !matches!(token, Token::WhiteSpace));
    let mut sum = source_length(std::slice::from_ref(tokens.next()?), viewport)?;
    while let Some(operator) = tokens.next() {
        let term = source_length(std::slice::from_ref(tokens.next()?), viewport)?;
        match operator {
            Token::Delim('+') => sum += term,
            Token::Delim('-') => sum -= term,
            _ => return None,
        }
    }
    Some(sum)
}

fn source_size(sizes: Option<&str>, viewport: ImageViewport) -> f64 {
    let tokens = Tokenizer::tokenize(sizes.unwrap_or(""));
    let mut start = 0;
    let mut depth = 0usize;
    for (index, token) in tokens
        .iter()
        .chain(std::iter::once(&Token::Delim(',')))
        .enumerate()
    {
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.saturating_sub(1),
            Token::Delim(',') if depth == 0 => {
                let group = &tokens[start..index];
                start = index + 1;
                if let Some(size) = matching_size(group, viewport) {
                    return size;
                }
            }
            _ => {}
        }
    }
    viewport.width
}

fn matching_size(group: &[Token], viewport: ImageViewport) -> Option<f64> {
    let end = group
        .iter()
        .rposition(|t| !matches!(t, Token::WhiteSpace))?
        + 1;
    let group = &group[..end];
    let (condition, value) = match group.last()? {
        Token::Delim(')') => {
            let mut depth = 1;
            let start = group[..end - 1].iter().rposition(|token| match token {
                Token::Delim(')') => {
                    depth += 1;
                    false
                }
                Token::Function(_) | Token::Delim('(') => {
                    depth -= 1;
                    depth == 0
                }
                _ => false,
            })?;
            let Token::Function(name) = &group[start] else {
                return None;
            };
            if !name.eq_ignore_ascii_case("calc") {
                return None;
            }
            (
                &group[..start],
                calc_size(&group[start + 1..end - 1], viewport)?,
            )
        }
        _ => (
            &group[..end - 1],
            source_length(&group[end - 1..], viewport)?,
        ),
    };
    if value < 0.0 || !value.is_finite() {
        return None;
    }
    matches_screen_media(condition, viewport.width, viewport.height).then_some(value)
}

fn is_html(doc: &Document, node: NodeId, tag: &str) -> bool {
    doc.element_name(node) == Some(tag) && doc.element_namespace(node) == Some(&Namespace::Html)
}

fn supports_type(value: &str) -> bool {
    let mime = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/svg+xml"
    )
}

fn picture_source<'a>(
    doc: &'a Document,
    img: NodeId,
    viewport: ImageViewport,
) -> Option<(Vec<Candidate<'a>>, Option<&'a str>)> {
    let parent = doc
        .parent(img)
        .filter(|&node| is_html(doc, node, "picture"))?;
    for &node in doc
        .children(parent)
        .iter()
        .take_while(|&&child| child != img)
    {
        if !is_html(doc, node, "source") {
            continue;
        }
        if let Some(media) = doc.get_attribute(node, "media") {
            if !matches_screen_media(&Tokenizer::tokenize(media), viewport.width, viewport.height) {
                continue;
            }
        }
        if doc
            .get_attribute(node, "type")
            .is_some_and(|mime| !supports_type(mime))
        {
            continue;
        }
        let Some(srcset) = doc.get_attribute(node, "srcset") else {
            continue;
        };
        let candidates = parse_srcset(srcset);
        if !candidates.is_empty() {
            let sizes = doc
                .get_attribute(node, "sizes")
                .or_else(|| doc.get_attribute(img, "sizes"));
            return Some((candidates, sizes));
        }
    }
    None
}

fn img_source(doc: &Document, node: NodeId, viewport: ImageViewport) -> Option<(&str, f64)> {
    let (candidates, sizes) = picture_source(doc, node, viewport).unwrap_or_else(|| {
        let mut candidates = parse_srcset(doc.get_attribute(node, "srcset").unwrap_or(""));
        if !candidates.iter().any(|source| {
            matches!(
                source.descriptor,
                Descriptor::Width(_) | Descriptor::Density(1.0)
            )
        }) {
            // The HTML parser aliases legacy <image> to <img>. Keep the
            // existing href fallback for such documents.
            if let Some(src) = ["src", "href", "xlink:href"].into_iter().find_map(|name| {
                doc.get_attribute(node, name)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            }) {
                candidates.push(Candidate {
                    url: src,
                    descriptor: Descriptor::Density(1.0),
                });
            }
        }
        (candidates, doc.get_attribute(node, "sizes"))
    });
    let size = source_size(sizes, viewport);
    let target = viewport.device_pixel_ratio;
    let compare = |a: f64, b: f64| match (a >= target, b >= target) {
        (true, true) => a.total_cmp(&b),
        (false, false) => b.total_cmp(&a),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
    };
    candidates
        .into_iter()
        .map(|candidate| {
            let density = match candidate.descriptor {
                Descriptor::Density(density) => density,
                Descriptor::Width(width) => f64::from(width) / size,
            };
            (candidate.url, density)
        })
        .min_by(|a, b| compare(a.1, b.1))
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
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    let mut sources = HashMap::new();
    let elements = doc.shadow_including_elements();
    for node in elements.iter().copied().chain(script_images.iter().copied()) {
        if !is_html(doc, node, "img") {
            continue;
        }
        if let Some((url, density)) = img_source(doc, node, viewport) {
            if let Some(url) = resolve_url(url, base.as_ref()) {
                sources.insert(node, SelectedImage { url, density });
            }
        }
    }
    for node in elements {
        if doc.element_namespace(node) != Some(&Namespace::Svg) || !doc.element_name(node).is_some_and(|name| name.eq_ignore_ascii_case("image")) {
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

/// Resolve the first HTML base href, or keep the caller's fallback URL.
/// A rejected href does not allow a later base element to take its place.
pub fn resolve_document_base(doc: &Document, fallback: Option<&Url>) -> Option<Url> {
    let inherited = doc.inherited_base_url.as_deref().and_then(|url| Url::parse(url).ok());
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
                    && document_url.as_ref().is_none_or(|page| page.scheme() == "file");
            allowed.then(|| (node, SelectedImage { url: url.to_string(), density: 1.0 }))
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
