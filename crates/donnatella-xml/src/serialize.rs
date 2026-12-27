//! XML serialization of a DOM subtree, independent of its document's parser mode.

use std::fmt::Write as _;

use donnatella_dom::{Attribute, Document, Namespace, NodeId, NodeKind};

use crate::XML_NS;

const HTML_VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "menuitem", "meta", "param", "source", "track", "wbr",
];

/// Serialize a document, fragment, or individual node using XML syntax.
///
/// The XMLSerializer API permits ill-formed data already present in the DOM
/// (for example, a comment containing "--"). Namespace declarations are
/// computed from the selected subtree, without relying on omitted ancestors.
pub fn serialize(doc: &Document, node: NodeId) -> String {
    let mut writer = Serializer {
        output: String::new(),
        bindings: vec![("xml".into(), XML_NS.into())],
        next_prefix: 1,
    };
    writer.node(doc, node, "");
    writer.output
}

struct Serializer {
    output: String,
    /// Namespace declarations visible at this point in document order.
    bindings: Vec<(String, String)>,
    next_prefix: usize,
}

impl Serializer {
    fn node(&mut self, doc: &Document, node: NodeId, default: &str) {
        match doc.kind(node) {
            NodeKind::Document => self.children(doc, node, default),
            NodeKind::Element { .. } if doc.is_document_fragment(node) => {
                self.children(doc, node, default)
            }
            NodeKind::Element {
                name,
                namespace,
                prefix,
                attributes,
                ..
            } => {
                self.element(
                    doc,
                    node,
                    name,
                    namespace,
                    prefix.as_deref(),
                    attributes,
                    default,
                );
            }
            NodeKind::Text { data } => escape(&mut self.output, data, false),
            NodeKind::Cdata { data } => {
                let _ = write!(self.output, "<![CDATA[{data}]]>");
            }
            NodeKind::Comment { data } => {
                let _ = write!(self.output, "<!--{data}-->");
            }
            NodeKind::ProcessingInstruction { target, data } => {
                let _ = write!(self.output, "<?{target} {data}?>");
            }
            NodeKind::Doctype {
                name,
                public_id,
                system_id,
                ..
            } => {
                let _ = write!(self.output, "<!DOCTYPE {name}");
                let public = public_id.as_deref().filter(|value| !value.is_empty());
                let system = system_id.as_deref().filter(|value| !value.is_empty());
                if let Some(public) = public {
                    self.output.push_str(" PUBLIC");
                    self.identifier(public);
                } else if system.is_some() {
                    self.output.push_str(" SYSTEM");
                }
                if let Some(system) = system {
                    self.identifier(system);
                }
                self.output.push('>');
            }
            NodeKind::Transferred => {}
        }
    }

    fn children(&mut self, doc: &Document, node: NodeId, default: &str) {
        for &child in doc.children(doc.child_container(node)) {
            self.node(doc, child, default);
        }
    }

    fn identifier(&mut self, value: &str) {
        let quote = if value.contains('"') { '\'' } else { '"' };
        let _ = write!(self.output, " {quote}{value}{quote}");
    }

    fn binding(&self, prefix: &str) -> Option<&str> {
        self.bindings
            .iter()
            .rev()
            .find(|(key, _)| key == prefix)
            .map(|(_, uri)| uri.as_str())
    }

    fn preferred_prefix(&self, preferred: Option<&str>, namespace: &str) -> Option<String> {
        if namespace == XML_NS {
            return Some("xml".into());
        }
        if let Some(prefix) = preferred.filter(|prefix| self.binding(prefix) == Some(namespace)) {
            return Some(prefix.into());
        }
        self.bindings
            .iter()
            .rev()
            .find(|(prefix, uri)| uri == namespace && self.binding(prefix) == Some(namespace))
            .map(|(prefix, _)| prefix.clone())
    }

    fn generate_prefix(&mut self) -> String {
        loop {
            let prefix = format!("ns{}", self.next_prefix);
            self.next_prefix += 1;
            if self.binding(&prefix).is_none() {
                return prefix;
            }
        }
    }

    fn namespace_declaration(&mut self, prefix: Option<&str>, uri: &str) {
        write_attribute(
            &mut self.output,
            prefix.map(|_| "xmlns"),
            prefix.unwrap_or("xmlns"),
            uri,
        );
        if let Some(prefix) = prefix {
            self.bindings.push((prefix.into(), uri.into()));
        }
    }

    fn element(
        &mut self,
        doc: &Document,
        node: NodeId,
        name: &str,
        namespace: &Namespace,
        prefix: Option<&str>,
        attributes: &[Attribute],
        inherited: &str,
    ) {
        let uri = namespace.as_str();
        let scope = self.bindings.len();
        let mut declared_default = None;
        // Read declarations before emitting any attributes, including those
        // preceding a declaration in the attribute list.
        let emit_declaration: Vec<_> = attributes
            .iter()
            .map(|attribute| {
                if attribute.namespace != Some(Namespace::Xmlns) || attribute.value == XML_NS {
                    return false;
                }
                if attribute.prefix.is_none() {
                    declared_default = Some(attribute.value.as_str());
                } else {
                    if self.binding(&attribute.name) == Some(attribute.value.as_str()) {
                        return false;
                    }
                    self.bindings
                        .push((attribute.name.clone(), attribute.value.clone()));
                }
                true
            })
            .collect();

        let mut default = inherited;
        let mut skip_default = uri == inherited;
        let mut declare_default = false;
        let mut declare_prefix = false;
        let qualified_prefix = if uri == XML_NS {
            default = declared_default.unwrap_or(inherited);
            Some("xml".into())
        } else if uri == inherited {
            None
        } else if let Some(existing) = (!uri.is_empty())
            .then(|| self.preferred_prefix(prefix, uri))
            .flatten()
        {
            default = declared_default.unwrap_or(inherited);
            Some(existing)
        } else if let Some(prefix) = prefix {
            default = declared_default.unwrap_or(inherited);
            declare_prefix = true;
            Some(
                if self.bindings[scope..]
                    .iter()
                    .any(|(name, _)| name == prefix)
                {
                    self.generate_prefix()
                } else {
                    prefix.into()
                },
            )
        } else {
            default = uri;
            declare_default = declared_default != Some(uri);
            skip_default = declare_default;
            None
        };
        self.output.push('<');
        write_name(&mut self.output, qualified_prefix.as_deref(), name);
        if declare_default {
            self.namespace_declaration(None, uri);
        }
        if declare_prefix {
            self.namespace_declaration(qualified_prefix.as_deref(), uri);
        }

        for (attribute, emit) in attributes.iter().zip(emit_declaration) {
            self.attribute(attribute, emit, skip_default);
        }

        let empty = doc.children(doc.child_container(node)).is_empty();
        let html = *namespace == Namespace::Html;
        if empty && (!html || HTML_VOID.contains(&name)) {
            if html {
                self.output.push(' ');
            }
            self.output.push_str("/>");
        } else {
            self.output.push('>');
            self.children(doc, node, default);
            self.output.push_str("</");
            write_name(&mut self.output, qualified_prefix.as_deref(), name);
            self.output.push('>');
        }
        self.bindings.truncate(scope);
    }

    fn attribute(&mut self, attribute: &Attribute, emit_declaration: bool, skip_default: bool) {
        let name = &attribute.name;
        let value = &attribute.value;
        let prefix = match attribute.namespace.as_ref() {
            // A null-namespace attribute named "xmlns" cannot be represented
            // as an XML attribute without changing the default namespace.
            None if name == "xmlns" => return,
            None => attribute.prefix.clone(),
            Some(Namespace::Xmlns) => {
                if emit_declaration && !(skip_default && attribute.prefix.is_none()) {
                    write_attribute(&mut self.output, attribute.prefix.as_deref(), name, value);
                }
                return;
            }
            Some(namespace) => {
                let uri = namespace.as_str();
                let preferred = attribute.prefix.as_deref();
                if let Some(prefix) = self.preferred_prefix(preferred, uri) {
                    Some(prefix)
                } else {
                    let prefix = preferred
                        .filter(|prefix| self.binding(prefix).is_none())
                        .map(str::to_owned)
                        .unwrap_or_else(|| self.generate_prefix());
                    self.namespace_declaration(Some(&prefix), uri);
                    Some(prefix)
                }
            }
        };
        write_attribute(&mut self.output, prefix.as_deref(), name, value);
    }
}

fn write_name(output: &mut String, prefix: Option<&str>, name: &str) {
    if let Some(prefix) = prefix {
        output.push_str(prefix);
        output.push(':');
    }
    output.push_str(name);
}

fn write_attribute(output: &mut String, prefix: Option<&str>, name: &str, value: &str) {
    output.push(' ');
    write_name(output, prefix, name);
    output.push_str("=\"");
    escape(output, value, true);
    output.push('"');
}

fn escape(output: &mut String, value: &str, attribute: bool) {
    for character in value.chars() {
        let entity = match character {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' if attribute => "&quot;",
            '\t' if attribute => "&#9;",
            '\n' if attribute => "&#xA;",
            '\r' if attribute => "&#xD;",
            _ => {
                output.push(character);
                continue;
            }
        };
        output.push_str(entity);
    }
}
