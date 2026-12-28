//! Author stylesheet selection shared by painting and scripted layout.

use std::cell::Cell;
use std::collections::HashMap;

use donnatella_css::{Tokenizer, expand_imports, matches_screen_media};
use donnatella_dom::{Document, NodeId};
use donnatella_net::{FetchResponse, Url};

use crate::{ImageViewport, resolve_document_base};

/// Preferred set established by the document response before any sheets associate.
pub fn default_stylesheet_set(response: &FetchResponse) -> Option<&str> {
    if !matches!(response.final_url.scheme(), "http" | "https") {
        return None;
    }
    response.headers.iter().rev()
        .find(|(name, _)| name.eq_ignore_ascii_case("default-style"))
        .map(|(_, value)| value.trim_matches([' ', '\t']))
        .filter(|title| !title.is_empty())
}

#[derive(Clone, PartialEq, Eq)]
pub enum AuthorSheet {
    Inline { base: String, text: String },
    Linked { url: String },
}

impl AuthorSheet {
    /// The CSS that could be loaded and whether all its imports succeeded.
    pub fn load(&self, load: &dyn Fn(&str) -> Option<String>) -> (String, bool) {
        let linked;
        let (base, text) = match self {
            Self::Inline { base, text } => (base, text),
            Self::Linked { url } => {
                let Some(text) = load(url) else {
                    return (String::new(), false);
                };
                linked = text;
                (url, &linked)
            }
        };
        let success = Cell::new(true);
        let css = expand_imports(text, base, &join, &|url| {
            let response = load(url);
            if response.is_none() {
                success.set(false);
            }
            response
        });
        (css, success.get())
    }
}

fn join(base: &str, href: &str) -> String {
    Url::parse(base)
        .and_then(|base| base.join(href))
        .map_or_else(|_| href.to_owned(), |url| url.to_string())
}

fn sheet_base(doc: &Document) -> String {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    resolve_document_base(doc, document_url.as_ref())
        .map_or_else(String::new, |url| url.to_string())
}

/// The address a link element's `href` stands for.
pub fn resolve_link(doc: &Document, href: &str) -> Option<String> {
    let href = href.trim();
    (!href.is_empty()).then(|| link_address(doc, &sheet_base(doc), href))
}

fn link_address(doc: &Document, base: &str, href: &str) -> String {
    let base = Url::parse(base).ok();
    Url::parse_with_base_and_encoding(href, base.as_ref(), doc.character_encoding)
        .map_or_else(|_| href.to_owned(), |url| url.to_string())
}

pub fn author_sheets(doc: &Document) -> Vec<(NodeId, AuthorSheet)> {
    author_sheets_before(doc, None)
}

pub fn author_sheets_before(doc: &Document, before: Option<NodeId>) -> Vec<(NodeId, AuthorSheet)> {
    let base = sheet_base(doc);
    doc.get_elements_by_tag_name("*")
        .into_iter()
        .take_while(|&node| Some(node) != before)
        .filter_map(|node| author_sheet_with_base(doc, node, &base).map(|sheet| (node, sheet)))
        .collect()
}

pub fn author_sheet(doc: &Document, node: NodeId) -> Option<AuthorSheet> {
    if !doc.is_live_node(node) || doc.tree_root(node) != donnatella_dom::DOCUMENT_NODE {
        return None;
    }
    author_sheet_with_base(doc, node, &sheet_base(doc))
}

fn author_sheet_with_base(doc: &Document, node: NodeId, base: &str) -> Option<AuthorSheet> {
    let sheet = stylesheet_candidate_with_base(doc, node, base)?;
    if matches!(sheet, AuthorSheet::Linked { .. })
        && doc.content_attribute(node, "disabled").is_some()
    {
        return None;
    }
    Some(sheet)
}

/// Candidate stylesheet owners in document tree order.
pub fn stylesheet_candidates(doc: &Document) -> Vec<(NodeId, AuthorSheet)> {
    let base = sheet_base(doc);
    doc.get_elements_by_tag_name("*").into_iter()
        .filter_map(|node| stylesheet_candidate_with_base(doc, node, &base).map(|sheet| (node, sheet)))
        .collect()
}

/// Resolve an eligible owner's stylesheet source independently of cascade selection.
pub fn stylesheet_candidate(doc: &Document, node: NodeId) -> Option<AuthorSheet> {
    if !doc.is_live_node(node) || doc.tree_root(node) != donnatella_dom::DOCUMENT_NODE {
        return None;
    }
    stylesheet_candidate_with_base(doc, node, &sheet_base(doc))
}

fn stylesheet_candidate_with_base(doc: &Document, node: NodeId, base: &str) -> Option<AuthorSheet> {
    if doc.is_css_style_element(node) {
        return Some(AuthorSheet::Inline {
            base: base.to_owned(),
            text: doc.child_text_content(node),
        });
    }
    if !doc.is_html_element(node, "link")
        || !doc.accepts_css_type(node)
        || !link_has_relation(doc, node, "stylesheet")
    {
        return None;
    }
    let href = doc.content_attribute(node, "href").filter(|href| !href.trim().is_empty())?;
    Some(AuthorSheet::Linked { url: link_address(doc, base, href) })
}

fn link_has_relation(doc: &Document, node: NodeId, relation: &str) -> bool {
    doc.content_attribute(node, "rel")
        .unwrap_or_default()
        .split([' ', '\t', '\n', '\r', '\x0c'])
        .any(|token| token.eq_ignore_ascii_case(relation))
}

/// A successfully associated sheet can establish its document's preferred set.
pub fn preferred_stylesheet_candidate<'a>(
    doc: &'a Document,
    node: NodeId,
    sheet: &AuthorSheet,
    resource_available: &dyn Fn(&str) -> bool,
) -> Option<&'a str> {
    let title = doc.content_attribute(node, "title").filter(|title| !title.is_empty())?;
    if doc.stylesheet_disabled_override(node) == Some(true) {
        return None;
    }
    if let AuthorSheet::Linked { url } = sheet {
        let alternate = link_has_relation(doc, node, "alternate")
            && !doc.link_stylesheet_explicitly_enabled(node);
        if alternate || !resource_available(url) {
            return None;
        }
    }
    Some(title)
}

/// List the distinct titles of associated document sheets in document order.
pub fn stylesheet_set_titles(doc: &Document, resource_available: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    author_sheets(doc).into_iter().filter_map(|(node, sheet)| {
        let title = doc.content_attribute(node, "title").filter(|title| !title.is_empty())?;
        if matches!(&sheet, AuthorSheet::Linked { url } if !resource_available(url)) {
            return None;
        }
        seen.insert(title).then(|| title.to_owned())
    }).collect()
}

/// Collect active style and link sheets in document order. The caller supplies
/// its resource loader, including the document's file-access policy and cache.
pub fn collect_author_css(
    doc: &Document,
    viewport: ImageViewport,
    load: &dyn Fn(&str) -> Option<String>,
) -> String {
    let mut css = String::new();
    let sheets = author_sheets(doc);
    let preferred_probe = std::cell::RefCell::new(HashMap::new());
    let preferred = doc.preferred_stylesheet_set().or_else(|| {
        let title = sheets.iter().find_map(|(node, sheet)| {
            preferred_stylesheet_candidate(doc, *node, sheet, &|url| {
                preferred_probe.borrow_mut().entry(url.to_owned())
                    .or_insert_with(|| load(url)).is_some()
            })
        })?;
        doc.record_preferred_stylesheet(title);
        Some(title)
    });
    let active = doc.selected_stylesheet_set().or(preferred);
    let preferred_probe = preferred_probe.into_inner();
    let load = |url: &str| preferred_probe.get(url).cloned().unwrap_or_else(|| load(url));
    for (node, sheet) in sheets {
        if doc.stylesheet_disabled_override(node) == Some(true) {
            continue;
        }
        let media = doc.stylesheet_media(node);
        if doc.stylesheet_disabled_for_set(node, active)
            || !matches_screen_media(&Tokenizer::tokenize(media), viewport.width, viewport.height)
        {
            if let AuthorSheet::Linked { url } = sheet {
                load(&url);
            }
            continue;
        }
        if let Some(override_css) = doc.stylesheet_rule_override(node) {
            let base = match &sheet {
                AuthorSheet::Inline { base, .. } => base,
                AuthorSheet::Linked { url } => url,
            };
            css.push_str(&AuthorSheet::Inline { base: base.clone(), text: override_css.to_owned() }.load(&load).0);
        } else {
            css.push_str(&sheet.load(&load).0);
        }
        css.push('\n');
    }
    css
}

/// Stylesheets with a valid non-CSS MIME type or a failed status are rejected.
/// The stylesheet default applies when the response has no extractable type.
pub fn stylesheet_response_body(response: FetchResponse) -> Option<Vec<u8>> {
    if !(200..300).contains(&response.status) {
        return None;
    }
    let mime = response
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .flat_map(|(_, value)| mime_essences(value))
        .last();
    mime.is_none_or(|mime| mime.eq_ignore_ascii_case("text/css"))
        .then_some(response.body)
}

/// Validated stylesheet response plus the provenance needed by CSSOM.
#[derive(Clone)]
pub struct StylesheetResource {
    pub origin_clean: bool,
    pub text: String,
}

pub fn stylesheet_resource(page_url: &str, response: FetchResponse) -> Option<StylesheetResource> {
    let origin_clean = !response.crossed_origin
        && (response.final_url.scheme() == "data"
            || Url::parse(page_url).is_ok_and(|page| page.same_http_origin(&response.final_url)));
    let body = stylesheet_response_body(response)?;
    Some(StylesheetResource { origin_clean, text: String::from_utf8_lossy(&body).into_owned() })
}

fn mime_essences(value: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    value
        .split(move |ch| {
            if escaped {
                escaped = false;
            } else if quoted && ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = !quoted;
            } else if !quoted && ch == ',' {
                return true;
            }
            false
        })
        .filter_map(|value| {
            let essence = value.split(';').next()?.trim();
            let (kind, subtype) = essence.split_once('/')?;
            let valid = |token: &str| {
                !token.is_empty()
                    && token
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&ch))
            };
            (essence != "*/*" && valid(kind) && valid(subtype)).then_some(essence)
        })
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
    fn response_selects_the_last_stylesheet_set_in_header_order() {
        let mut response = FetchResponse {
            final_url: Url::parse("https://example.test/page").unwrap(),
            crossed_origin: false,
            status: 200,
            reason: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: vec![
                ("Default-Style".into(), "First".into()),
                ("default-style".into(), "\tExact, Name ".into()),
            ],
            body: Vec::new(),
        };
        let mut doc = donnatella_html::parse("\
            <style>.persistent { color: black }</style>
            <style title='First'>.first { color: red }</style>
            <link rel='alternate stylesheet' title='Exact, Name' href='alternate.css'>
            <style title='Exact, Name'>.matching { color: green }</style>
            <style title='exact, name'>.different_case { color: red }</style>");
        doc.initialize_preferred_stylesheet_set(default_stylesheet_set(&response).map(str::to_owned));
        let css = collect_author_css(&doc, VIEWPORT, &|_| Some(".linked { color: blue }".into()));
        assert!(css.contains(".persistent") && css.contains(".linked") && css.contains(".matching"));
        assert!(!css.contains(".first") && !css.contains(".different_case"));

        response.headers.push(("DEFAULT-STYLE".into(), "\t ".into()));
        assert_eq!(default_stylesheet_set(&response), None);
    }

    #[test]
    fn stylesheet_sets_apply_the_preferred_title_in_document_order() {
        let doc = donnatella_html::parse("\
            <style>.persistent { color: black }</style>
            <link rel='ALTernate styleSheet' title='Other' href='alternate.css'>
            <style title='Preferred'>.preferred { color: green }</style>
            <link rel='alternate stylesheet' title='Preferred' href='matching.css'>
            <link rel='stylesheet' title='preferred' href='lowercase.css'>");
        let css = collect_author_css(&doc, VIEWPORT, &|url| match url {
            "alternate.css" => Some(".alternate { color: red }".into()),
            "matching.css" => Some(".matching { color: purple }".into()),
            "lowercase.css" => Some(".lowercase { color: blue }".into()),
            _ => None,
        });
        assert!(css.contains(".persistent"));
        assert!(css.find(".preferred").unwrap() < css.find(".matching").unwrap());
        assert!(!css.contains(".alternate"));
        assert!(!css.contains(".lowercase"));
    }

    #[test]
    fn user_stylesheet_set_respects_disabled_sheets_and_media() {
        let mut doc = donnatella_html::parse("\
            <style>.persistent { color: black }</style>
            <style title='Preferred'>.preferred { color: green }</style>
            <style title='Header'>.header { color: navy }</style>
            <link rel='alternate stylesheet' title='Other' href='alternate.css'>
            <link rel='alternate stylesheet' title='Missing' href='missing.css'>
            <link rel='alternate stylesheet' title='Other' href='disabled.css' disabled>
            <style title='Other'>.inline { color: purple }</style>
            <style id='off' title='Other'>.disabled { color: red }</style>
            <style title='Other' media='print'>.printing { color: red }</style>");
        doc.initialize_preferred_stylesheet_set(Some("Header".into()));
        let load = |url: &str| match url {
            "alternate.css" => Some(".alternate { color: orange }".into()),
            "disabled.css" => panic!("disabled sheet fetched"),
            _ => None,
        };
        assert_eq!(
            stylesheet_set_titles(&doc, &|url| load(url).is_some()),
            ["Preferred", "Header", "Other"],
        );
        doc.set_style_element_disabled(doc.get_element_by_id("off").unwrap(), true);
        assert!(doc.set_selected_stylesheet_set(Some("Other".into())));
        assert!(!doc.set_selected_stylesheet_set(Some("Other".into())));
        let css = collect_author_css(&doc, VIEWPORT, &load);
        assert!(css.contains(".persistent"));
        assert!(css.find(".alternate").unwrap() < css.find(".inline").unwrap());
        for rule in [".preferred", ".header", ".disabled", ".printing"] {
            assert!(!css.contains(rule), "{rule} applied despite the current selection");
        }
        assert_eq!(doc.preferred_stylesheet_set(), Some("Header"));
        assert!(doc.set_selected_stylesheet_set(None));
        let css = collect_author_css(&doc, VIEWPORT, &load);
        assert!(css.contains(".header"));
        assert!(!css.contains(".alternate"));
    }

    #[test]
    fn removing_disabled_activates_an_alternate_stylesheet() {
        let mut doc = donnatella_html::parse("\
            <link id='alt' disabled rel='alternate stylesheet' title='Alt' href='alternate.css'>");
        let node = doc.get_element_by_id("alt").unwrap();
        let load = |_: &str| Some(".active { color: green }".to_owned());
        assert!(author_sheet(&doc, node).is_none());
        assert!(collect_author_css(&doc, VIEWPORT, &load).is_empty());
        doc.remove_attribute(node, "disabled");
        assert!(author_sheet(&doc, node).is_some());
        assert!(collect_author_css(&doc, VIEWPORT, &load).contains(".active"));
        doc.set_attribute(node, "disabled", "");
        assert!(collect_author_css(&doc, VIEWPORT, &load).is_empty());
        doc.remove_attribute(node, "disabled");
        assert!(collect_author_css(&doc, VIEWPORT, &load).contains(".active"));
    }

    #[test]
    fn extracts_stylesheet_content_type() {
        for (value, expected) in [
            ("*/*", None),
            ("text/css; charset=utf-8", Some("text/css")),
            (r#"text/css;x=",text/plain""#, Some("text/css")),
            (r#"text/plain;x=",text/css""#, Some("text/plain")),
            ("text/plain, text/css, invalid, */*", Some("text/css")),
            ("text/css, text/html", Some("text/html")),
        ] {
            assert_eq!(mime_essences(value).last(), expected, "{value}");
        }
    }
}
