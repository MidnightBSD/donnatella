//! Evaluate HTML responsive image source sets and media-dependent dimension hints.

use std::cmp::Ordering;

use donnatella_dom::{Document, Namespace, NodeId};

use crate::{Token, Tokenizer, matches_screen_media, parse_length_raw};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageViewport {
    pub width: f64,
    pub height: Option<f64>,
    pub device_pixel_ratio: f64,
}

#[derive(Clone, Copy)]
enum Descriptor {
    Width { width: u32, height: Option<u32> },
    Density(f64),
}

#[derive(Clone, Copy, Debug)]
enum SourceFit {
    Fill,
    Contain,
    Cover,
}

#[derive(Clone, Copy, Debug)]
pub struct ImageSourceSize {
    width: f64,
    height: f64,
    fit: SourceFit,
}

impl ImageSourceSize {
    pub fn from_content_box(width: f64, height: f64, object_fit: Option<&str>) -> Self {
        use crate::ObjectFit;
        let fit = match object_fit.and_then(ObjectFit::parse).unwrap_or_default() {
            ObjectFit::Cover | ObjectFit::CoverScaleDown => SourceFit::Cover,
            ObjectFit::Contain | ObjectFit::ScaleDown => SourceFit::Contain,
            ObjectFit::Fill | ObjectFit::None => SourceFit::Fill,
        };
        Self { width, height, fit }
    }

    fn width_only(width: f64) -> Self {
        Self { width, height: 0.0, fit: SourceFit::Fill }
    }

    fn concrete_width(self, ratio: Option<(f64, f64)>) -> f64 {
        let Some((ratio_width, ratio_height)) = ratio else {
            return self.width;
        };
        let fitted_width = self.height * ratio_width / ratio_height;
        match self.fit {
            SourceFit::Fill => self.width,
            SourceFit::Contain => self.width.min(fitted_width),
            SourceFit::Cover => self.width.max(fitted_width),
        }
    }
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
        Some(Descriptor::Width { width, height })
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

/// Rewrite the units that only the viewport can resolve into pixels.
fn in_pixels(tokens: &[Token], viewport: ImageViewport) -> Vec<Token> {
    // a render of the whole page has no height of its own
    let height = viewport.height.or(Some(600.0));
    tokens.iter().map(|token| match token {
        Token::Dimension(value, unit) => {
            let pixels = crate::parse::viewport_length(*value, unit, Some(viewport.width), height)
                .or_else(|| match unit.to_ascii_lowercase().as_str() {
                    "ch" => Some(*value * 8.0),
                    "q" => Some(*value * 96.0 / 101.6),
                    _ => None,
                });
            pixels.map_or_else(|| token.clone(), |pixels| Token::Dimension(pixels, "px".into()))
        }
        _ => token.clone(),
    }).collect()
}

fn source_length(tokens: &[Token], viewport: ImageViewport) -> Option<f64> {
    let length = match tokens {
        [Token::Dimension(..)] => parse_length_raw(&in_pixels(tokens, viewport))?.to_px(16.0, 16.0, None),
        [Token::Number(number)] if *number == 0.0 => 0.0,
        _ => return None,
    };
    length.is_finite().then_some(length)
}

/// A media condition, unlike a media query, names no media type.
fn is_media_condition(tokens: &[Token]) -> bool {
    let mut tokens = tokens.iter().filter(|token| !matches!(token, Token::WhiteSpace));
    match tokens.next() {
        None | Some(Token::Delim('(') | Token::Function(_)) => true,
        Some(Token::Ident(word)) if word.eq_ignore_ascii_case("not") => {
            matches!(tokens.next(), Some(Token::Delim('(') | Token::Function(_)))
        }
        _ => false,
    }
}

fn source_size(
    sizes: Option<&str>,
    viewport: ImageViewport,
    auto_size: Option<ImageSourceSize>,
) -> ImageSourceSize {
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
                if let Some(size) = matching_size(group, viewport, auto_size) {
                    return size;
                }
            }
            _ => {}
        }
    }
    ImageSourceSize::width_only(viewport.width)
}

fn trim_size_end(tokens: &[Token]) -> &[Token] {
    match tokens.iter().rposition(|token| !matches!(token, Token::WhiteSpace)) {
        Some(last) => &tokens[..=last],
        None => &[],
    }
}

fn matching_size(
    group: &[Token],
    viewport: ImageViewport,
    auto_size: Option<ImageSourceSize>,
) -> Option<ImageSourceSize> {
    let group = trim_size_end(group);
    if matches!(group.last(), Some(Token::Ident(name)) if name.eq_ignore_ascii_case("auto"))
        && trim_size_end(&group[..group.len() - 1]).is_empty()
    {
        return auto_size;
    }
    let (prefix, last_length) = take_source_length(group, viewport)?;
    let mut condition = prefix;
    let mut size = ImageSourceSize::width_only(last_length);
    if let Some((prefix, width)) = take_source_length(prefix, viewport) {
        let [before_fit @ .., Token::Ident(fit)] = prefix else { return None };
        let fit = if fit.eq_ignore_ascii_case("contain") {
            SourceFit::Contain
        } else if fit.eq_ignore_ascii_case("cover") {
            SourceFit::Cover
        } else {
            return None;
        };
        condition = before_fit;
        size = ImageSourceSize { width, height: last_length, fit };
    }
    (is_media_condition(condition) && matches_screen_media(condition, viewport.width, viewport.height))
        .then_some(size)
}

fn take_source_length(group: &[Token], viewport: ImageViewport) -> Option<(&[Token], f64)> {
    let end = group.len();
    let (prefix, value) = match group.last()? {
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
            if !crate::math::is_math_function(name) {
                return None;
            }
            let length = crate::math::parse(&in_pixels(&group[start..end], viewport))?;
            // a calculated size is held to the range a size allows
            (&group[..start], length.to_px(16.0, 16.0, None).max(0.0))
        }
        _ => (
            &group[..end - 1],
            source_length(&group[end - 1..], viewport)?,
        ),
    };
    (value >= 0.0 && value.is_finite()).then(|| (trim_size_end(prefix), value))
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

struct PictureSource<'a> {
    node: NodeId,
    candidates: Vec<Candidate<'a>>,
    sizes: Option<&'a str>,
}

fn picture_source(
    doc: &Document,
    img: NodeId,
    viewport_width: f64,
    viewport_height: Option<f64>,
) -> Option<PictureSource<'_>> {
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
            if !matches_screen_media(&Tokenizer::tokenize(media), viewport_width, viewport_height) {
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
            return Some(PictureSource {
                node,
                candidates,
                sizes,
            });
        }
    }
    None
}

/// Use the dimensions of the selected picture source if it declares either.
pub(crate) fn image_dimension_source(
    doc: &Document,
    img: NodeId,
    viewport_width: f64,
    viewport_height: Option<f64>,
) -> NodeId {
    let source = picture_source(doc, img, viewport_width, viewport_height);
    dimension_source(doc, img, source.as_ref())
}

fn dimension_source(doc: &Document, img: NodeId, source: Option<&PictureSource<'_>>) -> NodeId {
    source.map(|source| source.node)
        .filter(|&node| doc.has_attribute(node, "width") || doc.has_attribute(node, "height"))
        .unwrap_or(img)
}

fn dimension_attribute_ratio(doc: &Document, node: NodeId) -> Option<(f64, f64)> {
    let parse_dimension = |attribute| {
        crate::presentational::nonnegative_integer(doc.get_attribute(node, attribute)?)
            .filter(|&value| value > 0.0)
    };
    Some((parse_dimension("width")?, parse_dimension("height")?))
}

/// Pick an HTML image URL and its effective pixel density. URL resolution and
/// loading take place in the renderer after the candidate is chosen.
pub fn select_image_candidate(
    doc: &Document,
    node: NodeId,
    viewport: ImageViewport,
) -> Option<(&str, f64)> {
    select_image_candidate_with_size(doc, node, viewport, None)
}

/// The image's own attributes determine eligibility, even when a picture
/// source supplies the candidate list and sizes.
pub fn allows_auto_sizes(doc: &Document, node: NodeId) -> bool {
    doc.is_html_element(node, "img")
        && doc.get_attribute(node, "loading").is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
        && doc.get_attribute(node, "sizes").is_some_and(|value| {
            value.split(',').next().is_some_and(|first| first.eq_ignore_ascii_case("auto"))
        })
}

/// Select a candidate using the last measured content box and fit for bare auto.
pub fn select_image_candidate_with_size(
    doc: &Document,
    node: NodeId,
    viewport: ImageViewport,
    auto_size: Option<ImageSourceSize>,
) -> Option<(&str, f64)> {
    let picture = picture_source(doc, node, viewport.width, viewport.height);
    let dimension_node = dimension_source(doc, node, picture.as_ref());
    let (candidates, sizes) = picture
        .map(|source| (source.candidates, source.sizes))
        .unwrap_or_else(|| {
            // The HTML parser aliases legacy <image> to <img>. Retain its href fallback.
            let default = ["src", "href", "xlink:href"].into_iter()
                .find_map(|name| nonempty_attribute(doc, node, name));
            let candidates = source_set(doc.get_attribute(node, "srcset"), default);
            (candidates, doc.get_attribute(node, "sizes"))
        });
    let auto_size = auto_size.filter(|_| allows_auto_sizes(doc, node));
    let size = source_size(sizes, viewport, auto_size);
    let attribute_ratio = dimension_attribute_ratio(doc, dimension_node);
    select_source(candidates, size, attribute_ratio, viewport.device_pixel_ratio)
}

/// Choose the image candidate of an eligible preload link before URL resolution.
pub fn select_image_preload_candidate(doc: &Document, node: NodeId, viewport: ImageViewport) -> Option<&str> {
    if !doc.is_html_element(node, "link")
        || !doc.get_attribute(node, "rel").is_some_and(|rel| {
            rel.split_ascii_whitespace().any(|keyword| keyword.eq_ignore_ascii_case("preload"))
        })
        || !doc.get_attribute(node, "as").is_some_and(|value| value.eq_ignore_ascii_case("image"))
    {
        return None;
    }
    select_image_preload_source(
        nonempty_attribute(doc, node, "href"),
        doc.get_attribute(node, "imagesrcset"),
        doc.get_attribute(node, "imagesizes"),
        doc.get_attribute(node, "media"),
        nonempty_attribute(doc, node, "type"),
        viewport,
    )
}

/// Select a preload from its source attributes, shared by markup and HTTP Link.
pub fn select_image_preload_source<'a>(
    href: Option<&'a str>,
    srcset: Option<&'a str>,
    sizes: Option<&str>,
    media: Option<&str>,
    media_type: Option<&str>,
    viewport: ImageViewport,
) -> Option<&'a str> {
    if media_type.is_some_and(|value| !supports_type(value))
        || media.is_some_and(|value| {
            !matches_screen_media(&Tokenizer::tokenize(value), viewport.width, viewport.height)
        })
    {
        return None;
    }
    let candidates = source_set(srcset, href);
    let size = source_size(sizes, viewport, None);
    select_source(candidates, size, None, viewport.device_pixel_ratio).map(|(url, _)| url)
}

fn nonempty_attribute<'a>(doc: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
    doc.get_attribute(node, name).map(str::trim).filter(|value| !value.is_empty())
}

fn source_set<'a>(srcset: Option<&'a str>, default: Option<&'a str>) -> Vec<Candidate<'a>> {
    let mut candidates = parse_srcset(srcset.unwrap_or(""));
    if let Some(url) = default {
        if !candidates.iter().any(|source| {
            matches!(source.descriptor, Descriptor::Width { .. } | Descriptor::Density(1.0))
        }) {
            candidates.push(Candidate { url, descriptor: Descriptor::Density(1.0) });
        }
    }
    candidates
}

fn select_source(
    candidates: Vec<Candidate<'_>>,
    size: ImageSourceSize,
    attribute_ratio: Option<(f64, f64)>,
    target: f64,
) -> Option<(&str, f64)> {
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
                Descriptor::Width { width, height } => {
                    let width = f64::from(width);
                    let ratio = height.map(|height| (width, f64::from(height))).or(attribute_ratio);
                    width / size.concrete_width(ratio)
                }
            };
            (candidate.url, density)
        })
        .min_by(|a, b| compare(a.1, b.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: ImageViewport = ImageViewport {
        width: 800.0,
        height: Some(600.0),
        device_pixel_ratio: 1.0,
    };

    #[test]
    fn fit_normalizes_each_candidates_density_before_selection() {
        let doc = donnatella_html::parse(
            "<img id=mixed sizes='cover 100px 100px' srcset='wide 150w 75h, square 100w 100h'>
             <img id=equal sizes='cover 100px 100px' srcset='first 200w 100h, second 100w 100h'>
             <img id=empty sizes='contain 100px 0px' srcset='first 200w 100h, second 100w 100h'>
             <img id=precise sizes='cover 100px 100px' srcset='exact 120w 100h, large 240w 200h'>",
        );
        for (id, expected) in [
            ("mixed", ("square", 1.0)),
            ("equal", ("first", 1.0)),
            ("empty", ("first", f64::INFINITY)),
            ("precise", ("exact", 1.0)),
        ] {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(select_image_candidate(&doc, node, VIEWPORT), Some(expected), "{id}");
        }
    }

    #[test]
    fn picture_fit_uses_the_chosen_source_dimensions_and_skips_invalid_sizes() {
        let doc = donnatella_html::parse(
            "<picture><source width=1 srcset='small 50w, large 100w' sizes='cover 10px 100px'>
                       <img id=source-width width=1 height=1></picture>
             <picture><source srcset='small 50w, large 100w'
                      sizes='contain -10px 100px, (width >= 800px) CoVeR 10px calc(50px + 50px), 10px'>
                      <img id=img-ratio width=1 height=1></picture>
             <img id=invalid-height src=fallback srcset='zero 10w 0h, height-only 10h, duplicate 10w 10h 20h'>",
        );
        for (id, expected) in [
            ("source-width", ("small", 5.0)),
            ("img-ratio", ("large", 1.0)),
            ("invalid-height", ("fallback", 1.0)),
        ] {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(select_image_candidate(&doc, node, VIEWPORT), Some(expected), "{id}");
        }
    }

    #[test]
    fn sizes_take_math_functions_and_only_media_conditions() {
        let viewport = ImageViewport { width: 1000.0, height: Some(500.0), device_pixel_ratio: 1.0 };
        let size = |sizes| source_size(Some(sizes), viewport, None).width;
        assert_eq!(size("min(50vw, 800px)"), 500.0);
        assert_eq!(size("(min-width: 0) clamp(10px, 50vh, 100px)"), 100.0);
        assert_eq!(size("min(-5px, 1px)"), 0.0);
        assert_eq!(size("not print 7px, 9px"), 9.0);
    }
}
