//! Selector parsing (from a rule prelude token run), specificity, and
//! matching against a `donnatella-dom` document.
//!
//! Supported: type and universal selectors, `#id`, `.class`, attribute
//! selectors (`[a]`, `[a=v]`, `[a~=v]`, `[a|=v]`, `[a^=v]`, `[a$=v]`, `[a*=v]`,
//! with optional `i`/`s` flag), combinators (descendant, `>`, `+`, `~`),
//! pseudo-classes (`:first-child`, `:last-child`, `:only-child`,
//! `:nth-child()`, `:nth-last-child()`, `:first-of-type`, `:last-of-type`,
//! `:only-of-type`, `:nth-of-type()`, `:empty`, `:root`, `:dir()`, `:not()`,
//! `:is()`/`:where()`, `:has()`, `:hover`, `:active`, `:focus`, `:link`, `:visited`,
//! `:checked`, `:disabled`, `:enabled`) and pseudo-elements (`::before`,
//! `::after`, `::first-line`, `::first-letter` — parsed, matched as the
//! originating element for now).

use std::borrow::Cow;
use std::collections::HashMap;

use crate::tokenizer::Token;
use donnatella_dom::{Document, NodeId, NodeKind};
use donnatella_dom::Namespace;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    LaterSibling,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,   // ~=
    DashMatch,  // |=
    StartsWith, // ^=
    EndsWith,   // $=
    Substring,  // *=
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrSelector {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
    pub case_insensitive: bool,
    /// The `s` flag: compare values exactly, whatever the attribute.
    pub case_sensitive: bool,
}

/// an+b microsyntax
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnPlusB {
    pub a: i32,
    pub b: i32,
}

impl AnPlusB {
    pub fn matches(&self, index: i32) -> bool {
        // index is 1-based
        if self.a == 0 {
            index == self.b
        } else {
            let diff = index - self.b;
            diff % self.a == 0 && diff / self.a >= 0
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PseudoClass {
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(AnPlusB),
    NthLastChild(AnPlusB),
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthOfType(AnPlusB),
    NthLastOfType(AnPlusB),
    Empty,
    Dir(donnatella_dom::Directionality),
    /// `:lang()`: the language ranges, in lower case.
    Lang(Vec<String>),
    /// A custom element's own state, `:state(name)`.
    State(String),
    Root,
    Defined,
    Modal,
    PopoverOpen,
    Open,
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    Has(Vec<RelativeSelector>),
    Host(Option<Box<Compound>>),
    Hover,
    Active,
    Focus,
    Target,
    Link,
    Visited,
    Default,
    Checked,
    Indeterminate,
    Valid,
    Invalid,
    InRange,
    OutOfRange,
    Disabled,
    Enabled,
    CuePast,
    CueFuture,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    FirstLine,
    FirstLetter,
    Backdrop,
    DetailsContent,
    DetailsContentBefore,
    DetailsContentAfter,
    FileSelectorButton,
    Checkmark,
    SelectPicker,
    PickerIcon,
    Placeholder,
    Cue,
    CueRegion,
}

impl PseudoElement {
    pub(crate) fn is_webvtt(&self) -> bool {
        matches!(self, Self::Cue | Self::CueRegion)
    }

    pub fn is_details_content(&self) -> bool {
        matches!(self, Self::DetailsContent | Self::DetailsContentBefore | Self::DetailsContentAfter)
    }
}

impl Selector {
    /// The pseudo-element of the rightmost compound, if any.
    pub fn pseudo_element(&self) -> Option<&PseudoElement> {
        self.compounds.last().and_then(|c| c.pseudo_element.as_ref())
    }

    /// Whether formatting restrictions for a timestamp-dependent cue rule apply.
    pub fn uses_cue_timing(&self) -> bool {
        self.compounds.iter().flat_map(|compound| &compound.pseudo_classes).any(|pseudo| match pseudo {
            PseudoClass::CuePast | PseudoClass::CueFuture => true,
            PseudoClass::Is(selectors) | PseudoClass::Where(selectors) | PseudoClass::Not(selectors) => {
                selectors.iter().any(Self::uses_cue_timing)
            }
            PseudoClass::Has(selectors) => selectors.iter().any(|relative| relative.selector.uses_cue_timing()),
            _ => false,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compound {
    pub type_selector: Option<String>, // None = universal or absent
    /// `|name`: only an element in no namespace
    pub no_namespace: bool,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudo_classes: Vec<PseudoClass>,
    pub pseudo_element: Option<PseudoElement>,
    pub slotted: Option<Box<Compound>>,
    pub cue_selector: Option<Box<Selector>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    /// compounds left-to-right; combinators[i] sits between compounds[i] and
    /// compounds[i+1]
    pub compounds: Vec<Compound>,
    pub combinators: Vec<Combinator>,
}

/// A selector anchored at an element by an explicit or implicit combinator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelativeSelector {
    leading: Combinator,
    selector: Selector,
}

/// (a, b, c) specificity per CSS spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity {
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

impl Specificity {
    pub const ZERO: Specificity = Specificity { a: 0, b: 0, c: 0 };
    pub fn add(&mut self, other: &Specificity) {
        self.a += other.a;
        self.b += other.b;
        self.c += other.c;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectorError(pub String);

// ---- parsing ---------------------------------------------------------------

struct SelParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    cue_context: bool,
    inside_has: bool,
}

impl<'a> SelParser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }
    fn peek_at(&self, n: usize) -> Option<&'a Token> {
        self.tokens.get(self.pos + n)
    }
    fn bump(&mut self) -> Option<&'a Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(Token::WhiteSpace)) {
            self.pos += 1;
        }
    }
}

/// Parse a selector list from prelude tokens.
pub fn parse_selector_list(tokens: &[Token]) -> Result<Vec<Selector>, SelectorError> {
    parse_selectors(tokens, false, false)
}

fn parse_selectors(tokens: &[Token], cue_context: bool, inside_has: bool) -> Result<Vec<Selector>, SelectorError> {
    parse_selector_items(SelParser { tokens, pos: 0, cue_context, inside_has }, parse_selector)
}

/// Ignore invalid branches of :is() and :where().
fn parse_forgiving_selectors(tokens: &[Token], cue_context: bool, inside_has: bool) -> Vec<Selector> {
    let mut depth = 0usize;
    tokens.split(|token| match token {
        Token::Function(_) | Token::Delim('(' | '[') => {
            depth += 1;
            false
        }
        Token::Delim(')' | ']') => {
            depth = depth.saturating_sub(1);
            false
        }
        Token::Delim(',') => depth == 0,
        _ => false,
    }).filter_map(|branch| {
        let mut selectors = parse_selectors(branch, cue_context, inside_has).ok()?;
        (selectors.len() == 1).then(|| selectors.remove(0))
    }).collect()
}

fn parse_relative_selectors(tokens: &[Token], cue_context: bool) -> Result<Vec<RelativeSelector>, SelectorError> {
    parse_selector_items(SelParser { tokens, pos: 0, cue_context, inside_has: true }, |p| {
        let leading = parse_combinator(p).unwrap_or(Combinator::Descendant);
        let selector = parse_selector(p)?;
        Ok(RelativeSelector { leading, selector })
    })
}

fn parse_selector_items<T>(
    mut p: SelParser<'_>, mut parse: impl FnMut(&mut SelParser<'_>) -> Result<T, SelectorError>,
) -> Result<Vec<T>, SelectorError> {
    let mut sels = Vec::new();
    loop {
        p.skip_ws();
        if p.peek().is_none() {
            break;
        }
        sels.push(parse(&mut p)?);
        p.skip_ws();
        match p.peek() {
            Some(Token::Delim(',')) => {
                p.bump();
                p.skip_ws();
                if matches!(p.peek(), None | Some(Token::Eof)) {
                    return Err(SelectorError("trailing comma".into()));
                }
            }
            None | Some(Token::Eof) => break,
            Some(t) => return Err(SelectorError(format!("unexpected token {:?}", t))),
        }
    }
    if sels.is_empty() {
        return Err(SelectorError("empty selector".into()));
    }
    Ok(sels)
}

fn parse_combinator(p: &mut SelParser) -> Option<Combinator> {
    let combinator = match p.peek() {
        Some(Token::Delim('>')) => Combinator::Child,
        Some(Token::Delim('+')) => Combinator::NextSibling,
        Some(Token::Delim('~')) => Combinator::LaterSibling,
        _ => return None,
    };
    p.bump();
    Some(combinator)
}

fn parse_selector(p: &mut SelParser) -> Result<Selector, SelectorError> {
    let mut compounds = Vec::new();
    let mut combinators = Vec::new();
    let mut pending_combinator: Option<Combinator> = None;
    let mut seen_ws = false;
    loop {
        p.skip_ws();
        if matches!(p.peek(), Some(Token::WhiteSpace)) {
            // skip_ws already consumed; detect ws before current token
        }
        // detect whitespace combinator: we need to know if ws preceded token
        // — handled by checking if previous bump was ws; simpler: track here
        match p.peek() {
            None | Some(Token::Eof) => break,
            Some(Token::Delim(',')) => break,
            Some(Token::Delim('>')) | Some(Token::Delim('+')) | Some(Token::Delim('~')) => {
                let c = parse_combinator(p).expect("explicit combinator");
                // a combinator stands between two compounds
                if compounds.is_empty() || pending_combinator.is_some() {
                    return Err(SelectorError("misplaced combinator".into()));
                }
                pending_combinator = Some(c);
                seen_ws = false;
                continue;
            }
            _ => {}
        }
        // whitespace before this token implies descendant combinator if we
        // already have a compound and no explicit combinator
        if !compounds.is_empty() && seen_ws && pending_combinator.is_none() {
            pending_combinator = Some(Combinator::Descendant);
        }
        if !compounds.is_empty() {
            combinators.push(pending_combinator.take().unwrap_or(Combinator::Descendant));
        }
        compounds.push(parse_compound(p)?);
        // mark that next loop iteration may see whitespace
        seen_ws = false;
        // peek: if next is ws, set flag
        let save = p.pos;
        p.skip_ws();
        if p.pos > save {
            seen_ws = true;
        }
    }
    if pending_combinator.is_some() {
        return Err(SelectorError("selector ends with a combinator".into()));
    }
    let Some((_, ancestors)) = compounds.split_last() else {
        return Err(SelectorError("empty compound".into()));
    };
    if ancestors.iter().any(|compound| compound.slotted.is_some() || compound.pseudo_element.as_ref()
        .is_some_and(|pe| matches!(pe, PseudoElement::Marker | PseudoElement::FileSelectorButton | PseudoElement::Checkmark | PseudoElement::SelectPicker | PseudoElement::PickerIcon | PseudoElement::Placeholder) || pe.is_webvtt() || pe.is_details_content()))
    {
        return Err(SelectorError("pseudo-element must end the selector".into()));
    }
    Ok(Selector {
        compounds,
        combinators,
    })
}

fn parse_compound(p: &mut SelParser) -> Result<Compound, SelectorError> {
    let mut c = Compound::default();
    let mut any = false;
    loop {
        // `*|name`: an element of any namespace
        if !any && matches!(p.peek(), Some(Token::Delim('*'))) && matches!(p.peek_at(1), Some(Token::Delim('|'))) {
            p.bump();
            p.bump();
            if !matches!(p.peek(), Some(Token::Ident(_) | Token::Delim('*'))) {
                return Err(SelectorError("expected an element name".into()));
            }
        }
        // `|name`: an element in no namespace
        if !any && matches!(p.peek(), Some(Token::Delim('|'))) {
            p.bump();
            if !matches!(p.peek(), Some(Token::Ident(_) | Token::Delim('*'))) {
                return Err(SelectorError("expected an element name".into()));
            }
            c.no_namespace = true;
        }
        match p.peek() {
            Some(Token::Ident(name)) => {
                c.type_selector = Some(name.to_ascii_lowercase());
                p.bump();
                any = true;
            }
            Some(Token::Delim('*')) => {
                p.bump();
                any = true; // universal
            }
            Some(Token::Hash(id)) => {
                c.id = Some(id.clone());
                p.bump();
                any = true;
            }
            Some(Token::Delim('.')) => {
                p.bump();
                match p.bump() {
                    Some(Token::Ident(name)) => {
                        c.classes.push(name.clone());
                        any = true;
                    }
                    t => return Err(SelectorError(format!("expected class name, got {:?}", t))),
                }
            }
            Some(Token::Delim('[')) => {
                p.bump();
                c.attrs.push(parse_attr(p)?);
                any = true;
            }
            Some(Token::Delim(':')) => {
                p.bump();
                if matches!(p.peek(), Some(Token::Delim(':'))) {
                    if p.inside_has {
                        return Err(SelectorError("pseudo-elements are not allowed inside :has()".into()));
                    }
                    p.bump();
                    if matches!(p.peek(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("slotted")) {
                        if c.slotted.is_some() || c.pseudo_element.is_some() {
                            return Err(SelectorError("invalid ::slotted() chain".into()));
                        }
                        p.bump();
                        c.slotted = Some(Box::new(parse_shadow_selector_argument(&consume_function_args(p), false)?));
                        any = true;
                        continue;
                    }
                    let webvtt = match p.peek() {
                        Some(Token::Ident(name) | Token::Function(name)) if name.eq_ignore_ascii_case("cue") => {
                            Some(PseudoElement::Cue)
                        }
                        Some(Token::Ident(name) | Token::Function(name)) if name.eq_ignore_ascii_case("cue-region") => {
                            Some(PseudoElement::CueRegion)
                        }
                        _ => None,
                    };
                    if let Some(pseudo) = webvtt {
                        if c.pseudo_element.is_some() || c.slotted.is_some() || p.cue_context {
                            return Err(SelectorError("invalid WebVTT pseudo-element chain".into()));
                        }
                        if matches!(p.bump(), Some(Token::Function(_))) {
                            c.cue_selector = Some(Box::new(parse_cue_argument(p, pseudo == PseudoElement::Cue)?));
                        }
                        p.skip_ws();
                        if !matches!(p.peek(), None | Some(Token::Eof | Token::Delim(','))) {
                            return Err(SelectorError("WebVTT pseudo-element must end the selector".into()));
                        }
                        c.pseudo_element = Some(pseudo);
                        return Ok(c);
                    }
                    let pseudo = parse_pseudo_element(p)?;
                    let pseudo = match (&c.pseudo_element, pseudo) {
                        (Some(PseudoElement::DetailsContent), PseudoElement::Before) => PseudoElement::DetailsContentBefore,
                        (Some(PseudoElement::DetailsContent), PseudoElement::After) => PseudoElement::DetailsContentAfter,
                        (Some(existing), _) if existing.is_details_content() =>
                            return Err(SelectorError("invalid ::details-content pseudo-element chain".into())),
                        (Some(_), next) if next.is_details_content() =>
                            return Err(SelectorError("invalid ::details-content pseudo-element chain".into())),
                        (_, next) => next,
                    };
                    if matches!(c.pseudo_element, Some(PseudoElement::Marker | PseudoElement::FileSelectorButton | PseudoElement::Checkmark | PseudoElement::SelectPicker | PseudoElement::PickerIcon | PseudoElement::Placeholder))
                        || (c.pseudo_element.is_some() && matches!(pseudo, PseudoElement::Marker | PseudoElement::FileSelectorButton | PseudoElement::Checkmark | PseudoElement::SelectPicker | PseudoElement::PickerIcon | PseudoElement::Placeholder))
                    {
                        return Err(SelectorError("invalid pseudo-element chain".into()));
                    }
                    c.pseudo_element = Some(pseudo);
                } else {
                    // legacy single-colon pseudo-elements (CSS1/2 syntax)
                    if let Some(Token::Ident(name)) = p.peek() {
                        match name.to_ascii_lowercase().as_str() {
                            "before" | "after" | "first-line" | "first-letter" => {
                                if p.inside_has {
                                    return Err(SelectorError("pseudo-elements are not allowed inside :has()".into()));
                                }
                                if c.pseudo_element.as_ref().is_some_and(|pe| matches!(pe, PseudoElement::Marker | PseudoElement::FileSelectorButton | PseudoElement::Checkmark | PseudoElement::SelectPicker | PseudoElement::PickerIcon | PseudoElement::Placeholder) || pe.is_details_content()) {
                                    return Err(SelectorError("invalid pseudo-element chain".into()));
                                }
                                c.pseudo_element = Some(parse_pseudo_element(p)?);
                                any = true;
                                continue;
                            }
                            _ => {}
                        }
                    }
                    c.pseudo_classes.push(parse_pseudo_class(p)?);
                }
                any = true;
            }
            _ => break,
        }
    }
    if !any {
        return Err(SelectorError("empty compound".into()));
    }
    Ok(c)
}

fn parse_attr(p: &mut SelParser) -> Result<AttrSelector, SelectorError> {
    p.skip_ws();
    // `*|name` (any namespace) and `|name` (none) match by name alone
    if matches!(p.peek(), Some(Token::Delim('*'))) && matches!(p.peek_at(1), Some(Token::Delim('|'))) {
        p.bump();
        p.bump();
    } else if matches!(p.peek(), Some(Token::Delim('|'))) {
        p.bump();
    }
    let name = match p.bump() {
        Some(Token::Ident(n)) => n.to_ascii_lowercase(),
        t => return Err(SelectorError(format!("expected attr name, got {:?}", t))),
    };
    p.skip_ws();
    let mut op = AttrOp::Exists;
    let mut value = String::new();
    let mut case_insensitive = false;
    let mut case_sensitive = false;
    // the end of the input closes an open bracket
    match p.peek() {
        Some(Token::Delim(']') | Token::Eof) | None => {
            p.bump();
            return Ok(AttrSelector {
                name,
                op,
                value,
                case_insensitive,
                case_sensitive,
            });
        }
        Some(Token::Delim('=')) => {
            p.bump();
            op = AttrOp::Equals;
        }
        Some(Token::Delim('~')) if matches!(p.peek_at(1), Some(Token::Delim('='))) => {
            p.bump();
            p.bump();
            op = AttrOp::Includes;
        }
        Some(Token::Delim('|')) if matches!(p.peek_at(1), Some(Token::Delim('='))) => {
            p.bump();
            p.bump();
            op = AttrOp::DashMatch;
        }
        Some(Token::Delim('^')) if matches!(p.peek_at(1), Some(Token::Delim('='))) => {
            p.bump();
            p.bump();
            op = AttrOp::StartsWith;
        }
        Some(Token::Delim('$')) if matches!(p.peek_at(1), Some(Token::Delim('='))) => {
            p.bump();
            p.bump();
            op = AttrOp::EndsWith;
        }
        Some(Token::Delim('*')) if matches!(p.peek_at(1), Some(Token::Delim('='))) => {
            p.bump();
            p.bump();
            op = AttrOp::Substring;
        }
        t => return Err(SelectorError(format!("bad attr operator {:?}", t))),
    }
    p.skip_ws();
    match p.bump() {
        Some(Token::Ident(v)) => value = v.clone(),
        Some(Token::Str(v)) => value = v.clone(),
        t => return Err(SelectorError(format!("expected attr value, got {:?}", t))),
    }
    p.skip_ws();
    // optional case flag
    if let Some(Token::Ident(flag)) = p.peek() {
        if flag.eq_ignore_ascii_case("i") {
            case_insensitive = true;
            p.bump();
            p.skip_ws();
        } else if flag.eq_ignore_ascii_case("s") {
            case_sensitive = true;
            p.bump();
            p.skip_ws();
        }
    }
    match p.bump() {
        Some(Token::Delim(']') | Token::Eof) | None => {}
        t => return Err(SelectorError(format!("expected ']', got {:?}", t))),
    }
    Ok(AttrSelector {
        name,
        op,
        value,
        case_insensitive,
        case_sensitive,
    })
}

/// Parse CSSOM's pseudo-element argument without accepting a full selector.
pub fn parse_pseudo_element_selector(value: &str) -> Option<PseudoElement> {
    let tokens = crate::Tokenizer::tokenize(value);
    let mut p = SelParser { tokens: &tokens, pos: 0, cue_context: false, inside_has: false };
    if !matches!(p.bump(), Some(Token::Delim(':'))) {
        return None;
    }
    let double_colon = matches!(p.peek(), Some(Token::Delim(':')));
    if double_colon {
        p.bump();
    }
    let mut pseudo = parse_pseudo_element(&mut p).ok()?;
    if !double_colon
        && !matches!(pseudo, PseudoElement::Before | PseudoElement::After
            | PseudoElement::FirstLetter | PseudoElement::FirstLine)
    {
        return None;
    }
    if pseudo == PseudoElement::DetailsContent
        && matches!(p.peek(), Some(Token::Delim(':')))
        && matches!(p.peek_at(1), Some(Token::Delim(':')))
    {
        p.bump();
        p.bump();
        pseudo = match parse_pseudo_element(&mut p).ok()? {
            PseudoElement::Before => PseudoElement::DetailsContentBefore,
            PseudoElement::After => PseudoElement::DetailsContentAfter,
            _ => return None,
        };
    }
    matches!(p.peek(), None | Some(Token::Eof)).then_some(pseudo)
}

fn parse_pseudo_element(p: &mut SelParser) -> Result<PseudoElement, SelectorError> {
    match p.bump() {
        Some(Token::Ident(name)) => match name.to_ascii_lowercase().as_str() {
            "before" => Ok(PseudoElement::Before),
            "after" => Ok(PseudoElement::After),
            "marker" => Ok(PseudoElement::Marker),
            "first-line" => Ok(PseudoElement::FirstLine),
            "first-letter" => Ok(PseudoElement::FirstLetter),
            "backdrop" => Ok(PseudoElement::Backdrop),
            "details-content" => Ok(PseudoElement::DetailsContent),
            "file-selector-button" => Ok(PseudoElement::FileSelectorButton),
            "checkmark" => Ok(PseudoElement::Checkmark),
            "picker-icon" => Ok(PseudoElement::PickerIcon),
            "placeholder" => Ok(PseudoElement::Placeholder),
            other => Err(SelectorError(format!("unknown pseudo-element ::{}", other))),
        },
        Some(Token::Function(name)) if name.eq_ignore_ascii_case("picker") => {
            let args = consume_function_args(p);
            let mut words = args.iter().filter(|token| !matches!(token, Token::WhiteSpace));
            match (words.next(), words.next()) {
                (Some(Token::Ident(kind)), None) if kind.eq_ignore_ascii_case("select") => Ok(PseudoElement::SelectPicker),
                _ => Err(SelectorError("invalid ::picker() argument".into())),
            }
        }
        t => Err(SelectorError(format!("expected pseudo-element, got {:?}", t))),
    }
}

fn parse_pseudo_class(p: &mut SelParser) -> Result<PseudoClass, SelectorError> {
    // the tokenizer emits `name(` as a single Function token
    let (name, args) = match p.bump() {
        Some(Token::Function(f)) => {
            let args = consume_function_args(p);
            (f.to_ascii_lowercase(), Some(args))
        }
        Some(Token::Ident(n)) => (n.to_ascii_lowercase(), None),
        t => return Err(SelectorError(format!("expected pseudo-class, got {:?}", t))),
    };
    if let Some(args) = args {
        return match name.as_str() {
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let ab = parse_an_plus_b(&crate::values::tokens_to_string(&args))?;
                Ok(match name.as_str() {
                    "nth-child" => PseudoClass::NthChild(ab),
                    "nth-last-child" => PseudoClass::NthLastChild(ab),
                    "nth-of-type" => PseudoClass::NthOfType(ab),
                    _ => PseudoClass::NthLastOfType(ab),
                })
            }
            "dir" => match crate::values::tokens_to_string(&args).trim().to_ascii_lowercase().as_str() {
                "ltr" => Ok(PseudoClass::Dir(donnatella_dom::Directionality::Ltr)),
                "rtl" => Ok(PseudoClass::Dir(donnatella_dom::Directionality::Rtl)),
                _ => Err(SelectorError("invalid :dir() argument".into())),
            },
            "state" => {
                let mut names = args.iter().filter(|token| !matches!(token, Token::WhiteSpace));
                match (names.next(), names.next()) {
                    (Some(Token::Ident(state)), None) => Ok(PseudoClass::State(state.clone())),
                    _ => Err(SelectorError("invalid :state() argument".into())),
                }
            }
            "lang" => {
                let ranges: Vec<String> = crate::values::tokens_to_string(&args).split(',')
                    .map(|range| range.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
                    .collect();
                if ranges.iter().any(|range| range.is_empty() || range.contains(char::is_whitespace)) {
                    return Err(SelectorError("invalid :lang() argument".into()));
                }
                Ok(PseudoClass::Lang(ranges))
            }
            "not" | "is" | "where" => {
                let sels = if name == "not" {
                    parse_selectors(&args, p.cue_context, p.inside_has)?
                } else {
                    parse_forgiving_selectors(&args, p.cue_context, p.inside_has)
                };
                if sels.iter().any(|selector| selector.pseudo_element().is_some_and(PseudoElement::is_webvtt)) {
                    return Err(SelectorError("::cue is not allowed in a pseudo-class argument".into()));
                }
                Ok(match name.as_str() {
                    "not" => PseudoClass::Not(sels),
                    "is" => PseudoClass::Is(sels),
                    _ => PseudoClass::Where(sels),
                })
            }
            "host" => Ok(PseudoClass::Host(Some(Box::new(parse_shadow_selector_argument(&args, p.inside_has)?)))),
            "has" if p.inside_has => Err(SelectorError("nested :has()".into())),
            "has" => Ok(PseudoClass::Has(parse_relative_selectors(&args, p.cue_context)?)),
            other => Err(SelectorError(format!("unknown functional pseudo :{}(...)", other))),
        };
    }
    Ok(match name.as_str() {
        "first-child" => PseudoClass::FirstChild,
        "last-child" => PseudoClass::LastChild,
        "only-child" => PseudoClass::OnlyChild,
        "first-of-type" => PseudoClass::FirstOfType,
        "last-of-type" => PseudoClass::LastOfType,
        "only-of-type" => PseudoClass::OnlyOfType,
        "empty" => PseudoClass::Empty,
        "root" => PseudoClass::Root,
        "defined" => PseudoClass::Defined,
        "host" => PseudoClass::Host(None),
        "modal" => PseudoClass::Modal,
        "popover-open" => PseudoClass::PopoverOpen,
        "open" => PseudoClass::Open,
        "hover" => PseudoClass::Hover,
        "active" => PseudoClass::Active,
        "focus" | "focus-visible" => PseudoClass::Focus,
        "target" => PseudoClass::Target,
        "link" => PseudoClass::Link,
        "visited" => PseudoClass::Visited,
        "default" => PseudoClass::Default,
        "checked" => PseudoClass::Checked,
        "indeterminate" => PseudoClass::Indeterminate,
        "valid" => PseudoClass::Valid,
        "invalid" => PseudoClass::Invalid,
        "in-range" => PseudoClass::InRange,
        "out-of-range" => PseudoClass::OutOfRange,
        "disabled" => PseudoClass::Disabled,
        "enabled" => PseudoClass::Enabled,
        "past" if p.cue_context => PseudoClass::CuePast,
        "future" if p.cue_context => PseudoClass::CueFuture,
        other => return Err(SelectorError(format!("unknown pseudo-class :{}", other))),
    })
}

fn parse_shadow_selector_argument(tokens: &[Token], inside_has: bool) -> Result<Compound, SelectorError> {
    let mut selectors = parse_selectors(tokens, false, inside_has)?;
    let mut selector = selectors.pop().ok_or_else(|| SelectorError("empty shadow selector argument".into()))?;
    if !selectors.is_empty() || selector.compounds.len() != 1
        || selector.pseudo_element().is_some() || selector.compounds[0].slotted.is_some()
    {
        return Err(SelectorError("expected a single compound selector".into()));
    }
    Ok(selector.compounds.pop().expect("one compound"))
}

fn parse_cue_argument(p: &mut SelParser, cue_context: bool) -> Result<Selector, SelectorError> {
    let mut depth = 0;
    let start = p.pos;
    while let Some(token) = p.bump() {
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') if depth == 0 => {
                let mut selectors = parse_selectors(&p.tokens[start..p.pos - 1], cue_context, false)?;
                if selectors.len() == 1 && selectors[0].compounds.iter().all(|compound| {
                    compound.pseudo_element.is_none() && compound.slotted.is_none()
                }) {
                    return Ok(selectors.remove(0));
                }
                break;
            }
            Token::Delim(')') => depth -= 1,
            _ => {}
        }
    }
    Err(SelectorError("expected one selector in a WebVTT pseudo-element".into()))
}

fn consume_function_args(p: &mut SelParser) -> Vec<Token> {
    let mut args = Vec::new();
    let mut depth = 1;
    loop {
        match p.bump() {
            None => break,
            Some(Token::Delim(')')) => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                args.push(Token::Delim(')'));
            }
            Some(t @ (Token::Delim('(') | Token::Function(_))) => {
                depth += 1;
                args.push(t.clone());
            }
            Some(t) => args.push(t.clone()),
        }
    }
    args
}

/// Parse the `an+b` microsyntax (e.g. "odd", "even", "3n+1", "-n+6", "5").
pub fn parse_an_plus_b(input: &str) -> Result<AnPlusB, SelectorError> {
    let s: String = input.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if s == "odd" {
        return Ok(AnPlusB { a: 2, b: 1 });
    }
    if s == "even" {
        return Ok(AnPlusB { a: 2, b: 0 });
    }
    if let Some(idx) = s.find('n') {
        let a_str = &s[..idx];
        let b_str = &s[idx + 1..];
        let a = if a_str.is_empty() || a_str == "+" {
            1
        } else if a_str == "-" {
            -1
        } else {
            a_str
                .parse::<i32>()
                .map_err(|_| SelectorError(format!("bad an+b: {}", input)))?
        };
        let b = if b_str.is_empty() {
            0
        } else {
            b_str
                .parse::<i32>()
                .map_err(|_| SelectorError(format!("bad an+b: {}", input)))?
        };
        Ok(AnPlusB { a, b })
    } else {
        let b = s
            .parse::<i32>()
            .map_err(|_| SelectorError(format!("bad an+b: {}", input)))?;
        Ok(AnPlusB { a: 0, b })
    }
}

impl Selector {
    pub fn specificity(&self) -> Specificity {
        let mut s = Specificity::ZERO;
        for c in &self.compounds {
            s.add(&c.specificity());
        }
        s
    }
}

impl Compound {
    fn specificity(&self) -> Specificity {
        let c = self;
        let mut s = Specificity::ZERO;
        if c.id.is_some() {
            s.a += 1;
        }
        // Functional selector lists contribute through their arguments.
        let pseudo_classes = c.pseudo_classes.iter()
            .filter(|pc| !matches!(pc, PseudoClass::Not(_) | PseudoClass::Is(_) | PseudoClass::Where(_) | PseudoClass::Has(_)));
        s.b += c.classes.len() as u32 + c.attrs.len() as u32 + pseudo_classes.count() as u32;
        if c.type_selector.is_some() {
            s.c += 1;
        }
        s.c += match c.pseudo_element {
            None => 0,
            Some(PseudoElement::DetailsContentBefore | PseudoElement::DetailsContentAfter) => 2,
            Some(_) => 1,
        };
        if let Some(selector) = &c.cue_selector {
            s.add(&selector.specificity());
        }
        if let Some(slotted) = &c.slotted {
            s.c += 1;
            s.add(&slotted.specificity());
        }
        // :not(), :is(), and :has() take the maximum argument specificity.
        for pc in &c.pseudo_classes {
            match pc {
                PseudoClass::Not(sels) | PseudoClass::Is(sels) => {
                    if let Some(max) = sels.iter().map(|s| s.specificity()).max() {
                        s.add(&max);
                    }
                }
                PseudoClass::Has(sels) => {
                    if let Some(max) = sels.iter().map(|relative| relative.selector.specificity()).max() {
                        s.add(&max);
                    }
                }
                PseudoClass::Where(_) => {} // zero specificity
                PseudoClass::Host(Some(argument)) => s.add(&argument.specificity()),
                _ => {}
            }
        }
        s
    }
}

// ---- matching ---------------------------------------------------------------

/// Timestamp-relative state of one WebVTT node.
#[derive(Clone, Copy, Debug, Default)]
pub struct CueTiming {
    pub past: bool,
    pub future: bool,
}

/// Dynamic pseudo-class state supplied at match time.
#[derive(Clone, Copy, Debug, Default)]
pub struct PseudoState<'a> {
    pub hover: bool,
    pub active: bool,
    pub focus: bool,
    pub visited_link: Option<NodeId>,
    pub cue_timing: Option<&'a HashMap<NodeId, CueTiming>>,
}

/// Does `selector` match element `el` in `doc`?
pub fn matches_selector(doc: &Document, el: NodeId, sel: &Selector, state: &PseudoState<'_>) -> bool {
    if !matches!(doc.kind(el), NodeKind::Element { .. }) {
        return false;
    }
    // right-to-left matching
    match_from(doc, el, sel, sel.compounds.len() - 1, state, None)
}

#[derive(Clone, Copy)]
struct ShadowScope {
    root: NodeId,
    host: NodeId,
}

pub(crate) fn matches_scoped_selector(
    doc: &Document, el: NodeId, sel: &Selector, state: &PseudoState<'_>, root: NodeId,
) -> bool {
    let Some(host) = doc.shadow_host(root) else { return false };
    let last = sel.compounds.len() - 1;
    if sel.compounds[last].slotted.is_none() && el != host && doc.tree_root(el) != root {
        return false;
    }
    match_from(doc, el, sel, last, state, Some(ShadowScope { root, host }))
}

fn match_from(
    doc: &Document, mut el: NodeId, sel: &Selector, idx: usize, state: &PseudoState<'_>, scope: Option<ShadowScope>,
) -> bool {
    let compound = &sel.compounds[idx];
    if let Some(argument) = &compound.slotted {
        let Some(scope) = scope else { return false };
        if !match_compound(doc, el, argument, state, None) {
            return false;
        }
        let Some(slot) = std::iter::successors(doc.assigned_slot(el), |&node| doc.assigned_slot(node))
            .find(|&slot| doc.tree_root(slot) == scope.root)
        else {
            return false;
        };
        el = slot;
    }
    if !match_compound(doc, el, compound, state, scope) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    let comb = &sel.combinators[idx - 1];
    let parent = |node| {
        if scope.is_some_and(|scope| node == scope.host) {
            return None;
        }
        doc.parent(node).map(|parent| {
            scope.filter(|scope| parent == scope.root).map_or(parent, |scope| scope.host)
        })
    };
    match comb {
        Combinator::Child => {
            if let Some(p) = parent(el) {
                if matches!(doc.kind(p), NodeKind::Element { .. }) {
                    return match_from(doc, p, sel, idx - 1, state, scope);
                }
            }
            false
        }
        Combinator::Descendant => {
            let mut p = parent(el);
            while let Some(id) = p {
                if matches!(doc.kind(id), NodeKind::Element { .. })
                    && match_from(doc, id, sel, idx - 1, state, scope)
                {
                    return true;
                }
                p = parent(id);
            }
            false
        }
        Combinator::NextSibling | Combinator::LaterSibling => {
            if scope.is_some_and(|scope| el == scope.host) { return false; }
            let Some(p) = doc.parent(el) else { return false };
            let siblings = doc.children(p);
            let Some(position) = siblings.iter().position(|&node| node == el) else { return false };
            let mut previous = siblings[..position].iter().rev().copied()
                .filter(|&node| doc.kind(node).is_element());
            let matches = |sibling| match_from(doc, sibling, sel, idx - 1, state, scope);
            if *comb == Combinator::NextSibling {
                previous.next().is_some_and(matches)
            } else {
                previous.any(matches)
            }
        }
    }
}

fn match_relative_from(
    doc: &Document, anchor: NodeId, selector: &Selector, index: usize, relation: &Combinator,
    state: &PseudoState<'_>, scope: Option<ShadowScope>,
) -> bool {
    let matches = |node| {
        match_compound(doc, node, &selector.compounds[index], state, scope)
            && selector.combinators.get(index).is_none_or(|next| {
                match_relative_from(doc, node, selector, index + 1, next, state, scope)
            })
    };
    let children_of = |node| {
        let parent = scope.filter(|scope| node == scope.host).map_or(node, |scope| scope.root);
        doc.children(parent)
    };
    match relation {
        Combinator::Child => children_of(anchor).iter().copied()
            .any(|node| doc.is_element(node) && matches(node)),
        Combinator::Descendant => {
            let mut stack: Vec<_> = children_of(anchor).iter().rev().copied().collect();
            while let Some(node) = stack.pop() {
                if doc.is_element(node) && matches(node) {
                    return true;
                }
                stack.extend(children_of(node).iter().rev().copied());
            }
            false
        }
        Combinator::NextSibling | Combinator::LaterSibling => {
            if scope.is_some_and(|scope| anchor == scope.host) {
                return false;
            }
            let mut next = sibling_elements(doc, anchor).skip_while(|&node| node != anchor).skip(1);
            if *relation == Combinator::NextSibling {
                next.next().is_some_and(matches)
            } else {
                next.any(matches)
            }
        }
    }
}

fn sibling_elements(doc: &Document, el: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
    doc.parent(el)
        .into_iter()
        .flat_map(|parent| doc.children(parent).iter().copied())
        .filter(|&node| doc.kind(node).is_element())
}

fn element_index(mut siblings: impl Iterator<Item = NodeId>, el: NodeId) -> i32 {
    siblings.position(|node| node == el).map_or(1, |index| index as i32 + 1)
}

fn type_index(doc: &Document, el: NodeId) -> (i32, i32) {
    // (1-based index among same-tag siblings, total same-tag count)
    let name = doc.element_name(el).unwrap_or("").to_ascii_lowercase();
    if let Some(p) = doc.parent(el) {
        let same: Vec<NodeId> = doc
            .children(p)
            .iter()
            .copied()
            .filter(|&c| {
                matches!(doc.kind(c), NodeKind::Element { .. })
                    && doc.element_name(c).unwrap_or("").to_ascii_lowercase() == name
            })
            .collect();
        let idx = same.iter().position(|&c| c == el).map(|i| i as i32 + 1).unwrap_or(1);
        (idx, same.len() as i32)
    } else {
        (1, 1)
    }
}

/// Whether a whitespace-separated list contains `word`. Matching spends much
/// of its time here, so this compares bytes instead of decoding characters.
fn has_word(list: &str, word: &str) -> bool {
    !word.is_empty() && list.len() >= word.len()
        && list.as_bytes().split(|byte| byte.is_ascii_whitespace()).any(|own| own == word.as_bytes())
}

fn match_compound(doc: &Document, el: NodeId, c: &Compound, state: &PseudoState<'_>, scope: Option<ShadowScope>) -> bool {
    if c.pseudo_element.as_ref().is_some_and(PseudoElement::is_webvtt) {
        return false;
    }
    if scope.is_some_and(|scope| el == scope.host)
        && (c.type_selector.is_some() || c.id.is_some() || !c.classes.is_empty() || !c.attrs.is_empty()
            || !c.pseudo_classes.iter().any(|pseudo| matches!(pseudo, PseudoClass::Host(_) | PseudoClass::Is(_) | PseudoClass::Where(_))))
    {
        return false;
    }
    if c.no_namespace && !matches!(doc.element_namespace(el), Some(Namespace::Other(uri)) if uri.is_empty()) {
        return false;
    }
    if let Some(t) = &c.type_selector {
        // type selectors are lowercased when parsed
        if !doc.element_name(el).is_some_and(|n| n.eq_ignore_ascii_case(t)) {
            return false;
        }
    }
    if let Some(id) = &c.id {
        if doc.get_attribute(el, "id") != Some(id.as_str()) {
            return false;
        }
    }
    for class in &c.classes {
        let have = doc
            .get_attribute(el, "class")
            .map(|v| has_word(v, class))
            .unwrap_or(false);
        if !have {
            return false;
        }
    }
    for a in &c.attrs {
        if !match_attr(doc, el, a) {
            return false;
        }
    }
    for pc in &c.pseudo_classes {
        if !match_pseudo(doc, el, pc, state, scope) {
            return false;
        }
    }
    true
}

const HTML_CASELESS_VALUES: [&str; 46] = [
    "accept", "accept-charset", "align", "alink", "axis", "bgcolor", "charset", "checked",
    "clear", "codetype", "color", "compact", "declare", "defer", "dir", "direction", "disabled",
    "enctype", "face", "frame", "hreflang", "http-equiv", "lang", "language", "link", "media",
    "method", "multiple", "nohref", "noresize", "noshade", "nowrap", "readonly", "rel", "rev",
    "rules", "scope", "scrolling", "selected", "shape", "target", "text", "type", "valign",
    "valuetype", "vlink",
];

fn match_attr(doc: &Document, el: NodeId, a: &AttrSelector) -> bool {
    let v = match doc.get_attribute(el, &a.name) {
        Some(v) => v,
        None => return false,
    };
    // HTML compares these attributes' values without case in HTML documents
    let folded = a.case_insensitive || !a.case_sensitive && !doc.is_xml
        && matches!(doc.element_namespace(el), Some(Namespace::Html))
        && HTML_CASELESS_VALUES.binary_search(&a.name.as_str()).is_ok();
    let (v, want): (Cow<'_, str>, Cow<'_, str>) = if folded {
        (v.to_ascii_lowercase().into(), a.value.to_ascii_lowercase().into())
    } else {
        (v.into(), a.value.as_str().into())
    };
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => v == want,
        AttrOp::Includes => has_word(&v, &want),
        AttrOp::DashMatch => v == want || v.strip_prefix(&*want).is_some_and(|rest| rest.starts_with('-')),
        AttrOp::StartsWith => !want.is_empty() && v.starts_with(&*want),
        AttrOp::EndsWith => !want.is_empty() && v.ends_with(&*want),
        AttrOp::Substring => !want.is_empty() && v.contains(&*want),
    }
}

/// The content language of an element, in lower case: the nearest `lang` or
/// `xml:lang` attribute on it or an ancestor.
fn language(doc: &Document, el: NodeId) -> Option<String> {
    std::iter::successors(Some(el), |&node| doc.parent(node))
        .find_map(|node| {
            let attributes = doc.attributes(node)?;
            let named = |namespaced: bool| {
                attributes.iter().find(|attribute| {
                    if namespaced {
                        attribute.namespace == Some(Namespace::Xml) && attribute.name.ends_with("lang")
                    } else {
                        attribute.namespace.is_none() && attribute.name == "lang"
                    }
                })
            };
            named(true).or_else(|| named(false)).map(|attribute| attribute.value.to_ascii_lowercase())
        })
}

fn match_pseudo(doc: &Document, el: NodeId, pc: &PseudoClass, state: &PseudoState<'_>, scope: Option<ShadowScope>) -> bool {
    match pc {
        PseudoClass::CuePast => state.cue_timing.and_then(|timings| timings.get(&el)).is_some_and(|timing| timing.past),
        PseudoClass::CueFuture => state.cue_timing.and_then(|timings| timings.get(&el)).is_some_and(|timing| timing.future),
        PseudoClass::FirstChild => sibling_elements(doc, el).next().is_none_or(|node| node == el),
        PseudoClass::LastChild => sibling_elements(doc, el).next_back().is_none_or(|node| node == el),
        PseudoClass::OnlyChild => sibling_elements(doc, el).nth(1).is_none(),
        PseudoClass::NthChild(ab) => ab.matches(element_index(sibling_elements(doc, el), el)),
        PseudoClass::NthLastChild(ab) => ab.matches(element_index(sibling_elements(doc, el).rev(), el)),
        PseudoClass::FirstOfType => type_index(doc, el).0 == 1,
        PseudoClass::LastOfType => {
            let (i, n) = type_index(doc, el);
            i == n
        }
        PseudoClass::OnlyOfType => type_index(doc, el).1 == 1,
        PseudoClass::NthOfType(ab) => ab.matches(type_index(doc, el).0),
        PseudoClass::NthLastOfType(ab) => {
            let (i, n) = type_index(doc, el);
            ab.matches(n - i + 1)
        }
        PseudoClass::Empty => {
            doc.children(el).iter().all(|&c| {
                matches!(doc.kind(c), NodeKind::Comment { .. })
                    || matches!(doc.kind(c), NodeKind::Text { data } | NodeKind::Cdata { data } if data.is_empty())
            })
        }
        PseudoClass::Dir(direction) => doc.directionality(el) == *direction,
        PseudoClass::Lang(ranges) => language(doc, el).is_some_and(|language| {
            ranges.iter().any(|range| {
                language.strip_prefix(range.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
        }),
        PseudoClass::Root => doc.parent(el) == Some(donnatella_dom::DOCUMENT_NODE),
        PseudoClass::Defined => doc.is_defined_element(el),
        PseudoClass::State(state) => doc.has_custom_state(el, state),
        PseudoClass::Host(argument) => scope.is_some_and(|scope| scope.host == el)
            && argument.as_ref().is_none_or(|argument| match_compound(doc, el, argument, state, None)),
        PseudoClass::Modal => doc.is_modal_dialog(el),
        PseudoClass::PopoverOpen => doc.is_popover_open(el),
        PseudoClass::Open => doc.open_select_picker() == Some(el)
            || (doc.is_html_element(el, "details") || doc.is_html_element(el, "dialog")) && doc.has_attribute(el, "open"),
        PseudoClass::Not(sels) => !sels
            .iter()
            .any(|s| match_from(doc, el, s, s.compounds.len() - 1, state, scope)),
        PseudoClass::Is(sels) | PseudoClass::Where(sels) => sels
            .iter()
            .any(|s| match_from(doc, el, s, s.compounds.len() - 1, state, scope)),
        PseudoClass::Has(sels) => sels.iter().any(|relative| {
            match_relative_from(doc, el, &relative.selector, 0, &relative.leading, state, scope)
        }),
        PseudoClass::Hover => state.hover || doc.is_pointer_hovered(el),
        PseudoClass::Active => state.active || doc.is_pointer_active(el),
        PseudoClass::Focus => state.focus,
        PseudoClass::Target => doc.fragment_target() == Some(el),
        PseudoClass::Link => {
            matches!(doc.element_name(el), Some("a") | Some("area"))
                && doc.has_attribute(el, "href") && state.visited_link != Some(el)
        }
        PseudoClass::Visited => state.visited_link == Some(el),
        PseudoClass::Default => {
            doc.is_html_element(el, "option") && doc.has_attribute(el, "selected")
                || (doc.is_input_type(el, "checkbox") || doc.is_input_type(el, "radio"))
                    && doc.has_attribute(el, "checked")
                || doc.is_submit_button(el) && doc.form_owner(el)
                    .is_some_and(|form| doc.default_form_submitter(form) == Some(el))
        }
        PseudoClass::Indeterminate => doc.progress(el).is_some_and(|progress| progress.value.is_none())
            || doc.is_input_type(el, "checkbox") && doc.input_indeterminate(el)
            || doc.is_input_type(el, "radio") && !doc.input_checked(el) && doc.checked_radio_peer(el).is_none(),
        PseudoClass::Valid => doc.element_constraint_validity(el) == Some(true),
        PseudoClass::Invalid => doc.element_constraint_validity(el) == Some(false),
        PseudoClass::InRange | PseudoClass::OutOfRange => doc.will_validate(el)
            && doc.input_range_validity(el).is_some_and(|validity| {
                validity.out_of_range() == matches!(pc, PseudoClass::OutOfRange)
            }),
        PseudoClass::Checked => {
            (matches!(doc.element_name(el), Some("input"))
                && doc
                    .get_attribute(el, "type")
                    .map(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio"))
                    .unwrap_or(false)
                && doc.input_checked(el))
                || doc.is_html_element(el, "option") && doc.option_selected(el)
        }
        PseudoClass::Disabled => doc.form_control_disabled(el),
        PseudoClass::Enabled => doc.supports_disabled_state(el) && !doc.form_control_disabled(el),
    }
}

/// Specificity of a selector list = max of its selectors.
pub fn selector_list_matches(
    doc: &Document,
    el: NodeId,
    sels: &[Selector],
    state: &PseudoState<'_>,
) -> bool {
    sels.iter().any(|s| matches_selector(doc, el, s, state))
}

#[cfg(test)]
mod specificity_tests {
    use super::*;

    #[test]
    fn functional_pseudo_classes_count_only_their_arguments() {
        let specificity = |text: &str| {
            let list = parse_selector_list(&crate::Tokenizer::tokenize(text)).unwrap();
            let s = list[0].specificity();
            (s.a, s.b, s.c)
        };
        assert_eq!(specificity("dialog:not([open])"), (0, 1, 1));
        assert_eq!(specificity(":is(#a, b):first-child"), (1, 1, 0));
        assert_eq!(specificity("p:where(.a)"), (0, 0, 1));
    }
}
