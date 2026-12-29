//! Component values, declarations and rules produced by the CSS parser.

use crate::tokenizer::Token;
use std::fmt::Write;
use std::ops::Range;

/// A component value is just a token (plus simple blocks handled by the
/// parser as nested token runs).
pub type ComponentValue = Token;

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub value: Vec<ComponentValue>,
    pub important: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QualifiedRule {
    /// selector prelude, as raw component values (parsed by `selector`)
    pub prelude: Vec<ComponentValue>,
    pub block: Vec<Declaration>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AtRuleBlock {
    Declarations(Vec<Declaration>),
    Rules(Vec<Rule>),
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AtRule {
    pub name: String,
    pub prelude: Vec<ComponentValue>,
    pub block: AtRuleBlock,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    Qualified(QualifiedRule),
    At(AtRule),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
}

impl Stylesheet {
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for r in &self.rules {
            serialize_rule(r, &mut out);
        }
        out
    }
}

pub fn serialize_rule(rule: &Rule, out: &mut String) {
    match rule {
        Rule::Qualified(q) => {
            out.push_str(&tokens_to_string(&q.prelude));
            out.push_str(" { ");
            for d in &q.block {
                serialize_declaration(d, out);
            }
            out.push_str(" }\n");
        }
        Rule::At(a) => {
            out.push('@');
            out.push_str(&a.name);
            if !a.prelude.is_empty() {
                out.push(' ');
                out.push_str(&tokens_to_string(&a.prelude));
            }
            match &a.block {
                AtRuleBlock::Declarations(ds) => {
                    out.push_str(" { ");
                    for d in ds {
                        serialize_declaration(d, out);
                    }
                    out.push_str(" }\n");
                }
                AtRuleBlock::Rules(rs) => {
                    out.push_str(" {\n");
                    for r in rs {
                        serialize_rule(r, out);
                    }
                    out.push_str("}\n");
                }
                AtRuleBlock::None => out.push_str(";\n"),
            }
        }
    }
}

pub fn serialize_declaration(d: &Declaration, out: &mut String) {
    out.push_str(&d.name);
    out.push_str(": ");
    out.push_str(&tokens_to_string(&d.value));
    if d.important {
        out.push_str(" !important");
    }
    out.push_str("; ");
}

pub(crate) fn css_wide(value: &str) -> bool {
    matches!(
        value,
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}

/// Split a flat token run into top-level components. Function arguments
/// (including spaces between gradient stops) belong to the same component.
pub(crate) fn top_level_components(tokens: &[Token]) -> Option<Vec<Range<usize>>> {
    let mut values = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if depth == 0 {
            if matches!(token, Token::WhiteSpace) {
                continue;
            }
            start = index;
        }
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.checked_sub(1)?,
            Token::BadString | Token::BadUrl => return None,
            _ => {}
        }
        if depth == 0 {
            values.push(start..index + 1);
        }
    }
    (depth == 0).then_some(values)
}

/// Render a token run back to CSS text (lossy but stable).
pub fn tokens_to_string(tokens: &[Token]) -> String {
    serialize_tokens(tokens, false, false)
}

/// Serialize URL tokens in their quoted CSSOM form.
pub fn tokens_to_string_with_quoted_urls(tokens: &[Token]) -> String {
    serialize_tokens(tokens, true, false)
}

pub(crate) fn canonical_value(tokens: &[Token]) -> String {
    serialize_tokens(tokens, false, true)
}

fn serialize_tokens(tokens: &[Token], quote_urls: bool, canonical_spaces: bool) -> String {
    let mut out = String::new();
    let mut prev_needs_space = false;
    let mut explicit_space = false;
    for t in tokens {
        if canonical_spaces && *t == Token::WhiteSpace {
            if !out.is_empty() && !explicit_space {
                out.push(' ');
            }
            explicit_space = true;
            prev_needs_space = false;
            continue;
        }
        explicit_space = false;
        let (s, needs_space) = match t {
            Token::WhiteSpace => (" ".to_string(), true),
            Token::Ident(s) => (serialize_ident(s), true),
            Token::Function(s) => (format!("{}(", s), false),
            Token::AtKeyword(s) => (format!("@{}", s), true),
            Token::Hash(s) => (format!("#{}", s), false),
            Token::Str(s) => (serialize_string(s), true),
            Token::Url(s) => {
                let escaped = if quote_urls || s.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '\'' | '(' | ')')) {
                    serialize_string(s)
                } else {
                    s.clone()
                };
                (format!("url({escaped})"), true)
            }
            Token::Number(n) => (format_number(*n), true),
            Token::Percentage(n) => (format!("{}%", format_number(*n)), true),
            Token::Dimension(n, u) => (format!("{}{}", format_number(*n), u), true),
            Token::Delim(c) => (c.to_string(), matches!(c, ')' | ']' | '}')),
            Token::Cdo => ("<!--".to_string(), true),
            Token::Cdc => ("-->".to_string(), true),
            Token::BadString | Token::BadUrl => ("<?>".to_string(), true),
            Token::Eof => (String::new(), false),
        };
        // nothing is needed to keep a closing bracket apart from what it closes
        let closing = matches!(t, Token::Delim(')' | ']'));
        if prev_needs_space && needs_space && !closing && !out.ends_with(' ') && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&s);
        prev_needs_space = needs_space && !matches!(t, Token::Delim('(') | Token::Delim('[') | Token::Function(_));
    }
    out.trim().to_string()
}

fn serialize_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        if c.is_control() {
            write!(out, "\\{:x} ", c as u32).unwrap();
        } else {
            if matches!(c, '"' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out.push('"');
    out
}

pub(crate) fn serialize_ident(value: &str) -> String {
    let mut out = String::new();
    for (index, c) in value.chars().enumerate() {
        if c.is_control() || (c.is_ascii_digit() && (index == 0 || (index == 1 && value.starts_with('-')))) {
            write!(out, "\\{:x} ", c as u32).unwrap();
        } else {
            if !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()) || value == "-" {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

fn format_number(n: f64) -> String {
    if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{}", n)
    }
}

/// Expand `@import url(...)` / `@import "..."` statements in `css` by
/// replacing each with the fetched text (recursively, depth-limited).
/// `resolve` maps a possibly-relative URL to an absolute one; `loader`
/// fetches absolute URL -> CSS text. Failures leave the @import dropped.
/// Expand `@import` rules recursively. `base_url` is the URL of the
/// stylesheet `css` came from; each import is resolved against *that*
/// (resolve(base, url)) and the imported sheet's own URL becomes the base
/// for its nested imports.
pub fn expand_imports(
    css: &str,
    base_url: &str,
    resolve: &dyn Fn(&str, &str) -> String,
    loader: &dyn Fn(&str) -> Option<String>,
) -> String {
    expand_imports_with_context(css, base_url, (), resolve, &|url, ()| {
        loader(url).map(|text| (text, ()))
    })
}

/// Pass each stylesheet's context to its imports, allowing their loader to
/// inherit state such as the importing stylesheet's character encoding.
pub fn expand_imports_with_context<C: Copy>(
    css: &str,
    base_url: &str,
    context: C,
    resolve: &dyn Fn(&str, &str) -> String,
    loader: &dyn Fn(&str, C) -> Option<(String, C)>,
) -> String {
    expand_imports_with_response_url(css, base_url, context, resolve, &|url, context| {
        loader(url, context).map(|(text, context)| (text, context, None))
    })
}

/// Expand imports using the fetched sheet's response URL when it is available.
pub fn expand_imports_with_response_url<C: Copy>(
    css: &str,
    base_url: &str,
    context: C,
    resolve: &dyn Fn(&str, &str) -> String,
    loader: &dyn Fn(&str, C) -> Option<(String, C, Option<String>)>,
) -> String {
    expand_imports_depth(css, base_url, context, resolve, loader, 0)
}

fn expand_imports_depth<C: Copy>(
    css: &str,
    base_url: &str,
    context: C,
    resolve: &dyn Fn(&str, &str) -> String,
    loader: &dyn Fn(&str, C) -> Option<(String, C, Option<String>)>,
    depth: u32,
) -> String {
    if depth > 8 {
        return css.to_string();
    }
    let sheet = crate::parser::parse_stylesheet(css);
    let mut out = String::with_capacity(css.len() + 1024);
    for rule in &sheet.rules {
        if let Rule::At(a) = rule {
            if a.name.eq_ignore_ascii_case("import") {
                if let AtRuleBlock::None = a.block {
                    // find the url in the prelude
                    let url = a.prelude.iter().find_map(|t| match t {
                        Token::Url(u) => Some(u.clone()),
                        Token::Str(s) => Some(s.clone()),
                        _ => None,
                    });
                    if let Some(u) = url {
                        let abs = resolve(base_url, &u);
                        if let Some((text, context, response_url)) = loader(&abs, context) {
                            out.push_str(&expand_imports_depth(
                                &text, response_url.as_deref().unwrap_or(&abs), context,
                                resolve, loader, depth + 1,
                            ));
                            out.push('\n');
                        }
                        continue;
                    }
                }
            }
        }
        let mut buf = String::new();
        let mut rule = rule.clone();
        resolve_style_resource_urls(&mut rule, base_url, resolve);
        serialize_rule(&rule, &mut buf);
        out.push_str(&buf);
    }
    out
}

fn resolve_style_resource_urls(rule: &mut Rule, base_url: &str, resolve: &dyn Fn(&str, &str) -> String) {
    let font_face = matches!(&*rule, Rule::At(rule) if rule.name.eq_ignore_ascii_case("font-face"));
    let declarations = match rule {
        Rule::Qualified(rule) => &mut rule.block,
        Rule::At(rule) => match &mut rule.block {
            AtRuleBlock::Declarations(declarations) => declarations,
            AtRuleBlock::Rules(rules) => {
                for rule in rules {
                    resolve_style_resource_urls(rule, base_url, resolve);
                }
                return;
            }
            AtRuleBlock::None => return,
        },
    };
    for decl in declarations {
        if font_face && decl.name == "src"
            || matches!(decl.name.as_str(), "list-style" | "list-style-image" | "cursor" | "background" | "background-image")
        {
            let cursor = decl.name == "cursor";
            let mut quoted_cursor_url = false;
            for token in &mut decl.value {
                match token {
                    Token::Url(url) if !(cursor || font_face) || !url.is_empty() => {
                        *url = resolve(base_url, url);
                    }
                    Token::Str(url) if quoted_cursor_url => {
                        if !url.is_empty() {
                            *url = resolve(base_url, url);
                        }
                    }
                    Token::WhiteSpace => continue,
                    _ => {}
                }
                quoted_cursor_url = cursor && matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("url"));
            }
        }
    }
}

/// A parsed `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFaceRule {
    /// family name (single family per @font-face block)
    pub family: String,
    /// `src` URLs in the order written (skip `local(...)`)
    pub srcs: Vec<String>,
    pub weight: u16,
    pub italic: bool,
}

/// Collect all `@font-face` rules from a stylesheet (including ones nested
/// in `@media` blocks).
pub fn collect_font_faces(css: &str) -> Vec<FontFaceRule> {
    let sheet = crate::parser::parse_stylesheet(css);
    let mut out = Vec::new();
    collect_font_faces_in(&sheet.rules, &mut out);
    out
}

fn collect_font_faces_in(rules: &[Rule], out: &mut Vec<FontFaceRule>) {
    for rule in rules {
        if let Rule::At(a) = rule {
            if a.name.eq_ignore_ascii_case("font-face") {
                if let AtRuleBlock::Declarations(ds) = &a.block {
                    out.push(font_face_from_decls(ds));
                }
            } else if let AtRuleBlock::Rules(rs) = &a.block {
                collect_font_faces_in(rs, out);
            }
        }
    }
}

fn font_face_from_decls(ds: &[Declaration]) -> FontFaceRule {
    let mut family = String::new();
    let mut srcs = Vec::new();
    let mut weight = 400u16;
    let mut italic = false;
    for d in ds {
        match d.name.to_ascii_lowercase().as_str() {
            "font-family" => {
                family = d
                    .value
                    .iter()
                    .find_map(|t| match t {
                        Token::Ident(s) | Token::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
            }
            "src" => {
                // src: url(a.woff2) format("woff2"), url(b.ttf), local("X")
                for t in &d.value {
                    if let Token::Url(u) = t {
                        srcs.push(u.clone());
                    }
                }
            }
            "font-weight" => {
                let w = d.value.iter().find_map(|t| match t {
                    Token::Number(n) => Some(*n as u16),
                    Token::Ident(s) => match s.to_ascii_lowercase().as_str() {
                        "bold" | "bolder" => Some(700),
                        "lighter" => Some(300),
                        _ => None,
                    },
                    _ => None,
                });
                if let Some(w) = w {
                    weight = w;
                }
            }
            "font-style" => {
                italic = d
                    .value
                    .iter()
                    .any(|t| matches!(t, Token::Ident(s) if matches!(s.to_ascii_lowercase().as_str(), "italic" | "oblique")));
            }
            _ => {}
        }
    }
    FontFaceRule {
        family,
        srcs,
        weight,
        italic,
    }
}
