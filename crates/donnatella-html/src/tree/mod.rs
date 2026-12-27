//! HTML tree construction (WHATWG HTML Standard §13.2.6), fed by the
//! [`Tokenizer`](crate::tokenizer::Tokenizer).
//!
//! Phase-1 deviations from the full spec, all documented here:
//! * the adoption agency algorithm is approximated: mis-nested formatting
//!   elements are closed naively (pop until match) instead of re-parenting;
//! * `<template>` contents use an inert, detached DocumentFragment; template
//!   insertion-mode stack handling is still simplified;
//! * script-data escaped states are not modelled (see tokenizer);
//! * HTML4 mode shares the HTML5 soup algorithm but applies HTML4 quirks
//!   rules to the doctype.

pub mod body;
pub mod table;

use crate::tokenizer::{Token, Tokenizer};
use donnatella_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode, DOCUMENT_NODE};

/// Which HTML flavour to parse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParserMode {
    Html5,
    Html4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertionMode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InFrameset,
    AfterFrameset,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InSelect,
    InSelectInTable,
    AfterBody,
    AfterAfterBody,
}

#[derive(Clone)]
pub struct AfeEntry {
    pub node: NodeId,
    pub marker: bool,
}

/// Elements that close an open `<p>`.
pub const BLOCK_CLOSES_P: &[&str] = &[
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div",
    "dl", "fieldset", "figcaption", "figure", "footer", "header", "hgroup", "main", "menu", "nav",
    "ol", "p", "section", "summary", "ul",
];

pub const HEAD_ELEMENTS: &[&str] = &["base", "basefont", "bgsound", "link", "meta"];

pub const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "frame", "hr", "img", "input", "keygen", "link", "meta",
    "param", "source", "track", "wbr",
];

pub const FORMATTING: &[&str] = &[
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt",
    "u",
];

const SPECIAL: &[&str] = &[
    "applet", "caption", "html", "table", "td", "th", "marquee", "object", "template",
];

/// Elements that break out of SVG/MathML foreign content.
pub const BREAKOUT: &[&str] = &[
    "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div", "dl", "dt", "em",
    "embed", "h1", "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing", "menu",
    "meta", "nobr", "ol", "p", "pre", "ruby", "s", "small", "span", "strong", "strike", "sub",
    "sup", "table", "tt", "u", "ul", "var",
];

/// SVG tag-name case adjustments (WHATWG table).
const SVG_TAG_ADJUST: &[(&str, &str)] = &[
    ("altglyph", "altGlyph"), ("altglyphdef", "altGlyphDef"), ("altglyphitem", "altGlyphItem"),
    ("animatecolor", "animateColor"), ("animatemotion", "animateMotion"),
    ("animatetransform", "animateTransform"), ("clippath", "clipPath"),
    ("feblend", "feBlend"), ("fecolormatrix", "feColorMatrix"),
    ("fecomponenttransfer", "feComponentTransfer"), ("fecomposite", "feComposite"),
    ("feconvolvematrix", "feConvolveMatrix"), ("fediffuselighting", "feDiffuseLighting"),
    ("fedisplacementmap", "feDisplacementMap"), ("fedistantlight", "feDistantLight"),
    ("fedropshadow", "feDropShadow"), ("feflood", "feFlood"), ("fefunca", "feFuncA"),
    ("fefuncb", "feFuncB"), ("fefuncg", "feFuncG"), ("fefuncr", "feFuncR"),
    ("fegaussianblur", "feGaussianBlur"), ("feimage", "feImage"),
    ("femerge", "feMerge"), ("femergenode", "feMergeNode"), ("femorphology", "feMorphology"),
    ("feoffset", "feOffset"), ("fepointlight", "fePointLight"),
    ("fespecularlighting", "feSpecularLighting"), ("fespotlight", "feSpotLight"),
    ("fetile", "feTile"), ("feturbulence", "feTurbulence"), ("foreignobject", "foreignObject"),
    ("glyphref", "glyphRef"), ("lineargradient", "linearGradient"),
    ("radialgradient", "radialGradient"), ("textpath", "textPath"),
];

pub fn adjust_svg_tag(name: &str) -> String {
    for (from, to) in SVG_TAG_ADJUST {
        if name.eq_ignore_ascii_case(from) {
            return to.to_string();
        }
    }
    name.to_string()
}

pub fn is_ws_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | ' ' | '\r')
}

/// Parse `input` as HTML5.
pub fn parse(input: &str) -> Document {
    parse_with_mode(input, ParserMode::Html5)
}

/// Select HTML4 compatibility only for an explicit HTML 4 public doctype.
pub fn parse_document(input: &str) -> Document {
    parse_document_with_scripting(input, true)
}

/// Select compatibility from the doctype and set the context's scripting flag.
pub fn parse_document_with_scripting(input: &str, scripting: bool) -> Document {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut tokenizer = Tokenizer::new(input);
    let mode = loop {
        match tokenizer.next_token() {
            Token::Comment(_) => {}
            Token::Character(s) if s.chars().all(is_ws_char) => {}
            Token::Doctype {
                name: Some(name),
                public_id: Some(id),
                ..
            } => {
                let id = id.to_ascii_lowercase();
                break if name.eq_ignore_ascii_case("html")
                    && (id.starts_with("-//w3c//dtd html 4.0//")
                        || id.starts_with("-//w3c//dtd html 4.0 transitional//")
                        || id.starts_with("-//w3c//dtd html 4.0 frameset//")
                        || id.starts_with("-//w3c//dtd html 4.01//")
                        || id.starts_with("-//w3c//dtd html 4.01 transitional//")
                        || id.starts_with("-//w3c//dtd html 4.01 frameset//"))
                {
                    ParserMode::Html4
                } else {
                    ParserMode::Html5
                };
            }
            _ => break ParserMode::Html5,
        }
    };
    parse_with_scripting(input, mode, scripting)
}

/// Parse `input` as HTML5 or HTML4 (see [`ParserMode`]).
pub fn parse_with_mode(input: &str, parser_mode: ParserMode) -> Document {
    parse_with_scripting(input, parser_mode, true)
}

/// Parse with the browsing context's scripting flag set before tokenization.
pub fn parse_with_scripting(input: &str, parser_mode: ParserMode, scripting: bool) -> Document {
    // A decoded document can still carry its UTF-8 signature. It is not a
    // character of the HTML input stream.
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut doc = Document::new();
    doc.scripting_enabled = scripting;
    doc.legacy_html_compatibility = parser_mode == ParserMode::Html4;
    let mut b = TreeBuilder {
        doc,
        tok: Tokenizer::new(input),
        stack: Vec::new(),
        afe: Vec::new(),
        mode: InsertionMode::Initial,
        original_mode: InsertionMode::Initial,
        text_tag: String::new(),
        head: None,
        form: None,
        foster: false,
        pending_table_text: String::new(),
        template_modes: Vec::new(),
        parser_mode,
        seen_doctype: bool::default(),
    };
    b.run();
    b.doc
}

/// Parse `input` as an HTML fragment in the context of a `context_name`
/// element, appending the resulting top-level nodes under `parent` in `doc`.
/// Returns the new nodes. Used by `innerHTML` / `document.write`.
pub fn parse_fragment_into(
    doc: &mut Document,
    parent: NodeId,
    context_name: &str,
    input: &str,
) -> Vec<NodeId> {
    let context = doc.create_element(context_name, Namespace::Html);
    let taken = std::mem::replace(doc, Document::new());
    let mut b = TreeBuilder {
        doc: taken,
        tok: Tokenizer::new(input),
        stack: vec![context],
        afe: Vec::new(),
        mode: InsertionMode::InBody,
        original_mode: InsertionMode::InBody,
        text_tag: String::new(),
        head: None,
        form: None,
        foster: false,
        pending_table_text: String::new(),
        template_modes: Vec::new(),
        parser_mode: ParserMode::Html5,
        seen_doctype: true,
    };
    b.run();
    let mut doc2 = b.doc;
    let context_parent = doc2.child_container(context);
    let nodes: Vec<NodeId> = doc2.children(context_parent).to_vec();
    for &n in &nodes {
        doc2.remove_child(context_parent, n);
    }
    *doc = doc2;
    for &n in &nodes {
        doc.append_child(parent, n);
    }
    nodes
}

pub struct TreeBuilder {
    pub doc: Document,
    pub tok: Tokenizer,
    pub stack: Vec<NodeId>,
    pub afe: Vec<AfeEntry>,
    pub mode: InsertionMode,
    pub original_mode: InsertionMode,
    pub text_tag: String,
    pub head: Option<NodeId>,
    pub form: Option<NodeId>,
    pub foster: bool,
    pub pending_table_text: String,
    /// Insertion mode to restore when an open template is closed.
    pub template_modes: Vec<InsertionMode>,
    pub parser_mode: ParserMode,
    pub seen_doctype: bool,
}

impl TreeBuilder {
    fn run(&mut self) {
        loop {
            self.tok.foreign_content = self.current_foreign();
            let tok = self.tok.next_token();
            if matches!(tok, Token::Eof) {
                break;
            }
            self.process(tok);
        }
    }

    // ---- stack helpers ------------------------------------------------------

    pub fn current_node(&self) -> Option<NodeId> {
        self.stack.last().copied()
    }

    pub fn current_foreign(&self) -> bool {
        self.current_node()
            .and_then(|id| self.doc.element_namespace(id))
            .map(|ns| matches!(ns, Namespace::MathMl | Namespace::Svg))
            .unwrap_or(false)
    }

    pub fn is_html_element(&self, id: NodeId) -> bool {
        matches!(self.doc.element_namespace(id), Some(Namespace::Html))
    }

    pub fn is_special(&self, id: NodeId) -> bool {
        if let Some(name) = self.doc.element_name(id) {
            if SPECIAL.contains(&name) {
                return true;
            }
            match self.doc.element_namespace(id) {
                Some(Namespace::MathMl) => {
                    matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml")
                }
                Some(Namespace::Svg) => matches!(name, "foreignObject" | "desc" | "title"),
                _ => false,
            }
        } else {
            false
        }
    }

    /// "has an element in scope" per the spec's default scope.
    pub fn in_scope(&self, targets: &[&str]) -> bool {
        self.in_scope_with_boundaries(targets, &[])
    }

    /// Button scope adds a button boundary when the button is not the target.
    pub fn in_button_scope(&self, target: &str) -> bool {
        self.in_scope_with_boundaries(&[target], &["button"])
    }

    /// List item scope stops at an enclosing ordered or unordered list.
    pub fn in_list_item_scope(&self, target: &str) -> bool {
        self.in_scope_with_boundaries(&[target], &["ol", "ul"])
    }

    fn in_scope_with_boundaries(&self, targets: &[&str], extra_boundaries: &[&str]) -> bool {
        for &id in self.stack.iter().rev() {
            if self.is_html_element(id) {
                let name = self.doc.element_name(id).unwrap_or("");
                if targets.contains(&name) {
                    return true;
                }
                if extra_boundaries.contains(&name) {
                    return false;
                }
            }
            if self.is_special(id) {
                return false;
            }
        }
        false
    }

    pub fn generate_implied_end_tags(&mut self, except: Option<&str>) {
        while let Some(cur) = self.current_node() {
            let name = self.doc.element_name(cur).unwrap_or("");
            if Some(name) == except {
                break;
            }
            if matches!(
                name,
                "dd" | "dt" | "li" | "optgroup" | "option" | "p" | "rb" | "rp" | "rt" | "rtc"
            ) {
                self.stack.pop();
            } else {
                break;
            }
        }
    }

    pub fn close_p(&mut self) {
        if self.in_button_scope("p") {
            self.generate_implied_end_tags(Some("p"));
            self.pop_until("p");
        }
    }

    pub fn pop_until(&mut self, name: &str) {
        while let Some(cur) = self.current_node() {
            let cur_name = self.doc.element_name(cur).unwrap_or("");
            self.stack.pop();
            if cur_name == name {
                break;
            }
        }
    }

    pub fn clear_afe_to_marker(&mut self) {
        while let Some(e) = self.afe.pop() {
            if e.marker {
                break;
            }
        }
    }

    pub fn clear_stack_to_table_context(&mut self) {
        while let Some(cur) = self.current_node() {
            match self.doc.element_name(cur) {
                Some("table") | Some("template") | Some("html") => break,
                _ => {
                    self.stack.pop();
                }
            }
        }
    }

    pub fn clear_stack_to_table_body_context(&mut self) {
        while let Some(cur) = self.current_node() {
            match self.doc.element_name(cur) {
                Some("tbody") | Some("tfoot") | Some("thead") | Some("template") | Some("html") => {
                    break
                }
                _ => {
                    self.stack.pop();
                }
            }
        }
    }

    pub fn clear_stack_to_table_row_context(&mut self) {
        while let Some(cur) = self.current_node() {
            match self.doc.element_name(cur) {
                Some("tr") | Some("template") | Some("html") => break,
                _ => {
                    self.stack.pop();
                }
            }
        }
    }

    pub fn reset_insertion_mode(&mut self) {
        for &id in self.stack.iter().rev() {
            let name = self.doc.element_name(id).unwrap_or("");
            let ns = self.doc.element_namespace(id).cloned();
            let html = ns == Some(Namespace::Html);
            match name {
                "td" | "th" if html => {
                    self.mode = InsertionMode::InCell;
                    return;
                }
                "tr" if html => {
                    self.mode = InsertionMode::InRow;
                    return;
                }
                "tbody" | "tfoot" | "thead" if html => {
                    self.mode = InsertionMode::InTableBody;
                    return;
                }
                "caption" if html => {
                    self.mode = InsertionMode::InCaption;
                    return;
                }
                "colgroup" if html => {
                    self.mode = InsertionMode::InColumnGroup;
                    return;
                }
                "table" if html => {
                    self.mode = InsertionMode::InTable;
                    return;
                }
                "select" => {
                    self.mode = if self
                        .stack
                        .iter()
                        .any(|&i| self.doc.element_name(i) == Some("table") && self.is_html_element(i))
                    {
                        InsertionMode::InSelectInTable
                    } else {
                        InsertionMode::InSelect
                    };
                    return;
                }
                "body" if html => {
                    self.mode = InsertionMode::InBody;
                    return;
                }
                "html" => {
                    self.mode = if self.head.is_some() {
                        InsertionMode::AfterHead
                    } else {
                        InsertionMode::BeforeHead
                    };
                    return;
                }
                _ => {}
            }
        }
        self.mode = InsertionMode::InBody;
    }

    // ---- insertion ------------------------------------------------------------

    pub fn insert_node(&mut self, id: NodeId) {
        if self.foster {
            if let Some(cur) = self.current_node() {
                let name = self.doc.element_name(cur).unwrap_or("");
                if matches!(name, "table" | "tbody" | "tfoot" | "thead" | "tr") {
                    if let Some(&tbl) = self
                        .stack
                        .iter()
                        .rev()
                        .find(|&&i| self.doc.element_name(i) == Some("table"))
                    {
                        let parent = self.doc.parent(tbl).unwrap_or(DOCUMENT_NODE);
                        self.doc.insert_before(parent, id, Some(tbl));
                        return;
                    }
                }
            }
        }
        let parent = self.current_node().unwrap_or(DOCUMENT_NODE);
        self.doc.append_child(parent, id);
    }

    pub fn insert_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if let Some(cur) = self.current_node() {
            let insertion_parent = self.doc.child_container(cur);
            if let Some(last) = self.doc.last_child(insertion_parent) {
                if matches!(self.doc.kind(last), NodeKind::Text { .. }) {
                    if let NodeKind::Text { data } = &mut self.doc.node_mut(last).kind {
                        data.push_str(s);
                        return;
                    }
                }
            }
        }
        let t = self.doc.create_text(s);
        self.insert_node(t);
    }

    pub fn insert_comment(&mut self, data: &str) {
        let c = self.doc.create_comment(data);
        self.insert_node(c);
    }

    pub fn insert_comment_at_document(&mut self, data: &str) {
        let c = self.doc.create_comment(data);
        self.doc.append_child(DOCUMENT_NODE, c);
    }

    pub fn make_element(&mut self, name: &str, ns: Namespace, attrs: &[(String, String)]) -> NodeId {
        let id = self.doc.create_element(name, ns);
        if let NodeKind::Element { attributes, .. } = &mut self.doc.node_mut(id).kind {
            for (n, v) in attrs {
                attributes.push(donnatella_dom::Attribute {
                    name: n.clone(),
                    prefix: None,
                    namespace: None,
                    value: v.clone(),
                });
            }
        }
        if self.doc.is_html_element(id, "details") && self.doc.has_attribute(id, "open") {
            self.doc.queue_details_toggle(id, false, true);
        }
        id
    }

    /// Insert an HTML element and push it on the open-elements stack.
    pub fn insert_element(&mut self, name: &str, attrs: &[(String, String)]) -> NodeId {
        let id = self.make_element(name, Namespace::Html, attrs);
        self.insert_node(id);
        self.stack.push(id);
        id
    }

    /// Insert a void HTML element (never pushed).
    pub fn insert_void(&mut self, name: &str, attrs: &[(String, String)]) -> NodeId {
        let id = self.make_element(name, Namespace::Html, attrs);
        self.insert_node(id);
        id
    }

    pub fn insert_foreign(
        &mut self,
        name: &str,
        ns: Namespace,
        attrs: &[(String, String)],
        self_closing: bool,
    ) -> NodeId {
        let id = self.make_element(name, ns, attrs);
        self.insert_node(id);
        if !self_closing {
            self.stack.push(id);
        }
        id
    }

    pub fn reconstruct_afe(&mut self) {
        if self.afe.is_empty() {
            return;
        }
        let mut i = self.afe.len() - 1;
        loop {
            if self.afe[i].marker || self.stack.contains(&self.afe[i].node) {
                break;
            }
            if i == 0 {
                break;
            }
            i -= 1;
        }
        let start = if self.afe[i].marker || self.stack.contains(&self.afe[i].node) {
            i + 1
        } else {
            i
        };
        for j in start..self.afe.len() {
            let (name, ns, attrs) = match self.doc.kind(self.afe[j].node) {
                NodeKind::Element {
                    name,
                    namespace,
                    attributes,
                    ..
                } => (name.clone(), namespace.clone(), attributes.clone()),
                _ => continue,
            };
            let new = self.make_element(&name, ns, &[]);
            if let NodeKind::Element { attributes, .. } = &mut self.doc.node_mut(new).kind {
                *attributes = attrs;
            }
            self.insert_node(new);
            self.stack.push(new);
            self.afe[j].node = new;
        }
    }

    // ---- quirks ---------------------------------------------------------------

    pub fn apply_doctype(
        &mut self,
        name: &Option<String>,
        public_id: &Option<String>,
        system_id: &Option<String>,
        force_quirks: bool,
    ) {
        self.seen_doctype = true;
        let quirks = match self.parser_mode {
            ParserMode::Html5 => {
                if force_quirks
                    || name
                        .as_deref()
                        .map(|n| !n.eq_ignore_ascii_case("html"))
                        .unwrap_or(true)
                {
                    QuirksMode::Quirks
                } else if let Some(p) = public_id {
                    let p = p.to_ascii_lowercase();
                    const QUIRKS_PREFIXES: &[&str] = &[
                        "+//silmaril//dtd html pro v0r11 19970101//",
                        "-//as//dtd html 3.0 aswedit + extensions//",
                        "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
                        "-//ietf//dtd html 2.0 level 0//",
                        "-//ietf//dtd html 2.0 level 1//",
                        "-//ietf//dtd html 2.0 level 2//",
                        "-//ietf//dtd html 2.0 strict level 0//",
                        "-//ietf//dtd html 2.0 strict level 1//",
                        "-//ietf//dtd html 2.0 strict level 2//",
                        "-//ietf//dtd html 2.0 strict//",
                        "-//ietf//dtd html 2.0//",
                        "-//ietf//dtd html 2 level 0//",
                        "-//ietf//dtd html 2 level 1//",
                        "-//ietf//dtd html 2 level 2//",
                        "-//ietf//dtd html 2 strict level 0//",
                        "-//ietf//dtd html 2 strict level 1//",
                        "-//ietf//dtd html 2 strict level 2//",
                        "-//ietf//dtd html 2 strict//",
                        "-//ietf//dtd html 2//",
                        "-//ietf//dtd html level 0//",
                        "-//ietf//dtd html level 1//",
                        "-//ietf//dtd html level 2//",
                        "-//ietf//dtd html strict level 0//",
                        "-//ietf//dtd html strict level 1//",
                        "-//ietf//dtd html strict level 2//",
                        "-//ietf//dtd html strict//",
                        "-//w3c//dtd html 3 1995-03-24//",
                        "-//w3c//dtd html 3.2 final//",
                        "-//w3c//dtd html 3.2//",
                        "-//w3c//dtd html 3.2s draft//",
                        "-//w3c//dtd html 4.0 frameset//",
                        "-//w3c//dtd html 4.0 transitional//",
                        "-//w3c//dtd html 4.01 frameset//",
                        "-//w3c//dtd html 4.01 transitional//",
                        "-//w3o//dtd w3 html 3.0//",
                        "-/w3c//dtd html 4.0 transitional/en",
                        "-//w3c//dtd html experimental 19960712//",
                        "-//w3c//dtd html experimental 970421//",
                        "-//w3c//dtd w3 html//",
                        "-//w3o//dtd w3 html 3.0//",
                        "-/w3c//dtd html 4.0 transitional/en",
                        "html",
                    ];
                    if QUIRKS_PREFIXES.iter().any(|pre| p.starts_with(pre)) {
                        QuirksMode::Quirks
                    } else if p.starts_with("-//w3c//dtd xhtml 1.0 frameset//")
                        || p.starts_with("-//w3c//dtd xhtml 1.0 transitional//")
                    {
                        QuirksMode::LimitedQuirks
                    } else {
                        QuirksMode::NoQuirks
                    }
                } else if system_id
                    .as_deref()
                    .map(|s| {
                        s.eq_ignore_ascii_case(
                            "http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd",
                        )
                    })
                    .unwrap_or(false)
                {
                    QuirksMode::Quirks
                } else {
                    QuirksMode::NoQuirks
                }
            }
            ParserMode::Html4 => {
                // HTML 4: the strict DTDs give no-quirks; other doctypes are
                // approximated as limited-quirks (transitional), and a missing
                // doctype is full quirks. The HTML 4 strict public ids are
                // "-//W3C//DTD HTML 4.0//EN" and "-//W3C//DTD HTML 4.01//EN"
                // (strictness is in the system id, .../strict.dtd).
                match public_id {
                    None => QuirksMode::Quirks,
                    Some(p) => {
                        let p = p.to_ascii_lowercase();
                        let strict = p.contains("dtd html 4.0//en")
                            || p.contains("dtd html 4.01//en")
                            || system_id
                                .as_deref()
                                .map(|s| s.to_ascii_lowercase().contains("strict"))
                                .unwrap_or(false);
                        if strict {
                            QuirksMode::NoQuirks
                        } else {
                            QuirksMode::LimitedQuirks
                        }
                    }
                }
            }
        };
        self.doc.quirks_mode = quirks;
    }

    // ---- token dispatch ---------------------------------------------------------

    pub fn process(&mut self, tok: Token) {
        if self.mode != InsertionMode::Text && self.current_foreign() {
            if self.process_foreign(&tok) {
                return;
            }
        }
        match self.mode {
            InsertionMode::Initial => self.initial(tok),
            InsertionMode::BeforeHtml => self.before_html(tok),
            InsertionMode::BeforeHead => self.before_head(tok),
            InsertionMode::InHead => self.in_head(tok),
            InsertionMode::InHeadNoscript => self.in_head_noscript(tok),
            InsertionMode::AfterHead => self.after_head(tok),
            InsertionMode::InFrameset => self.in_frameset(tok),
            InsertionMode::AfterFrameset => self.after_frameset(tok),
            InsertionMode::InBody => self.in_body(tok),
            InsertionMode::Text => self.text(tok),
            InsertionMode::InTable => self.in_table(tok),
            InsertionMode::InTableText => self.in_table_text(tok),
            InsertionMode::InCaption => self.in_caption(tok),
            InsertionMode::InColumnGroup => self.in_column_group(tok),
            InsertionMode::InTableBody => self.in_table_body(tok),
            InsertionMode::InRow => self.in_row(tok),
            InsertionMode::InCell => self.in_cell(tok),
            InsertionMode::InSelect => self.in_select(tok),
            InsertionMode::InSelectInTable => self.in_select_in_table(tok),
            InsertionMode::AfterBody => self.after_body(tok),
            InsertionMode::AfterAfterBody => self.after_after_body(tok),
        }
    }

    /// Returns true if the token was consumed by foreign-content rules.
    pub fn process_foreign(&mut self, tok: &Token) -> bool {
        match tok {
            Token::Character(s) => {
                let s = s.clone();
                self.insert_text(&s);
                true
            }
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment(&s);
                true
            }
            Token::StartTag {
                name,
                attributes,
                self_closing,
            } => {
                if BREAKOUT.contains(&name.as_str())
                    || (name == "font"
                        && attributes
                            .iter()
                            .any(|(n, _)| n == "color" || n == "face" || n == "size"))
                {
                    while let Some(cur) = self.current_node() {
                        match self.doc.element_namespace(cur) {
                            Some(Namespace::MathMl) | Some(Namespace::Svg) => {
                                self.stack.pop();
                            }
                            _ => break,
                        }
                    }
                    false // reprocess in the current mode
                } else {
                    let ns = self
                        .current_node()
                        .and_then(|id| self.doc.element_namespace(id).cloned())
                        .unwrap_or(Namespace::Svg);
                    let name = if ns == Namespace::Svg {
                        adjust_svg_tag(name)
                    } else {
                        name.clone()
                    };
                    let attrs = attributes.clone();
                    self.insert_foreign(&name, ns, &attrs, *self_closing);
                    true
                }
            }
            Token::EndTag { name } => {
                let mut matched = false;
                for &id in self.stack.iter().rev() {
                    if self.doc.element_name(id) == Some(name.as_str()) {
                        matched = true;
                        break;
                    }
                    if self.is_html_element(id) {
                        break;
                    }
                }
                if matched {
                    self.pop_until(name);
                }
                true
            }
            Token::Doctype { .. } | Token::Eof => true, // ignore
        }
    }

    fn initial(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => return,
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment_at_document(&s);
                return;
            }
            Token::Doctype {
                name,
                public_id,
                system_id,
                force_quirks,
            } => {
                let dt = self.doc.create_doctype(
                    name.as_deref().unwrap_or(""),
                    public_id.clone(),
                    system_id.clone(),
                    *force_quirks,
                );
                self.doc.append_child(DOCUMENT_NODE, dt);
                self.apply_doctype(name, public_id, system_id, *force_quirks);
                self.mode = InsertionMode::BeforeHtml;
                return;
            }
            _ => {}
        }
        if !self.seen_doctype {
            self.doc.quirks_mode = QuirksMode::Quirks;
            self.seen_doctype = true;
        }
        self.mode = InsertionMode::BeforeHtml;
        self.process(tok);
    }

    fn before_html(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => return,
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment_at_document(&s);
                return;
            }
            Token::Doctype { .. } => return,
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                let id = self.make_element("html", Namespace::Html, &attrs);
                self.doc.append_child(DOCUMENT_NODE, id);
                self.stack.push(id);
                self.mode = InsertionMode::BeforeHead;
                return;
            }
            Token::EndTag { name }
                if matches!(name.as_str(), "head" | "body" | "html" | "br") => {}
            Token::EndTag { .. } => return,
            _ => {}
        }
        let id = self.doc.create_element("html", Namespace::Html);
        self.doc.append_child(DOCUMENT_NODE, id);
        self.stack.push(id);
        self.mode = InsertionMode::BeforeHead;
        self.process(tok);
    }

    fn before_head(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => return,
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment(&s);
                return;
            }
            Token::Doctype { .. } => return,
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                self.merge_attrs_on_html(&attrs);
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "head" => {
                let attrs = attributes.clone();
                let id = self.insert_element("head", &attrs);
                self.head = Some(id);
                self.mode = InsertionMode::InHead;
                return;
            }
            Token::EndTag { name }
                if matches!(name.as_str(), "head" | "body" | "html" | "br") => {}
            Token::EndTag { .. } => return,
            _ => {}
        }
        let id = self.insert_element("head", &[]);
        self.head = Some(id);
        self.mode = InsertionMode::InHead;
        self.process(tok);
    }

    pub fn merge_attrs_on_html(&mut self, attrs: &[(String, String)]) {
        if let Some(&html) = self.stack.first() {
            for (n, v) in attrs {
                if !self.doc.has_attribute(html, n) {
                    self.doc.set_attribute(html, n, v);
                }
            }
        }
    }

    fn in_head(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => {
                let s = s.clone();
                self.insert_text(&s);
                return;
            }
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment(&s);
                return;
            }
            Token::Doctype { .. } => return,
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                self.merge_attrs_on_html(&attrs);
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if HEAD_ELEMENTS.contains(&name.as_str()) => {
                let attrs = attributes.clone();
                self.insert_void(name, &attrs);
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "title" => {
                let attrs = attributes.clone();
                self.generic_rcdata(name, &attrs);
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if matches!(name.as_str(), "style" | "script" | "noframes") => {
                let attrs = attributes.clone();
                let script = name == "script";
                self.generic_rawtext(name, &attrs, script);
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "noscript" => {
                if self.doc.scripting_enabled {
                    let attrs = attributes.clone();
                    self.generic_rawtext(name, &attrs, false);
                } else {
                    let attrs = attributes.clone();
                    self.insert_element(name, &attrs);
                    self.mode = InsertionMode::InHeadNoscript;
                }
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "template" => {
                let attrs = attributes.clone();
                self.template_modes.push(self.mode);
                self.insert_element(name, &attrs);
                self.mode = InsertionMode::InBody;
                return;
            }
            Token::StartTag { name, .. } if name == "head" => return,
            Token::EndTag { name } if name == "head" => {
                self.stack.pop();
                self.mode = InsertionMode::AfterHead;
                return;
            }
            Token::EndTag { name }
                if matches!(name.as_str(), "body" | "html" | "br") =>
            {
                self.stack.pop();
                self.mode = InsertionMode::AfterHead;
                self.process(tok);
                return;
            }
            Token::EndTag { .. } => return,
            _ => {}
        }
        self.stack.pop();
        self.mode = InsertionMode::AfterHead;
        self.process(tok);
    }

    fn in_head_noscript(&mut self, tok: Token) {
        match tok {
            Token::Doctype { .. } => return,
            Token::StartTag { ref name, .. } if name == "html" => return self.in_body(tok),
            Token::Character(ref text) if text.chars().all(is_ws_char) => return self.in_head(tok),
            Token::Comment(_) => return self.in_head(tok),
            Token::StartTag { ref name, .. }
                if matches!(name.as_str(), "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style") =>
            {
                return self.in_head(tok);
            }
            Token::StartTag { ref name, .. } if matches!(name.as_str(), "head" | "noscript") => return,
            Token::EndTag { ref name } if name == "noscript" => {
                self.stack.pop();
                self.mode = InsertionMode::InHead;
                return;
            }
            Token::EndTag { ref name } if name != "br" => return,
            _ => {}
        }
        self.stack.pop();
        self.mode = InsertionMode::InHead;
        self.process(tok);
    }

    pub fn generic_rcdata(&mut self, name: &str, attrs: &[(String, String)]) {
        self.insert_element(name, attrs);
        self.tok.set_rawtext_mode(name, false, true, false);
        self.original_mode = self.mode;
        self.mode = InsertionMode::Text;
        self.text_tag = name.to_string();
    }

    pub fn generic_rawtext(&mut self, name: &str, attrs: &[(String, String)], script: bool) {
        self.insert_element(name, attrs);
        self.tok.set_rawtext_mode(name, script, false, false);
        self.original_mode = self.mode;
        self.mode = InsertionMode::Text;
        self.text_tag = name.to_string();
    }

    fn after_head(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => {
                let s = s.clone();
                self.insert_text(&s);
                return;
            }
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment(&s);
                return;
            }
            Token::Doctype { .. } => return,
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                self.merge_attrs_on_html(&attrs);
                return;
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "body" => {
                let attrs = attributes.clone();
                self.insert_element("body", &attrs);
                self.mode = InsertionMode::InBody;
                return;
            }
            Token::StartTag { name, attributes, .. } if name == "frameset" => {
                let attrs = attributes.clone();
                self.insert_element("frameset", &attrs);
                self.mode = InsertionMode::InFrameset;
                return;
            }
            Token::StartTag { name, .. } if name == "head" => return,
            _ => {}
        }
        self.insert_element("body", &[]);
        self.mode = InsertionMode::InBody;
        self.process(tok);
    }

    fn in_frameset(&mut self, tok: Token) {
        match tok {
            Token::Character(s) if s.chars().all(is_ws_char) => self.insert_text(&s),
            Token::Comment(s) => self.insert_comment(&s),
            Token::StartTag { name, attributes, .. } if name == "frameset" => { self.insert_element("frameset", &attributes); }
            Token::StartTag { name, attributes, .. } if name == "frame" => { self.insert_void("frame", &attributes); }
            Token::StartTag { name, attributes, .. } if name == "noframes" => self.generic_rawtext("noframes", &attributes, false),
            Token::EndTag { name } if name == "frameset" => {
                if self.current_node().and_then(|id| self.doc.element_name(id)) == Some("frameset") {
                    self.stack.pop();
                    if self.current_node().and_then(|id| self.doc.element_name(id)) != Some("frameset") {
                        self.mode = InsertionMode::AfterFrameset;
                    }
                }
            }
            _ => {}
        }
    }

    fn after_frameset(&mut self, tok: Token) {
        match tok {
            Token::Character(s) if s.chars().all(is_ws_char) => self.insert_text(&s),
            Token::Comment(s) => self.insert_comment(&s),
            Token::StartTag { name, attributes, .. } if name == "noframes" => self.generic_rawtext("noframes", &attributes, false),
            _ => {}
        }
    }

    pub fn text(&mut self, tok: Token) {
        match tok {
            Token::Character(s) => self.insert_text(&s),
            Token::EndTag { name } if name == self.text_tag => {
                self.stack.pop();
                self.mode = self.original_mode;
            }
            Token::Eof => {
                self.stack.pop();
                self.mode = self.original_mode;
            }
            _ => {}
        }
    }
}
