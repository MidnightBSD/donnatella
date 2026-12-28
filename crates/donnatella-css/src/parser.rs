//! CSS parser: stylesheets (rules + at-rules) and declaration lists
//! (style attribute / declaration blocks). Follows CSS Syntax 3 §5 with
//! error recovery: bad rules/declarations are skipped, never fatal.

use crate::tokenizer::{Token, Tokenizer};
use crate::values::*;

/// At-rules whose block contains rules rather than declarations.
const RULE_BLOCK_AT: &[&str] = &["media", "supports", "document", "layer", "scope", "container"];
/// At-rules that end with ';' and have no block.
#[allow(dead_code)]
const STATEMENT_AT: &[&str] = &["import", "charset", "namespace"];

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError(pub String);

impl Parser {
    pub fn new(input: &str) -> Self {
        let tokens = Tokenizer::tokenize(input);
        Parser { tokens, pos: 0 }
    }

    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if !matches!(t, Token::Eof) {
            self.pos += 1;
        }
        t
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Token::WhiteSpace) {
            self.pos += 1;
        }
    }

    /// Parse exactly one rule without accepting trailing input.
    pub fn parse_single_rule(&mut self) -> Option<Rule> {
        self.skip_ws();
        let rule = match self.peek().clone() {
            Token::Eof | Token::Cdo | Token::Cdc => None,
            Token::AtKeyword(name) => self.parse_at_rule(&name),
            _ => self.parse_qualified_rule(),
        }?;
        self.skip_ws();
        matches!(self.peek(), Token::Eof).then_some(rule)
    }

    // ---- stylesheet ---------------------------------------------------------

    pub fn parse_stylesheet(&mut self) -> Stylesheet {
        let mut sheet = Stylesheet::default();
        loop {
            self.skip_ws();
            match self.peek().clone() {
                Token::Eof => break,
                Token::Cdo | Token::Cdc => {
                    self.bump();
                }
                Token::AtKeyword(name) => {
                    if let Some(rule) = self.parse_at_rule(&name) {
                        sheet.rules.push(rule);
                    }
                }
                _ => {
                    if let Some(rule) = self.parse_qualified_rule() {
                        sheet.rules.push(rule);
                    }
                }
            }
        }
        sheet
    }

    fn parse_at_rule(&mut self, name: &str) -> Option<Rule> {
        self.bump(); // at-keyword
        let prelude = self.consume_prelude();
        self.skip_ws();
        match self.peek().clone() {
            Token::Delim(';') => {
                self.bump();
                Some(Rule::At(AtRule {
                    name: name.to_string(),
                    prelude,
                    block: AtRuleBlock::None,
                }))
            }
            Token::Delim('{') => {
                self.bump();
                if RULE_BLOCK_AT.contains(&name) {
                    let rules = self.parse_rule_list_until_close();
                    Some(Rule::At(AtRule {
                        name: name.to_string(),
                        prelude,
                        block: AtRuleBlock::Rules(rules),
                    }))
                } else {
                    let decls = self.parse_declaration_list();
                    Some(Rule::At(AtRule {
                        name: name.to_string(),
                        prelude,
                        block: AtRuleBlock::Declarations(decls),
                    }))
                }
            }
            _ => {
                // malformed at-rule: skip to ';' or block
                self.skip_to_semicolon_or_block();
                None
            }
        }
    }

    fn parse_rule_list_until_close(&mut self) -> Vec<Rule> {
        let mut rules = Vec::new();
        loop {
            self.skip_ws();
            match self.peek().clone() {
                Token::Eof => break,
                Token::Delim('}') => {
                    self.bump();
                    break;
                }
                Token::Cdo | Token::Cdc => {
                    self.bump();
                }
                Token::AtKeyword(name) => {
                    if let Some(r) = self.parse_at_rule(&name) {
                        rules.push(r);
                    }
                }
                _ => {
                    if let Some(r) = self.parse_qualified_rule() {
                        rules.push(r);
                    }
                }
            }
        }
        rules
    }

    /// Consume tokens until (not including) ';' or '{' at top level.
    fn consume_prelude(&mut self) -> Vec<ComponentValue> {
        let mut out = Vec::new();
        let mut depth = 0;
        loop {
            match self.peek().clone() {
                Token::Eof => break,
                Token::Delim(';') if depth == 0 => break,
                Token::Delim('{') if depth == 0 => break,
                // a Function token carries its own '(' — its matching ')'
                // arrives later as a plain Delim, so count it as an opener
                Token::Function(_) | Token::Delim('(') | Token::Delim('[') => {
                    depth += 1;
                    out.push(self.bump());
                }
                Token::Delim(')') | Token::Delim(']') => {
                    depth = (depth - 1).max(0);
                    out.push(self.bump());
                }
                _ => out.push(self.bump()),
            }
        }
        // trim trailing whitespace
        while matches!(out.last(), Some(Token::WhiteSpace)) {
            out.pop();
        }
        out
    }

    fn parse_qualified_rule(&mut self) -> Option<Rule> {
        let prelude = self.consume_prelude();
        self.skip_ws();
        if !matches!(self.peek(), Token::Delim('{')) {
            // not a rule (e.g. stray ';'): skip to ';'
            self.skip_to_semicolon_or_block();
            return None;
        }
        self.bump(); // '{'
        let block = self.parse_declaration_list();
        Some(Rule::Qualified(QualifiedRule { prelude, block }))
    }

    fn skip_to_semicolon_or_block(&mut self) {
        let mut depth = 0;
        loop {
            match self.peek().clone() {
                Token::Eof => return,
                Token::Delim('{') => {
                    depth += 1;
                    self.bump();
                }
                Token::Delim('}') => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                    self.bump();
                    if depth == 0 {
                        return;
                    }
                }
                Token::Delim(';') if depth == 0 => {
                    self.bump();
                    return;
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    // ---- declarations ---------------------------------------------------------

    /// Parse a declaration list; consumes the closing '}' if present.
    pub fn parse_declaration_list(&mut self) -> Vec<Declaration> {
        let mut decls = Vec::new();
        loop {
            self.skip_ws();
            match self.peek().clone() {
                Token::Eof => break,
                Token::Delim('}') => {
                    self.bump();
                    break;
                }
                Token::Delim(';') => {
                    self.bump();
                }
                Token::AtKeyword(_) => {
                    // nested at-rule inside a block: skip it
                    self.parse_at_rule_skip();
                }
                Token::Ident(name) => {
                    if let Some(d) = self.parse_declaration(&name) {
                        decls.push(d);
                    }
                }
                _ => {
                    // bad declaration: skip to ';' or '}'
                    self.skip_bad_declaration();
                }
            }
        }
        decls
    }

    #[allow(unused_assignments)]
    fn parse_declaration(&mut self, name: &str) -> Option<Declaration> {
        self.bump(); // ident
        self.skip_ws();
        if !matches!(self.peek(), Token::Delim(':')) {
            self.skip_bad_declaration();
            return None;
        }
        self.bump(); // ':'
        let mut value = Vec::new();
        let mut important = false;
        let mut bang_seen = false;
        loop {
            match self.peek().clone() {
                Token::Eof => break,
                Token::Delim(';') => {
                    self.bump();
                    break;
                }
                Token::Delim('}') => break, // let caller consume
                Token::Delim('!') => {
                    self.bump();
                    bang_seen = true;
                }
                Token::Ident(ref i) if bang_seen && i.eq_ignore_ascii_case("important") => {
                    self.bump();
                    important = true;
                    bang_seen = false;
                    // skip trailing ws
                    self.skip_ws();
                    if matches!(self.peek(), Token::Delim(';')) {
                        self.bump();
                    }
                    break;
                }
                _ => {
                    bang_seen = false;
                    value.push(self.bump());
                }
            }
        }
        while matches!(value.last(), Some(Token::WhiteSpace)) {
            value.pop();
        }
        while matches!(value.first(), Some(Token::WhiteSpace)) {
            value.remove(0);
        }
        if value.is_empty() {
            return None;
        }
        Some(Declaration {
            // custom properties are case-sensitive; everything else is not
            name: if name.starts_with("--") {
                name.to_string()
            } else {
                name.to_ascii_lowercase()
            },
            value,
            important,
        })
    }

    fn skip_bad_declaration(&mut self) {
        let mut depth = 0;
        loop {
            match self.peek().clone() {
                Token::Eof => return,
                Token::Delim(';') if depth == 0 => {
                    self.bump();
                    return;
                }
                Token::Delim('}') if depth == 0 => return,
                Token::Function(_) | Token::Delim('{') | Token::Delim('(') | Token::Delim('[') => {
                    depth += 1;
                    self.bump();
                }
                Token::Delim('}') | Token::Delim(')') | Token::Delim(']') => {
                    depth = (depth - 1).max(0);
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn parse_at_rule_skip(&mut self) {
        self.bump(); // at-keyword
        self.skip_to_semicolon_or_block();
    }
}

/// Parse a stylesheet from CSS text.
pub fn parse_stylesheet(input: &str) -> Stylesheet {
    Parser::new(input).parse_stylesheet()
}

/// Parse a style attribute / declaration list (e.g. `color: red; margin: 0`).
pub fn parse_declarations(input: &str) -> Vec<Declaration> {
    let mut p = Parser::new(input);
    p.parse_declaration_list()
}
