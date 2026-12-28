//! HTML tokenizer (WHATWG HTML Standard §13.2), as a pull-based state
//! machine producing [`Token`]s for the tree builder.
//!
//! Phase-1 deviations from the spec, documented:
//! * the script-data "escaped" sub-states (`<!--` inside `<script>`) are not
//!   modelled; script content is scanned as plain script data until the
//!   matching `</script`;
//! * NULL characters are replaced with U+FFFD on input, per spec.

use crate::entities;
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype {
        name: Option<String>,
        public_id: Option<String>,
        system_id: Option<String>,
        force_quirks: bool,
    },
    StartTag {
        name: String,
        attributes: Vec<(String, String)>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
    Character(String),
    Eof,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
    TagOpen,
    EndTagOpen,
    TagName,
    BeforeAttributeName,
    AttributeName,
    AfterAttributeName,
    BeforeAttributeValue,
    AttributeValueDoubleQuoted,
    AttributeValueSingleQuoted,
    AttributeValueUnquoted,
    AfterAttributeValueQuoted,
    SelfClosingStartTag,
    BogusComment,
    PiOpen,
    PiTarget,
    PiAfterTarget,
    PiData,
    PiQuestion,
    MarkupDeclarationOpen,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentLessThanBang,
    CommentLessThanBangBang,
    CommentLessThanBangBangDash,
    CommentLessThanBangBangDashDash,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
    AfterDoctypePublicKeyword,
    BeforeDoctypePublicIdentifier,
    DoctypePublicIdentifierDoubleQuoted,
    DoctypePublicIdentifierSingleQuoted,
    AfterDoctypePublicIdentifier,
    BetweenDoctypePublicAndSystemIdentifiers,
    AfterDoctypeSystemKeyword,
    BeforeDoctypeSystemIdentifier,
    DoctypeSystemIdentifierDoubleQuoted,
    DoctypeSystemIdentifierSingleQuoted,
    AfterDoctypeSystemIdentifier,
    BogusDoctype,
    CdataSection,
    CdataSectionBracket,
    CdataSectionEnd,
}

pub struct Tokenizer {
    input: Vec<char>,
    pos: usize,
    skip_line_feed: bool,
    state: State,
    /// Set by the tree builder while inside SVG/MathML foreign content.
    pub foreign_content: bool,
    /// Name of the last start tag, used to find the appropriate end tag in
    /// RCDATA/RAWTEXT/script states.
    last_start_tag: String,
    /// Pending output tokens (character runs are buffered).
    queue: VecDeque<Token>,
    // current tag being built
    tag_name: String,
    tag_is_end: bool,
    tag_self_closing: bool,
    attrs: Vec<(String, String)>,
    attr_name: String,
    attr_value: String,
    // doctype being built
    dt_name: Option<String>,
    dt_public: Option<String>,
    dt_system: Option<String>,
    dt_force_quirks: bool,
    // comment being built
    comment: String,
    // target of the processing instruction whose data `comment` holds
    pi_target: String,
    // buffered character output for the current token
    chars: String,
}

fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | ' ')
}

fn is_ascii_alpha(c: char) -> bool {
    c.is_ascii_alphabetic()
}

fn is_ascii_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn to_ascii_lower_char(c: char) -> char {
    c.to_ascii_lowercase()
}

impl Tokenizer {
    pub fn new(input: &str) -> Self {
        Tokenizer {
            input: input.chars().collect(),
            pos: 0,
            skip_line_feed: false,
            state: State::Data,
            foreign_content: false,
            last_start_tag: String::new(),
            queue: VecDeque::new(),
            tag_name: String::new(),
            tag_is_end: false,
            tag_self_closing: false,
            attrs: Vec::new(),
            attr_name: String::new(),
            attr_value: String::new(),
            dt_name: None,
            dt_public: None,
            dt_system: None,
            dt_force_quirks: false,
            comment: String::new(),
            pi_target: String::new(),
            chars: String::new(),
        }
    }

    /// Enter RCDATA/RAWTEXT/script/plaintext after a start tag.
    pub fn set_rawtext_mode(&mut self, name: &str, script: bool, rcdata: bool, plaintext: bool) {
        self.last_start_tag = name.to_ascii_lowercase();
        self.state = if plaintext {
            State::Plaintext
        } else if script {
            State::ScriptData
        } else if rcdata {
            State::Rcdata
        } else {
            State::Rawtext
        };
    }

    // ---- input helpers ----------------------------------------------------

    fn peek(&self) -> Option<char> {
        self.peek_at(0)
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.input.get(self.pos + n).map(|&c| if c == '\r' { '\n' } else { c })
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.skip_line_feed = self.input[self.pos] == '\r';
            self.pos += 1;
        }
        c
    }

    /// Case-insensitive ASCII prefix test at the current position.
    fn starts_with_ci(&self, s: &str) -> bool {
        let mut i = self.pos;
        for sc in s.chars() {
            match self.input.get(i) {
                Some(&c) if c.to_ascii_lowercase() == sc.to_ascii_lowercase() => i += 1,
                _ => return false,
            }
        }
        true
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

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    // ---- character reference handling --------------------------------------

    /// Windows-1252 remap for numeric references 0x80..=0x9F (per spec).
    fn remap_c1(cp: u32) -> u32 {
        const TABLE: [u32; 32] = [
            0x20AC, 0x81, 0x201A, 0x192, 0x201E, 0x2026, 0x2020, 0x2021, 0x2C6, 0x2030, 0x160,
            0x2039, 0x152, 0x8D, 0x17D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013,
            0x2014, 0x98, 0x2122, 0x161, 0x203A, 0x153, 0x9D, 0x17E, 0x178,
        ];
        if (0x80..=0x9F).contains(&cp) {
            TABLE[(cp - 0x80) as usize]
        } else {
            cp
        }
    }

    fn codepoint_to_char(cp: u32) -> char {
        let cp = Self::remap_c1(cp);
        match cp {
            0 => '\u{FFFD}',
            0xD800..=0xDFFF => '\u{FFFD}',
            _ => char::from_u32(cp).unwrap_or('\u{FFFD}'),
        }
    }

    /// Expand HTML character references without tokenizing any remaining markup.
    pub(crate) fn decode_character_references(input: &str) -> String {
        if !input.contains('&') {
            return input.to_owned();
        }
        let mut tokenizer = Self::new(input);
        let mut result = String::with_capacity(input.len());
        while let Some(&ch) = tokenizer.input.get(tokenizer.pos) {
            if ch == '&' {
                if let Some(decoded) = tokenizer.consume_char_ref(false) {
                    result.push_str(&decoded);
                    continue;
                }
            }
            result.push(ch);
            tokenizer.pos += 1;
        }
        result
    }

    /// Consume a character reference starting at `&` (already peeked).
    /// Returns the replacement text, or None if this is not a valid reference
    /// (the `&` should then be emitted literally).
    fn consume_char_ref(&mut self, in_attribute: bool) -> Option<String> {
        debug_assert_eq!(self.peek(), Some('&'));
        let next = self.peek_at(1)?;
        if next == '#' {
            // numeric
            let mut i = 2;
            let hex = matches!(self.peek_at(i), Some('x') | Some('X'));
            if hex {
                i += 1;
            }
            let digit_start = i;
            while let Some(c) = self.peek_at(i) {
                let ok = if hex {
                    c.is_ascii_hexdigit()
                } else {
                    c.is_ascii_digit()
                };
                if ok {
                    i += 1;
                } else {
                    break;
                }
            }
            if i == digit_start {
                return None; // no digits: literal "&#"
            }
            let digits: String = self.input[self.pos + digit_start..self.pos + i].iter().collect();
            if self.peek_at(i) == Some(';') {
                i += 1;
            }
            let cp = u32::from_str_radix(&digits, if hex { 16 } else { 10 }).unwrap_or(u32::MAX);
            self.pos += i;
            Some(Self::codepoint_to_char(cp).to_string())
        } else if next.is_ascii_alphanumeric() {
            // named: take the maximal alphanumeric run, then longest match
            let mut run_end = 1;
            while let Some(c) = self.peek_at(run_end) {
                if is_ascii_alnum(c) {
                    run_end += 1;
                } else {
                    break;
                }
            }
            let run: String = self.input[self.pos + 1..self.pos + run_end].iter().collect();
            // prefer semicolon forms (longest first); the input must actually
            // contain the semicolon at that position
            for l in (1..=run.len()).rev() {
                if self.peek_at(1 + l) != Some(';') {
                    continue;
                }
                let mut name = run[..l].to_string();
                name.push(';');
                if let Ok(idx) = entities::NAMED.binary_search_by(|(k, _)| (*k).cmp(name.as_str())) {
                    self.pos += 1 + l + 1;
                    return Some(entities::NAMED[idx].1.to_string());
                }
            }
            // legacy semicolon-less forms
            for l in (1..=run.len()).rev() {
                let name = &run[..l];
                if let Ok(idx) = entities::LEGACY.binary_search_by(|(k, _)| (*k).cmp(name)) {
                    if in_attribute {
                        if let Some(c) = self.peek_at(1 + l) {
                            if c == '=' || is_ascii_alnum(c) {
                                return None; // per spec: don't expand in attributes
                            }
                        }
                    }
                    self.pos += 1 + l;
                    return Some(entities::LEGACY[idx].1.to_string());
                }
            }
            None
        } else {
            None
        }
    }

    // ---- token emission ------------------------------------------------------

    fn flush_chars(&mut self) {
        if !self.chars.is_empty() {
            self.queue.push_back(Token::Character(std::mem::take(&mut self.chars)));
        }
    }

    fn push_char(&mut self, c: char) {
        self.chars.push(c);
    }

    fn emit_tag(&mut self) {
        self.flush_chars();
        let name = std::mem::take(&mut self.tag_name);
        let attrs = std::mem::take(&mut self.attrs);
        let self_closing = self.tag_self_closing;
        self.tag_self_closing = false;
        if self.tag_is_end {
            self.queue.push_back(Token::EndTag { name });
        } else {
            self.queue.push_back(Token::StartTag {
                name,
                attributes: attrs,
                self_closing,
            });
        }
        self.tag_is_end = false;
    }

    fn start_tag(&mut self, name: &str) {
        self.tag_name = name.to_ascii_lowercase();
        self.tag_is_end = false;
        self.tag_self_closing = false;
        self.attrs.clear();
    }

    fn new_attr(&mut self) {
        self.attr_name.clear();
        self.attr_value.clear();
    }

    fn commit_attr(&mut self) {
        // duplicate attribute names: first one wins (per spec)
        if !self.attr_name.is_empty()
            && !self.attrs.iter().any(|(n, _)| n == &self.attr_name)
        {
            self.attrs
                .push((std::mem::take(&mut self.attr_name), std::mem::take(&mut self.attr_value)));
        } else {
            self.attr_name.clear();
            self.attr_value.clear();
        }
    }

    /// Whether `</name` at the current position is the "appropriate end tag"
    /// for the current rawtext-ish state.
    fn at_appropriate_end_tag(&self) -> bool {
        if self.peek() != Some('<') || self.peek_at(1) != Some('/') {
            return false;
        }
        if !self.starts_with_ci_at(2, &self.last_start_tag) {
            return false;
        }
        // must be followed by whitespace, '/' or '>'
        match self.peek_at(2 + self.last_start_tag.len()) {
            Some(c) if is_ws(c) || c == '/' || c == '>' => true,
            None => true,
            _ => false,
        }
    }

    fn starts_with_ci_at(&self, off: usize, s: &str) -> bool {
        let mut i = self.pos + off;
        for sc in s.chars() {
            match self.input.get(i) {
                Some(&c) if c.to_ascii_lowercase() == sc.to_ascii_lowercase() => i += 1,
                _ => return false,
            }
        }
        true
    }

    // ---- main loop -----------------------------------------------------------

    pub fn next_token(&mut self) -> Token {
        loop {
            if let Some(t) = self.queue.pop_front() {
                return t;
            }
            if self.eof() {
                self.flush_chars();
                match self.state {
                    State::Data | State::Plaintext => {
                        self.state = State::Data;
                        return self.queue.pop_front().unwrap_or(Token::Eof);
                    }
                    _ => {
                        // EOF in any other state: emit what we have, then EOF
                        self.flush_chars();
                        if let Some(t) = self.queue.pop_front() {
                            return t;
                        }
                        self.state = State::Data;
                        return Token::Eof;
                    }
                }
            }
            self.step();
        }
    }

    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Insert characters before a saved parser insertion point. This can be
    /// after the cursor if the previous write left a partial token.
    pub(crate) fn insert(&mut self, position: usize, text: &str) -> usize {
        let characters: Vec<_> = text.chars().collect();
        let added = characters.len();
        self.input.splice(position..position, characters);
        added
    }

    /// Read up to an insertion point, without treating that boundary as EOF.
    /// The unprocessed remainder of a token stays available for the next write.
    pub(crate) fn next_token_before(&mut self, end: usize) -> Option<Token> {
        loop {
            if let Some(token) = self.queue.pop_front() {
                return Some(token);
            }
            if self.pos >= end || self.needs_lookahead(&self.input[self.pos..end]) {
                self.flush_chars();
                return self.queue.pop_front();
            }
            self.step();
        }
    }

    /// The ordinary tokenizer's lookahead must not read past an insertion
    /// point. Wait when the available prefix could still complete a construct.
    fn needs_lookahead(&self, available: &[char]) -> bool {
        let starts_partial = |pattern: &str| {
            available.len() < pattern.len()
                && available.iter().copied().zip(pattern.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b))
        };
        let first = available[0];
        match self.state {
            State::Rcdata | State::Rawtext | State::ScriptData if first == '<' => {
                let mut prefix = "</".chars().chain(self.last_start_tag.chars());
                available.len() <= 2 + self.last_start_tag.len()
                    && available.iter().all(|a| prefix.next().is_some_and(|b| a.eq_ignore_ascii_case(&b)))
            }
            State::Data | State::Rcdata | State::AttributeValueDoubleQuoted
            | State::AttributeValueSingleQuoted | State::AttributeValueUnquoted if first == '&' => {
                match &available[1..] {
                    ['#', 'x' | 'X', digits @ ..] => digits.iter().all(char::is_ascii_hexdigit),
                    ['#', digits @ ..] => digits.iter().all(char::is_ascii_digit),
                    rest => rest.iter().all(char::is_ascii_alphanumeric),
                }
            }
            State::MarkupDeclarationOpen => starts_partial("--") || starts_partial("doctype")
                || (self.foreign_content && starts_partial("[CDATA[")),
            State::AfterDoctypeName => starts_partial("public") || starts_partial("system"),
            _ => false,
        }
    }

    fn emit_processing_instruction(&mut self) {
        self.flush_chars();
        self.queue.push_back(Token::ProcessingInstruction {
            target: std::mem::take(&mut self.pi_target),
            data: std::mem::take(&mut self.comment),
        });
        self.state = State::Data;
    }

    fn step(&mut self) {
        // Preprocess CR and CRLF while consuming input. A CR at the end of
        // a write can pair with a LF in the next write or the original source.
        if std::mem::take(&mut self.skip_line_feed) && self.input.get(self.pos) == Some(&'\n') {
            self.pos += 1;
            return;
        }
        let c = match self.peek() {
            Some(c) => c,
            None => return,
        };
        match self.state {
            State::Data => match c {
                '&' => {
                    match self.consume_char_ref(false) {
                        Some(s) => self.chars.push_str(&s),
                        None => {
                            self.bump();
                            self.push_char('&');
                        }
                    }
                }
                '<' => {
                    self.flush_chars();
                    self.bump();
                    self.state = State::TagOpen;
                }
                '\0' => {
                    self.bump();
                    self.push_char('\u{FFFD}');
                }
                _ => {
                    self.bump();
                    self.push_char(c);
                }
            },
            State::Rcdata => {
                if self.at_appropriate_end_tag() {
                    self.flush_chars();
                    self.pos += 2; // consume "</"
                    self.state = State::TagName;
                    self.tag_is_end = true;
                    self.tag_name.clear();
                    self.tag_self_closing = false;
                    self.attrs.clear();
                    return;
                }
                match c {
                    '&' => {
                        match self.consume_char_ref(false) {
                            Some(s) => self.chars.push_str(&s),
                            None => {
                                self.bump();
                                self.push_char('&');
                            }
                        }
                    }
                    '<' => {
                        self.bump();
                        self.push_char('<');
                    }
                    '\0' => {
                        self.bump();
                        self.push_char('\u{FFFD}');
                    }
                    _ => {
                        self.bump();
                        self.push_char(c);
                    }
                }
            }
            State::Rawtext | State::ScriptData => {
                if self.at_appropriate_end_tag() {
                    self.flush_chars();
                    self.pos += 2;
                    self.state = State::TagName;
                    self.tag_is_end = true;
                    self.tag_name.clear();
                    self.tag_self_closing = false;
                    self.attrs.clear();
                    return;
                }
                match c {
                    '<' => {
                        self.bump();
                        self.push_char('<');
                    }
                    '\0' => {
                        self.bump();
                        self.push_char('\u{FFFD}');
                    }
                    _ => {
                        self.bump();
                        self.push_char(c);
                    }
                }
            }
            State::Plaintext => {
                if c == '\0' {
                    self.bump();
                    self.push_char('\u{FFFD}');
                } else {
                    self.bump();
                    self.push_char(c);
                }
            }
            State::TagOpen => match c {
                '!' => {
                    self.bump();
                    self.state = State::MarkupDeclarationOpen;
                }
                '/' => {
                    self.bump();
                    self.state = State::EndTagOpen;
                }
                c if is_ascii_alpha(c) => {
                    self.start_tag("");
                    self.state = State::TagName;
                    // reconsume
                }
                '?' => {
                    self.bump();
                    self.comment.clear();
                    self.state = State::PiOpen;
                }
                _ => {
                    // literal '<'
                    self.push_char('<');
                    self.state = State::Data;
                }
            },
            State::EndTagOpen => match c {
                c if is_ascii_alpha(c) => {
                    self.start_tag("");
                    self.tag_is_end = true;
                    self.state = State::TagName;
                }
                '>' => {
                    self.bump();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    self.comment.clear();
                    self.state = State::BogusComment;
                }
            },
            State::TagName => match c {
                c if is_ws(c) => {
                    self.bump();
                    self.state = State::BeforeAttributeName;
                }
                '/' => {
                    self.bump();
                    self.state = State::SelfClosingStartTag;
                }
                '>' => {
                    self.bump();
                    self.emit_tag();
                    self.state = State::Data;
                }
                '\0' => {
                    self.bump();
                    self.tag_name.push('\u{FFFD}');
                }
                c if c.is_ascii_uppercase() => {
                    self.bump();
                    self.tag_name.push(to_ascii_lower_char(c));
                }
                _ => {
                    self.bump();
                    self.tag_name.push(c);
                }
            },
            State::BeforeAttributeName => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '/' | '>' => {
                    self.state = State::AfterAttributeName;
                }
                '=' => {
                    self.bump();
                    self.new_attr();
                    self.attr_name.push('=');
                    self.state = State::AttributeName;
                }
                _ => {
                    self.new_attr();
                    self.state = State::AttributeName;
                }
            },
            State::AttributeName => match c {
                c if is_ws(c) => {
                    self.state = State::AfterAttributeName;
                }
                '/' | '>' => {
                    self.state = State::AfterAttributeName;
                }
                '=' => {
                    self.bump();
                    self.state = State::BeforeAttributeValue;
                }
                '\0' => {
                    self.bump();
                    self.attr_name.push('\u{FFFD}');
                }
                c if c.is_ascii_uppercase() => {
                    self.bump();
                    self.attr_name.push(to_ascii_lower_char(c));
                }
                '"' | '\'' | '<' => {
                    self.bump();
                    self.attr_name.push(c);
                }
                _ => {
                    self.bump();
                    self.attr_name.push(c);
                }
            },
            State::AfterAttributeName => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '/' => {
                    self.bump();
                    self.commit_attr(); // valueless attr (e.g. `checked`)
                    self.state = State::SelfClosingStartTag;
                }
                '=' => {
                    self.bump();
                    self.state = State::BeforeAttributeValue;
                }
                '>' => {
                    self.bump();
                    self.commit_attr(); // valueless attr gets empty value
                    self.emit_tag();
                    self.state = State::Data;
                }
                _ => {
                    self.commit_attr();
                    self.new_attr();
                    self.state = State::AttributeName;
                }
            },
            State::BeforeAttributeValue => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '"' => {
                    self.bump();
                    self.state = State::AttributeValueDoubleQuoted;
                }
                '\'' => {
                    self.bump();
                    self.state = State::AttributeValueSingleQuoted;
                }
                '>' => {
                    self.bump();
                    self.emit_tag();
                    self.state = State::Data;
                }
                _ => {
                    self.state = State::AttributeValueUnquoted;
                }
            },
            State::AttributeValueDoubleQuoted => match c {
                '"' => {
                    self.bump();
                    self.state = State::AfterAttributeValueQuoted;
                }
                '&' => {
                    match self.consume_char_ref(true) {
                        Some(s) => self.attr_value.push_str(&s),
                        None => {
                            self.bump();
                            self.attr_value.push('&');
                        }
                    }
                }
                '\0' => {
                    self.bump();
                    self.attr_value.push('\u{FFFD}');
                }
                _ => {
                    self.bump();
                    self.attr_value.push(c);
                }
            },
            State::AttributeValueSingleQuoted => match c {
                '\'' => {
                    self.bump();
                    self.state = State::AfterAttributeValueQuoted;
                }
                '&' => {
                    match self.consume_char_ref(true) {
                        Some(s) => self.attr_value.push_str(&s),
                        None => {
                            self.bump();
                            self.attr_value.push('&');
                        }
                    }
                }
                '\0' => {
                    self.bump();
                    self.attr_value.push('\u{FFFD}');
                }
                _ => {
                    self.bump();
                    self.attr_value.push(c);
                }
            },
            State::AttributeValueUnquoted => match c {
                c if is_ws(c) => {
                    self.bump();
                    self.commit_attr();
                    self.state = State::BeforeAttributeName;
                }
                '&' => {
                    match self.consume_char_ref(true) {
                        Some(s) => self.attr_value.push_str(&s),
                        None => {
                            self.bump();
                            self.attr_value.push('&');
                        }
                    }
                }
                '>' => {
                    self.bump();
                    self.commit_attr();
                    self.emit_tag();
                    self.state = State::Data;
                }
                '\0' => {
                    self.bump();
                    self.attr_value.push('\u{FFFD}');
                }
                '"' | '\'' | '<' | '=' | '`' => {
                    self.bump();
                    self.attr_value.push(c);
                }
                _ => {
                    self.bump();
                    self.attr_value.push(c);
                }
            },
            State::AfterAttributeValueQuoted => match c {
                c if is_ws(c) => {
                    self.bump();
                    self.commit_attr();
                    self.state = State::BeforeAttributeName;
                }
                '/' => {
                    self.bump();
                    self.commit_attr();
                    self.state = State::SelfClosingStartTag;
                }
                '>' => {
                    self.bump();
                    self.commit_attr();
                    self.emit_tag();
                    self.state = State::Data;
                }
                _ => {
                    self.commit_attr();
                    self.state = State::BeforeAttributeName;
                }
            },
            State::SelfClosingStartTag => match c {
                '>' => {
                    self.bump();
                    self.tag_self_closing = true;
                    self.emit_tag();
                    self.state = State::Data;
                }
                _ => {
                    self.state = State::BeforeAttributeName;
                }
            },
            State::BogusComment => match c {
                '>' => {
                    self.bump();
                    self.flush_chars();
                    self.queue
                        .push_back(Token::Comment(std::mem::take(&mut self.comment)));
                    self.state = State::Data;
                }
                '\0' => {
                    self.bump();
                    self.comment.push('\u{FFFD}');
                }
                _ => {
                    self.bump();
                    self.comment.push(c);
                }
            },
            State::PiOpen => {
                if is_ascii_alpha(c) || c == '_' {
                    self.state = State::PiTarget;
                } else {
                    self.comment.insert(0, '?');
                    self.state = State::BogusComment;
                }
            }
            // `comment` holds the target until it is known to be a valid one
            State::PiTarget => match c {
                c if is_ascii_alnum(c) || c == '-' || c == '_' => {
                    self.bump();
                    self.comment.push(c);
                }
                c if (is_ws(c) || c == '?' || c == '>')
                    && !self.comment.eq_ignore_ascii_case("xml")
                    && !self.comment.eq_ignore_ascii_case("xml-stylesheet") =>
                {
                    self.pi_target = std::mem::take(&mut self.comment);
                    self.state = State::PiAfterTarget;
                }
                _ => {
                    self.comment.insert(0, '?');
                    self.state = State::BogusComment;
                }
            },
            State::PiAfterTarget => {
                if is_ws(c) {
                    self.bump();
                } else {
                    self.state = State::PiData;
                }
            }
            State::PiData => {
                self.bump();
                match c {
                    '?' => self.state = State::PiQuestion,
                    '>' => self.emit_processing_instruction(),
                    '\0' => self.comment.push('\u{FFFD}'),
                    _ => self.comment.push(c),
                }
            }
            State::PiQuestion => {
                if c == '>' {
                    self.bump();
                    self.emit_processing_instruction();
                } else {
                    self.comment.push('?');
                    self.state = State::PiData;
                }
            }
            State::MarkupDeclarationOpen => {
                if self.starts_with("--") {
                    self.pos += 2;
                    self.comment.clear();
                    self.state = State::CommentStart;
                } else if self.starts_with_ci("doctype") {
                    self.pos += 7;
                    self.state = State::Doctype;
                } else if self.foreign_content && self.starts_with("[CDATA[") {
                    self.pos += 7;
                    self.state = State::CdataSection;
                } else {
                    self.state = State::BogusComment;
                    self.comment.clear();
                }
            }
            State::CommentStart => match c {
                '-' => {
                    self.bump();
                    self.state = State::CommentStartDash;
                }
                '>' => {
                    self.bump();
                    self.flush_chars();
                    self.queue
                        .push_back(Token::Comment(std::mem::take(&mut self.comment)));
                    self.state = State::Data;
                }
                _ => {
                    self.state = State::Comment;
                }
            },
            State::CommentStartDash => match c {
                '-' => {
                    self.bump();
                    self.state = State::CommentEndDash;
                }
                '>' => {
                    self.bump();
                    self.flush_chars();
                    self.queue
                        .push_back(Token::Comment(std::mem::take(&mut self.comment)));
                    self.state = State::Data;
                }
                _ => {
                    self.comment.push('-');
                    self.state = State::Comment;
                }
            },
            State::Comment => match c {
                '<' => {
                    self.bump();
                    self.comment.push('<');
                    self.state = State::CommentLessThanBang;
                }
                '-' => {
                    self.bump();
                    self.state = State::CommentEndDash;
                }
                '\0' => {
                    self.bump();
                    self.comment.push('\u{FFFD}');
                }
                _ => {
                    self.bump();
                    self.comment.push(c);
                }
            },
            State::CommentLessThanBang => match c {
                '!' => {
                    self.bump();
                    self.state = State::CommentLessThanBangBang;
                }
                '<' => {
                    self.bump();
                    self.comment.push('<');
                }
                _ => {
                    self.state = State::Comment;
                }
            },
            State::CommentLessThanBangBang => match c {
                '-' => {
                    self.bump();
                    self.state = State::CommentLessThanBangBangDash;
                }
                _ => {
                    self.state = State::CommentEndDash;
                }
            },
            State::CommentLessThanBangBangDash => match c {
                '-' => {
                    self.bump();
                    self.state = State::CommentLessThanBangBangDashDash;
                }
                _ => {
                    self.state = State::CommentEndDash;
                }
            },
            State::CommentLessThanBangBangDashDash => match c {
                '>' | '!' => {
                    self.state = State::CommentEndBang;
                }
                _ => {
                    self.state = State::CommentEnd;
                }
            },
            State::CommentEndDash => match c {
                '-' => {
                    self.bump();
                    self.state = State::CommentEnd;
                }
                _ => {
                    self.comment.push('-');
                    self.state = State::Comment;
                }
            },
            State::CommentEnd => match c {
                '>' => {
                    self.bump();
                    self.flush_chars();
                    self.queue
                        .push_back(Token::Comment(std::mem::take(&mut self.comment)));
                    self.state = State::Data;
                }
                '!' => {
                    self.bump();
                    self.state = State::CommentEndBang;
                }
                '-' => {
                    self.bump();
                    self.comment.push('-');
                }
                '\0' => {
                    self.bump();
                    self.comment.push('\u{FFFD}');
                    self.state = State::CommentEndDash;
                }
                _ => {
                    self.comment.push('-');
                    self.comment.push('-');
                    self.state = State::Comment;
                }
            },
            State::CommentEndBang => match c {
                '-' => {
                    self.bump();
                    self.comment.push('-');
                    self.comment.push('-');
                    self.comment.push('!');
                    self.state = State::CommentEndDash;
                }
                '>' => {
                    self.bump();
                    self.flush_chars();
                    self.queue
                        .push_back(Token::Comment(std::mem::take(&mut self.comment)));
                    self.state = State::Data;
                }
                '!' => {
                    self.bump();
                    self.comment.push('!');
                    self.state = State::CommentLessThanBangBangDash;
                }
                _ => {
                    self.comment.push('-');
                    self.comment.push('-');
                    self.comment.push('!');
                    self.state = State::Comment;
                }
            },
            State::Doctype => match c {
                c if is_ws(c) => {
                    self.bump();
                    self.state = State::BeforeDoctypeName;
                }
                '>' => {
                    self.bump();
                    self.state = State::BeforeDoctypeName;
                }
                _ => {
                    self.state = State::BeforeDoctypeName;
                }
            },
            State::BeforeDoctypeName => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '\0' => {
                    self.bump();
                    self.dt_name = Some('\u{FFFD}'.to_string());
                    self.state = State::DoctypeName;
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                c if c.is_ascii_uppercase() => {
                    self.bump();
                    self.dt_name = Some(to_ascii_lower_char(c).to_string());
                    self.state = State::DoctypeName;
                }
                _ => {
                    self.bump();
                    self.dt_name = Some(c.to_string());
                    self.state = State::DoctypeName;
                }
            },
            State::DoctypeName => match c {
                c if is_ws(c) => {
                    self.bump();
                    self.state = State::AfterDoctypeName;
                }
                '>' => {
                    self.bump();
                    self.emit_doctype();
                    self.state = State::Data;
                }
                '\0' => {
                    self.bump();
                    if let Some(n) = &mut self.dt_name {
                        n.push('\u{FFFD}');
                    }
                }
                c if c.is_ascii_uppercase() => {
                    self.bump();
                    if let Some(n) = &mut self.dt_name {
                        n.push(to_ascii_lower_char(c));
                    }
                }
                _ => {
                    self.bump();
                    if let Some(n) = &mut self.dt_name {
                        n.push(c);
                    }
                }
            },
            State::AfterDoctypeName => {
                if is_ws(c) {
                    self.bump();
                } else if self.starts_with_ci("public") {
                    self.pos += 6;
                    self.state = State::AfterDoctypePublicKeyword;
                } else if self.starts_with_ci("system") {
                    self.pos += 6;
                    self.state = State::AfterDoctypeSystemKeyword;
                } else if c == '>' {
                    self.bump();
                    self.emit_doctype();
                    self.state = State::Data;
                } else {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            }
            State::AfterDoctypePublicKeyword => {
                if is_ws(c) {
                    self.bump();
                    self.state = State::BeforeDoctypePublicIdentifier;
                } else if c == '"' {
                    self.bump();
                    self.dt_public = Some(String::new());
                    self.dt_force_quirks = true;
                    self.state = State::DoctypePublicIdentifierDoubleQuoted;
                } else if c == '\'' {
                    self.bump();
                    self.dt_public = Some(String::new());
                    self.dt_force_quirks = true;
                    self.state = State::DoctypePublicIdentifierSingleQuoted;
                } else if c == '>' {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                } else {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            }
            State::BeforeDoctypePublicIdentifier => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '"' => {
                    self.bump();
                    self.dt_public = Some(String::new());
                    self.state = State::DoctypePublicIdentifierDoubleQuoted;
                }
                '\'' => {
                    self.bump();
                    self.dt_public = Some(String::new());
                    self.state = State::DoctypePublicIdentifierSingleQuoted;
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::DoctypePublicIdentifierDoubleQuoted => match c {
                '"' => {
                    self.bump();
                    self.state = State::AfterDoctypePublicIdentifier;
                }
                '\0' => {
                    self.bump();
                    if let Some(p) = &mut self.dt_public {
                        p.push('\u{FFFD}');
                    }
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    if let Some(p) = &mut self.dt_public {
                        p.push(c);
                    }
                }
            },
            State::DoctypePublicIdentifierSingleQuoted => match c {
                '\'' => {
                    self.bump();
                    self.state = State::AfterDoctypePublicIdentifier;
                }
                '\0' => {
                    self.bump();
                    if let Some(p) = &mut self.dt_public {
                        p.push('\u{FFFD}');
                    }
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    if let Some(p) = &mut self.dt_public {
                        p.push(c);
                    }
                }
            },
            State::AfterDoctypePublicIdentifier => match c {
                c if is_ws(c) => {
                    self.bump();
                    self.state = State::BetweenDoctypePublicAndSystemIdentifiers;
                }
                '>' => {
                    self.bump();
                    self.emit_doctype();
                    self.state = State::Data;
                }
                '"' => {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.dt_force_quirks = true;
                    self.state = State::DoctypeSystemIdentifierDoubleQuoted;
                }
                '\'' => {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.dt_force_quirks = true;
                    self.state = State::DoctypeSystemIdentifierSingleQuoted;
                }
                _ => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::BetweenDoctypePublicAndSystemIdentifiers => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '>' => {
                    self.bump();
                    self.emit_doctype();
                    self.state = State::Data;
                }
                '"' => {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.state = State::DoctypeSystemIdentifierDoubleQuoted;
                }
                '\'' => {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.state = State::DoctypeSystemIdentifierSingleQuoted;
                }
                _ => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::AfterDoctypeSystemKeyword => {
                if is_ws(c) {
                    self.bump();
                    self.state = State::BeforeDoctypeSystemIdentifier;
                } else if c == '"' {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.dt_force_quirks = true;
                    self.state = State::DoctypeSystemIdentifierDoubleQuoted;
                } else if c == '\'' {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.dt_force_quirks = true;
                    self.state = State::DoctypeSystemIdentifierSingleQuoted;
                } else if c == '>' {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                } else {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            }
            State::BeforeDoctypeSystemIdentifier => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '"' => {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.state = State::DoctypeSystemIdentifierDoubleQuoted;
                }
                '\'' => {
                    self.bump();
                    self.dt_system = Some(String::new());
                    self.state = State::DoctypeSystemIdentifierSingleQuoted;
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::DoctypeSystemIdentifierDoubleQuoted => match c {
                '"' => {
                    self.bump();
                    self.state = State::AfterDoctypeSystemIdentifier;
                }
                '\0' => {
                    self.bump();
                    if let Some(s) = &mut self.dt_system {
                        s.push('\u{FFFD}');
                    }
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    if let Some(s) = &mut self.dt_system {
                        s.push(c);
                    }
                }
            },
            State::DoctypeSystemIdentifierSingleQuoted => match c {
                '\'' => {
                    self.bump();
                    self.state = State::AfterDoctypeSystemIdentifier;
                }
                '\0' => {
                    self.bump();
                    if let Some(s) = &mut self.dt_system {
                        s.push('\u{FFFD}');
                    }
                }
                '>' => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    if let Some(s) = &mut self.dt_system {
                        s.push(c);
                    }
                }
            },
            State::AfterDoctypeSystemIdentifier => match c {
                c if is_ws(c) => {
                    self.bump();
                }
                '>' => {
                    self.bump();
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                    self.dt_force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::BogusDoctype => match c {
                '>' => {
                    self.bump();
                    self.emit_doctype();
                    self.state = State::Data;
                }
                _ => {
                    self.bump();
                }
            },
            State::CdataSection => match c {
                ']' => {
                    self.bump();
                    self.state = State::CdataSectionBracket;
                }
                _ => {
                    self.bump();
                    self.push_char(c);
                }
            },
            State::CdataSectionBracket => match c {
                ']' => {
                    self.bump();
                    self.state = State::CdataSectionEnd;
                }
                _ => {
                    self.bump();
                    self.push_char(']');
                    self.state = State::CdataSection;
                }
            },
            State::CdataSectionEnd => match c {
                '>' => {
                    self.bump();
                    self.flush_chars();
                    self.state = State::Data;
                }
                ']' => {
                    self.bump();
                    self.push_char(']');
                }
                _ => {
                    self.bump();
                    self.push_char(']');
                    self.push_char(']');
                    self.state = State::CdataSection;
                }
            },
        }
    }

    fn emit_doctype(&mut self) {
        self.queue.push_back(Token::Doctype {
            name: std::mem::take(&mut self.dt_name),
            public_id: std::mem::take(&mut self.dt_public),
            system_id: std::mem::take(&mut self.dt_system),
            force_quirks: std::mem::take(&mut self.dt_force_quirks),
        });
    }
}
