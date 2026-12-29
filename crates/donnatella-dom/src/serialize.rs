//! HTML serialization and a human-readable debug tree dump.

use crate::{Document, ShadowMode};
use crate::node::*;
use std::fmt::Write as _;

/// HTML void elements: never have children, serialized without an end tag.
pub const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "frame", "hr", "img", "input", "link", "meta", "param",
    "source", "track", "wbr",
];

/// Elements whose raw text content must not be entity-escaped.
pub const RAW_TEXT_ELEMENTS: &[&str] = &["script", "style", "xmp", "iframe", "noembed", "noframes", "plaintext"];

pub fn is_void(name: &str) -> bool {
    VOID_ELEMENTS.contains(&name.to_ascii_lowercase().as_str())
}

fn escape_text(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn escape_attr(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            _ => out.push(c),
        }
    }
}

/// Serialize the whole document as HTML (doctype + nodes).
pub fn serialize_document(doc: &Document) -> String {
    serialize_document_with_options(doc, ShadowSerialization::default())
}

/// Serialize a document with one subtree replaced by raw HTML source.
pub fn serialize_document_replacing(doc: &Document, node: NodeId, markup: &str) -> String {
    serialize_document_with_options(doc, ShadowSerialization {
        replacement: Some((node, markup)),
        ..ShadowSerialization::default()
    })
}

fn serialize_document_with_options(doc: &Document, options: ShadowSerialization<'_>) -> String {
    let mut out = String::new();
    for &c in doc.children(DOCUMENT_NODE) {
        serialize_node_with_shadow(doc, c, &mut out, options);
    }
    out
}

/// Serialize a single node and its subtree as HTML.
pub fn serialize_node(doc: &Document, id: NodeId, out: &mut String) {
    serialize_node_with_shadow(doc, id, out, ShadowSerialization::default());
}

/// Serialize children with the shadow roots requested by getHTML.
pub fn serialize_fragment(doc: &Document, id: NodeId, serializable: bool, roots: &[NodeId]) -> String {
    let mut output = String::new();
    serialize_children(doc, id, &mut output, ShadowSerialization { serializable, roots, replacement: None });
    output
}

#[derive(Clone, Copy, Default)]
struct ShadowSerialization<'a> {
    serializable: bool,
    roots: &'a [NodeId],
    replacement: Option<(NodeId, &'a str)>,
}

fn serialize_node_with_shadow(doc: &Document, id: NodeId, out: &mut String, options: ShadowSerialization<'_>) {
    if let Some((_, markup)) = options.replacement.filter(|(node, _)| *node == id) {
        out.push_str(markup);
        return;
    }
    match doc.kind(id) {
        NodeKind::Transferred => {}
        NodeKind::Document => {
            for &c in doc.children(id) {
                serialize_node_with_shadow(doc, c, out, options);
            }
        }
        NodeKind::Doctype {
            name,
            public_id,
            system_id,
            ..
        } => {
            out.push_str("<!DOCTYPE ");
            out.push_str(name);
            if let Some(p) = public_id {
                let _ = write!(out, " PUBLIC \"{}\"", p);
                if let Some(s) = system_id {
                    let _ = write!(out, " \"{}\"", s);
                }
            } else if let Some(s) = system_id {
                let _ = write!(out, " SYSTEM \"{}\"", s);
            }
            out.push('>');
        }
        NodeKind::Element {
            name,
            prefix,
            attributes,
            ..
        } => {
            if doc.is_document_fragment(id) {
                serialize_children(doc, id, out, options);
                return;
            }
            out.push('<');
            if let Some(prefix) = prefix { out.push_str(prefix); out.push(':'); }
            out.push_str(name);
            for a in attributes {
                out.push(' ');
                if let Some(p) = &a.prefix {
                    out.push_str(p);
                    out.push(':');
                }
                out.push_str(&a.name);
                out.push_str("=\"");
                escape_attr(out, &a.value);
                out.push('"');
            }
            out.push('>');
            if is_void(name) {
                return;
            }
            serialize_children(doc, id, out, options);
            out.push_str("</");
            if let Some(prefix) = prefix { out.push_str(prefix); out.push(':'); }
            out.push_str(name);
            out.push('>');
        }
        NodeKind::Text { data } => escape_text(out, data),
        NodeKind::Cdata { data } if doc.is_xml => {
            out.push_str("<![CDATA[");
            out.push_str(data);
            out.push_str("]]>");
        }
        NodeKind::Cdata { data } => escape_text(out, data),
        NodeKind::Comment { data } => {
            let _ = write!(out, "<!--{}-->", data);
        }
        NodeKind::ProcessingInstruction { target, data } => {
            let _ = write!(out, "<?{} {}>", target, data);
        }
    }
}

fn serialize_children(doc: &Document, id: NodeId, out: &mut String, options: ShadowSerialization<'_>) {
    if let Some(root) = doc.shadow_root(id).filter(|root| {
        (options.serializable && root.options.serializable) || options.roots.contains(&root.node)
    }) {
        let shadow = root.options;
        let mode = if shadow.mode == ShadowMode::Open { "open" } else { "closed" };
        let _ = write!(out, "<template shadowrootmode=\"{mode}\"");
        for (enabled, attribute) in [
            (shadow.delegates_focus, " shadowrootdelegatesfocus=\"\""),
            (shadow.serializable, " shadowrootserializable=\"\""),
            (shadow.manual_slot_assignment, " shadowrootslotassignment=\"manual\""),
            (shadow.clonable, " shadowrootclonable=\"\""),
        ] {
            if enabled {
                out.push_str(attribute);
            }
        }
        out.push('>');
        serialize_children(doc, root.node, out, options);
        out.push_str("</template>");
    }
    let raw = !doc.is_xml && doc.element_name(id).is_some_and(|name| RAW_TEXT_ELEMENTS.contains(&name.to_ascii_lowercase().as_str()));
    for &child in doc.children(doc.child_container(id)) {
        if raw {
            if let NodeKind::Text { data } | NodeKind::Cdata { data } = doc.kind(child) {
                out.push_str(data);
                continue;
            }
        }
        serialize_node_with_shadow(doc, child, out, options);
    }
}

/// Render the tree as an indented debug view (used by `donnatella-dump`).
pub fn debug_tree(doc: &Document) -> String {
    let mut out = String::new();
    for &c in doc.children(DOCUMENT_NODE) {
        debug_node(doc, c, 0, &mut out);
    }
    out
}

fn debug_node(doc: &Document, id: NodeId, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    match doc.kind(id) {
        NodeKind::Transferred => {}
        NodeKind::Document => {
            let _ = writeln!(out, "{indent}#document");
        }
        NodeKind::Doctype {
            name,
            public_id,
            system_id,
            force_quirks,
        } => {
            let _ = writeln!(
                out,
                "{indent}#doctype name={name:?} public={public_id:?} system={system_id:?} force_quirks={force_quirks}"
            );
        }
        NodeKind::Element {
            name,
            namespace,
            attributes,
            ..
        } => {
            let attrs: Vec<String> = attributes
                .iter()
                .map(|a| {
                    if let Some(p) = &a.prefix {
                        format!("{}:{}={:?}", p, a.name, a.value)
                    } else {
                        format!("{}={:?}", a.name, a.value)
                    }
                })
                .collect();
            let ns = match namespace {
                Namespace::Html => "html",
                other => other.as_str(),
            };
            let _ = writeln!(
                out,
                "{indent}<{} ns={}> [{}]",
                name,
                ns,
                attrs.join(" ")
            );
        }
        NodeKind::Text { data } => {
            let one_line: String = data.chars().filter(|c| *c != '\n').collect();
            let trimmed = one_line.trim();
            if !trimmed.is_empty() {
                let shown: String = trimmed.chars().take(80).collect();
                let _ = writeln!(out, "{indent}#text {:?}", shown);
            }
        }
        NodeKind::Cdata { data } => {
            let _ = writeln!(out, "{indent}#cdata-section {data:?}");
        }
        NodeKind::Comment { data } => {
            let _ = writeln!(out, "{indent}#comment {:?}", data);
        }
        NodeKind::ProcessingInstruction { target, data } => {
            let _ = writeln!(out, "{indent}#pi {target:?} {data:?}");
        }
    }
    for &c in doc.children(id) {
        debug_node(doc, c, depth + 1, out);
    }
}
