//! Form ownership, control state, and serialization for browser navigation.

use donnatella_dom::{Document, Namespace, NodeId, NodeKind};
use encoding_rs::Encoding;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Submission {
    Get {
        form_policy: Option<std::sync::Arc<donnatella_dom::Policy>>,
        url: String,
    },
    Post {
        form_policy: Option<std::sync::Arc<donnatella_dom::Policy>>,
        url: String,
        content_type: String,
        body: Vec<u8>,
    },
}

impl Submission {
    pub(crate) fn form_policy(&self) -> Option<&std::sync::Arc<donnatella_dom::Policy>> {
        match self {
            Self::Get { form_policy, .. } | Self::Post { form_policy, .. } => form_policy.as_ref(),
        }
    }

    pub(crate) fn url(&self) -> &str {
        match self {
            Self::Get { url, .. } | Self::Post { url, .. } => url,
        }
    }
}

pub(crate) use donnatella_js::form_entries::{Submitter, form_controls};
use donnatella_js::form_entries::{FormEntry as Entry, EntryValue, SubmissionData, action_url, collect_entries, submission_encoding};

pub(crate) use donnatella_dom::{FormFile as UploadedFile, SelectOption};

fn html_name(doc: &Document, node: NodeId) -> Option<&str> {
    match doc.kind(node) {
        NodeKind::Element {
            name,
            namespace: Namespace::Html,
            ..
        } => Some(name),
        _ => None,
    }
}

fn ancestor(doc: &Document, node: NodeId, name: &str) -> Option<NodeId> {
    std::iter::successors(doc.parent(node), |&parent| doc.parent(parent))
        .find(|&parent| html_name(doc, parent) == Some(name))
}

pub(crate) fn form_owner(doc: &Document, control: NodeId) -> Option<NodeId> {
    if doc.is_legacy_xhtml_isindex(control) { Some(control) } else { doc.form_owner(control) }
}

pub(crate) fn is_disabled(doc: &Document, control: NodeId) -> bool {
    doc.form_control_disabled(control)
}

fn field_type(doc: &Document, control: NodeId) -> String {
    doc.get_attribute(control, "type")
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub(crate) fn is_submit_button(doc: &Document, control: NodeId) -> bool {
    doc.is_submit_button(control)
}

/// Enter can activate a search textarea's default submit button.
pub(crate) fn enter_submits(doc: &Document, control: NodeId) -> bool {
    let says_search = ["enterkeyhint", "type"].iter().any(|name| {
        doc.get_attribute(control, name).is_some_and(|value| value.eq_ignore_ascii_case("search"))
    });
    doc.is_html_element(control, "textarea") && says_search
        && form_owner(doc, control).and_then(|form| doc.default_form_submitter(form)).is_some()
}

pub(crate) fn options(doc: &Document, select: NodeId) -> Vec<SelectOption> {
    doc.select_options(select)
}

fn normalize_newlines(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                normalized.push_str("\r\n");
            }
            '\n' => normalized.push_str("\r\n"),
            _ => normalized.push(character),
        }
    }
    normalized
}

fn encode_component(value: &str, output: &mut String, encoding: &'static Encoding) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let normalized = normalize_newlines(value);
    for &byte in encoding.encode(&normalized).0.iter() {
        match byte {
            b' ' => output.push('+'),
            b'*' | b'-' | b'.' | b'_' => output.push(char::from(byte)),
            _ if byte.is_ascii_alphanumeric() => output.push(char::from(byte)),
            _ => {
                output.push('%');
                output.push(char::from(HEX[usize::from(byte >> 4)]));
                output.push(char::from(HEX[usize::from(byte & 15)]));
            }
        }
    }
}

fn urlencoded(entries: &[Entry], encoding: &'static Encoding) -> String {
    let mut output = String::new();
    for (index, entry) in entries.iter().enumerate() {
        if index != 0 {
            output.push('&');
        }
        if index != 0 || !entry.legacy_isindex {
            encode_component(&entry.name, &mut output, encoding);
            output.push('=');
        }
        encode_component(entry.pair_value(), &mut output, encoding);
    }
    output
}

fn plain_text(entries: &[Entry]) -> String {
    let mut result = String::new();
    for entry in entries {
        result.push_str(&normalize_newlines(&entry.name));
        result.push('=');
        result.push_str(&normalize_newlines(entry.pair_value()));
        result.push_str("\r\n");
    }
    result
}

fn append_part_parameter(body: &mut Vec<u8>, value: &str, encoding: &'static Encoding) {
    for &byte in encoding.encode(value).0.iter() {
        match byte {
            b'\r' => body.extend_from_slice(b"%0D"),
            b'\n' => body.extend_from_slice(b"%0A"),
            b'"' => body.extend_from_slice(b"%22"),
            _ => body.push(byte),
        }
    }
}

fn multipart_boundary(entries: &[Entry], encoding: &'static Encoding) -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // Check encoded fields and file bytes for collisions with the boundary.
    loop {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("----Donnatella{stamp:x}-{sequence:x}");
        let contains_boundary = |text: &str| {
            encoding.encode(text).0.windows(candidate.len()).any(|bytes| bytes == candidate.as_bytes())
        };
        if entries.iter().all(|entry| {
            !contains_boundary(&entry.name)
                && !contains_boundary(entry.pair_value())
                && match &entry.value {
                    EntryValue::File(Some(file)) => !file
                        .bytes
                        .windows(candidate.len())
                        .any(|bytes| bytes == candidate.as_bytes()),
                    _ => true,
                }
        }) {
            return candidate;
        }
    }
}

fn upload_content_type(file: Option<&UploadedFile>) -> &str {
    file.map(|file| file.content_type.as_str())
        .filter(|content_type| {
            content_type.contains('/')
                && content_type
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        })
        .unwrap_or("application/octet-stream")
}

fn multipart_bytes(entries: &[Entry], boundary: &str, encoding: &'static Encoding) -> Vec<u8> {
    let mut body = Vec::new();
    for entry in entries {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"").as_bytes());
        append_part_parameter(&mut body, &normalize_newlines(&entry.name), encoding);
        body.push(b'"');
        match &entry.value {
            EntryValue::Text(text) => {
                body.extend_from_slice(b"\r\n\r\n");
                let normalized = normalize_newlines(text);
                body.extend_from_slice(&encoding.encode(&normalized).0);
            }
            EntryValue::File(file) => {
                let filename = file.as_ref().map_or("", |file| file.name.as_str());
                body.extend_from_slice(b"; filename=\"");
                append_part_parameter(&mut body, filename, encoding);
                let content_type = upload_content_type(file.as_ref());
                body.extend_from_slice(format!("\"\r\nContent-Type: {content_type}\r\n\r\n").as_bytes());
                if let Some(file) = file {
                    body.extend_from_slice(&file.bytes);
                }
            }
        }
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

pub(crate) fn dialog_submission(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
) -> Option<(NodeId, Option<String>)> {
    let method = submitter.and_then(|submitter| doc.get_attribute(submitter.node, "formmethod"))
        .or_else(|| doc.get_attribute(form, "method"))?;
    if !method.eq_ignore_ascii_case("dialog") {
        return None;
    }
    let dialog = ancestor(doc, form, "dialog")?;
    let value = submitter.and_then(|submitter| {
        if html_name(doc, submitter.node) == Some("input") && field_type(doc, submitter.node) == "image" {
            let (x, y) = submitter.image_coordinates;
            Some(format!("{x},{y}"))
        } else {
            doc.get_attribute(submitter.node, "value").map(str::to_owned)
        }
    });
    Some((dialog, value))
}

pub(crate) fn submission_target(doc: &Document, form: NodeId, submitter: Option<Submitter>) -> Option<&str> {
    let override_target = submitter.and_then(|submitter| doc.get_attribute(submitter.node, "formtarget"));
    crate::frames::element_target(doc, form, override_target)
}

fn has_filled_password(doc: &Document, form: NodeId) -> bool {
    form_controls(doc, form).any(|node| {
        html_name(doc, node) == Some("input")
            && field_type(doc, node) == "password"
            && !is_disabled(doc, node)
            && doc.get_attribute(node, "name").is_some_and(|name| !name.is_empty())
            && doc.text_control_value(node).is_some_and(|value| !value.is_empty())
    })
}

/// A web form that would put a password in the address, where history and
/// server logs keep it. Such submissions are not built. This usually means a
/// page script was meant to send the form itself.
pub(crate) fn exposes_password(doc: &Document, form: NodeId, submitter: Option<Submitter>) -> bool {
    let attribute = |key, override_key| {
        submitter
            .and_then(|submitter| doc.get_attribute(submitter.node, override_key))
            .or_else(|| doc.get_attribute(form, key))
            .unwrap_or_default()
    };
    let method = attribute("method", "formmethod");
    !method.eq_ignore_ascii_case("post")
        && !method.eq_ignore_ascii_case("dialog")
        && action_url(doc, attribute("action", "formaction"))
            .is_some_and(|url| matches!(url.scheme.as_str(), "http" | "https"))
        && has_filled_password(doc, form)
}

#[cfg(test)]
pub(crate) fn build_submission(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
) -> Option<Submission> {
    build_submission_with_files(doc, form, submitter, false, |_| None)
}

pub(crate) fn build_submission_with_files<'a>(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    allow_disabled_submitter: bool,
    files: impl Fn(NodeId) -> Option<&'a [UploadedFile]>,
) -> Option<Submission> {
    if submitter.is_some_and(|submitter| {
        !is_submit_button(doc, submitter.node)
            || form_owner(doc, submitter.node) != Some(form)
            || (!allow_disabled_submitter && is_disabled(doc, submitter.node))
            || ancestor(doc, submitter.node, "datalist").is_some()
    }) {
        return None;
    }
    build_submission_from_entries(doc, form, submitter, || {
        let encoding = submission_encoding(doc, form);
        SubmissionData { entries: collect_entries(doc, form, submitter, encoding, files), encoding }
    })
}

pub(crate) fn build_submission_from_entries(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    entries: impl FnOnce() -> SubmissionData,
) -> Option<Submission> {
    if html_name(doc, form) != Some("form") && !doc.is_legacy_xhtml_isindex(form) {
        return None;
    }
    let attribute = |key, override_key| {
        submitter
            .and_then(|submitter| doc.get_attribute(submitter.node, override_key))
            .or_else(|| doc.get_attribute(form, key))
            .unwrap_or_default()
    };
    let mut url = action_url(doc, attribute("action", "formaction"))?;
    if !doc.policy.allows("form-action", &url.to_string()) { return None; }
    let form_policy = doc.policy.active().then(|| std::sync::Arc::new(doc.policy.clone()));
    let method = attribute("method", "formmethod");
    if method.eq_ignore_ascii_case("dialog") {
        return None;
    }

    let post = method.eq_ignore_ascii_case("post");
    let http = matches!(url.scheme.as_str(), "http" | "https");
    if post && !http {
        return None;
    }
    if !http && url.scheme != "data" {
        return Some(Submission::Get {
            form_policy,
            url: url.to_string(),
        });
    }
    if !post && http && has_filled_password(doc, form) {
        return None;
    }
    let SubmissionData { entries, encoding } = entries();
    if !post {
        if http && entries.iter().any(|entry| entry.contains_password) {
            return None;
        }
        url.query = Some(urlencoded(&entries, encoding));
        return Some(Submission::Get {
            form_policy,
            url: url.to_string(),
        });
    }
    let enctype = attribute("enctype", "formenctype");
    let (content_type, body) = if enctype.eq_ignore_ascii_case("multipart/form-data") {
        let boundary = multipart_boundary(&entries, encoding);
        (
            format!("multipart/form-data; boundary={boundary}"),
            multipart_bytes(&entries, &boundary, encoding),
        )
    } else if enctype.eq_ignore_ascii_case("text/plain") {
        ("text/plain".to_owned(), encoding.encode(&plain_text(&entries)).0.into_owned())
    } else {
        (
            "application/x-www-form-urlencoded".to_owned(),
            urlencoded(&entries, encoding).into_bytes(),
        )
    };
    Some(Submission::Post {
        form_policy,
        url: url.to_string(),
        content_type,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(html: &str) -> (Document, NodeId) {
        let mut doc = donnatella_html::parse(html);
        doc.url = Some("https://example.test/start?existing=1#document".into());
        let form = doc.get_elements_by_tag_name("form")[0];
        (doc, form)
    }

    #[test]
    fn response_sandbox_controls_native_form_submission() {
        let (mut doc, form) = document("<form action=/ok method=post></form>");
        for (sandbox, allowed) in [("sandbox allow-scripts", false), ("sandbox allow-forms", true)] {
            doc.policy = donnatella_dom::Policy::response(doc.url.as_deref().unwrap(), &[
                ("Content-Security-Policy".into(), sandbox.into())
            ]);
            assert_eq!(build_submission(&doc, form, None).is_some(), allowed);
        }
    }

    #[test]
    fn form_action_uses_the_resolved_destination_and_submitter() {
        let (mut doc, form) = document("<form action=/ok><button id=go formaction=https://other.example/submit></button></form>");
        doc.policy = donnatella_dom::Policy::response(doc.url.as_deref().unwrap(), &[
            ("Content-Security-Policy".into(), "default-src 'none'; form-action 'self'".into())
        ]);
        assert!(build_submission(&doc, form, None).is_some());
        assert!(build_submission(&doc, form, Some(submitter(&doc, "go"))).is_none());
    }

    #[test]
    fn get_and_post_retain_the_submitting_document_policy() {
        let (mut doc, form) = document("<form action=/submit target=receipt><input name=q value=ok></form>");
        doc.policy = donnatella_dom::Policy::response(doc.url.as_deref().unwrap(), &[
            ("Content-Security-Policy".into(), "form-action 'self'".into())
        ]);
        for method in ["get", "post"] {
            doc.set_attribute(form, "method", method);
            let submission = build_submission(&doc, form, None).unwrap();
            let policy = submission.form_policy().unwrap();
            let destination_policy = donnatella_dom::Policy::response("https://parent.test/", &[
                ("Content-Security-Policy".into(), "frame-src https:".into())
            ]);
            let client = crate::refresh_referrer::RefreshReferrer::for_form(policy.clone()).client(&donnatella_net::Client {
                policy: donnatella_net::ResourcePolicy::default().with_csp(&destination_policy).destination("frame-src"),
                ..Default::default()
            });
            assert!(client.policy.check(&donnatella_net::Url::parse(submission.url()).unwrap()).is_ok());
            assert!(client.policy.check(&donnatella_net::Url::parse("https://other.test/redirect").unwrap()).is_err());
        }
    }

    #[test]
    fn get_uses_the_document_encoding_and_legacy_charset_list() {
        let (mut doc, form) = document("<form action=/result><input name=café value='€😀'><input type=hidden name=_charset_></form>");
        doc.character_encoding = "windows-1252";
        let get = |doc: &Document| build_submission(doc, form, None).unwrap();
        assert_eq!(get(&doc), Submission::Get {
            form_policy: None,
            url: "https://example.test/result?caf%E9=%80%26%23128512%3B&_charset_=windows-1252".into(),
        });

        doc.set_attribute(form, "accept-charset", "unknown,windows-1252");
        assert_eq!(get(&doc), Submission::Get {
            form_policy: None,
            url: "https://example.test/result?caf%C3%A9=%E2%82%AC%F0%9F%98%80&_charset_=UTF-8".into(),
        });

        doc.legacy_html_compatibility = true;
        assert_eq!(get(&doc), Submission::Get {
            form_policy: None,
            url: "https://example.test/result?caf%E9=%80%26%23128512%3B&_charset_=windows-1252".into(),
        });
    }

    #[test]
    fn post_uses_legacy_encoding_for_each_enctype() {
        let (mut doc, form) = document(
            "<form action=/result method=post accept-charset=Shift_JIS><textarea name=あ>あ
あ</textarea></form>",
        );
        assert_eq!(build_submission(&doc, form, None).unwrap(), Submission::Post {
            form_policy: None,
            url: "https://example.test/result".into(),
            content_type: "application/x-www-form-urlencoded".into(),
            body: b"%82%A0=%82%A0%0D%0A%82%A0".to_vec(),
        });

        doc.set_attribute(form, "enctype", "text/plain");
        assert_eq!(build_submission(&doc, form, None).unwrap(), Submission::Post {
            form_policy: None,
            url: "https://example.test/result".into(),
            content_type: "text/plain".into(),
            body: b"\x82\xA0=\x82\xA0\r\n\x82\xA0\r\n".to_vec(),
        });

        doc.set_attribute(form, "enctype", "multipart/form-data");
        let Submission::Post { content_type, body, .. } = build_submission(&doc, form, None).unwrap() else {
            panic!("expected multipart POST");
        };
        let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap();
        let mut expected = format!("--{boundary}\r\n").into_bytes();
        expected.extend_from_slice(b"Content-Disposition: form-data; name=\"\x82\xA0\"\r\n\r\n\x82\xA0\r\n\x82\xA0\r\n");
        expected.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        assert_eq!(body, expected);
    }

    #[test]
    fn get_blocks_captured_password_after_the_control_is_removed() {
        let (mut doc, form) = document("<form action=/login><input id=p type=password name=p value=secret></form>");
        let input = doc.get_element_by_id("p").unwrap();
        let encoding = encoding_rs::UTF_8;
        let entries = collect_entries(&doc, form, None, encoding, |_| None);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].contains_password);

        doc.detach(input);
        assert!(!exposes_password(&doc, form, None));
        assert!(build_submission_from_entries(&doc, form, None, || SubmissionData { entries, encoding }).is_none());
    }

    fn submitter(doc: &Document, id: &str) -> Submitter {
        Submitter {
            node: doc.get_element_by_id(id).unwrap(),
            image_coordinates: (0, 0),
        }
    }

    #[test]
    fn xhtml_transitional_isindex_uses_existing_form_submission() {
        let mut doc = donnatella_xml::parse(r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "x"><html xmlns="http://www.w3.org/1999/xhtml"><head><isindex prompt="Find:" /></head><body /></html>"#).unwrap();
        doc.url = Some("https://example.test/search".into());
        let node = doc.get_elements_by_tag_name("isindex")[0];
        doc.set_attribute(node, "value", "cats & dogs");
        assert_eq!(form_owner(&doc, node), Some(node));
        assert_eq!(build_submission(&doc, node, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/search?cats+%26+dogs".into(),
        }));
        doc.character_encoding = "windows-1252";
        doc.set_attribute(node, "value", "café");
        assert_eq!(build_submission(&doc, node, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/search?caf%E9".into(),
        }));
    }

    #[test]
    fn xhtml_frameset_isindex_submits_from_the_alternate_body() {
        let mut doc = donnatella_xml::parse(r#"
            <!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Frameset//EN" "x">
            <html xmlns="http://www.w3.org/1999/xhtml">
              <head><title>Search</title></head>
              <frameset><frame src="results.xhtml"/><noframes><body>
                <isindex id="search" prompt="Find:"/>
              </body></noframes></frameset>
            </html>"#.trim_start()).unwrap();
        let frameset = crate::frames::frameset(&doc).unwrap();
        let fallback = crate::frames::noframes(&doc, frameset).unwrap();
        assert!(crate::frames::activate_noframes(&mut doc, frameset, fallback).is_none());
        doc.url = Some("https://example.test/search.xhtml?old".into());
        let node = doc.get_element_by_id("search").unwrap();
        assert_eq!(doc.parent(node), doc.body());
        assert_eq!(form_owner(&doc, node), Some(node));
        doc.set_attribute(node, "value", "cats & dogs");
        assert_eq!(build_submission(&doc, node, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/search.xhtml?cats+%26+dogs".into(),
        }));
    }

    #[test]
    fn legacy_isindex_submits_bare_encoded_value_only_in_legacy_form() {
        let mut doc = donnatella_html::parse_with_mode(
            "<isindex action='/search' value='cats &amp; dogs'>",
            donnatella_html::ParserMode::Html4,
        );
        doc.url = Some("https://example.test/start".into());
        let form = doc.get_elements_by_tag_name("form")[0];
        assert_eq!(build_submission(&doc, form, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/search?cats+%26+dogs".into(),
        }));
        let input = doc.get_elements_by_tag_name("input")[0];
        doc.set_attribute(input, "name", "other");
        assert_eq!(build_submission(&doc, form, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/search?other=cats+%26+dogs".into(),
        }));
        let (modern, form) = document("<form><input name=isindex value=hello></form>");
        assert_eq!(build_submission(&modern, form, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/start?isindex=hello#document".into(),
        }));
    }

    #[test]
    fn get_replaces_the_query_and_keeps_form_owner_tree_order() {
        let (doc, form) = document(
            r#"
            <input form=f name=x value=before>
            <form id=f action="/result?bad=1#anchor">
              <textarea name=x>textarea</textarea>
              <input name=x value="a*b~+ ü"><input name=ignore form=missing>
              <input name=empty form="" value=ignore>
              <select name=x><option> selected </option></select>
              <input type=hidden name=_ChArSeT_ value=wrong>
            </form>
            <input form=f name=x value=after>
        "#,
        );
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/result?x=before&x=textarea&x=a*b%7E%2B+%C3%BC&x=selected&_ChArSeT_=UTF-8&x=after#anchor".into()
            })
        );
    }

    #[test]
    fn explicit_form_owner_uses_the_first_matching_id_even_if_it_is_not_a_form() {
        let (doc, form) = document(
            r#"<div id=f></div><input form=f name=outside value=no>
               <form id=f><input name=inside value=yes></form>"#,
        );
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/start?inside=yes#document".into()
            })
        );
    }

    #[test]
    fn a_password_is_never_put_in_a_web_address() {
        let filled = "<form><input name=u value=me><input type=password name=p value=secret></form>";
        let (doc, form) = document(filled);
        assert!(exposes_password(&doc, form, None));
        assert_eq!(build_submission(&doc, form, None), None);
        for safe in [
            "<form method=post><input type=password name=p value=secret></form>",
            "<form><input type=password name=p value=''></form>",
            "<form><input type=password value=unnamed></form>",
        ] {
            let (doc, form) = document(safe);
            assert!(!exposes_password(&doc, form, None), "{safe}");
            assert!(build_submission(&doc, form, None).is_some(), "{safe}");
        }
    }

    #[test]
    fn empty_get_replaces_the_query_with_an_empty_component() {
        let (doc, form) = document("<form action='/target?stale=yes#fragment'></form>");
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/target?#fragment".into()
            })
        );
    }

    #[test]
    fn disabled_fieldsets_exempt_only_their_first_legend_subtree() {
        let (doc, form) = document(
            r#"
            <form>
                <fieldset disabled>
                    <span></span>
                    <legend><input name=first value=yes>
                      <fieldset disabled>
                        <legend><input name=nested value=yes></legend>
                        <input name=innerdisabled value=no>
                      </fieldset>
                    </legend>
                    <legend><input name=later value=no></legend>
                    <input name=disabled value=no>
                </fieldset>
                <input type=checkbox checked name=tick>
                <input type=checkbox name=unchecked>
                <input type=radio checked name=radio value=old>
                <input type=radio checked name=radio value=new>
                <input disabled name=off value=no>
            </form>
        "#,
        );
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/start?first=yes&nested=yes&tick=on&radio=new#document"
                    .into()
            })
        );
    }

    #[test]
    fn select_defaults_disabled_selectedness_and_multiple_values() {
        let (doc, form) = document(
            r#"
            <form>
              <select name=fallback>
                <optgroup disabled><option>bad</option></optgroup>
                <option label="Displayed"> A   &nbsp;  B </option>
                <option>later</option>
              </select>
              <select name=last><option selected>one</option><option selected>two</option></select>
              <select name=disabled><option>enabled</option><option disabled selected>hidden</option></select>
              <select name=list size=2><option>no default</option></select>
              <select name=multi multiple>
                <option selected value="">empty</option><option selected value=second>label</option>
                <option>unticked</option>
                <optgroup disabled><option selected>bad</option></optgroup>
              </select>
            </form>
        "#,
        );
        let first_select = doc.get_elements_by_tag_name("select")[0];
        let state = options(&doc, first_select);
        assert!(state[0].disabled);
        assert!(state[1].selected);
        assert_eq!(state[1].label, "Displayed");
        assert_eq!(state[1].value, "A \u{a0} B");
        assert_eq!(build_submission(&doc, form, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/start?fallback=A+%C2%A0+B&last=two&multi=&multi=second#document".into()
        }));
    }

    #[test]
    fn zero_select_size_submits_the_default_single_option() {
        let (doc, form) = document(
            "<form><select name=pick size=0><option value=first>First</option><option value=second>Second</option></select></form>",
        );
        assert_eq!(build_submission(&doc, form, None), Some(Submission::Get {
            form_policy: None,
            url: "https://example.test/start?pick=first#document".into(),
        }));
    }

    #[test]
    fn live_option_attribute_state_is_used() {
        let (mut doc, form) = document(
            r#"
            <form><select name=pick><option selected>old</option><option id=new>new</option></select></form>
        "#,
        );
        let new = doc.get_element_by_id("new").unwrap();
        doc.set_attribute(new, "selected", "");
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/start?pick=new#document".into()
            })
        );
    }

    #[test]
    fn submitter_overrides_method_enctype_action_and_selects_only_its_own_value() {
        let (doc, form) = document(
            r#"
            <base href="/folder/">
            <form id=f action="/default?stale=yes">
              <input name=q value="café">
              <button name=go value=unselected>Other</button>
            </form>
            <button id=go form=f name=go value=selected
                    formaction="next?keep=1#local" formmethod=post formenctype=text/plain>Go</button>
        "#,
        );
        assert_eq!(
            build_submission(&doc, form, Some(submitter(&doc, "go"))),
            Some(Submission::Post {
                form_policy: None,
                url: "https://example.test/folder/next?keep=1#local".into(),
                content_type: "text/plain".into(),
                body: b"q=caf\xc3\xa9\r\ngo=selected\r\n".to_vec(),
            })
        );
    }

    #[test]
    fn form_targets_prefer_the_submitter_then_form_then_first_base() {
        let (mut doc, form) = document(
            "<base href='/assets/'><base target=first><base target=ignored>
             <form id=f action=/save><input name=q value=hello></form>
             <button id=override form=f formtarget=receipt formmethod=post name=go value=send>Save</button>
             <button id=empty form=f formtarget=''>Current</button>",
        );
        let external = Some(submitter(&doc, "override"));
        let empty = Some(submitter(&doc, "empty"));
        assert_eq!(doc.default_form_submitter(form), external.map(|button| button.node));
        assert_eq!(submission_target(&doc, form, None), Some("first"));
        doc.set_attribute(form, "target", "FormTab");
        assert_eq!(submission_target(&doc, form, None), Some("FormTab"));
        assert_eq!(submission_target(&doc, form, external), Some("receipt"));
        assert_eq!(submission_target(&doc, form, empty), Some(""));
        assert_eq!(build_submission(&doc, form, external), Some(Submission::Post {
            form_policy: None,
            url: "https://example.test/save".into(),
            content_type: "application/x-www-form-urlencoded".into(),
            body: b"q=hello&go=send".to_vec(),
        }));
        doc.set_attribute(form, "target", "");
        assert_eq!(submission_target(&doc, form, None), Some(""));
        doc.set_attribute(form, "rel", "noopener");
        assert_eq!(submission_target(&doc, form, external), Some("_blank"));
    }

    #[test]
    fn unsupported_post_scheme_does_not_fall_back_to_navigation() {
        for action in [
            "file:///tmp/target",
            "data:text/plain,target",
            "ftp://example.test/path",
        ] {
            let (doc, form) = document(&format!(r#"<form action="{action}" method=post></form>"#));
            assert_eq!(build_submission(&doc, form, None), None);
        }
    }

    #[test]
    fn default_submitter_keeps_the_disabled_first_candidate() {
        let (doc, form) = document(
            r#"
            <button id=first form=f formaction=/override name=disabled value=ignored disabled>Disabled</button>
            <form id=f><button id=second>Enabled</button></form>
        "#,
        );
        let first = submitter(&doc, "first");
        assert_eq!(doc.default_form_submitter(form), Some(first.node));
        assert_eq!(build_submission(&doc, form, Some(first)), None);
        let scripted = build_submission_with_files(&doc, form, Some(first), true, |_| None).unwrap();
        assert_eq!(scripted.url(), "https://example.test/override?");
    }

    #[test]
    fn image_buttons_submit_named_or_bare_coordinates_only_when_activated() {
        let (doc, form) = document(
            r#"
            <form action="/map">
              <input name=region value=sea>
              <input id=named type=image name=map value=ignored>
              <input id=bare type=image>
            </form>
        "#,
        );
        for (id, coordinates, suffix) in [
            ("named", (7, 12), "&map.x=7&map.y=12"),
            ("bare", (-3, -2), "&x=-3&y=-2"),
        ] {
            let image = Submitter {
                image_coordinates: coordinates,
                ..submitter(&doc, id)
            };
            assert_eq!(
                build_submission(&doc, form, Some(image)),
                Some(Submission::Get {
                    form_policy: None,
                    url: format!("https://example.test/map?region=sea{suffix}")
                })
            );
        }
    }

    #[test]
    fn post_action_queries_use_document_encoding_independent_of_the_body() {
        let (mut doc, form) = document(r#"
            <base href="/forms/">
            <form action="café?keep=ß#café" method=post accept-charset=utf-8>
              <input name=entry value=ß>
              <button id=override formaction="over?keep=ß#café">Submit</button>
            </form>
        "#);
        doc.character_encoding = "windows-1252";
        for (submitter, path) in [(None, "caf%C3%A9"), (Some(submitter(&doc, "override")), "over")] {
            assert_eq!(build_submission(&doc, form, submitter), Some(Submission::Post {
                form_policy: None,
                url: format!("https://example.test/forms/{path}?keep=%DF#caf%C3%A9"),
                content_type: "application/x-www-form-urlencoded".into(),
                body: b"entry=%C3%9F".to_vec(),
            }));
        }
    }

    #[test]
    fn urlencoded_and_plain_text_normalize_cr_lf() {
        let (doc, form) = document(
            r#"
            <form action="/post?keep=1" method=post>
                <textarea name="a&#13;b">one&#10;two&#13;three&#13;&#10;last</textarea>
                <input type=file name=file>
                <button id=plain formaction="" formenctype=text/plain>Plain</button>
            </form>
        "#,
        );
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Post {
                form_policy: None,
                url: "https://example.test/post?keep=1".into(),
                content_type: "application/x-www-form-urlencoded".into(),
                body: b"a%0D%0Ab=one%0D%0Atwo%0D%0Athree%0D%0Alast&file=".to_vec(),
            })
        );
        assert_eq!(
            build_submission(&doc, form, Some(submitter(&doc, "plain"))),
            Some(Submission::Post {
                form_policy: None,
                url: "https://example.test/start?existing=1#document".into(),
                content_type: "text/plain".into(),
                body: b"a\r\nb=one\r\ntwo\r\nthree\r\nlast\r\nfile=\r\n".to_vec(),
            })
        );
    }

    #[test]
    fn native_submission_hard_wraps_the_live_textarea_value() {
        let (mut doc, form) = document(
            "<form method=post><textarea id=field name=field wrap=HARD cols=2>default</textarea>
             <textarea name=soft cols=2>unchanged</textarea></form>",
        );
        let field = doc.get_element_by_id("field").unwrap();
        doc.set_textarea_value(field, "😀aбc\r\n\rZ");
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Post {
                form_policy: None,
                url: "https://example.test/start?existing=1#document".into(),
                content_type: "application/x-www-form-urlencoded".into(),
                body: b"field=%F0%9F%98%80a%0D%0A%D0%B1c%0D%0A%0D%0AZ&soft=unchanged".to_vec(),
            })
        );
        assert_eq!(doc.textarea_value(field), "😀aбc\n\nZ");
        assert_eq!(doc.textarea_default_value(field), "default");
    }

    #[test]
    fn multipart_encodes_binary_files_and_empty_file_parts_in_order() {
        let (doc, form) = document(
            r#"
            <form method=post enctype=multipart/form-data>
                <textarea name="a&#10;&quot;b">line&#10;two</textarea>
                <input id=uploads type=file multiple name=f>
                <input type=file name=empty>
            </form>
        "#,
        );
        let uploads = [
            UploadedFile {
                name: "a\"\nb.bin".into(),
                content_type: "image/png".into(),
                bytes: [0, 255].into(),
                last_modified: 0,
            },
            UploadedFile {
                name: "plain.txt".into(),
                content_type: "bad\r\ninjection: value".into(),
                bytes: b"text".as_slice().into(),
                last_modified: 0,
            },
        ];
        let node = doc.get_element_by_id("uploads").unwrap();
        let submission = build_submission_with_files(&doc, form, None, false, |element| {
            (element == node).then_some(uploads.as_slice())
        });
        let Some(Submission::Post {
            content_type, body, ..
        }) = submission
        else {
            panic!("expected multipart POST");
        };
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let mut expected = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"a%0D%0A%22b\"\r\n\r\nline\r\ntwo\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a%22%0Ab.bin\"\r\nContent-Type: image/png\r\n\r\n").into_bytes();
        expected.extend_from_slice(&[0, 255]);
        expected.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"f\"; filename=\"plain.txt\"\r\nContent-Type: application/octet-stream\r\n\r\ntext\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"empty\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n--{boundary}--\r\n").as_bytes());
        assert_eq!(body, expected);
    }

    #[test]
    fn get_uses_only_the_selected_basename_for_a_single_file_input() {
        let (doc, form) = document(r#"<form><input id=upload type=file name=doc></form>"#);
        let uploads = [
            UploadedFile {
                name: "first file".into(),
                content_type: "text/plain".into(),
                bytes: b"private contents".as_slice().into(),
                last_modified: 0,
            },
            UploadedFile {
                name: "second".into(),
                content_type: "text/plain".into(),
                bytes: [].into(),
                last_modified: 0,
            },
        ];
        let node = doc.get_element_by_id("upload").unwrap();
        assert_eq!(
            build_submission_with_files(&doc, form, None, false, |element| (element == node)
                .then_some(uploads.as_slice())),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/start?doc=first+file#document".into()
            })
        );
    }

    #[test]
    fn dirname_serializes_auto_direction_from_the_current_value() {
        let (mut doc, form) = document(
            r#"
            <form><input id=q name=q dirname=q.dir dir=auto value="default"></form>
        "#,
        );
        let field = doc.get_element_by_id("q").unwrap();
        assert!(doc.set_text_control_value(field, "123 שלום"));
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/start?q=123+%D7%A9%D7%9C%D7%95%D7%9D&q.dir=rtl#document"
                    .into()
            })
        );
    }

    #[test]
    fn dirname_is_submitted_for_the_activated_submitter() {
        let (doc, form) = document(
            r#"<form dir=rtl><input type=hidden name=_charset_ dirname=charset.dir>
               <input id=send type=submit name=go value=yes dirname=go.dir></form>"#,
        );
        assert_eq!(
            build_submission(&doc, form, Some(submitter(&doc, "send"))),
            Some(Submission::Get {
                form_policy: None,
                url: "https://example.test/start?_charset_=UTF-8&charset.dir=rtl&go=yes&go.dir=rtl#document".into(),
            })
        );
    }

    #[test]
    fn a_search_textarea_uses_enter_to_activate_a_default_button() {
        let (doc, _) = document(
            r#"<form><textarea id=a enterKeyHint=Search></textarea><textarea id=b type=search></textarea>
               <textarea id=c></textarea><input id=d type=search><button>Submit</button></form>
               <textarea id=e enterkeyhint=search></textarea>
               <form><textarea id=f enterkeyhint=search></textarea></form>"#,
        );
        let submits = |id| enter_submits(&doc, doc.get_element_by_id(id).unwrap());
        assert_eq!(["a", "b", "c", "d", "e", "f"].map(submits), [true, true, false, false, false, false]);
    }
}
