//! Form ownership, control state, and serialization for browser navigation.

use donnatella_dom::{Document, Namespace, NodeId, NodeKind};
use donnatella_net::Url;
use gtk4::pango::{self, Direction};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Submission {
    Get {
        url: String,
    },
    Post {
        url: String,
        content_type: String,
        body: Vec<u8>,
    },
}

impl Submission {
    pub(crate) fn url(&self) -> &str {
        match self {
            Self::Get { url } | Self::Post { url, .. } => url,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Submitter {
    pub(crate) node: NodeId,
    pub(crate) image_coordinates: (u32, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UploadedFile {
    pub(crate) name: String,
    pub(crate) content_type: String,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SelectOption {
    pub(crate) node: NodeId,
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) selected: bool,
    pub(crate) disabled: bool,
}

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

pub(crate) fn form_controls(doc: &Document, form: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::once(form).filter(move |&node| doc.is_legacy_xhtml_isindex(node))
        .chain(doc.form_controls(form).filter(move |_| !doc.is_legacy_xhtml_isindex(form)))
}

pub(crate) fn is_disabled(doc: &Document, control: NodeId) -> bool {
    let Some(tag) = html_name(doc, control) else {
        return false;
    };
    if !matches!(
        tag,
        "button" | "fieldset" | "input" | "optgroup" | "option" | "select" | "textarea"
    ) {
        return false;
    }
    if doc.has_attribute(control, "disabled") {
        return true;
    }
    if tag == "optgroup" {
        return false;
    }
    if tag == "option" {
        for parent in std::iter::successors(doc.parent(control), |&node| doc.parent(node)) {
            match html_name(doc, parent) {
                Some("select" | "hr" | "datalist" | "option") => break,
                Some("optgroup") => return doc.has_attribute(parent, "disabled"),
                _ => {}
            }
        }
        return false;
    }
    let mut branch = control;
    while let Some(parent) = doc.parent(branch) {
        if html_name(doc, parent) == Some("fieldset")
            && doc.has_attribute(parent, "disabled")
            && doc
                .children(parent)
                .iter()
                .copied()
                .find(|&node| html_name(doc, node) == Some("legend"))
                != Some(branch)
        {
            return true;
        }
        branch = parent;
    }
    false
}

fn field_type(doc: &Document, control: NodeId) -> String {
    doc.get_attribute(control, "type")
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub(crate) fn is_submit_button(doc: &Document, control: NodeId) -> bool {
    let kind = field_type(doc, control);
    match html_name(doc, control) {
        Some("input") => matches!(kind.as_str(), "submit" | "image"),
        Some("button") => match kind.as_str() {
            "submit" => true,
            "reset" | "button" => false,
            _ => {
                !doc.has_attribute(control, "command")
                    && !doc.has_attribute(control, "commandfor")
                    && !doc
                        .parent(control)
                        .is_some_and(|node| html_name(doc, node) == Some("select"))
            }
        },
        _ => false,
    }
}

/// The form's default button can be disabled. Callers should then do nothing
/// on implicit activation rather than choose a later submit button.
pub(crate) fn default_submitter(doc: &Document, form: NodeId) -> Option<NodeId> {
    form_controls(doc, form).find(|&node| is_submit_button(doc, node))
}

fn option_text(doc: &Document, option: NodeId) -> String {
    let mut text = String::new();
    let mut pending: Vec<_> = doc.children(option).iter().rev().copied().collect();
    while let Some(node) = pending.pop() {
        match doc.kind(node) {
            NodeKind::Text { data } => text.push_str(data),
            NodeKind::Element {
                name,
                namespace: Namespace::Html | Namespace::Svg,
                ..
            } if name == "script" => {}
            _ => pending.extend(doc.children(node).iter().rev().copied()),
        }
    }
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn select_display_size(doc: &Document, select: NodeId) -> usize {
    if let Some(size) = doc.get_attribute(select, "size") {
        let size = size.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let size = size.strip_prefix('+').unwrap_or(size);
        let digits = size.bytes().take_while(u8::is_ascii_digit).count();
        if digits != 0 {
            return size[..digits].parse().unwrap_or(usize::MAX);
        }
    }
    if doc.has_attribute(select, "multiple") {
        4
    } else {
        1
    }
}

pub(crate) fn options(doc: &Document, select: NodeId) -> Vec<SelectOption> {
    if html_name(doc, select) != Some("select") {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut pending: Vec<_> = doc
        .children(select)
        .iter()
        .rev()
        .map(|&node| (node, false))
        .collect();
    while let Some((node, in_optgroup)) = pending.pop() {
        let tag = html_name(doc, node);
        match tag {
            Some("option") => {
                let text = option_text(doc, node);
                let label = doc
                    .get_attribute(node, "label")
                    .filter(|label| !label.is_empty());
                let value = doc.get_attribute(node, "value");
                result.push(SelectOption {
                    node,
                    label: label.unwrap_or(&text).to_owned(),
                    value: value.unwrap_or(&text).to_owned(),
                    selected: doc.has_attribute(node, "selected"),
                    disabled: is_disabled(doc, node),
                });
            }
            Some("select" | "hr" | "datalist" | "selectedcontent") => {}
            Some("optgroup") if in_optgroup => {}
            _ => {
                let in_optgroup = in_optgroup || tag == Some("optgroup");
                pending.extend(
                    doc.children(node)
                        .iter()
                        .rev()
                        .map(|&child| (child, in_optgroup)),
                );
            }
        }
    }
    if !doc.has_attribute(select, "multiple") {
        let selected = result
            .iter()
            .rposition(|option| option.selected)
            .or_else(|| {
                (select_display_size(doc, select) == 1)
                    .then(|| result.iter().position(|option| !option.disabled))
                    .flatten()
            });
        for (index, option) in result.iter_mut().enumerate() {
            option.selected = selected == Some(index);
        }
    }
    result
}

enum EntryValue<'a> {
    Text(String),
    File(Option<&'a UploadedFile>),
}

struct Entry<'a> {
    name: String,
    value: EntryValue<'a>,
    legacy_isindex: bool,
}

impl Entry<'_> {
    fn pair_value(&self) -> &str {
        match &self.value {
            EntryValue::Text(value) => value,
            EntryValue::File(file) => file.map_or("", |file| file.name.as_str()),
        }
    }

    fn text(name: &str, value: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            value: EntryValue::Text(value.into()),
            legacy_isindex: false,
        }
    }
}

fn normalized_input_value(kind: &str, value: &str, multiple: bool) -> String {
    match kind {
        "hidden" | "submit" | "image" => value.to_owned(),
        "url" | "email" => {
            let value = value.replace(['\r', '\n'], "");
            let trim = |text: &str| {
                text.trim_matches(|c: char| c.is_ascii_whitespace())
                    .to_owned()
            };
            if kind == "email" && multiple {
                value.split(',').map(trim).collect::<Vec<_>>().join(",")
            } else {
                trim(&value)
            }
        }
        // Do not introduce newline characters into single-line controls.
        _ => value.replace(['\r', '\n'], ""),
    }
}

fn direction_state(doc: &Document, node: NodeId) -> Option<&'static str> {
    match doc
        .get_attribute(node, "dir")?
        .to_ascii_lowercase()
        .as_str()
    {
        "ltr" => Some("ltr"),
        "rtl" => Some("rtl"),
        "auto" => Some("auto"),
        _ => None,
    }
}

fn direction_from_text(value: &str) -> Option<&'static str> {
    match pango::find_base_dir(value) {
        Direction::Rtl => Some("rtl"),
        Direction::Ltr => Some("ltr"),
        _ => None,
    }
}

fn auto_direction(doc: &Document, node: NodeId) -> Option<&'static str> {
    match html_name(doc, node) {
        Some("input") => {
            return direction_from_text(doc.get_attribute(node, "value").unwrap_or(""))
        }
        Some("textarea") => return direction_from_text(&doc.text_content(node)),
        _ => {}
    }
    let mut pending: Vec<_> = doc.children(node).iter().rev().copied().collect();
    while let Some(descendant) = pending.pop() {
        if matches!(
            html_name(doc, descendant),
            Some("bdi" | "script" | "style" | "textarea")
        ) || direction_state(doc, descendant).is_some()
        {
            continue;
        }
        if let NodeKind::Text { data } = doc.kind(descendant) {
            if let Some(direction) = direction_from_text(data) {
                return Some(direction);
            }
        }
        pending.extend(doc.children(descendant).iter().rev().copied());
    }
    None
}

fn append_direction<'a>(doc: &Document, node: NodeId, entries: &mut Vec<Entry<'a>>) {
    let Some(name) = doc
        .get_attribute(node, "dirname")
        .filter(|name| !name.is_empty())
    else {
        return;
    };
    let direction = std::iter::successors(Some(node), |&node| doc.parent(node))
        .find_map(|node| match direction_state(doc, node) {
            Some("auto") => Some(auto_direction(doc, node).unwrap_or("ltr")),
            Some(direction) => Some(direction),
            None if html_name(doc, node) == Some("bdi") => {
                Some(auto_direction(doc, node).unwrap_or("ltr"))
            }
            None if html_name(doc, node) == Some("input") && field_type(doc, node) == "tel" => {
                Some("ltr")
            }
            None => None,
        })
        .unwrap_or("ltr");
    entries.push(Entry::text(name, direction));
}

fn collect_entries<'a>(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    files: impl Fn(NodeId) -> Option<&'a [UploadedFile]>,
) -> Vec<Entry<'a>> {
    if doc.is_legacy_xhtml_isindex(form) {
        let mut entry = Entry::text("isindex", doc.get_attribute(form, "value").unwrap_or_default());
        entry.legacy_isindex = true;
        return vec![entry];
    }
    let controls: Vec<_> = form_controls(doc, form).collect();
    // Attribute-backed control state has no separate checkedness store. The
    // final checked radio in a named group supplies its initial value.
    let mut checked_radios = HashMap::new();
    for &node in &controls {
        if html_name(doc, node) == Some("input")
            && field_type(doc, node) == "radio"
            && doc.has_attribute(node, "checked")
        {
            if let Some(name) = doc.get_attribute(node, "name") {
                checked_radios.insert(name, node);
            }
        }
    }

    let mut entries = Vec::new();
    for node in controls {
        if is_disabled(doc, node) || ancestor(doc, node, "datalist").is_some() {
            continue;
        }
        let name = doc.get_attribute(node, "name").unwrap_or_default();
        let activated = submitter.filter(|submitter| submitter.node == node);
        match html_name(doc, node) {
            Some("input") => {
                let kind = field_type(doc, node);
                if kind == "image" {
                    if let Some(Submitter {
                        image_coordinates: (x, y),
                        ..
                    }) = activated
                    {
                        let prefix = if name.is_empty() {
                            String::new()
                        } else {
                            format!("{name}.")
                        };
                        entries.extend([
                            Entry::text(&format!("{prefix}x"), x.to_string()),
                            Entry::text(&format!("{prefix}y"), y.to_string()),
                        ]);
                    }
                    continue;
                }
                if name.is_empty() {
                    continue;
                }
                let value = doc.get_attribute(node, "value");
                match kind.as_str() {
                    "button" | "reset" => {}
                    "submit" if activated.is_none() => {}
                    "checkbox" if !doc.has_attribute(node, "checked") => {}
                    "radio" if checked_radios.get(name) != Some(&node) => {}
                    "radio" | "checkbox" => entries.push(Entry::text(name, value.unwrap_or("on"))),
                    "hidden" if name.eq_ignore_ascii_case("_charset_") => {
                        entries.push(Entry::text(name, "UTF-8"))
                    }
                    "file" => {
                        let files = files(node).unwrap_or_default();
                        if files.is_empty() {
                            entries.push(Entry {
                                name: name.to_owned(),
                                value: EntryValue::File(None),
                                legacy_isindex: false,
                            });
                        } else {
                            let take = if doc.has_attribute(node, "multiple") {
                                files.len()
                            } else {
                                1
                            };
                            entries.extend(files.iter().take(take).map(|file| Entry {
                                name: name.to_owned(),
                                value: EntryValue::File(Some(file)),
                                legacy_isindex: false,
                            }));
                        }
                    }
                    _ => {
                        let mut entry = Entry::text(
                            name,
                            normalized_input_value(
                                &kind,
                                value.unwrap_or_default(),
                                doc.has_attribute(node, "multiple"),
                            ),
                        );
                        entry.legacy_isindex = doc.is_legacy_isindex(node)
                            && name == "isindex" && matches!(kind.as_str(), "" | "text");
                        entries.push(entry);
                        if matches!(
                            kind.as_str(),
                            "" | "text"
                                | "search"
                                | "tel"
                                | "url"
                                | "email"
                                | "hidden"
                                | "password"
                        ) {
                            append_direction(doc, node, &mut entries);
                        }
                    }
                }
            }
            Some("button") if activated.is_some() && !name.is_empty() => {
                entries.push(Entry::text(
                    name,
                    doc.get_attribute(node, "value").unwrap_or_default(),
                ));
            }
            Some("textarea") if !name.is_empty() => {
                entries.push(Entry::text(name, doc.text_content(node)));
                append_direction(doc, node, &mut entries);
            }
            Some("select") if !name.is_empty() => {
                entries.extend(
                    options(doc, node)
                        .into_iter()
                        .filter(|option| option.selected && !option.disabled)
                        .map(|option| Entry::text(name, option.value)),
                );
            }
            _ => {}
        }
    }
    entries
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

fn encode_component(value: &str, output: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in normalize_newlines(value).bytes() {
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

fn urlencoded(entries: &[Entry<'_>]) -> String {
    let mut output = String::new();
    for (index, entry) in entries.iter().enumerate() {
        if index != 0 {
            output.push('&');
        }
        if index != 0 || !entry.legacy_isindex {
            encode_component(&entry.name, &mut output);
            output.push('=');
        }
        encode_component(entry.pair_value(), &mut output);
    }
    output
}

fn plain_text(entries: &[Entry<'_>]) -> String {
    let mut result = String::new();
    for entry in entries {
        result.push_str(&normalize_newlines(&entry.name));
        result.push('=');
        result.push_str(&normalize_newlines(entry.pair_value()));
        result.push_str("\r\n");
    }
    result
}

fn escape_part_parameter(value: &str) -> String {
    value
        .replace('\r', "%0D")
        .replace('\n', "%0A")
        .replace('"', "%22")
}

fn multipart_boundary(entries: &[Entry<'_>]) -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // Check raw content as well as using a per-submission token so uploaded
    // bytes cannot be mistaken for a part boundary.
    loop {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("----Donnatella{stamp:x}-{sequence:x}");
        if entries.iter().all(|entry| {
            !entry.name.contains(&candidate)
                && !entry.pair_value().contains(&candidate)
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

fn multipart_bytes(entries: &[Entry<'_>], boundary: &str) -> Vec<u8> {
    let mut body = Vec::new();
    for entry in entries {
        let name = escape_part_parameter(&normalize_newlines(&entry.name));
        let mut head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
        match &entry.value {
            EntryValue::Text(text) => {
                head.push_str("\r\n\r\n");
                body.extend_from_slice(head.as_bytes());
                body.extend_from_slice(normalize_newlines(text).as_bytes());
            }
            EntryValue::File(file) => {
                let filename = escape_part_parameter(file.map_or("", |file| file.name.as_str()));
                let content_type = upload_content_type(*file);
                head.push_str(&format!(
                    "; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
                ));
                body.extend_from_slice(head.as_bytes());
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

fn action_url(doc: &Document, action: &str) -> Option<Url> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    if action.is_empty() {
        return document_url;
    }
    let base = donnatella_render::resolve_document_base(doc, document_url.as_ref());
    Url::parse_with_base(action, base.as_ref()).ok()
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
            && doc.get_attribute(node, "value").is_some_and(|value| !value.is_empty())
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
    build_submission_with_files(doc, form, submitter, |_| None)
}

pub(crate) fn build_submission_with_files<'a>(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    files: impl Fn(NodeId) -> Option<&'a [UploadedFile]>,
) -> Option<Submission> {
    if html_name(doc, form) != Some("form") && !doc.is_legacy_xhtml_isindex(form) {
        return None;
    }
    if submitter.is_some_and(|submitter| {
        !is_submit_button(doc, submitter.node)
            || form_owner(doc, submitter.node) != Some(form)
            || is_disabled(doc, submitter.node)
            || ancestor(doc, submitter.node, "datalist").is_some()
    }) {
        return None;
    }

    let attribute = |key, override_key| {
        submitter
            .and_then(|submitter| doc.get_attribute(submitter.node, override_key))
            .or_else(|| doc.get_attribute(form, key))
            .unwrap_or_default()
    };
    let mut url = action_url(doc, attribute("action", "formaction"))?;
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
            url: url.to_string(),
        });
    }
    if !post && http && has_filled_password(doc, form) {
        return None;
    }
    let entries = collect_entries(doc, form, submitter, files);
    if !post {
        url.query = Some(urlencoded(&entries));
        return Some(Submission::Get {
            url: url.to_string(),
        });
    }
    let enctype = attribute("enctype", "formenctype");
    let (content_type, body) = if enctype.eq_ignore_ascii_case("multipart/form-data") {
        let boundary = multipart_boundary(&entries);
        (
            format!("multipart/form-data; boundary={boundary}"),
            multipart_bytes(&entries, &boundary),
        )
    } else if enctype.eq_ignore_ascii_case("text/plain") {
        ("text/plain".to_owned(), plain_text(&entries).into_bytes())
    } else {
        (
            "application/x-www-form-urlencoded".to_owned(),
            urlencoded(&entries).into_bytes(),
        )
    };
    Some(Submission::Post {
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
            url: "https://example.test/search?cats+%26+dogs".into(),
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
            url: "https://example.test/search?cats+%26+dogs".into(),
        }));
        let input = doc.get_elements_by_tag_name("input")[0];
        doc.set_attribute(input, "name", "other");
        assert_eq!(build_submission(&doc, form, None), Some(Submission::Get {
            url: "https://example.test/search?other=cats+%26+dogs".into(),
        }));
        let (modern, form) = document("<form><input name=isindex value=hello></form>");
        assert_eq!(build_submission(&modern, form, None), Some(Submission::Get {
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
            url: "https://example.test/start?fallback=A+%C2%A0+B&last=two&multi=&multi=second#document".into()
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
        assert_eq!(default_submitter(&doc, form), external.map(|button| button.node));
        assert_eq!(submission_target(&doc, form, None), Some("first"));
        doc.set_attribute(form, "target", "FormTab");
        assert_eq!(submission_target(&doc, form, None), Some("FormTab"));
        assert_eq!(submission_target(&doc, form, external), Some("receipt"));
        assert_eq!(submission_target(&doc, form, empty), Some(""));
        assert_eq!(build_submission(&doc, form, external), Some(Submission::Post {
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
            <button id=first form=f disabled>Disabled</button>
            <form id=f><button id=second>Enabled</button></form>
        "#,
        );
        let first = submitter(&doc, "first");
        assert_eq!(default_submitter(&doc, form), Some(first.node));
        assert_eq!(build_submission(&doc, form, Some(first)), None);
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
        for (id, suffix) in [("named", "&map.x=7&map.y=12"), ("bare", "&x=7&y=12")] {
            let image = Submitter {
                image_coordinates: (7, 12),
                ..submitter(&doc, id)
            };
            assert_eq!(
                build_submission(&doc, form, Some(image)),
                Some(Submission::Get {
                    url: format!("https://example.test/map?region=sea{suffix}")
                })
            );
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
                url: "https://example.test/post?keep=1".into(),
                content_type: "application/x-www-form-urlencoded".into(),
                body: b"a%0D%0Ab=one%0D%0Atwo%0D%0Athree%0D%0Alast&file=".to_vec(),
            })
        );
        assert_eq!(
            build_submission(&doc, form, Some(submitter(&doc, "plain"))),
            Some(Submission::Post {
                url: "https://example.test/start?existing=1#document".into(),
                content_type: "text/plain".into(),
                body: b"a\r\nb=one\r\ntwo\r\nthree\r\nlast\r\nfile=\r\n".to_vec(),
            })
        );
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
                bytes: vec![0, 255],
            },
            UploadedFile {
                name: "plain.txt".into(),
                content_type: "bad\r\ninjection: value".into(),
                bytes: b"text".to_vec(),
            },
        ];
        let node = doc.get_element_by_id("uploads").unwrap();
        let submission = build_submission_with_files(&doc, form, None, |element| {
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
                bytes: b"private contents".to_vec(),
            },
            UploadedFile {
                name: "second".into(),
                content_type: "text/plain".into(),
                bytes: Vec::new(),
            },
        ];
        let node = doc.get_element_by_id("upload").unwrap();
        assert_eq!(
            build_submission_with_files(&doc, form, None, |element| (element == node)
                .then_some(uploads.as_slice())),
            Some(Submission::Get {
                url: "https://example.test/start?doc=first+file#document".into()
            })
        );
    }

    #[test]
    fn dirname_serializes_auto_direction_from_the_current_value() {
        let (doc, form) = document(
            r#"
            <form><input name=q dirname=q.dir dir=auto value="123 שלום"></form>
        "#,
        );
        assert_eq!(
            build_submission(&doc, form, None),
            Some(Submission::Get {
                url: "https://example.test/start?q=123+%D7%A9%D7%9C%D7%95%D7%9D&q.dir=rtl#document"
                    .into()
            })
        );
    }
}
