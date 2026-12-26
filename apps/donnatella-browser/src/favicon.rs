//! Select and fetch an icon for a single page navigation.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::Arc;

use donnatella_dom::Document;
use donnatella_net::{Client, Url};

pub(crate) const TAB_ICON_SIZE: u32 = 16;

fn supported_type(value: &str) -> bool {
    let mime = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "" | "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/svg+xml"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
            | "image/ico"
    )
}

/// Prefer an exact or scalable icon, then larger downscalable icons, then
/// unknown sizes. A smaller bitmap is still usable when nothing else is.
fn size_preference(value: &str, desired: u32) -> (u8, u32) {
    value
        .split_ascii_whitespace()
        .filter_map(|entry| {
            if entry.eq_ignore_ascii_case("any") {
                return Some((0, 0));
            }
            let (width, height) = entry.split_once(['x', 'X'])?;
            let parse = |text: &str| {
                if text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                text.parse::<u32>().ok()
            };
            let (width, height) = (parse(width)?, parse(height)?);
            let size = width.min(height);
            if width == desired && height == desired {
                Some((0, 0))
            } else if size >= desired {
                Some((1, width.max(height) - desired))
            } else {
                Some((3, desired - size))
            }
        })
        .min()
        .unwrap_or((2, 0))
}

pub(crate) fn candidates(doc: &Document, width: f64, height: Option<f64>, scale: f64) -> Vec<Url> {
    let Some(page) = doc.url.as_deref().and_then(|url| Url::parse(url).ok()) else {
        return Vec::new();
    };
    let base = doc
        .get_elements_by_tag_name("base")
        .into_iter()
        .filter(|&node| doc.is_html_element(node, "base"))
        .find_map(|node| doc.get_attribute(node, "href"))
        .and_then(|href| page.join(href).ok())
        .unwrap_or_else(|| page.clone());
    let desired = (f64::from(TAB_ICON_SIZE) * scale).round().max(1.0) as u32;
    let mut ranked = Vec::new();
    for (index, link) in doc.get_elements_by_tag_name("link").into_iter().enumerate() {
        if !doc.is_html_element(link, "link")
            || !doc.get_attribute(link, "rel").is_some_and(|rel| {
                rel.split_ascii_whitespace()
                    .any(|part| part.eq_ignore_ascii_case("icon"))
            })
        {
            continue;
        }
        if doc
            .get_attribute(link, "type")
            .is_some_and(|mime| !supported_type(mime))
        {
            continue;
        }
        if let Some(media) = doc.get_attribute(link, "media") {
            let tokens = donnatella_css::Tokenizer::tokenize(media);
            if !donnatella_css::matches_screen_media(&tokens, width, height) {
                continue;
            }
        }
        let Some(href) = doc
            .get_attribute(link, "href")
            .map(str::trim)
            .filter(|href| !href.is_empty())
        else {
            continue;
        };
        let Ok(mut url) = base.join(href) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https" | "data")
            && !(url.scheme() == "file" && page.scheme() == "file")
        {
            continue;
        }
        url.fragment = None;
        let sizes = doc.get_attribute(link, "sizes").unwrap_or("");
        ranked.push((size_preference(sizes, desired), Reverse(index), url));
    }
    ranked.sort_unstable_by_key(|(size, order, _)| (*size, *order));
    let mut urls: Vec<_> = ranked.into_iter().map(|(_, _, url)| url).collect();
    if matches!(page.scheme(), "http" | "https") {
        if let Ok(url) = page.join("/favicon.ico") {
            urls.push(url);
        }
    }
    let mut seen = HashSet::new();
    urls.retain(|url| seen.insert(url.to_string()));
    urls
}

fn load_with(
    candidates: Vec<Url>,
    fetch: impl Fn(&Url) -> Option<Vec<u8>>,
) -> Option<donnatella_render::Image> {
    candidates.into_iter().find_map(|url| {
        let bytes = fetch(&url)?;
        donnatella_render::decode_favicon(&bytes, TAB_ICON_SIZE)
    })
}

pub(crate) fn load(
    candidates: Vec<Url>,
    cookies: Arc<donnatella_storage::Store>,
) -> Option<donnatella_render::Image> {
    let client = Client {
        cookies: Some(cookies),
        ..Default::default()
    };
    load_with(candidates, |url| {
        let response = if matches!(url.scheme(), "http" | "https") {
            // A web icon cannot redirect into the local file loader.
            donnatella_net::fetch_http_with(&client, &url.to_string()).ok()?
        } else {
            donnatella_net::fetch_with(&client, &url.to_string()).ok()?
        };
        (200..300)
            .contains(&response.status)
            .then_some(response.body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    fn page(url: &str, html: &str) -> Document {
        let mut doc = donnatella_html::parse(html);
        doc.url = Some(url.into());
        doc
    }

    fn selected(doc: &Document, width: f64, scale: f64) -> Vec<String> {
        candidates(doc, width, Some(600.0), scale)
            .iter()
            .map(Url::to_string)
            .collect()
    }

    #[test]
    fn candidates_rank_sizes_media_and_supported_types_in_document_order() {
        let doc = page(
            "https://example.test:8443/folder/page.html",
            "<base href='/assets/'>
             <link rel='ICON shortcut' href='first.png' sizes='16x16'>
             <link rel=icon href='large.ico' sizes='32x32 48x48' type='image/vnd.microsoft.icon'>
             <link rel=icon href='wide.png' sizes='16x16' media='(min-width: 700px)'>
             <link rel=icon href='last.png' sizes='16X16'>
             <link rel=icon href='bad.avif' sizes=any type='image/avif'>
             <link rel=stylesheet href='ignored.png'>",
        );
        assert_eq!(
            selected(&doc, 600.0, 1.0),
            [
                "https://example.test:8443/assets/last.png",
                "https://example.test:8443/assets/first.png",
                "https://example.test:8443/assets/large.ico",
                "https://example.test:8443/favicon.ico",
            ],
        );
        assert_eq!(
            selected(&doc, 800.0, 1.0)[1],
            "https://example.test:8443/assets/wide.png",
        );
        assert_eq!(
            selected(&doc, 800.0, 2.0)[0],
            "https://example.test:8443/assets/large.ico",
        );
    }

    #[test]
    fn file_icons_are_local_and_only_network_pages_probe_the_origin() {
        let remote = page(
            "https://example.test/folder/page.html",
            "<link rel=icon href='file:///private/icon.png'>",
        );
        assert_eq!(
            selected(&remote, 800.0, 1.0),
            ["https://example.test/favicon.ico"]
        );
        let data = page("https://example.test/", "<link rel=icon href='data:,icon'>");
        assert_eq!(
            selected(&data, 800.0, 1.0),
            ["data:,icon", "https://example.test/favicon.ico"]
        );
        let local = page("file:///tmp/page.html", "<link rel=icon href='icon.svg'>");
        assert_eq!(selected(&local, 800.0, 1.0), ["file:///tmp/icon.svg"]);
        assert!(selected(&page("about:home", ""), 800.0, 1.0).is_empty());
    }

    #[test]
    fn fetches_origin_fallback_when_explicit_icon_cannot_be_decoded() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" fill="green"/></svg>"#;
            for (expected, body) in [
                ("/broken.ico", b"not an icon".as_slice()),
                ("/favicon.ico", svg.as_slice()),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = BufReader::new(&stream);
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {expected} ")), "{line}");
                loop {
                    line.clear();
                    if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let doc = page(
            &format!("http://{address}/page"),
            "<link rel=icon href=/broken.ico>",
        );
        let store = Arc::new(donnatella_storage::Store::in_memory().unwrap());
        let icon = load(candidates(&doc, 800.0, None, 1.0), store).unwrap();
        server.join().unwrap();
        assert_eq!(icon.natural_size(), (16, 16));
        assert_eq!(&icon.rgba[..4], &[0, 128, 0, 255]);
    }
}
