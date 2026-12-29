//! # donnatella-xml
//!
//! A small, strict XML 1.0 parser used for XHTML documents. It resolves
//! namespace prefixes against in-scope `xmlns` declarations, expands the
//! five predefined entities plus numeric character references plus simple
//! internal general entities and the named character references for standard
//! XHTML and MathML public doctypes. It supports CDATA sections, comments
//! and processing instructions.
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
use donnatella_html::entities::NAMED;
use std::collections::{HashMap, HashSet};
use std::fmt;

mod serialize;
pub use serialize::serialize;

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

fn xml_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n')
}

fn xml_character(ch: char) -> bool {
    matches!(ch, '\t' | '\r' | '\n' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn xml_name_start(ch: char) -> bool {
    matches!(ch, ':' | '_' | 'A'..='Z' | 'a'..='z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

fn xml_name_char(ch: char) -> bool {
    xml_name_start(ch) || matches!(ch, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// Whether a string matches the XML Name production.
pub fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(xml_name_start) && chars.all(xml_name_char)
}

/// Parse XML processing-instruction pseudo-attributes in source order.
/// Malformed data does not supply any attributes to its consumer.
pub fn parse_pseudo_attributes(mut data: &str) -> Option<Vec<(&str, String)>> {
    let mut attributes = Vec::new();
    let mut names = HashSet::new();
    data = data.trim_start_matches(xml_space);
    while !data.is_empty() {
        if !data.starts_with(xml_name_start) {
            return None;
        }
        let name_end = data.find(|ch| !xml_name_char(ch)).unwrap_or(data.len());
        let name = &data[..name_end];
        let value = data[name_end..].trim_start_matches(xml_space)
            .strip_prefix('=')?.trim_start_matches(xml_space);
        let quote = value.chars().next().filter(|ch| matches!(ch, '\'' | '"'))?;
        let value = &value[quote.len_utf8()..];
        let value_end = value.find(quote)?;
        let decoded = decode_pseudo_attribute(&value[..value_end])?;
        if !names.insert(name) {
            return None;
        }
        attributes.push((name, decoded));
        data = &value[value_end + quote.len_utf8()..];
        if !data.is_empty() && !data.starts_with(xml_space) {
            return None;
        }
        data = data.trim_start_matches(xml_space);
    }
    Some(attributes)
}

fn decode_pseudo_attribute(mut value: &str) -> Option<String> {
    if value.contains('<') || !value.chars().all(xml_character) {
        return None;
    }
    let mut decoded = String::new();
    while let Some((text, reference)) = value.split_once('&') {
        decoded.push_str(text);
        let (name, rest) = reference.split_once(';')?;
        let ch = match name {
            "amp" => '&',
            "apos" => '\'',
            "gt" => '>',
            "lt" => '<',
            "quot" => '"',
            numeric => {
                let (digits, radix) = if let Some(hex) = numeric.strip_prefix("#x") {
                    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        return None;
                    }
                    (hex, 16)
                } else {
                    let decimal = numeric.strip_prefix('#')?;
                    if !decimal.bytes().all(|byte| byte.is_ascii_digit()) {
                        return None;
                    }
                    (decimal, 10)
                };
                char::from_u32(u32::from_str_radix(digits, radix).ok()?).filter(|&ch| xml_character(ch))?
            }
        };
        decoded.push(ch);
        value = rest;
    }
    decoded.push_str(value);
    Some(decoded)
}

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
    // None records a declaration whose external replacement is unavailable.
    entities: HashMap<String, Option<String>>,
    standalone: bool,
    standard_named_entities: bool,
    _marker: std::marker::PhantomData<&'a ()>,
}

/// Parse an XML (e.g. XHTML) document into a [`Document`].
pub fn parse(input: &str) -> Result<Document> {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let input = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut p = Parser {
        input: input.chars().collect(),
        pos: 0,
        doc: { let mut doc = Document::new(); doc.is_xml = true; doc },
        stack: Vec::new(),
        ns_scopes: Vec::new(),
        entities: HashMap::new(),
        standalone: false,
        standard_named_entities: false,
        _marker: std::marker::PhantomData,
    };
    if let Some(position) = p.input.iter().position(|&ch| !xml_character(ch)) {
        p.pos = position;
        return p.err("invalid XML character");
    }
    let was_parsing = p.doc.begin_selectedcontent_parsing();
    p.run()?;
    p.doc.finish_selectedcontent_parsing(donnatella_dom::DOCUMENT_NODE, 1, was_parsing);
    // XHTML documents are standards-mode
    p.doc.quirks_mode = QuirksMode::NoQuirks;
    let root = p.doc.document_element().expect("successful XML parse has a root");
    p.doc.legacy_html_compatibility &= p.doc.is_html_element(root, "html");
    p.doc.content_type = match p.doc.element_namespace(root) {
        Some(Namespace::Html) => Some("application/xhtml+xml"),
        Some(Namespace::Svg) => Some("image/svg+xml"),
        _ => None,
    };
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
        while self.peek().is_some_and(xml_space) {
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
        if self.starts_with("<?xml") && self.input.get(self.pos + 5).is_some_and(|&ch| xml_space(ch)) {
            self.parse_xml_decl()?;
        }
        let mut seen_doctype = false;
        loop {
            self.skip_ws();
            if self.starts_with("<!--") {
                let c = self.parse_comment()?;
                self.doc.append_child(DOCUMENT_NODE, c);
            } else if self.starts_with("<?") {
                let pi = self.parse_pi()?;
                self.doc.append_child(DOCUMENT_NODE, pi);
            } else if self.starts_with("<!DOCTYPE") {
                if seen_doctype {
                    return self.err("duplicate doctype");
                }
                self.parse_doctype()?;
                seen_doctype = true;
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
            let name = self.parse_name()?;
            self.skip_ws();
            self.expect("=")?;
            self.skip_ws();
            let value = self.parse_quoted()?;
            if name == "standalone" {
                self.standalone = value == "yes";
            }
        }
    }

    fn parse_doctype(&mut self) -> Result<()> {
        self.expect("<!DOCTYPE")?;
        self.require_space()?;
        let name = self.parse_name()?;
        let mut public_id = None;
        let mut system_id = None;
        let spaced = self.peek().is_some_and(xml_space);
        self.skip_ws();
        if spaced && self.starts_with("PUBLIC") {
            self.expect("PUBLIC")?;
            self.require_space()?;
            public_id = Some(self.parse_external_identifier()?);
            self.require_space()?;
            system_id = Some(self.parse_external_identifier()?);
        } else if spaced && self.starts_with("SYSTEM") {
            self.expect("SYSTEM")?;
            self.require_space()?;
            system_id = Some(self.parse_external_identifier()?);
        }
        // https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xml-documents
        self.standard_named_entities = !self.standalone && matches!(
            public_id.as_deref(),
            Some(
                "-//W3C//DTD XHTML 1.0 Strict//EN"
                    | "-//W3C//DTD XHTML 1.0 Transitional//EN"
                    | "-//W3C//DTD XHTML 1.0 Frameset//EN"
                    | "-//W3C//DTD XHTML 1.1//EN"
                    | "-//W3C//DTD XHTML Basic 1.0//EN"
                    | "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN"
                    | "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN"
                    | "-//W3C//DTD MathML 2.0//EN"
                    | "-//WAPFORUM//DTD XHTML Mobile 1.0//EN"
                    | "-//WAPFORUM//DTD XHTML Mobile 1.1//EN"
                    | "-//WAPFORUM//DTD XHTML Mobile 1.2//EN"
            )
        );
        self.skip_ws();
        if self.peek() == Some('[') {
            self.pos += 1;
            self.parse_internal_subset()?;
        } else {
            self.expect(">")?;
        }
        if name == "html" {
            match public_id.as_deref() {
                Some("-//W3C//DTD XHTML 1.0 Transitional//EN") => {
                    self.doc.set_legacy_xhtml_transitional();
                    self.doc.legacy_html_compatibility = true;
                }
                Some("-//W3C//DTD XHTML 1.0 Frameset//EN") => self.doc.legacy_html_compatibility = true,
                _ => {}
            }
        }
        let node = self.doc.create_doctype(&name, public_id, system_id, false);
        self.doc.append_child(DOCUMENT_NODE, node);
        Ok(())
    }

    fn require_space(&mut self) -> Result<()> {
        if !self.peek().is_some_and(xml_space) {
            return self.err("expected XML whitespace");
        }
        self.skip_ws();
        Ok(())
    }

    fn parse_external_identifier(&mut self) -> Result<String> {
        let Some(quote @ ('"' | '\'')) = self.bump() else {
            return self.err("expected quoted external identifier");
        };
        let start = self.pos;
        while let Some(ch) = self.bump() {
            if ch == quote {
                return Ok(self.input[start..self.pos - 1].iter().collect());
            }
        }
        self.err("unterminated external identifier")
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
        let value = if self.peek() == Some('"') || self.peek() == Some('\'') {
            Some(self.parse_quoted()?)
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
            None
        };
        self.skip_ws();
        if self.peek() == Some('>') {
            self.pos += 1;
            self.entities.entry(name).or_insert(value);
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
        if !self.peek().is_some_and(xml_name_start) {
            return self.err("expected an XML name");
        }
        self.pos += 1;
        while self.peek().is_some_and(xml_name_char) {
            self.pos += 1;
        }
        Ok(self.input[start..self.pos].iter().collect())
    }

    fn qualified_name(&self, name: &str) -> Result<(Option<String>, String)> {
        match name.split_once(':') {
            Some((prefix, local)) if !prefix.is_empty() && !local.contains(':')
                && local.chars().next().is_some_and(xml_name_start) =>
            {
                Ok((Some(prefix.into()), local.into()))
            }
            Some(_) => self.err("invalid namespace-qualified name"),
            None => Ok((None, name.into())),
        }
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
    /// a declared internal entity, or a standard doctype's character reference.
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
            self.expect(";")?;
            let cp = u32::from_str_radix(&digits, 16)
                .map_err(|_| XmlError {
                    message: "bad hex reference".into(),
                    line: 0,
                    column: 0,
                })?;
            return match char::from_u32(cp).filter(|&ch| xml_character(ch)) {
                Some(ch) => Ok(ch.to_string()),
                None => self.err("invalid XML character reference"),
            };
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
            self.expect(";")?;
            let cp = digits.parse::<u32>().map_err(|_| XmlError {
                message: "bad character reference".into(),
                line: 0,
                column: 0,
            })?;
            return match char::from_u32(cp).filter(|&ch| xml_character(ch)) {
                Some(ch) => Ok(ch.to_string()),
                None => self.err("invalid XML character reference"),
            };
        }
        let mut name = self.parse_name()?;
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
                Some(Some(v)) => v.clone(),
                None if self.standard_named_entities => {
                    name.push(';');
                    if let Ok(index) = NAMED.binary_search_by_key(&name.as_str(), |&(key, _)| key) {
                        return Ok(NAMED[index].1.to_string());
                    }
                    return self.err(&format!("undefined entity &{name}"));
                }
                _ => return self.err(&format!("undefined entity &{name};")),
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
        let (prefix, local) = self.qualified_name(&qname)?;
        if prefix.as_deref() == Some("xmlns") {
            return self.err("the xmlns prefix cannot be used on elements");
        }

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
            let (aprefix, alocal) = self.qualified_name(&aname)?;
            if aprefix.as_deref() == Some("xmlns") || aname == "xmlns" {
                let p = if aname == "xmlns" {
                    String::new()
                } else {
                    alocal.clone()
                };
                if p == "xmlns" || avalue == XMLNS_NS || (p == "xml") != (avalue == XML_NS)
                    || !p.is_empty() && avalue.is_empty()
                {
                    return self.err("invalid XML namespace declaration");
                }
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
        let mut names = HashSet::new();
        for (aprefix, alocal, avalue) in raw_attrs {
            let ans = if aprefix.as_deref() == Some("xmlns") || aprefix.is_none() && alocal == "xmlns" {
                Some(Namespace::Xmlns)
            } else {
                self.resolve_ns(aprefix.as_deref(), true)?
            };
            if !names.insert((ans.clone(), alocal.clone())) {
                return self.err("duplicate expanded attribute name");
            }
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
                let t = self.doc.create_cdata(&data);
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
