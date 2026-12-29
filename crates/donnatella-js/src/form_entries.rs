//! Successful form controls shared by FormData and browser submission.

use donnatella_dom::{Document, FormFile as UploadedFile, Namespace, NodeId, NodeKind};
use donnatella_net::Url;
use encoding_rs::{Encoding, UTF_8};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submitter {
    pub node: NodeId,
    pub image_coordinates: (i32, i32),
}

impl Submitter {
    pub fn from_document(doc: &Document, node: NodeId) -> Self {
        Self { node, image_coordinates: doc.image_submit_point(node) }
    }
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

pub fn form_controls(doc: &Document, form: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::once(form)
        .filter(move |&node| doc.is_legacy_xhtml_isindex(node))
        .chain(
            doc.form_controls(form)
                .filter(move |_| !doc.is_legacy_xhtml_isindex(form)),
        )
}

fn field_type(doc: &Document, control: NodeId) -> String {
    doc.get_attribute(control, "type")
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub enum EntryValue {
    Text(String),
    File(Option<UploadedFile>),
}

/// The encoding is captured before the formdata event can mutate the form.
pub struct SubmissionData {
    pub entries: Vec<FormEntry>,
    pub encoding: &'static Encoding,
}

/// Resolve a navigation action using the document encoding for its URL query.
pub fn action_url(doc: &Document, action: &str) -> Option<Url> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    if action.is_empty() {
        return document_url;
    }
    let base = donnatella_render::resolve_document_base(doc, document_url.as_ref());
    Url::parse_with_base_and_encoding(action, base.as_ref(), doc.character_encoding).ok()
}

pub fn submission_encoding(doc: &Document, form: NodeId) -> &'static Encoding {
    let legacy = doc.legacy_html_compatibility || doc.content_type == Some("application/xhtml+xml");
    let document_encoding = || Encoding::for_label(doc.character_encoding.as_bytes()).unwrap_or(UTF_8);
    let encoding = match doc.content_attribute(form, "accept-charset") {
        None => document_encoding(),
        Some(value) if legacy && value.trim_ascii().eq_ignore_ascii_case("UNKNOWN") => document_encoding(),
        Some(value) => value
            .split(|ch: char| ch.is_ascii_whitespace() || (legacy && ch == ','))
            .find_map(|label| Encoding::for_label(label.as_bytes()))
            .unwrap_or(UTF_8),
    };
    encoding.output_encoding()
}

pub struct FormEntry {
    pub name: String,
    pub value: EntryValue,
    pub legacy_isindex: bool,
    pub contains_password: bool,
    pub(crate) selected_file: Option<(NodeId, u32)>,
}

impl FormEntry {
    pub fn pair_value(&self) -> &str {
        match &self.value {
            EntryValue::Text(value) => value,
            EntryValue::File(file) => file.as_ref().map_or("", |file| file.name.as_str()),
        }
    }

    pub fn text(name: &str, value: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            value: EntryValue::Text(value.into()),
            legacy_isindex: false,
            contains_password: false,
            selected_file: None,
        }
    }
}

fn encode_component(value: &str, encoding: &'static encoding_rs::Encoding, output: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut normalized = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\r' => {
                characters.next_if_eq(&'\n');
                normalized.push_str("\r\n");
            }
            '\n' => normalized.push_str("\r\n"),
            _ => normalized.push(character),
        }
    }
    // a character the encoding lacks becomes a numeric character reference
    let (bytes, _, _) = encoding.encode(&normalized);
    for &byte in bytes.iter() {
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

/// `application/x-www-form-urlencoded` for a form's entry list.
pub fn urlencoded(doc: &Document, form: NodeId, entries: &[FormEntry]) -> String {
    let encoding = submission_encoding(doc, form);
    let mut output = String::new();
    for (index, entry) in entries.iter().enumerate() {
        if index != 0 {
            output.push('&');
        }
        if index != 0 || !entry.legacy_isindex {
            encode_component(&entry.name, encoding, &mut output);
            output.push('=');
        }
        encode_component(entry.pair_value(), encoding, &mut output);
    }
    output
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

fn append_direction(doc: &Document, node: NodeId, entries: &mut Vec<FormEntry>) {
    let Some(name) = doc
        .get_attribute(node, "dirname")
        .filter(|name| !name.is_empty())
    else {
        return;
    };
    let direction = doc.directionality(node).as_str();
    entries.push(FormEntry::text(name, direction));
}

pub fn collect_entries<'a>(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
    encoding: &'static Encoding,
    files: impl Fn(NodeId) -> Option<&'a [UploadedFile]>,
) -> Vec<FormEntry> {
    if doc.is_legacy_xhtml_isindex(form) {
        let mut entry = FormEntry::text(
            "isindex",
            doc.get_attribute(form, "value").unwrap_or_default(),
        );
        entry.legacy_isindex = true;
        return vec![entry];
    }
    let controls: Vec<_> = form_controls(doc, form).collect();
    let mut checked_radios = HashMap::new();
    for &node in &controls {
        if html_name(doc, node) == Some("input")
            && field_type(doc, node) == "radio"
            && doc.input_checked(node)
        {
            if let Some(name) = doc.get_attribute(node, "name") {
                checked_radios.insert(name, node);
            }
        }
    }

    let mut entries = Vec::new();
    for node in controls {
        if doc.form_control_disabled(node) || ancestor(doc, node, "datalist").is_some() {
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
                            FormEntry::text(&format!("{prefix}x"), x.to_string()),
                            FormEntry::text(&format!("{prefix}y"), y.to_string()),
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
                    "checkbox" if !doc.input_checked(node) => {}
                    "radio" if checked_radios.get(name) != Some(&node) => {}
                    "radio" | "checkbox" => {
                        entries.push(FormEntry::text(name, value.unwrap_or("on")))
                    }
                    "hidden" if name.eq_ignore_ascii_case("_charset_") => {
                        entries.push(FormEntry::text(name, encoding.name()))
                    }
                    "color" => {
                        if let Some(value) = donnatella_css::color_input_value(doc, node) {
                            entries.push(FormEntry::text(name, value));
                        }
                    }
                    "file" => {
                        let files = files(node).unwrap_or_default();
                        if files.is_empty() {
                            entries.push(FormEntry {
                                name: name.to_owned(),
                                value: EntryValue::File(None),
                                legacy_isindex: false,
                                contains_password: false,
                                selected_file: None,
                            });
                        } else {
                            let take = if doc.has_attribute(node, "multiple") {
                                files.len()
                            } else {
                                1
                            };
                            entries.extend(files.iter().take(take).enumerate().map(
                                |(index, file)| FormEntry {
                                    name: name.to_owned(),
                                    value: EntryValue::File(Some(file.clone())),
                                    legacy_isindex: false,
                                    contains_password: false,
                                    selected_file: Some((node, index as u32)),
                                },
                            ));
                        }
                    }
                    _ => {
                        let numeric = doc.numeric_input_value(node);
                        let text = doc.text_control_value(node);
                        let mut entry = FormEntry::text(
                            name,
                            normalized_input_value(
                                &kind,
                                numeric.as_deref().or(text.as_deref()).or(value).unwrap_or_default(),
                                doc.has_attribute(node, "multiple"),
                            ),
                        );
                        entry.legacy_isindex = doc.is_legacy_isindex(node)
                            && name == "isindex"
                            && matches!(kind.as_str(), "" | "text");
                        entry.contains_password =
                            kind == "password" && !entry.pair_value().is_empty();
                        entries.push(entry);

                    }
                }
                // The attribute applies to all auto-directionality input states,
                // including an activated submitter and the special _charset_ field.
                if (kind != "submit" || activated.is_some())
                    && !matches!(
                        kind.as_str(),
                        "date" | "month" | "week" | "time" | "datetime-local"
                            | "number" | "range" | "color" | "file" | "image"
                            | "checkbox" | "radio" | "button" | "reset"
                    )
                {
                    append_direction(doc, node, &mut entries);
                }
            }
            Some("button") if activated.is_some() && !name.is_empty() => {
                entries.push(FormEntry::text(
                    name,
                    doc.get_attribute(node, "value").unwrap_or_default(),
                ));
            }
            Some("textarea") if !name.is_empty() => {
                entries.push(FormEntry::text(name, doc.textarea_submission_value(node)));
                append_direction(doc, node, &mut entries);
            }
            Some("select") if !name.is_empty() => {
                entries.extend(
                    doc.select_options(node)
                        .into_iter()
                        .filter(|option| option.selected && !option.disabled)
                        .map(|option| FormEntry::text(name, option.value)),
                );
            }
            _ => {}
        }
    }
    entries
}
