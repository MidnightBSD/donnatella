//! Image preloads declared in a final navigation response's Link fields.

use donnatella_css::{select_image_preload_source, ImageViewport};
use donnatella_dom::Document;
use donnatella_net::{FetchResponse, Url};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Debug, Default)]
pub struct ResponseImagePreloads(Option<Arc<[ImagePreload]>>);

#[derive(Debug)]
struct ImagePreload {
    href: String,
    srcset: Option<String>,
    sizes: Option<String>,
    media: Option<String>,
    media_type: Option<String>,
    cors: Option<donnatella_net::CorsMode>,
}

impl ResponseImagePreloads {
    pub fn from_response(response: &FetchResponse) -> Self {
        if !(200..300).contains(&response.status)
            || !matches!(response.final_url.scheme(), "http" | "https")
        {
            return Self::default();
        }
        let links: Vec<_> = response
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("link"))
            .flat_map(|(_, value)| split_link_value(value, ','))
            .filter_map(parse_image_preload)
            .collect();
        Self((!links.is_empty()).then(|| links.into()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Select each entry once for the document's initial viewport. Resolving
    /// through the same base as markup lets both consumers share image data.
    pub fn urls(&self, doc: &Document, viewport: ImageViewport) -> Vec<String> {
        self.requests(doc, viewport).into_iter()
            .filter_map(|(url, options)| options.cors.is_none().then_some(url)).collect()
    }

    pub fn requests(&self, doc: &Document, viewport: ImageViewport) -> Vec<(String, crate::ImageRequestOptions)> {
        let Some(links) = &self.0 else {
            return Vec::new();
        };
        let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
        let base = crate::resolve_document_base(doc, document_url.as_ref());
        let mut seen = HashSet::new();
        links
            .iter()
            .filter_map(|link| {
                let selected = select_image_preload_source(
                    (!link.href.is_empty()).then_some(link.href.as_str()),
                    link.srcset.as_deref(),
                    link.sizes.as_deref(),
                    link.media.as_deref(),
                    link.media_type.as_deref(),
                    viewport,
                )?;
                let url = Url::parse_with_base(selected, base.as_ref()).ok()?;
                matches!(url.scheme(), "http" | "https" | "data").then(|| (url.to_string(), crate::ImageRequestOptions { cors: link.cors, responsive: link.srcset.is_some() }))
            })
            .filter(|url| seen.insert(url.clone()))
            .collect()
    }
}

fn parse_image_preload(value: &str) -> Option<ImagePreload> {
    let (href, rest) = value.trim().strip_prefix('<')?.split_once('>')?;
    let rest = rest.trim();
    let mut parameters = HashMap::<String, Cow<'_, str>>::new();
    if !rest.is_empty() {
        for param in split_link_value(rest.strip_prefix(';')?, ';') {
            let (name, value) = param.split_once('=').unwrap_or((param, ""));
            let name = name.trim().to_ascii_lowercase();
            let value = parameter_value(value.trim())?;
            parameters.entry(name).or_insert(value);
        }
    }
    if !parameters
        .get("rel")?
        .split_ascii_whitespace()
        .any(|rel| rel.eq_ignore_ascii_case("preload"))
        || !parameters.get("as")?.eq_ignore_ascii_case("image")
        || parameters.contains_key("anchor")
        || ["integrity", "referrerpolicy"].iter().any(|key| {
            parameters
                .get(*key)
                .is_some_and(|value| !value.trim().is_empty())
        })
    {
        return None;
    }
    let mut take = |name| parameters.remove(name).map(Cow::into_owned);
    let cors = crate::responsive_image::cors_mode(take("crossorigin").as_deref());
    let srcset = take("imagesrcset");
    if href.is_empty() && srcset.is_none() {
        return None;
    }
    Some(ImagePreload {
        href: href.to_owned(),
        cors,
        srcset,
        sizes: take("imagesizes"),
        media: take("media"),
        media_type: take("type").filter(|value| !value.trim().is_empty()),
    })
}

fn parameter_value(value: &str) -> Option<Cow<'_, str>> {
    let Some(value) = value.strip_prefix('"') else {
        return (!value.contains('"')).then_some(Cow::Borrowed(value));
    };
    let value = value.strip_suffix('"')?;
    if !value.contains(['\\', '"']) {
        return Some(Cow::Borrowed(value));
    }
    let mut parsed = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return None,
            '\\' => parsed.push(chars.next()?),
            _ => parsed.push(ch),
        }
    }
    Some(Cow::Owned(parsed))
}

fn split_link_value(value: &str, delimiter: char) -> Vec<&str> {
    let mut fields = Vec::new();
    let (mut start, mut target, mut quoted, mut escaped) = (0, false, false, false);
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted {
            match ch {
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
        } else if target {
            target = ch != '>';
        } else if ch == delimiter {
            fields.push(&value[start..index]);
            start = index + ch.len_utf8();
        } else if ch == '"' {
            quoted = true;
        } else if ch == '<' && delimiter == ',' {
            target = true;
        }
    }
    fields.push(&value[start..]);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_one_image_per_repeated_or_combined_header_at_document_viewport() {
        let response = FetchResponse {
            final_url: Url::parse("https://example.test/final/index.html").unwrap(),
            crossed_origin: false,
            status: 200,
            reason: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: vec![
                ("Link".into(), r#"<density-1.png>; REL="Preload"; AS=IMAGE; imagesrcset="density-2.png 2x, density-3.png 3x", <literal,a.png>; title="a\",b;c"; rel=preload; as=image"#.into()),
                ("link".into(), r#"<fallback.png>; rel=preload; as=image; imagesrcset="small.png 150w, medium.png 300w, large.png 600w"; imagesizes="(min-width: 300px) 300px, 150px"; media="(min-width: 100px)" "#.into()),
                ("link".into(), "<literal,a.png>; as=image; rel=preload, <no.png>; as=image; rel=preload; crossorigin, <no.png>; as=image; rel=preload; referrerpolicy=no-referrer, <no.png>; as=image; rel=preload; anchor=\"other.html\", <no.png>; as=image; rel=preload; type=image/unknown, <file:///etc/example>; as=image; rel=preload".into()),
            ],
            body: Vec::new(),
        };
        let preloads = ResponseImagePreloads::from_response(&response);
        let mut doc = donnatella_html::parse("<base href='/assets/'>");
        doc.set_url(Some(response.final_url.to_string()));
        for (width, dpr, wanted) in [
            (480.0, 1.0, ["density-1.png", "literal,a.png", "medium.png"]),
            (280.0, 2.0, ["density-2.png", "literal,a.png", "medium.png"]),
            (480.0, 2.0, ["density-2.png", "literal,a.png", "large.png"]),
        ] {
            assert_eq!(
                preloads.urls(
                    &doc,
                    ImageViewport {
                        width,
                        height: Some(180.0),
                        device_pixel_ratio: dpr
                    }
                ),
                wanted.map(|name| format!("https://example.test/assets/{name}"))
            );
        }
        assert!(ResponseImagePreloads::from_response(&FetchResponse {
            status: 302,
            ..response
        })
        .urls(
            &doc,
            ImageViewport {
                width: 480.0,
                height: None,
                device_pixel_ratio: 1.0
            }
        )
        .is_empty());
    }
}
