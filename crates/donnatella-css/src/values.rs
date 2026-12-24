//! Component values, declarations and rules produced by the CSS parser.

use crate::tokenizer::Token;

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

/// Render a token run back to CSS text (lossy but stable).
pub fn tokens_to_string(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut prev_needs_space = false;
    for t in tokens {
        let (s, needs_space) = match t {
            Token::WhiteSpace => (" ".to_string(), true),
            Token::Ident(s) => (s.clone(), true),
            Token::Function(s) => (format!("{}(", s), false),
            Token::AtKeyword(s) => (format!("@{}", s), true),
            Token::Hash(s) => (format!("#{}", s), false),
            Token::Str(s) => (format!("\"{}\"", s.replace('"', "\\\"")), true),
            Token::Url(s) => (format!("url({})", s), true),
            Token::Number(n) => (format_number(*n), true),
            Token::Percentage(n) => (format!("{}%", format_number(*n)), true),
            Token::Dimension(n, u) => (format!("{}{}", format_number(*n), u), true),
            Token::Delim(c) => (c.to_string(), matches!(c, ')' | ']' | '}')),
            Token::Cdo => ("<!--".to_string(), true),
            Token::Cdc => ("-->".to_string(), true),
            Token::BadString | Token::BadUrl => ("<?>".to_string(), true),
            Token::Eof => (String::new(), false),
        };
        if prev_needs_space && needs_space && !out.ends_with(' ') && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&s);
        prev_needs_space = needs_space && !matches!(t, Token::Delim('(') | Token::Delim('[') | Token::Function(_));
    }
    out.trim().to_string()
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
    expand_imports_depth(css, base_url, resolve, loader, 0)
}

fn expand_imports_depth(
    css: &str,
    base_url: &str,
    resolve: &dyn Fn(&str, &str) -> String,
    loader: &dyn Fn(&str) -> Option<String>,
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
                        if let Some(text) = loader(&abs) {
                            out.push_str(&expand_imports_depth(&text, &abs, resolve, loader, depth + 1));
                            out.push('\n');
                        }
                        continue;
                    }
                }
            }
        }
        let mut buf = String::new();
        serialize_rule(rule, &mut buf);
        out.push_str(&buf);
    }
    out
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
