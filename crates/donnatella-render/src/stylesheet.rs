//! Author stylesheet selection shared by painting and scripted layout.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use donnatella_css::{Tokenizer, expand_imports_with_response_url, matches_screen_media};
use donnatella_dom::{Document, NodeId};
use donnatella_net::{Client, CorsMode, FetchResponse, Url};
use donnatella_net::url::ParseError;
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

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
    Inline { base: String, text: String, encoding: &'static Encoding },
    Linked {
        url: String,
        encoding: &'static Encoding,
        instruction: Option<StylesheetInstruction>,
        integrity: String,
        cors: Option<CorsMode>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct StylesheetInstruction {
    title: String,
    media: String,
    alternate: bool,
}

impl AuthorSheet {
    fn instruction(&self) -> Option<&StylesheetInstruction> {
        match self {
            Self::Linked { instruction, .. } => instruction.as_ref(),
            Self::Inline { .. } => None,
        }
    }

    pub fn title<'a>(&'a self, doc: &'a Document, node: NodeId) -> Option<&'a str> {
        self.instruction().map_or_else(|| doc.content_attribute(node, "title"), |pi| Some(pi.title.as_str()))
            .filter(|title| !title.is_empty())
    }

    pub fn media<'a>(&'a self, doc: &'a Document, node: NodeId) -> &'a str {
        match self.instruction() {
            Some(pi) => doc.stylesheet_media_with_default(node, &pi.media),
            None => doc.stylesheet_media(node),
        }
    }

    pub fn disabled_for_set(&self, doc: &Document, node: NodeId, active: Option<&str>) -> bool {
        if self.instruction().is_some() {
            doc.stylesheet_disabled_override(node).unwrap_or_else(|| {
                self.title(doc, node).is_some_and(|title| Some(title) != active)
            })
        } else {
            doc.stylesheet_disabled_for_set(node, active)
        }
    }

    /// The CSS that could be loaded and whether all its imports succeeded.
    pub fn load(&self, load: &dyn Fn(&str) -> Option<StylesheetResource>) -> (String, bool) {
        self.load_with_request(&|url, cors| cors.is_none().then(|| load(url)).flatten())
    }

    pub fn load_with_request(&self, load: &dyn Fn(&str, Option<CorsMode>) -> Option<StylesheetResource>) -> (String, bool) {
        self.load_with_override(load, None)
    }

    fn load_with_override(
        &self,
        load: &dyn Fn(&str, Option<CorsMode>) -> Option<StylesheetResource>,
        override_text: Option<&str>,
    ) -> (String, bool) {
        let linked;
        let response_url;
        let (base, text, encoding, cors) = match self {
            Self::Inline { base, text, encoding } => (base.as_str(), text.as_str(), *encoding, None),
            Self::Linked { url, encoding, integrity, cors, .. } => {
                let Some(resource) = load(url, *cors) else {
                    return (String::new(), false);
                };
                if !resource.matches_integrity(integrity) {
                    return (String::new(), false);
                }
                let (text, encoding) = resource.decode(encoding);
                linked = text;
                response_url = resource.response_url;
                (response_url.as_deref().unwrap_or(url), linked.as_str(), encoding, *cors)
            }
        };
        let success = Cell::new(true);
        let css = expand_imports_with_response_url(
            override_text.unwrap_or(text), base, encoding, &join, &|url, encoding| {
                let response = load(url, cors);
                // Without a base, an unresolved relative URL cannot start a fetch.
                // A caller can still provide a resource through a virtual loader.
                if response.is_none()
                    && !matches!(Url::parse(url), Err(ParseError::RelativeWithoutBase | ParseError::Empty))
                {
                    success.set(false);
                }
                response.map(|resource| {
                    let (text, encoding) = resource.decode(encoding);
                    (text, encoding, resource.response_url.as_deref().map(str::to_owned))
                })
            },
        );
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

fn stylesheet_owners(doc: &Document) -> impl Iterator<Item = NodeId> + '_ {
    doc.prolog().chain(doc.get_elements_by_tag_name("*"))
}

pub fn author_sheets_before(doc: &Document, before: Option<NodeId>) -> Vec<(NodeId, AuthorSheet)> {
    let base = sheet_base(doc);
    stylesheet_owners(doc)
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
    stylesheet_owners(doc)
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
    let document_encoding = Encoding::for_label(doc.character_encoding.as_bytes()).unwrap_or(UTF_8);
    if doc.is_css_style_element(node) {
        let text = doc.child_text_content(node);
        if !doc.policy.inline("style-src-elem", &text, doc.nonce(node)) {
            return None;
        }
        return Some(AuthorSheet::Inline {
            base: base.to_owned(),
            text,
            encoding: document_encoding,
        });
    }
    if let Some(data) = doc.stylesheet_processing_instruction_data(node) {
        if !doc.prolog().any(|child| child == node) {
            return None;
        }
        let attributes = donnatella_xml::parse_pseudo_attributes(data)?;
        let attr = |name| attributes.iter().find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str());
        let title = attr("title").unwrap_or_default();
        let alternate = attr("alternate") == Some("yes");
        if (alternate && title.is_empty())
            || attr("type").is_some_and(|kind| !kind.eq_ignore_ascii_case("text/css"))
        {
            return None;
        }
        // Unlike an HTML link, this URL uses the URL parser's default encoding.
        let href = attr("href")?;
        let url = if let Ok(base) = Url::parse(base) { base.join(href) } else { Url::parse(href) }.ok()?;
        let encoding = attr("charset").and_then(|label| Encoding::for_label(label.as_bytes()))
            .unwrap_or(document_encoding);
        let instruction = StylesheetInstruction {
            title: title.to_owned(),
            media: attr("media").unwrap_or_default().to_owned(),
            alternate,
        };
        if !doc.policy.allows("style-src-elem", &url.to_string()) { return None; }
        return Some(AuthorSheet::Linked { url: url.to_string(), encoding, instruction: Some(instruction), integrity: String::new(), cors: None });
    }
    if !doc.is_html_element(node, "link")
        || !doc.accepts_css_type(node)
        || !link_has_relation(doc, node, "stylesheet")
    {
        return None;
    }
    let href = doc.content_attribute(node, "href").filter(|href| !href.trim().is_empty())?;
    let encoding = doc.content_attribute(node, "charset")
        .and_then(|charset| Encoding::for_label(charset.as_bytes()))
        .unwrap_or(document_encoding);
    let url = link_address(doc, base, href);
    let cors = stylesheet_cors_mode(doc, node);
    doc.policy.allows("style-src-elem", &url).then_some(AuthorSheet::Linked {
        url, encoding, instruction: None, integrity: doc.get_attribute(node, "integrity").unwrap_or("").to_owned(), cors,
    })
}

pub fn stylesheet_cors_mode(doc: &Document, node: NodeId) -> Option<CorsMode> {
    doc.get_attribute(node, "crossorigin").map(|value| {
        if value.eq_ignore_ascii_case("use-credentials") { CorsMode::UseCredentials } else { CorsMode::Anonymous }
    })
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
    sheet: &'a AuthorSheet,
    resource_available: &dyn Fn(&str, Option<CorsMode>, &str) -> bool,
) -> Option<&'a str> {
    let title = sheet.title(doc, node)?;
    if doc.stylesheet_disabled_override(node) == Some(true) {
        return None;
    }
    if let AuthorSheet::Linked { url, cors, integrity, .. } = sheet {
        let alternate = sheet.instruction().map_or_else(
            || link_has_relation(doc, node, "alternate") && !doc.link_stylesheet_explicitly_enabled(node),
            |pi| pi.alternate,
        );
        if alternate || !resource_available(url, *cors, integrity) {
            return None;
        }
    }
    Some(title)
}

/// List the distinct titles of associated document sheets in document order.
pub fn stylesheet_set_titles(doc: &Document, resource_available: &dyn Fn(&str, Option<CorsMode>, &str) -> bool) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let sheets = author_sheets(doc);
    sheets.iter().filter_map(|(node, sheet)| {
        let title = sheet.title(doc, *node)?;
        if matches!(sheet, AuthorSheet::Linked { url, cors, integrity, .. } if !resource_available(url, *cors, integrity)) {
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
    load: &dyn Fn(&str) -> Option<StylesheetResource>,
) -> String {
    collect_author_css_with_request(doc, viewport, &|url, cors| cors.is_none().then(|| load(url)).flatten())
}

pub fn collect_author_css_with_request(
    doc: &Document,
    viewport: ImageViewport,
    load: &dyn Fn(&str, Option<CorsMode>) -> Option<StylesheetResource>,
) -> String {
    let mut css = String::new();
    let sheets = author_sheets(doc);
    let preferred_probe = std::cell::RefCell::new(HashMap::new());
    let preferred = doc.preferred_stylesheet_set().or_else(|| {
        let title = sheets.iter().find_map(|(node, sheet)| {
            preferred_stylesheet_candidate(doc, *node, sheet, &|url, cors, integrity| {
                preferred_probe.borrow_mut().entry((url.to_owned(), cors))
                    .or_insert_with(|| load(url, cors)).as_ref().is_some_and(|resource| resource.matches_integrity(integrity))
            })
        })?;
        doc.record_preferred_stylesheet(title);
        Some(title)
    });
    let active = doc.selected_stylesheet_set().or(preferred);
    let preferred_probe = preferred_probe.into_inner();
    let load = |url: &str, cors| preferred_probe.get(&(url.to_owned(), cors)).cloned().unwrap_or_else(|| load(url, cors));
    for &(node, ref sheet) in &sheets {
        if doc.stylesheet_disabled_override(node) == Some(true) {
            continue;
        }
        let media = sheet.media(doc, node);
        if sheet.disabled_for_set(doc, node, active)
            || !matches_screen_media(&Tokenizer::tokenize(media), viewport.width, viewport.height)
        {
            if let AuthorSheet::Linked { url, cors, .. } = sheet {
                load(url, *cors);
            }
            continue;
        }
        css.push_str(&sheet.load_with_override(&load, doc.stylesheet_rule_override(node)).0);
        css.push('\n');
    }
    css
}

/// Validated stylesheet bytes and their transport encoding. Cache the bytes
/// by URL so multiple owners can decode them with different fallbacks.
#[derive(Clone)]
pub struct StylesheetResource {
    pub origin_clean: bool,
    bytes: Arc<[u8]>,
    transport_encoding: Option<&'static Encoding>,
    response_url: Option<Arc<str>>,
}

impl StylesheetResource {
    pub fn matches_integrity(&self, metadata: &str) -> bool {
        donnatella_net::integrity::integrity_allows(metadata, &self.bytes, !self.origin_clean)
    }
    pub fn from_bytes(bytes: Vec<u8>, origin_clean: bool) -> Self {
        Self { origin_clean, bytes: bytes.into(), transport_encoding: None, response_url: None }
    }

    pub fn decode(&self, environment: &'static Encoding) -> (String, &'static Encoding) {
        let (encoding, bytes) = if let Some((encoding, length)) = Encoding::for_bom(&self.bytes) {
            (encoding, &self.bytes[length..])
        } else {
            let encoding = self.transport_encoding
                .or_else(|| declared_encoding(&self.bytes))
                .unwrap_or(environment);
            (encoding, self.bytes.as_ref())
        };
        (encoding.decode_without_bom_handling(bytes).0.into_owned(), encoding)
    }
}

fn declared_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let prefix = &bytes[..bytes.len().min(1024)];
    let label = prefix.strip_prefix(b"@charset \"")?;
    let end = label.iter().position(|&byte| byte == b'"')?;
    if label.get(end + 1) != Some(&b';') || !label[..end].is_ascii() {
        return None;
    }
    Encoding::for_label(&label[..end]).map(|encoding| {
        if encoding == UTF_16BE || encoding == UTF_16LE { UTF_8 } else { encoding }
    })
}

/// Validate a stylesheet through its requested transport. A cross-origin
/// response is origin-clean only after every hop passes the CORS algorithm.
pub fn fetch_stylesheet_resource(
    client: &Client,
    page_url: &str,
    url: &str,
    cors: Option<CorsMode>,
    opaque_origin: bool,
) -> Option<StylesheetResource> {
    let parsed = Url::parse(url).ok()?;
    let mut client = client.clone();
    client.policy = client.policy.for_document(page_url).destination("style-src-elem");
    let (response, passed_cors) = match parsed.scheme() {
        "http" | "https" => if let Some(cors) = cors {
            let initiator = Url::parse(page_url).ok();
            (donnatella_net::fetch_cors_with(&client, &parsed, initiator.as_ref(), cors, opaque_origin).ok()?, true)
        } else {
            (donnatella_net::fetch_http_with(&client, url).ok()?, false)
        },
        "data" => (donnatella_net::fetch_with(&client, url).ok()?, false),
        "file" if cors.is_none() => (donnatella_net::fetch_with(&client, url).ok()?, false),
        _ => return None,
    };
    let data = response.final_url.scheme() == "data";
    let mut resource = stylesheet_resource(page_url, response)?;
    resource.origin_clean = passed_cors || (resource.origin_clean && (!opaque_origin || data));
    Some(resource)
}

pub fn stylesheet_resource(page_url: &str, response: FetchResponse) -> Option<StylesheetResource> {
    if !(200..300).contains(&response.status) {
        return None;
    }
    if response.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("x-content-type-options") && value.split(',').next().is_some_and(|v| v.trim().eq_ignore_ascii_case("nosniff")))
        && !donnatella_net::integrity::nosniff_allows(response.header("content-type"), true, false)
    {
        return None;
    }
    let mut mime = None;
    let mut transport_encoding = None;
    for (essence, value) in response.headers.iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .flat_map(|(_, value)| mime_types(value))
    {
        if !mime.is_some_and(|previous: &str| previous.eq_ignore_ascii_case(essence)) {
            transport_encoding = None;
        }
        if let Some(label) = donnatella_html::content_type_charset_parameter(value.as_bytes()) {
            transport_encoding = Encoding::for_label(&label);
        }
        mime = Some(essence);
    }
    if mime.is_some_and(|mime| !mime.eq_ignore_ascii_case("text/css")) {
        return None;
    }
    let origin_clean = !response.crossed_origin
        && (response.final_url.scheme() == "data"
            || Url::parse(page_url).is_ok_and(|page| page.same_http_origin(&response.final_url)));
    Some(StylesheetResource {
        origin_clean,
        bytes: response.body.into(),
        transport_encoding,
        response_url: Some(response.final_url.to_string().into()),
    })
}

fn mime_types(value: &str) -> impl Iterator<Item = (&str, &str)> {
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
            (essence != "*/*" && valid(kind) && valid(subtype)).then_some((essence, value))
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
        let css = collect_author_css(&doc, VIEWPORT, &|_| Some(StylesheetResource::from_bytes(".linked { color: blue }".as_bytes().to_vec(), false)));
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
            "alternate.css" => Some(StylesheetResource::from_bytes(".alternate { color: red }".as_bytes().to_vec(), false)),
            "matching.css" => Some(StylesheetResource::from_bytes(".matching { color: purple }".as_bytes().to_vec(), false)),
            "lowercase.css" => Some(StylesheetResource::from_bytes(".lowercase { color: blue }".as_bytes().to_vec(), false)),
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
            "alternate.css" => Some(StylesheetResource::from_bytes(".alternate { color: orange }".as_bytes().to_vec(), false)),
            "disabled.css" => panic!("disabled sheet fetched"),
            _ => None,
        };
        assert_eq!(
            stylesheet_set_titles(&doc, &|url, _, _| load(url).is_some()),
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
        let load = |_: &str| Some(StylesheetResource::from_bytes(".active { color: green }".as_bytes().to_vec(), false));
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
    fn decodes_stylesheet_bytes_in_precedence_order() {
        let cases = [
            ("text/css; charset=windows-1251", b"\xef\xbb\xbf#\xc3\xa9".as_slice(), "#é"),
            (
                r#"text/css; note="text/html, charset=utf-8"; charset="windows-1250""#,
                b"@charset \"windows-1251\";#\xc8",
                "@charset \"windows-1251\";#Č",
            ),
            ("text/css; charset=bogus", b"@charset \"windows-1250\";#\xc8", "@charset \"windows-1250\";#Č"),
            ("text/css", b"@charset \"UTF-16BE\";#\xc3\xa9", "@charset \"UTF-16BE\";#é"),
            ("text/css", b" @charset \"windows-1250\";#\xc8", " @charset \"windows-1250\";#И"),
            ("text/css", b"#\xc8", "#И"),
        ];
        let environment = Encoding::for_label(b"windows-1251").unwrap();
        for (content_type, body, expected) in cases {
            let url = "https://example.test/style.css";
            let resource = stylesheet_resource(url, FetchResponse {
                final_url: Url::parse(url).unwrap(),
                crossed_origin: false,
                status: 200,
                reason: "OK".into(),
                version: "HTTP/1.1".into(),
                headers: vec![("Content-Type".into(), content_type.into())],
                body: body.to_vec(),
            }).unwrap();
            assert_eq!(resource.decode(environment).0, expected);
        }
    }

    #[test]
    fn redirected_stylesheets_resolve_relative_urls_from_each_response() {
        let mut doc = donnatella_html::parse("<link rel=stylesheet href=/requested/entry.css>");
        let origin = "https://example.test";
        doc.set_url(Some(format!("{origin}/index.html")));
        let css = collect_author_css(&doc, VIEWPORT, &|request| {
            let (path, text) = match request.strip_prefix(origin)? {
                "/requested/entry.css" => (
                    "/actual/entry.css",
                    r#"@import "child.css"; p {background-image: url(entry.svg)}
                       @font-face {font-family: Entry; src: local("Entry"), url(entry.ttf)}"#,
                ),
                "/actual/child.css" => (
                    "/imported/child.css",
                    r#"@import "leaf.css"; q {background-image: url(child.svg)}
                       @font-face {font-family: Child; src: url("child.woff2")}"#,
                ),
                "/imported/leaf.css" => (
                    "/imported/leaf.css",
                    r#"span {list-style-image: url(leaf.svg)}"#,
                ),
                _ => return None,
            };
            stylesheet_resource(origin, FetchResponse {
                final_url: Url::parse(&format!("{origin}{path}")).unwrap(),
                crossed_origin: false,
                status: 200,
                reason: "OK".into(),
                version: "HTTP/1.1".into(),
                headers: vec![("Content-Type".into(), "text/css".into())],
                body: text.as_bytes().to_vec(),
            })
        });
        for path in [
            "/actual/entry.svg", "/imported/child.svg", "/imported/leaf.svg",
            "/actual/entry.ttf", "/imported/child.woff2",
        ] {
            assert!(css.contains(&format!("{origin}{path}")), "{css}");
        }
        assert!(css.contains(r#"local("Entry")"#), "{css}");
    }

    #[test]
    fn shared_bytes_use_the_link_or_importing_sheets_encoding() {
        let mut doc = donnatella_html::parse(concat!(
            "<link rel=stylesheet href=bytes.css>",
            "<link rel=stylesheet href=bytes.css charset=windows-1250>",
            "<link rel=stylesheet href=parent.css>",
        ));
        doc.character_encoding = "windows-1251";
        let css = collect_author_css(&doc, VIEWPORT, &|url| {
            let bytes = match url {
                "bytes.css" => b"#\xc8 { color: green }".as_slice(),
                "parent.css" => b"@charset \"windows-1250\"; @import 'import.css';",
                "import.css" => b".\xc8 { color: green }",
                _ => return None,
            };
            Some(StylesheetResource::from_bytes(bytes.to_vec(), false))
        });
        assert!(css.contains("#И"), "{css}");
        assert!(css.contains("#Č"), "{css}");
        assert!(css.contains(".Č"), "{css}");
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
            assert_eq!(mime_types(value).last().map(|(essence, _)| essence), expected, "{value}");
        }
    }
}
