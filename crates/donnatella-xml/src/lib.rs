//! # donnatella-xml
//!
//! A small, strict XML 1.0 parser used for XHTML documents. It resolves
//! namespace prefixes against in-scope `xmlns` declarations, expands the
//! five predefined entities plus numeric character references plus simple
//! internal general entities declared in the doctype's internal subset, and
//! supports CDATA sections, comments and processing instructions.
//!
//! On malformed input it returns [`XmlError`] with a line/column position.
//!
//! ```
//! let doc = donnatella_xml::parse(r#"<?xml version="1.0"?>
//!   <html xmlns="http://www.w3.org/1999/xhtml"><body><p>ok</p></body></html>"#).unwrap();
//! let p = doc.get_elements_by_tag_name("p")[0];
//! assert_eq!(doc.text_content(p), "ok");
//! ```

use donnatella_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode, DOCUMENT_NODE};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlError {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "XML error at {}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for XmlError {}

type Result<T> = std::result::Result<T, XmlError>;

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";
const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";

fn ns_from_uri(uri: &str) -> Namespace {
    match uri {
        XHTML_NS => Namespace::Html,
        "http://www.w3.org/1998/Math/MathML" => Namespace::MathMl,
        "http://www.w3.org/2000/svg" => Namespace::Svg,
        XML_NS => Namespace::Xml,
        XMLNS_NS => Namespace::Xmlns,
        "http://www.w3.org/1999/xlink" => Namespace::Xlink,
        other => Namespace::Other(other.to_string()),
    }
}

struct Parser<'a> {
    input: Vec<char>,
    pos: usize,
    doc: Document,
    stack: Vec<NodeId>,
    /// prefix -> namespace URI, innermost scope last
    ns_scopes: Vec<Vec<(String, String)>>,
    entities: HashMap<String, String>,
    _marker: std::marker::PhantomData<&'a ()>,
}

/// Parse an XML (e.g. XHTML) document into a [`Document`].
pub fn parse(input: &str) -> Result<Document> {
    let mut p = Parser {
        input: input.chars().collect(),
        pos: 0,
        doc: { let mut doc = Document::new(); doc.is_xml = true; doc },
        stack: Vec::new(),
        ns_scopes: Vec::new(),
        entities: HashMap::new(),
        _marker: std::marker::PhantomData,
    };
    let was_parsing = p.doc.begin_selectedcontent_parsing();
    p.run()?;
    p.doc.finish_selectedcontent_parsing(donnatella_dom::DOCUMENT_NODE, 1, was_parsing);
    // XHTML documents are standards-mode
    p.doc.quirks_mode = QuirksMode::NoQuirks;
    p.doc.legacy_html_compatibility &= p.doc.document_element()
        .is_some_and(|root| p.doc.is_html_element(root, "html"));
    Ok(p.doc)
}

impl<'a> Parser<'a> {
    fn err<T>(&self, msg: &str) -> Result<T> {
        let mut line = 1;
        let mut col = 1;
        for &c in &self.input[..self.pos.min(self.input.len())] {
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        Err(XmlError {
            message: msg.to_string(),
            line,
            column: col,
        })
    }

    fn peek(&self) -> Option<char> {
        self.input.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn starts_with(&self, s: &str) -> bool {
        let mut i = self.pos;
        for sc in s.chars() {
            match self.input.get(i) {
                Some(&c) if c == sc => i += 1,
                _ => return false,
            }
        }
        true
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, s: &str) -> Result<()> {
        if self.starts_with(s) {
            self.pos += s.chars().count();
            Ok(())
        } else {
            self.err(&format!("expected {:?}", s))
        }
    }

    fn run(&mut self) -> Result<()> {
        // prolog: optional XML declaration, misc, doctype, misc
        self.skip_ws();
        if self.starts_with("<?xml") {
            self.parse_xml_decl()?;
        }
        loop {
            self.skip_ws();
            if self.starts_with("<!--") {
                let c = self.parse_comment()?;
                self.doc.append_child(DOCUMENT_NODE, c);
            } else if self.starts_with("<?") {
                let pi = self.parse_pi()?;
                self.doc.append_child(DOCUMENT_NODE, pi);
            } else if self.starts_with("<!DOCTYPE") || self.starts_with("<!doctype") {
                self.parse_doctype()?;
            } else {
                break;
            }
        }
        self.skip_ws();
        let root = self.parse_element(0)?;
        self.doc.append_child(DOCUMENT_NODE, root);
        self.skip_ws();
        // trailing misc
        while !self.eof() {
            self.skip_ws();
            if self.eof() {
                break;
            }
            if self.starts_with("<!--") {
                let c = self.parse_comment()?;
                self.doc.append_child(DOCUMENT_NODE, c);
            } else if self.starts_with("<?") {
                let pi = self.parse_pi()?;
                self.doc.append_child(DOCUMENT_NODE, pi);
            } else {
                return self.err("unexpected content after root element");
            }
        }
        Ok(())
    }

    fn parse_xml_decl(&mut self) -> Result<()> {
        self.expect("<?xml")?;
        // parse pseudo-attributes until ?>
        loop {
            self.skip_ws();
            if self.starts_with("?>") {
                self.pos += 2;
                return Ok(());
            }
            if self.eof() {
                return self.err("unterminated XML declaration");
            }
            let _name = self.parse_name()?;
            self.skip_ws();
            self.expect("=")?;
            self.skip_ws();
            let _value = self.parse_quoted()?;
        }
    }

    fn parse_doctype(&mut self) -> Result<()> {
        self.pos += "<!DOCTYPE".len();
        let mut root_name = None;
        let mut public = false;
        loop {
            self.skip_ws();
            if self.eof() {
                return self.err("unterminated doctype");
            }
            if self.peek() == Some('>') {
                self.pos += 1;
                return Ok(());
            }
            if self.starts_with("[") {
                self.pos += 1;
                self.parse_internal_subset()?; // consumes ']' and '>'
                return Ok(());
            }
            // skip name / external ids / quoted strings
            let c = self.peek().unwrap();
            if c == '"' || c == '\'' {
                let value = self.parse_quoted()?;
                if public && root_name.as_deref() == Some("html") {
                    match value.as_str() {
                        "-//W3C//DTD XHTML 1.0 Transitional//EN" => {
                            self.doc.set_legacy_xhtml_transitional();
                            self.doc.legacy_html_compatibility = true;
                        }
                        "-//W3C//DTD XHTML 1.0 Frameset//EN" => {
                            self.doc.legacy_html_compatibility = true;
                        }
                        _ => {}
                    }
                }
                public = false;
            } else {
                let name = self.parse_name()?;
                if root_name.is_none() { root_name = Some(name); }
                else { public = name == "PUBLIC"; }
            }
        }
    }

    fn parse_internal_subset(&mut self) -> Result<()> {
        loop {
            self.skip_ws();
            if self.eof() {
                return self.err("unterminated internal subset");
            }
            if self.starts_with("]") {
                self.pos += 1;
                // expect '>'
                self.skip_ws();
                if self.peek() == Some('>') {
                    self.pos += 1;
                    return Ok(());
                }
                return self.err("expected '>' after internal subset");
            }
            if self.starts_with("<!--") {
                self.parse_comment()?;
            } else if self.starts_with("<?") {
                self.parse_pi()?;
            } else if self.starts_with("<!ENTITY") {
                self.parse_entity_decl()?;
            } else if self.starts_with("<!ELEMENT")
                || self.starts_with("<!ATTLIST")
                || self.starts_with("<!NOTATION")
            {
                self.skip_decl()?;
            } else {
                return self.err("unsupported declaration in internal subset");
            }
        }
    }

    fn parse_entity_decl(&mut self) -> Result<()> {
        self.pos += "<!ENTITY".len();
        self.skip_ws();
        if self.peek() == Some('%') {
            self.pos += 1;
            self.skip_ws();
            self.parse_name()?;
            self.skip_ws();
            self.parse_quoted()?;
            self.skip_ws();
            if self.peek() == Some('>') {
                self.pos += 1;
            }
            return Ok(()); // parameter entities unsupported
        }
        let name = self.parse_name()?;
        self.skip_ws();
        if self.peek() == Some('"') || self.peek() == Some('\'') {
            let value = self.parse_quoted()?;
            self.entities.insert(name, value);
        } else {
            // external entity: skip SYSTEM/PUBLIC ids
            self.parse_name()?;
            self.skip_ws();
            if self.peek() == Some('"') || self.peek() == Some('\'') {
                self.parse_quoted()?;
                self.skip_ws();
                if self.peek() == Some('"') || self.peek() == Some('\'') {
                    self.parse_quoted()?;
                }
            }
        }
        self.skip_ws();
        if self.peek() == Some('>') {
            self.pos += 1;
            Ok(())
        } else {
            self.err("expected '>' in entity declaration")
        }
    }

    fn skip_decl(&mut self) -> Result<()> {
        // skip until '>' (good enough for ELEMENT/ATTLIST/NOTATION in phase 1)
        let mut depth = 0;
        while let Some(c) = self.bump() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                '>' if depth <= 0 => return Ok(()),
                _ => {}
            }
        }
        self.err("unterminated declaration")
    }

    fn parse_comment(&mut self) -> Result<NodeId> {
        self.expect("<!--")?;
        let start = self.pos;
        while !self.eof() && !self.starts_with("-->") {
            self.pos += 1;
        }
        if self.eof() {
            return self.err("unterminated comment");
        }
        let data: String = self.input[start..self.pos].iter().collect();
        self.pos += 3;
        Ok(self.doc.create_comment(&data))
    }

    fn parse_pi(&mut self) -> Result<NodeId> {
        self.expect("<?")?;
        let target = self.parse_name()?;
        self.skip_ws();
        let start = self.pos;
        while !self.eof() && !self.starts_with("?>") {
            self.pos += 1;
        }
        if self.eof() {
            return self.err("unterminated processing instruction");
        }
        let data: String = self.input[start..self.pos].iter().collect();
        self.pos += 2;
        Ok(self.doc.create_processing_instruction(&target, data.trim()))
    }

    fn parse_name(&mut self) -> Result<String> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') || (c as u32) > 127 {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return self.err("expected a name");
        }
        Ok(self.input[start..self.pos].iter().collect())
    }

    fn parse_quoted(&mut self) -> Result<String> {
        let q = self.peek().ok_or_else(|| XmlError {
            message: "expected quote".into(),
            line: 0,
            column: 0,
        })?;
        if q != '"' && q != '\'' {
            return self.err("expected quoted string");
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.err("unterminated string"),
                Some(c) if c == q => return Ok(out),
                Some('&') => out.push_str(&self.parse_reference()?),
                Some('\n') | Some('\r') | Some('\t') => out.push(' '), // attr normalization
                Some(c) => out.push(c),
            }
        }
    }

    /// Parse a reference in content or attribute value: predefined, numeric,
    /// or a declared internal entity.
    fn parse_reference(&mut self) -> Result<String> {
        if self.starts_with("#x") || self.starts_with("#X") {
            self.pos += 2;
            let start = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_hexdigit()) {
                self.pos += 1;
            }
            let digits: String = self.input[start..self.pos].iter().collect();
            if digits.is_empty() {
                return self.err("bad hex character reference");
            }
            if self.peek() == Some(';') {
                self.pos += 1;
            }
            let cp = u32::from_str_radix(&digits, 16)
                .map_err(|_| XmlError {
                    message: "bad hex reference".into(),
                    line: 0,
                    column: 0,
                })?;
            return Ok(char::from_u32(cp)
                .filter(|c| !(0xD800..=0xDFFF).contains(&(*c as u32)))
                .map(|c| c.to_string())
                .unwrap_or_else(|| "\u{FFFD}".to_string()));
        }
        if self.peek() == Some('#') {
            self.pos += 1;
            let start = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
            }
            let digits: String = self.input[start..self.pos].iter().collect();
            if digits.is_empty() {
                return self.err("bad character reference");
            }
            if self.peek() == Some(';') {
                self.pos += 1;
            }
            let cp = digits.parse::<u32>().map_err(|_| XmlError {
                message: "bad character reference".into(),
                line: 0,
                column: 0,
            })?;
            return Ok(char::from_u32(cp)
                .filter(|c| !(0xD800..=0xDFFF).contains(&(*c as u32)))
                .map(|c| c.to_string())
                .unwrap_or_else(|| "\u{FFFD}".to_string()));
        }
        let name = self.parse_name()?;
        if self.peek() == Some(';') {
            self.pos += 1;
        } else {
            return self.err("expected ';' after entity reference");
        }
        let v = match name.as_str() {
            "lt" => "<".to_string(),
            "gt" => ">".to_string(),
            "amp" => "&".to_string(),
            "apos" => "'".to_string(),
            "quot" => "\"".to_string(),
            other => match self.entities.get(other) {
                Some(v) => v.clone(),
                None => {
                    return self.err(&format!("undefined entity &{};", other));
                }
            },
        };
        Ok(v)
    }

    fn parse_content_text(&mut self) -> Result<String> {
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Ok(out),
                Some('<') => return Ok(out),
                Some('&') => {
                    self.pos += 1;
                    out.push_str(&self.parse_reference()?);
                }
                Some(c) => {
                    self.pos += 1;
                    out.push(c);
                }
            }
        }
    }

    fn parse_cdata(&mut self) -> Result<String> {
        self.expect("<![CDATA[")?;
        let start = self.pos;
        while !self.eof() && !self.starts_with("]]>") {
            self.pos += 1;
        }
        if self.eof() {
            return self.err("unterminated CDATA section");
        }
        let data: String = self.input[start..self.pos].iter().collect();
        self.pos += 3;
        Ok(data)
    }

    fn resolve_ns(&self, prefix: Option<&str>, is_attr: bool) -> Result<Option<Namespace>> {
        let Some(prefix) = prefix else {
            // default namespace: not used for unprefixed attributes
            if is_attr {
                return Ok(None);
            }
            for scope in self.ns_scopes.iter().rev() {
                for (p, uri) in scope {
                    if p.is_empty() {
                        return Ok(Some(ns_from_uri(uri)));
                    }
                }
            }
            return Ok(None);
        };
        for scope in self.ns_scopes.iter().rev() {
            for (p, uri) in scope {
                if p == prefix {
                    return Ok(Some(ns_from_uri(uri)));
                }
            }
        }
        if prefix == "xml" {
            return Ok(Some(Namespace::Xml));
        }
        if prefix == "xmlns" {
            return Ok(Some(Namespace::Xmlns));
        }
        self.err(&format!("unbound namespace prefix {:?}", prefix))
    }

    fn parse_element(&mut self, depth: usize) -> Result<NodeId> {
        if depth > 256 {
            return self.err("document too deeply nested");
        }
        self.expect("<")?;
        let qname = self.parse_name()?;
        let (prefix, local) = match qname.split_once(':') {
            Some((p, l)) => (Some(p.to_string()), l.to_string()),
            None => (None, qname.clone()),
        };

        let mut raw_attrs: Vec<(Option<String>, String, String)> = Vec::new(); // (prefix, local, value)
        let mut ns_decls: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;

        loop {
            self.skip_ws();
            match self.peek() {
                None => return self.err("unterminated tag"),
                Some('/') => {
                    self.pos += 1;
                    if self.peek() == Some('>') {
                        self.pos += 1;
                        self_closing = true;
                        break;
                    }
                    return self.err("expected '>' after '/'");
                }
                Some('>') => {
                    self.pos += 1;
                    break;
                }
                _ => {}
            }
            let aname = self.parse_name()?;
            self.skip_ws();
            self.expect("=")?;
            self.skip_ws();
            let avalue = self.parse_quoted()?;
            let (aprefix, alocal) = match aname.split_once(':') {
                Some((p, l)) => (Some(p.to_string()), l.to_string()),
                None => (None, aname.clone()),
            };
            if aprefix.as_deref() == Some("xmlns") || aname == "xmlns" {
                let p = if aname == "xmlns" {
                    String::new()
                } else {
                    alocal.clone()
                };
                ns_decls.push((p, avalue.clone()));
            }
            if raw_attrs
                .iter()
                .any(|(p, l, _)| *p == aprefix && *l == alocal)
            {
                return self.err("duplicate attribute");
            }
            raw_attrs.push((aprefix, alocal, avalue));
        }

        // push this element's namespace scope first: its own xmlns declarations
        // apply to the element itself and its attributes
        self.ns_scopes.push(ns_decls);

        let mut attrs: Vec<donnatella_dom::Attribute> = Vec::new();
        for (aprefix, alocal, avalue) in raw_attrs {
            let ans = if aprefix.as_deref() == Some("xmlns") {
                Some(Namespace::Xmlns)
            } else {
                self.resolve_ns(aprefix.as_deref(), true)?
            };
            attrs.push(donnatella_dom::Attribute {
                name: alocal,
                prefix: aprefix,
                namespace: ans,
                value: avalue,
            });
        }

        // element namespace
        let ns = match self.resolve_ns(prefix.as_deref(), false)? {
            Some(ns) => ns,
            None => Namespace::Other(String::new()), // no namespace
        };

        let el = self.doc.create_element_with_prefix(&local, ns.clone(), prefix.clone());
        if let NodeKind::Element {
            attributes,
            self_closing: sc,
            ..
        } = &mut self.doc.node_mut(el).kind
        {
            *attributes = attrs;
            *sc = self_closing;
        }
        if self.doc.is_html_element(el, "details") && self.doc.has_attribute(el, "open") {
            self.doc.queue_details_toggle(el, false, true);
        }

        // (namespace scope was already pushed above, before resolving names)
        if self_closing {
            self.ns_scopes.pop();
            return Ok(el);
        }

        // content
        self.stack.push(el);
        loop {
            if self.eof() {
                return self.err("unterminated element");
            }
            if self.starts_with("</") {
                self.pos += 2;
                let end_name = self.parse_name()?;
                self.skip_ws();
                self.expect(">")?;
                if end_name != qname {
                    return self.err(&format!(
                        "mismatched end tag: expected </{}>, found </{}>",
                        qname, end_name
                    ));
                }
                break;
            }
            if self.starts_with("<!--") {
                let c = self.parse_comment()?;
                let parent = *self.stack.last().unwrap();
                self.doc.append_child(parent, c);
            } else if self.starts_with("<![CDATA[") {
                let data = self.parse_cdata()?;
                let parent = *self.stack.last().unwrap();
                let t = self.doc.create_text(&data);
                self.doc.append_child(parent, t);
            } else if self.starts_with("<?") {
                let pi = self.parse_pi()?;
                let parent = *self.stack.last().unwrap();
                self.doc.append_child(parent, pi);
            } else if self.peek() == Some('<') {
                let child = self.parse_element(depth + 1)?;
                let parent = *self.stack.last().unwrap();
                self.doc.append_child(parent, child);
            } else {
                let text = self.parse_content_text()?;
                if !text.is_empty() {
                    let parent = *self.stack.last().unwrap();
                    let t = self.doc.create_text(&text);
                    self.doc.append_child(parent, t);
                }
            }
        }
        self.stack.pop();
        self.ns_scopes.pop();
        Ok(el)
    }
}
