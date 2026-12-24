//! CSS tokenizer (CSS Syntax Module Level 3, §4), simplified where noted.
//!
//! Produces a flat [`Token`] stream; comments are dropped, whitespace is
//! kept as a token (the parser skips it) so that selector combinators can
//! be detected.

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Ident(String),
    Function(String),
    AtKeyword(String),
    Hash(String),
    Str(String),
    Url(String),
    Number(f64),
    Percentage(f64),
    Dimension(f64, String),
    Delim(char),
    WhiteSpace,
    Cdo,
    Cdc,
    BadString,
    BadUrl,
    Eof,
}

pub struct Tokenizer {
    input: Vec<char>,
    pos: usize,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || (c as u32) >= 0x80
}

fn is_name_char(c: char) -> bool {
    is_name_start(c) || is_digit(c) || c == '-'
}

impl Tokenizer {
    pub fn new(input: &str) -> Self {
        Tokenizer {
            input: input.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.input.get(self.pos).copied()
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.input.get(self.pos + n).copied()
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

    /// Consume an escape sequence at the backslash; returns the char(s).
    fn consume_escape(&mut self) -> char {
        // self.pos is at the char after '\'
        match self.peek() {
            None => '\u{FFFD}',
            Some(c) if is_hex(c) => {
                let mut value: u32 = 0;
                let mut count = 0;
                while count < 6 {
                    match self.peek() {
                        Some(c) if is_hex(c) => {
                            value = value * 16 + c.to_digit(16).unwrap();
                            self.pos += 1;
                            count += 1;
                        }
                        _ => break,
                    }
                }
                // optional single whitespace after the escape
                if matches!(self.peek(), Some(c) if is_ws(c)) {
                    self.pos += 1;
                    if self.peek() == Some('\r') && self.peek_at(1) == Some('\n') {
                        self.pos += 1;
                    }
                }
                if value == 0 || value > 0x10FFFF || (0xD800..=0xDFFF).contains(&value) {
                    '\u{FFFD}'
                } else {
                    char::from_u32(value).unwrap_or('\u{FFFD}')
                }
            }
            Some('\n') => {
                self.pos += 1;
                '\u{FFFD}'
            }
            Some(c) => {
                self.pos += 1;
                c
            }
        }
    }

    /// Consume a name (ident chars + escapes). Position must be at a name
    /// start (or escape).
    fn consume_name(&mut self) -> String {
        let mut out = String::new();
        loop {
            match self.peek() {
                Some('\\') => {
                    self.pos += 1;
                    out.push(self.consume_escape());
                }
                Some(c) if is_name_char(c) => {
                    self.pos += 1;
                    out.push(c);
                }
                _ => break,
            }
        }
        out
    }

    /// Would the input at the current position start an identifier?
    fn would_start_ident(&self) -> bool {
        match self.peek() {
            Some(c) if is_name_start(c) => true,
            Some('-') => match self.peek_at(1) {
                Some(c) if is_name_start(c) => true,
                Some('-') => true,
                Some('\\') => true,
                _ => false,
            },
            Some('\\') => true,
            _ => false,
        }
    }

    fn would_start_number(&self) -> bool {
        match (self.peek(), self.peek_at(1), self.peek_at(2)) {
            (Some(c), _, _) if is_digit(c) => true,
            (Some('+' | '-'), Some(c), _) if is_digit(c) => true,
            (Some('+' | '-'), Some('.'), Some(c)) if is_digit(c) => true,
            (Some('.'), Some(c), _) if is_digit(c) => true,
            _ => false,
        }
    }

    fn consume_number(&mut self) -> (f64, bool) {
        // returns (value, is_integer-ish flag unused) — sign handled by caller
        let mut repr = String::new();
        if matches!(self.peek(), Some('+') | Some('-')) {
            repr.push(self.bump().unwrap());
        }
        while matches!(self.peek(), Some(c) if is_digit(c)) {
            repr.push(self.bump().unwrap());
        }
        if self.peek() == Some('.') && matches!(self.peek_at(1), Some(c) if is_digit(c)) {
            repr.push(self.bump().unwrap());
            while matches!(self.peek(), Some(c) if is_digit(c)) {
                repr.push(self.bump().unwrap());
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some('+') | Some('-')) {
                repr.push(self.bump().unwrap());
            }
            if matches!(self.peek(), Some(c) if is_digit(c)) {
                while matches!(self.peek(), Some(c) if is_digit(c)) {
                    repr.push(self.bump().unwrap());
                }
            } else {
                self.pos = save; // not an exponent
            }
        }
        (repr.parse::<f64>().unwrap_or(0.0), false)
    }

    fn consume_string(&mut self, quote: char) -> Token {
        // position just after the opening quote
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Token::BadString,
                Some(c) if c == quote => {
                    self.pos += 1;
                    return Token::Str(out);
                }
                Some('\n') => return Token::BadString, // unescaped newline
                Some('\\') => {
                    self.pos += 1;
                    if self.peek() == Some('\n') {
                        self.pos += 1; // escaped newline: line continuation
                    } else {
                        out.push(self.consume_escape());
                    }
                }
                Some(c) => {
                    self.pos += 1;
                    out.push(c);
                }
            }
        }
    }

    fn consume_url(&mut self) -> Token {
        // at 'u' of url( — consume ident "url" then '('
        self.pos += 4; // "url("
        loop {
            match self.peek() {
                None => return Token::BadUrl,
                Some(c) if is_ws(c) => {
                    self.pos += 1;
                }
                Some('"') | Some('\'') => {
                    // url("...") — treat as url with quoted content
                    let q = self.bump().unwrap();
                    let mut out = String::new();
                    loop {
                        match self.peek() {
                            None => return Token::BadUrl,
                            Some(c) if c == q => {
                                self.pos += 1;
                                break;
                            }
                            Some('\\') => {
                                self.pos += 1;
                                out.push(self.consume_escape());
                            }
                            Some(c) => {
                                self.pos += 1;
                                out.push(c);
                            }
                        }
                    }
                    self.skip_ws();
                    if self.peek() == Some(')') {
                        self.pos += 1;
                        return Token::Url(out);
                    }
                    return Token::BadUrl;
                }
                Some(')') => {
                    self.pos += 1;
                    return Token::Url(String::new());
                }
                Some(_) => {
                    // unquoted url: consume until ')' allowing escapes
                    let mut out = String::new();
                    loop {
                        match self.peek() {
                            None => return Token::BadUrl,
                            Some(')') => {
                                self.pos += 1;
                                return Token::Url(out);
                            }
                            Some(c) if is_ws(c) => {
                                self.skip_ws();
                                if self.peek() == Some(')') {
                                    self.pos += 1;
                                    return Token::Url(out);
                                }
                                return Token::BadUrl;
                            }
                            Some('"') | Some('\'') | Some('(') => return Token::BadUrl,
                            Some('\\') => {
                                self.pos += 1;
                                out.push(self.consume_escape());
                            }
                            Some(c) => {
                                self.pos += 1;
                                out.push(c);
                            }
                        }
                    }
                }
            }
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if is_ws(c)) {
            self.pos += 1;
        }
    }

    pub fn next_token(&mut self) -> Token {
        // comments are consumed as whitespace
        loop {
            if self.eof() {
                return Token::Eof;
            }
            if self.starts_with("/*") {
                self.pos += 2;
                while !self.eof() && !self.starts_with("*/") {
                    self.pos += 1;
                }
                if self.eof() {
                    return Token::Eof; // unterminated comment eats the rest
                }
                self.pos += 2;
                continue;
            }
            break;
        }
        let c = self.peek().unwrap();
        match c {
            c if is_ws(c) => {
                self.skip_ws();
                Token::WhiteSpace
            }
            '<' if self.starts_with("<!--") => {
                self.pos += 4;
                Token::Cdo
            }
            '-' if self.starts_with("-->") => {
                self.pos += 3;
                Token::Cdc
            }
            '"' | '\'' => {
                self.pos += 1;
                self.consume_string(c)
            }
            '#' => {
                self.pos += 1;
                if matches!(self.peek(), Some(c) if is_name_char(c)) || self.peek() == Some('\\') {
                    let name = self.consume_name();
                    Token::Hash(name)
                } else {
                    Token::Delim('#')
                }
            }
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ':' | ';' => {
                self.pos += 1;
                Token::Delim(c)
            }
            '@' => {
                self.pos += 1;
                if matches!(self.peek(), Some(c) if is_name_char(c)) || self.peek() == Some('\\') {
                    Token::AtKeyword(self.consume_name())
                } else {
                    Token::Delim('@')
                }
            }
            'u' | 'U'
                if self
                    .peek_at(1)
                    .map(|c| c.eq_ignore_ascii_case(&'r'))
                    .unwrap_or(false)
                    && self
                        .peek_at(2)
                        .map(|c| c.eq_ignore_ascii_case(&'l'))
                        .unwrap_or(false)
                    && self.peek_at(3) == Some('(') =>
            {
                self.consume_url()
            }
            c if is_digit(c) || ((c == '+' || c == '-' || c == '.') && self.would_start_number()) => {
                if self.would_start_number() {
                    let (num, _) = self.consume_number();
                    if matches!(self.peek(), Some('%')) {
                        self.pos += 1;
                        return Token::Percentage(num);
                    }
                    if self.would_start_ident() {
                        let unit = self.consume_name();
                        return Token::Dimension(num, unit);
                    }
                    return Token::Number(num);
                }
                Token::Delim(self.bump().unwrap())
            }
            _ if self.would_start_ident() => {
                let name = self.consume_name();
                if self.peek() == Some('(') {
                    self.pos += 1;
                    Token::Function(name)
                } else {
                    Token::Ident(name)
                }
            }
            _ => Token::Delim(self.bump().unwrap()),
        }
    }

    /// Tokenize the whole input. The terminating `Eof` is not included;
    /// consumers that iterate should treat end-of-slice as EOF.
    pub fn tokenize(input: &str) -> Vec<Token> {
        let mut t = Tokenizer::new(input);
        let mut out = Vec::new();
        loop {
            let tok = t.next_token();
            if matches!(tok, Token::Eof) {
                break;
            }
            out.push(tok);
        }
        out
    }
}
