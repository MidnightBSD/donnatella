//! Successful form controls shared by FormData and browser submission.

use donnatella_dom::{Document, FormFile as UploadedFile, Namespace, NodeId, NodeKind};
use pango::Direction;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submitter {
    pub node: NodeId,
    pub image_coordinates: (i32, i32),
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
            let live = doc.text_control_value(node);
            return direction_from_text(
                live.as_deref().or_else(|| doc.get_attribute(node, "value")).unwrap_or(""),
            );
        }
        Some("textarea") => return direction_from_text(&doc.textarea_value(node)),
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
        if let NodeKind::Text { data } | NodeKind::Cdata { data } = doc.kind(descendant) {
            if let Some(direction) = direction_from_text(data) {
                return Some(direction);
            }
        }
        pending.extend(doc.children(descendant).iter().rev().copied());
    }
    None
}

fn append_direction(doc: &Document, node: NodeId, entries: &mut Vec<FormEntry>) {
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
    entries.push(FormEntry::text(name, direction));
}

pub fn collect_entries<'a>(
    doc: &Document,
    form: NodeId,
    submitter: Option<Submitter>,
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
                    "checkbox" if !doc.has_attribute(node, "checked") => {}
                    "radio" if checked_radios.get(name) != Some(&node) => {}
                    "radio" | "checkbox" => {
                        entries.push(FormEntry::text(name, value.unwrap_or("on")))
                    }
                    "hidden" if name.eq_ignore_ascii_case("_charset_") => {
                        entries.push(FormEntry::text(name, "UTF-8"))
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
                entries.push(FormEntry::text(
                    name,
                    doc.get_attribute(node, "value").unwrap_or_default(),
                ));
            }
            Some("textarea") if !name.is_empty() => {
                entries.push(FormEntry::text(name, doc.textarea_value(node)));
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
