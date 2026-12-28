//! HTML tree construction (WHATWG HTML Standard §13.2.6), fed by the
//! [`Tokenizer`](crate::tokenizer::Tokenizer).
//!
//! Phase-1 deviations from the full spec, all documented here:
//! * `<template>` contents use an inert, detached DocumentFragment; template
//!   insertion-mode stack handling is still simplified;
//! * script-data escaped states are not modelled (see tokenizer);
//! * HTML4 mode shares the HTML5 soup algorithm but applies HTML4 quirks
//!   rules to the doctype.

pub mod body;
mod formatting;
mod scripted;
pub mod table;

pub use scripted::{ParseProgress, ScriptedParser};

use crate::tokenizer::{Token, Tokenizer};
use donnatella_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode, ShadowMode, ShadowOptions, DOCUMENT_NODE};
use std::collections::BTreeMap;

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
    InTemplate,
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
    "ol", "p", "search", "section", "summary", "ul",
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

const SCOPE_BOUNDARIES: &[&str] = &[
    "applet", "caption", "html", "table", "td", "th", "marquee", "object", "template",
];

#[rustfmt::skip]
const SPECIAL: &[&str] = &[
    "address", "applet", "area", "article", "aside", "base", "basefont", "bgsound", "blockquote",
    "body", "br", "button", "caption", "center", "col", "colgroup", "dd", "details", "dialog",
    "dir", "div", "dl", "dt", "embed", "fieldset", "figcaption", "figure", "footer", "form",
    "frame", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hgroup", "hr",
    "html", "iframe", "img", "input", "keygen", "li", "link", "listing", "main", "marquee", "menu",
    "meta", "nav", "noembed", "noframes", "noscript", "object", "ol", "p", "param", "plaintext",
    "pre", "script", "search", "section", "select", "source", "style", "summary", "table", "tbody",
    "td", "template", "textarea", "tfoot", "th", "thead", "title", "tr", "track", "ul", "wbr", "xmp",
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

/// Classify an HTML5 DOCTYPE using the initial insertion mode's mode rules.
fn html5_doctype_mode(
    name: Option<&str>,
    public_id: Option<&str>,
    system_id: Option<&str>,
    force_quirks: bool,
) -> QuirksMode {
    if force_quirks
        || !name.is_some_and(|name| name.eq_ignore_ascii_case("html"))
        || system_id.is_some_and(|id| {
            id.eq_ignore_ascii_case("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd")
        })
    {
        return QuirksMode::Quirks;
    }

    let Some(public_id) = public_id.map(str::to_ascii_lowercase) else {
        return QuirksMode::NoQuirks;
    };

    const QUIRKS_PUBLIC_PREFIXES: &[&str] = &[
        "+//silmaril//dtd html pro v0r11 19970101//",
        "-//as//dtd html 3.0 aswedit + extensions//",
        "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
        "-//ietf//dtd html 2.0 level 1//",
        "-//ietf//dtd html 2.0 level 2//",
        "-//ietf//dtd html 2.0 strict level 1//",
        "-//ietf//dtd html 2.0 strict level 2//",
        "-//ietf//dtd html 2.0 strict//",
        "-//ietf//dtd html 2.0//",
        "-//ietf//dtd html 2.1e//",
        "-//ietf//dtd html 3.0//",
        "-//ietf//dtd html 3.2 final//",
        "-//ietf//dtd html 3.2//",
        "-//ietf//dtd html 3//",
        "-//ietf//dtd html level 0//",
        "-//ietf//dtd html level 1//",
        "-//ietf//dtd html level 2//",
        "-//ietf//dtd html level 3//",
        "-//ietf//dtd html strict level 0//",
        "-//ietf//dtd html strict level 1//",
        "-//ietf//dtd html strict level 2//",
        "-//ietf//dtd html strict level 3//",
        "-//ietf//dtd html strict//",
        "-//ietf//dtd html//",
        "-//metrius//dtd metrius presentational//",
        "-//microsoft//dtd internet explorer 2.0 html strict//",
        "-//microsoft//dtd internet explorer 2.0 html//",
        "-//microsoft//dtd internet explorer 2.0 tables//",
        "-//microsoft//dtd internet explorer 3.0 html strict//",
        "-//microsoft//dtd internet explorer 3.0 html//",
        "-//microsoft//dtd internet explorer 3.0 tables//",
        "-//netscape comm. corp.//dtd html//",
        "-//netscape comm. corp.//dtd strict html//",
        "-//o'reilly and associates//dtd html 2.0//",
        "-//o'reilly and associates//dtd html extended 1.0//",
        "-//o'reilly and associates//dtd html extended relaxed 1.0//",
        "-//sq//dtd html 2.0 hotmetal + extensions//",
        "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
        "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
        "-//spyglass//dtd html 2.0 extended//",
        "-//sun microsystems corp.//dtd hotjava html//",
        "-//sun microsystems corp.//dtd hotjava strict html//",
        "-//w3c//dtd html 3 1995-03-24//",
        "-//w3c//dtd html 3.2 draft//",
        "-//w3c//dtd html 3.2 final//",
        "-//w3c//dtd html 3.2//",
        "-//w3c//dtd html 3.2s draft//",
        "-//w3c//dtd html 4.0 frameset//",
        "-//w3c//dtd html 4.0 transitional//",
        "-//w3c//dtd html experimental 19960712//",
        "-//w3c//dtd html experimental 970421//",
        "-//w3c//dtd w3 html//",
        "-//w3o//dtd w3 html 3.0//",
        "-//webtechs//dtd mozilla html 2.0//",
        "-//webtechs//dtd mozilla html//",
    ];
    if matches!(
        public_id.as_str(),
        "-//w3o//dtd w3 html strict 3.0//en//" | "-/w3c/dtd html 4.0 transitional/en" | "html"
    ) || QUIRKS_PUBLIC_PREFIXES
        .iter()
        .any(|prefix| public_id.starts_with(prefix))
    {
        return QuirksMode::Quirks;
    }

    if public_id.starts_with("-//w3c//dtd html 4.01 frameset//")
        || public_id.starts_with("-//w3c//dtd html 4.01 transitional//")
    {
        return if system_id.is_none_or(str::is_empty) {
            QuirksMode::Quirks
        } else {
            QuirksMode::LimitedQuirks
        };
    }

    if public_id.starts_with("-//w3c//dtd xhtml 1.0 frameset//")
        || public_id.starts_with("-//w3c//dtd xhtml 1.0 transitional//")
    {
        QuirksMode::LimitedQuirks
    } else {
        QuirksMode::NoQuirks
    }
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
    parse_with_options(input, parser_mode, scripting, parser_mode == ParserMode::Html5)
}

/// Parse a detached HTML document for DOMParser, leaving declarative shadow
/// templates intact and tokenizing noscript with scripting disabled.
pub fn parse_inert_document(input: &str) -> Document {
    parse_with_options(input, ParserMode::Html5, false, false)
}

fn parse_with_options(
    input: &str, parser_mode: ParserMode, scripting: bool, allow_declarative_shadow_roots: bool,
) -> Document {
    // A decoded document can still carry its UTF-8 signature. It is not a
    // character of the HTML input stream.
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut builder = document_builder(input, parser_mode, scripting);
    builder.allow_declarative_shadow_roots = allow_declarative_shadow_roots;
    let was_parsing = builder.doc.begin_selectedcontent_parsing();
    builder.run();
    builder.doc.finish_selectedcontent_parsing(DOCUMENT_NODE, 1, was_parsing);
    builder.doc
}

fn document_builder(input: &str, parser_mode: ParserMode, scripting: bool) -> TreeBuilder {
    let mut doc = Document::new();
    doc.scripting_enabled = scripting;
    doc.legacy_html_compatibility = parser_mode == ParserMode::Html4;
    TreeBuilder {
        doc,
        tok: Tokenizer::new(input),
        stack: Vec::new(),
        afe: Vec::new(),
        mode: InsertionMode::Initial,
        pi_target: None,
        original_mode: InsertionMode::Initial,
        text_tag: String::new(),
        ignore_text_line_feed: false,
        head: None,
        form: None,
        frameset_ok: true,
        foster: false,
        pending_table_text: String::new(),
        template_modes: Vec::new(),
        parser_mode,
        fragment: false,
        context: None,
        allow_declarative_shadow_roots: parser_mode == ParserMode::Html5,
        redirected_templates: BTreeMap::new(),
        select_fragment: false,
        seen_doctype: bool::default(),
    }
}

/// Examine actual HTML head children before a tentative byte decoding is
/// committed. Stop at the first declaration or when the head closes.
pub(crate) fn head_encoding(input: &str, scripting: bool) -> Option<&'static encoding_rs::Encoding> {
    let mut builder = document_builder(input, ParserMode::Html5, scripting);
    loop {
        builder.tok.foreign_content = builder.current_foreign();
        let token = builder.tok.next_token();
        if matches!(token, Token::Eof) {
            return None;
        }
        let before = builder.doc.node_count();
        builder.process(token);
        if let Some(head) = builder.head {
            for node in (before..builder.doc.node_count()).map(|index| index as NodeId) {
                if !builder.doc.is_html_element(node, "meta") {
                    continue;
                }
                let direct_or_noscript = builder.doc.parent(node).is_some_and(|parent| {
                    parent == head || (builder.doc.is_html_element(parent, "noscript")
                        && builder.doc.parent(parent) == Some(head))
                });
                if !direct_or_noscript {
                    continue;
                }
                let attribute = |name| builder.doc.get_attribute(node, name).map(str::as_bytes);
                let pragma = attribute("http-equiv").is_some_and(|value| value.eq_ignore_ascii_case(b"content-type"));
                if let Some(encoding) = crate::encoding::encoding_from_meta(attribute("charset"), attribute("content"), pragma) {
                    return Some(encoding);
                }
            }
            if !builder.stack.contains(&head) {
                return None;
            }
        }
    }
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
    parse_fragment(doc, parent, context_name, input, false)
}

/// Parse an explicitly opted-in HTML fragment, as used by setHTMLUnsafe.
pub fn parse_fragment_with_shadow_roots(
    doc: &mut Document,
    parent: NodeId,
    context_name: &str,
    input: &str,
) -> Vec<NodeId> {
    parse_fragment(doc, parent, context_name, input, true)
}

fn parse_fragment(
    doc: &mut Document,
    parent: NodeId,
    context_name: &str,
    input: &str,
    allow_declarative_shadow_roots: bool,
) -> Vec<NodeId> {
    let was_parsing = doc.begin_selectedcontent_parsing();
    let first_parsed_node = doc.node_count();
    let context = doc.create_element(context_name, Namespace::Html);
    // What is parsed goes under a root of its own, as the specification has it,
    // so that no end tag can close its way out into the document.
    let root = doc.create_element("html", Namespace::Html);
    let in_template = context_name == "template";
    let document_nodes = doc.children(DOCUMENT_NODE).len();
    let form = std::iter::successors(Some(parent), |&node| doc.parent(node))
        .find(|&node| doc.is_html_element(node, "form"));
    let taken = std::mem::replace(doc, Document::new());
    let mut b = TreeBuilder {
        doc: taken,
        tok: Tokenizer::new(input),
        stack: vec![root, context],
        context: Some(context),
        afe: Vec::new(),
        pi_target: None,
        // the mode the context element would leave the parser in
        mode: match context_name {
            "template" => InsertionMode::InTemplate,
            "table" => InsertionMode::InTable,
            "tbody" | "thead" | "tfoot" => InsertionMode::InTableBody,
            "tr" => InsertionMode::InRow,
            "colgroup" => InsertionMode::InColumnGroup,
            _ => InsertionMode::InBody,
        },
        original_mode: InsertionMode::InBody,
        text_tag: String::new(),
        ignore_text_line_feed: false,
        head: None,
        form,
        frameset_ok: false,
        foster: false,
        pending_table_text: String::new(),
        template_modes: if in_template { vec![InsertionMode::InTemplate] } else { Vec::new() },
        parser_mode: ParserMode::Html5,
        fragment: true,
        allow_declarative_shadow_roots,
        redirected_templates: BTreeMap::from([(context, root)]),
        select_fragment: context_name == "select",
        seen_doctype: true,
    };
    b.run();
    let mut doc2 = b.doc;
    let mut nodes = doc2.remove_children(context);
    nodes.extend(doc2.remove_children(root));
    // a comment after `</html>` would otherwise stay in the document
    for node in doc2.children(DOCUMENT_NODE).split_at(document_nodes).1.to_vec() {
        doc2.detach(node);
    }
    *doc = doc2;
    for &n in &nodes {
        doc.append_child(parent, n);
    }
    doc.finish_selectedcontent_parsing(parent, first_parsed_node, was_parsing);
    nodes
}

pub struct TreeBuilder {
    pub doc: Document,
    pub tok: Tokenizer,
    pub stack: Vec<NodeId>,
    pub afe: Vec<AfeEntry>,
    pub mode: InsertionMode,
    /// Target of the processing instruction passed on as a comment token.
    pi_target: Option<String>,
    pub original_mode: InsertionMode,
    pub text_tag: String,
    ignore_text_line_feed: bool,
    pub head: Option<NodeId>,
    pub form: Option<NodeId>,
    pub frameset_ok: bool,
    pub foster: bool,
    pub pending_table_text: String,
    /// Current insertion mode for each open HTML template.
    pub template_modes: Vec<InsertionMode>,
    pub parser_mode: ParserMode,
    fragment: bool,
    /// The element a fragment is parsed for, which is not part of the result.
    pub(super) context: Option<NodeId>,
    allow_declarative_shadow_roots: bool,
    redirected_templates: BTreeMap<NodeId, NodeId>,
    select_fragment: bool,
    pub seen_doctype: bool,
}

impl TreeBuilder {
    fn run(&mut self) {
        loop {
            self.tok.foreign_content = self.current_foreign();
            let tok = self.tok.next_token();
            if matches!(tok, Token::Eof) {
                self.finish();
                break;
            }
            self.process(tok);
        }
    }

    fn finish(&mut self) {
        if self.mode == InsertionMode::InTableText {
            self.in_table_text(Token::Eof);
        }
        while self.stack.iter().skip(1 + usize::from(self.fragment)).any(|&node| self.doc.is_html_element(node, "template")) {
            self.end_template();
        }
        if matches!(self.mode, InsertionMode::Initial | InsertionMode::BeforeHtml
            | InsertionMode::BeforeHead | InsertionMode::InHead | InsertionMode::AfterHead)
        {
            self.process(Token::Eof);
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
        self.in_category(id, SPECIAL)
    }

    fn is_scope_boundary(&self, id: NodeId) -> bool {
        self.in_category(id, SCOPE_BOUNDARIES)
    }

    fn in_category(&self, id: NodeId, html_names: &[&str]) -> bool {
        let name = self.doc.element_name(id).unwrap_or("");
        match self.doc.element_namespace(id) {
            Some(Namespace::Html) => html_names.contains(&name),
            Some(Namespace::MathMl) => {
                matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml")
            }
            Some(Namespace::Svg) => matches!(name, "foreignObject" | "desc" | "title"),
            _ => false,
        }
    }

    fn node_in_scope(&self, node: NodeId) -> bool {
        self.stack
            .iter()
            .rev()
            .take_while(|&&id| id == node || !self.is_scope_boundary(id))
            .any(|&id| id == node)
    }

    /// "has an element in scope" per the spec's default scope.
    pub fn in_scope(&self, targets: &[&str]) -> bool {
        self.in_scope_with_boundaries(&self.stack, targets, &[])
    }

    /// Button scope adds a button boundary when the button is not the target.
    pub fn in_button_scope(&self, target: &str) -> bool {
        // The fragment context directs insertion but is not an open real
        // paragraph or button that the fragment can close.
        let stack = self.stack.get(2 * usize::from(self.fragment)..).unwrap_or(&[]);
        self.in_scope_with_boundaries(stack, &[target], &["button"])
    }

    /// List item scope stops at an enclosing ordered or unordered list.
    pub fn in_list_item_scope(&self, target: &str) -> bool {
        self.in_scope_with_boundaries(&self.stack, &[target], &["ol", "ul"])
    }

    fn in_scope_with_boundaries(&self, stack: &[NodeId], targets: &[&str], extra_boundaries: &[&str]) -> bool {
        for &id in stack.iter().rev() {
            if self.is_html_element(id) {
                let name = self.doc.element_name(id).unwrap_or("");
                if targets.contains(&name) {
                    return true;
                }
                if extra_boundaries.contains(&name) {
                    return false;
                }
            }
            if self.is_scope_boundary(id) {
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
                "select" if self.parser_mode == ParserMode::Html4 => {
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
                "template" if html => {
                    self.mode = self.template_modes.last().copied().unwrap_or(InsertionMode::InTemplate);
                    return;
                }
                "head" if html && self.head == Some(id) => {
                    self.mode = InsertionMode::InHead;
                    return;
                }
                "body" if html => {
                    self.mode = InsertionMode::InBody;
                    return;
                }
                // a fragment has no head still to come
                "html" if !self.fragment => {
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

    fn insertion_location(&self) -> (NodeId, Option<NodeId>) {
        self.insertion_location_for(self.current_node().unwrap_or(DOCUMENT_NODE))
    }

    fn insertion_location_for(&self, parent: NodeId) -> (NodeId, Option<NodeId>) {
        if self.foster && ["table", "tbody", "tfoot", "thead", "tr"].iter()
            .any(|name| self.doc.is_html_element(parent, name))
        {
            let boundary = self.stack.iter().rposition(|&node| {
                self.doc.is_html_element(node, "table") || self.doc.is_html_element(node, "template")
            });
            if let Some(index) = boundary {
                let node = self.stack[index];
                if self.doc.is_html_element(node, "template") {
                    return (self.insertion_target(node), None);
                }
                if let Some(parent) = self.doc.parent(node) {
                    return (self.insertion_target(parent), Some(node));
                }
                let parent = index.checked_sub(1).map_or(node, |index| self.stack[index]);
                return (self.insertion_target(parent), None);
            }
            let root = self.stack.first().copied().unwrap_or(DOCUMENT_NODE);
            return (self.insertion_target(root), None);
        }
        (self.insertion_target(parent), None)
    }

    fn insertion_target(&self, node: NodeId) -> NodeId {
        self.redirected_templates.get(&node).copied().unwrap_or_else(|| self.doc.child_container(node))
    }

    pub fn insert_node(&mut self, id: NodeId) {
        let (parent, before) = self.insertion_location();
        let form = self.form.filter(|_| !self.fragment && self.template_modes.is_empty());
        self.doc.insert_before_with_form(parent, id, before, form);
    }

    pub fn insert_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let (parent, before) = self.insertion_location();
        let previous = if let Some(reference) = before {
            self.doc.children(parent).iter().position(|&child| child == reference)
                .and_then(|index| index.checked_sub(1))
                .map(|index| self.doc.children(parent)[index])
        } else {
            self.doc.last_child(parent)
        };
        if let Some(previous) = previous {
            if let NodeKind::Text { data } = &mut self.doc.node_mut(previous).kind {
                data.push_str(s);
                return;
            }
        }
        let text = self.doc.create_text(s);
        self.doc.insert_before(parent, text, before);
    }

    pub fn insert_comment(&mut self, data: &str) {
        let c = self.comment_node(data);
        self.insert_node(c);
    }

    pub fn insert_comment_at_document(&mut self, data: &str) {
        let c = self.comment_node(data);
        self.doc.append_child(DOCUMENT_NODE, c);
    }

    pub fn make_element(&mut self, name: &str, ns: Namespace, attrs: &[(String, String)]) -> NodeId {
        let script = name == "script" && matches!(ns, Namespace::Html | Namespace::Svg);
        let id = self.doc.create_element(name, ns);
        if script {
            self.doc.clear_script_force_async(id);
            if self.fragment || !self.doc.scripting_enabled {
                self.doc.mark_script_started(id);
            }
        }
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
            let new = self.doc.clone_node(self.afe[j].node, false);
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
            ParserMode::Html5 => html5_doctype_mode(
                name.as_deref(),
                public_id.as_deref(),
                system_id.as_deref(),
                force_quirks,
            ),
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

    /// A comment node, or the processing instruction being inserted as one.
    pub(crate) fn comment_node(&mut self, data: &str) -> NodeId {
        match self.pi_target.take() {
            Some(target) => self.doc.create_processing_instruction(&target, data),
            None => self.doc.create_comment(data),
        }
    }

    pub fn process(&mut self, tok: Token) {
        // every insertion mode treats a processing instruction as a comment
        if let Token::ProcessingInstruction { target, data } = tok {
            self.pi_target = Some(target);
            self.process(Token::Comment(data));
            self.pi_target = None;
            return;
        }
        let svg_integration_point = self.current_node().is_some_and(|node| {
            self.doc.element_namespace(node) == Some(&Namespace::Svg)
                && matches!(self.doc.element_name(node), Some("foreignObject" | "desc" | "title"))
        });
        let html_token_at_integration_point = svg_integration_point
            && matches!(&tok, Token::StartTag { .. } | Token::Character(_));
        if self.mode != InsertionMode::Text && self.current_foreign() && !html_token_at_integration_point {
            if self.process_foreign(&tok) {
                return;
            }
        }
        if matches!(self.mode, InsertionMode::InHead | InsertionMode::InTemplate
            | InsertionMode::InBody | InsertionMode::InTable | InsertionMode::InCaption
            | InsertionMode::InColumnGroup | InsertionMode::InTableBody | InsertionMode::InRow
            | InsertionMode::InCell | InsertionMode::InSelect | InsertionMode::InSelectInTable)
        {
            match &tok {
                Token::StartTag { name, attributes, .. } if name == "template" => {
                    self.start_template(attributes);
                    return;
                }
                Token::EndTag { name } if name == "template" => {
                    self.end_template();
                    return;
                }
                _ => {}
            }
        }
        match self.mode {
            InsertionMode::Initial => self.initial(tok),
            InsertionMode::BeforeHtml => self.before_html(tok),
            InsertionMode::BeforeHead => self.before_head(tok),
            InsertionMode::InHead => self.in_head(tok),
            InsertionMode::InHeadNoscript => self.in_head_noscript(tok),
            InsertionMode::InTemplate => self.in_template(tok),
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

    fn start_template(&mut self, attributes: &[(String, String)]) {
        let node = self.make_element("template", Namespace::Html, attributes);
        if let Some(root) = self.attach_declarative_shadow(node) {
            self.redirected_templates.insert(node, root);
        } else {
            self.insert_node(node);
        }
        self.stack.push(node);
        self.afe.push(AfeEntry { node, marker: true });
        self.template_modes.push(InsertionMode::InTemplate);
        self.frameset_ok = false;
        self.mode = InsertionMode::InTemplate;
    }

    fn attach_declarative_shadow(&mut self, template: NodeId) -> Option<NodeId> {
        let host = self.current_node()?;
        if !self.allow_declarative_shadow_roots || self.stack.first() == Some(&host) || self.context == Some(host) {
            return None;
        }
        let mode = self.doc.get_attribute(template, "shadowrootmode")?;
        let mode = if mode.eq_ignore_ascii_case("open") {
            ShadowMode::Open
        } else if mode.eq_ignore_ascii_case("closed") {
            ShadowMode::Closed
        } else {
            return None;
        };
        self.doc.attach_shadow(host, ShadowOptions {
            mode,
            delegates_focus: self.doc.has_attribute(template, "shadowrootdelegatesfocus"),
            clonable: self.doc.has_attribute(template, "shadowrootclonable"),
            serializable: self.doc.has_attribute(template, "shadowrootserializable"),
            manual_slot_assignment: self.doc.get_attribute(template, "shadowrootslotassignment")
                .is_some_and(|value| value.eq_ignore_ascii_case("manual")),
        }, true)
    }

    fn end_template(&mut self) {
        let Some(index) = self.stack.iter().rposition(|&node| self.doc.is_html_element(node, "template")) else {
            return;
        };
        if self.context == Some(self.stack[index]) {
            // Fragment parsing uses a synthetic template as its context.
            return;
        }
        let template = self.stack[index];
        self.redirected_templates.remove(&template);
        self.stack.truncate(index);
        if let Some(marker) = self.afe.iter().rposition(|entry| entry.marker && entry.node == template) {
            self.afe.truncate(marker);
        }
        self.template_modes.pop();
        self.reset_insertion_mode();
    }

    fn in_template(&mut self, tok: Token) {
        let mode = match &tok {
            Token::Character(_) | Token::Comment(_) | Token::ProcessingInstruction { .. } | Token::Doctype { .. } => {
                return self.in_body(tok);
            }
            Token::StartTag { name, .. } => match name.as_str() {
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
                | "title" => return self.in_head(tok),
                "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => InsertionMode::InTable,
                "col" => InsertionMode::InColumnGroup,
                "tr" => InsertionMode::InTableBody,
                "td" | "th" => InsertionMode::InRow,
                _ => InsertionMode::InBody,
            },
            Token::EndTag { .. } | Token::Eof => return,
        };
        if let Some(template_mode) = self.template_modes.last_mut() {
            *template_mode = mode;
        }
        self.mode = mode;
        self.process(tok);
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
            // `process` passes these on as comment tokens
            Token::ProcessingInstruction { .. } => true,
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
        if !self.template_modes.is_empty() {
            return;
        }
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
                self.frameset_ok = false;
                self.mode = InsertionMode::InBody;
                return;
            }
            Token::StartTag { name, attributes, .. } if name == "frameset" => {
                let attrs = attributes.clone();
                self.insert_element("frameset", &attrs);
                self.mode = InsertionMode::InFrameset;
                return;
            }
            Token::StartTag { name, attributes, .. } if name == "template" => {
                if let Some(head) = self.head {
                    let position = self.stack.len();
                    self.stack.push(head);
                    self.start_template(attributes);
                    self.stack.remove(position);
                }
                return;
            }
            Token::EndTag { name } if name == "template" => return,
            Token::StartTag { name, .. } if name == "head" => return,
            _ => {}
        }
        self.insert_element("body", &[]);
        self.frameset_ok = true;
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
        let ignore_line_feed = std::mem::take(&mut self.ignore_text_line_feed);
        match tok {
            Token::Character(s) => {
                let text = if ignore_line_feed { s.strip_prefix('\n').unwrap_or(&s) } else { &s };
                self.insert_text(text);
            }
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
