//! WebVTT cue payload parsing and DOM construction.

use donnatella_dom::{Document, Namespace, NodeId};

use crate::Tokenizer;

/// Parse a complete WebVTT timestamp and return its value in milliseconds.
pub fn timestamp(input: &str) -> Option<u64> {
    let (time, ms) = input.split_once('.')?;
    let (prefix, sec) = time.rsplit_once(':')?;
    let (hours, min) = match prefix.split_once(':') {
        Some((hours, min)) => (decimal(hours)?, min),
        None => (0, prefix),
    };
    if min.len() != 2 || sec.len() != 2 || ms.len() != 3 {
        return None;
    }
    let (min, sec, ms) = (decimal(min)?, decimal(sec)?, decimal(ms)?);
    if min >= 60 || sec >= 60 {
        return None;
    }
    hours
        .checked_mul(3_600_000)?
        .checked_add(min * 60_000 + sec * 1_000 + ms)
}

fn decimal(input: &str) -> Option<u64> {
    input
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| input.parse().ok())
        .flatten()
}

fn normalized_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = ms / 60_000 % 60;
    let seconds = ms / 1000 % 60;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}

fn tag_space(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\x0c' | ' ')
}

fn annotation_space(ch: char) -> bool {
    tag_space(ch) || ch == '\r'
}

/// Construct an inert HTML fragment using the WebVTT cue grammar. The source
/// never goes through the HTML parser and cannot create arbitrary elements.
pub fn cue_fragment(doc: &mut Document, input: &str) -> NodeId {
    let fragment = doc.create_document_fragment();
    parse_cue_text(doc, fragment, input, false);
    fragment
}

/// Populate a detached cue styling tree. Its element and annotation names
/// follow the WebVTT selector model instead of the getCueAsHTML mapping.
pub fn cue_style_tree(doc: &mut Document, id: &str, input: &str) -> NodeId {
    let root = doc.create_element("", Namespace::Html);
    if !id.is_empty() {
        doc.set_attribute(root, "id", id);
    }
    doc.append_child(donnatella_dom::DOCUMENT_NODE, root);
    parse_cue_text(doc, root, input, true);
    root
}

fn parse_cue_text(doc: &mut Document, fragment: NodeId, mut input: &str, styling: bool) {
    let mut stack = vec![("", fragment)];
    while !input.is_empty() {
        let (tag, remaining) = if let Some(rest) = input.strip_prefix('<') {
            rest.split_once('>').unwrap_or((rest, ""))
        } else {
            let end = input.find('<').unwrap_or(input.len());
            let text = Tokenizer::decode_character_references(&input[..end]);
            let node = doc.create_text(&text);
            doc.append_child(stack.last().expect("fragment").1, node);
            input = &input[end..];
            continue;
        };
        input = remaining;
        let &(open, parent) = stack.last().expect("fragment");
        if let Some(end) = tag.strip_prefix('/') {
            if !open.is_empty() && end == open {
                stack.pop();
            } else if end == "ruby" && open == "rt" {
                stack.truncate(stack.len() - 2);
            }
        } else if tag.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            if let Some(ms) = timestamp(tag) {
                let node =
                    doc.create_processing_instruction("timestamp", &normalized_timestamp(ms));
                doc.append_child(parent, node);
            }
        } else {
            let divider = tag.find(tag_space).unwrap_or(tag.len());
            let (qualified_name, annotation) = tag.split_at(divider);
            let mut name_and_classes = qualified_name.split('.');
            let name = name_and_classes.next().unwrap_or_default();
            let tag = match name {
                "b" => "b",
                "i" => "i",
                "u" => "u",
                "ruby" => "ruby",
                "rt" if open == "ruby" => "rt",
                "c" | "v" | "lang" => {
                    if styling {
                        name
                    } else {
                        "span"
                    }
                }
                _ => continue,
            };
            let node = doc.create_element(tag, Namespace::Html);
            let classes = name_and_classes
                .filter(|class| !class.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !classes.is_empty() {
                doc.set_attribute(node, "class", &classes);
            }
            if matches!(name, "v" | "lang") {
                let attribute = match (name, styling) {
                    ("v", true) => "voice",
                    ("v", false) => "title",
                    _ => "lang",
                };
                let annotation = Tokenizer::decode_character_references(annotation);
                let annotation = annotation
                    .split(annotation_space)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                doc.set_attribute(node, attribute, &annotation);
            }
            doc.append_child(parent, node);
            stack.push((name, node));
        }
    }
}
