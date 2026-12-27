//! Author stylesheet selection shared by painting and scripted layout.

use donnatella_css::{Tokenizer, expand_imports, matches_screen_media};
use donnatella_dom::Document;
use donnatella_net::Url;

use crate::{ImageViewport, resolve_document_base};

/// Collect active style and link sheets in document order. The caller supplies
/// its resource loader, including the document's file-access policy and cache.
pub fn collect_author_css(
    doc: &Document,
    viewport: ImageViewport,
    load: &dyn Fn(&str) -> Option<String>,
) -> String {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = resolve_document_base(doc, document_url.as_ref());
    let join = |base: &str, href: &str| {
        Url::parse(base).and_then(|base| base.join(href))
            .map_or_else(|_| href.to_owned(), |url| url.to_string())
    };
    let base = base.as_ref().map_or_else(String::new, ToString::to_string);
    let mut css = String::new();
    for node in doc.get_elements_by_tag_name("*") {
        let inline = doc.is_css_style_element(node) && !doc.style_element_disabled(node);
        let href = if doc.is_html_element(node, "link") && doc.accepts_css_type(node)
            && !doc.has_attribute(node, "disabled")
        {
            let mut rel = doc.get_attribute(node, "rel").unwrap_or_default().split([' ', '\t', '\n', '\r', '\x0c']);
            let stylesheet = rel.clone().any(|token| token.eq_ignore_ascii_case("stylesheet"));
            let alternate = rel.any(|token| token.eq_ignore_ascii_case("alternate"));
            doc.get_attribute(node, "href").filter(|href| stylesheet && !alternate && !href.trim().is_empty())
        } else {
            None
        };
        if !inline && href.is_none() {
            continue;
        }
        let linked_sheet = href.and_then(|href| {
            let url = join(&base, href);
            load(&url).map(|text| (url, text))
        });
        let media = doc.get_attribute(node, "media").unwrap_or_default();
        if !matches_screen_media(&Tokenizer::tokenize(media), viewport.width, viewport.height) {
            continue;
        }
        if let Some((url, text)) = linked_sheet {
            css.push_str(&expand_imports(&text, &url, &join, load));
        } else if inline {
            css.push_str(&expand_imports(&doc.text_content(node), &base, &join, load));
        }
        css.push('\n');
    }
    css
}
