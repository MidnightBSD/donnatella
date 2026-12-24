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
