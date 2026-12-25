//! Cascade and computed styles.
//!
//! Collects declarations from all stylesheets (and inline `style`
//! attributes), matches selectors against the DOM, resolves conflicts by
//! (importance, inline-style, specificity, source order), then applies
//! inheritance for inherited properties.

use crate::parser;
use crate::selector::{self, PseudoState, Selector, Specificity};
use crate::tokenizer::Token;
use crate::values::{tokens_to_string, AtRuleBlock, ComponentValue, Declaration, Rule, Stylesheet};
use donnatella_dom::{Document, NodeId};
use std::cell::Cell;
use std::collections::BTreeMap;

/// A resolved style for one element: property name -> CSS text value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComputedStyle {
    pub props: BTreeMap<String, String>,
}

impl ComputedStyle {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.props.get(&name.to_ascii_lowercase()).map(|s| s.as_str())
    }
}

struct OwnedRule {
    selectors: Vec<Selector>,
    specificity: Specificity,
    declarations: Vec<Declaration>,
    /// enclosing `@media` preludes (AND-ed); empty = always applies
    media: Vec<Vec<ComponentValue>>,
    /// set for `:before`/`:after` rules: declarations style the pseudo
    /// element, not the originating element
    pseudo: Option<crate::selector::PseudoElement>,
}

#[derive(Clone)]
struct MatchedDeclaration {
    decl: Declaration,
    specificity: Specificity,
    order: u64,
    important: bool,
    inline: bool,
}

/// Cascade rank: higher wins. Order: important > inline > specificity > order.
type Rank = (bool, bool, Specificity, u64);

/// Properties that inherit by default (CSS 2.1 inherited set + common CSS3).
pub fn is_inherited_property(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "font-family"
            | "font-size"
            | "font-style"
            | "font-weight"
            | "font-variant"
            | "line-height"
            | "letter-spacing"
            | "word-spacing"
            | "text-align"
            | "text-indent"
            | "text-decoration"
            | "text-transform"
            | "white-space"
            | "visibility"
            | "cursor"
            | "direction"
            | "list-style-type"
            | "list-style-position"
            | "border-collapse"
            | "border-spacing"
            | "quotes"
            | "orphans"
            | "widows"
            | "empty-cells"
            | "caption-side"
    )
}

pub struct StyleEngine {
    pub sheets: Vec<Stylesheet>,
    flat_rules: Vec<OwnedRule>,
    /// viewport width used to evaluate `@media` min/max-width; `None`
    /// (the default) applies all media rules unconditionally
    viewport_width: Cell<Option<f64>>,
    /// viewport height for `@media` height features / orientation
    viewport_height: Cell<Option<f64>>,
}

impl StyleEngine {
    pub fn new() -> Self {
        StyleEngine {
            sheets: Vec::new(),
            flat_rules: Vec::new(),
            viewport_width: Cell::new(None),
            viewport_height: Cell::new(None),
        }
    }

    /// Set the viewport width used for `@media (min-width: ...)` evaluation.
    pub fn set_viewport_width(&self, width: f64) {
        self.viewport_width.set(Some(width));
    }

    /// Set the viewport height used for `@media (min-height: ...)` and
    /// `orientation` evaluation.
    pub fn set_viewport_height(&self, height: f64) {
        self.viewport_height.set(Some(height));
    }

    pub fn add_stylesheet_text(&mut self, css: &str) {
        let sheet = parser::parse_stylesheet(css);
        self.add_stylesheet(sheet);
    }

    pub fn add_stylesheet(&mut self, sheet: Stylesheet) {
        self.flat_rules.clear();
        self.sheets.push(sheet);
        for sheet in &self.sheets {
            collect_rules(&sheet.rules, &mut self.flat_rules, &mut Vec::new());
        }
    }

    /// Compute styles for every element in the document, in document order
    /// (so parents are resolved before children for inheritance).
    pub fn compute_all(&self, doc: &Document) -> BTreeMap<NodeId, ComputedStyle> {
        self.compute_all_pseudo(doc).0
    }

    /// Like [`compute_all`], but also returns styles for `:before`/`:after`
    /// pseudo-elements, keyed by (element, pseudo element).
    pub fn compute_all_pseudo(
        &self,
        doc: &Document,
    ) -> (
        BTreeMap<NodeId, ComputedStyle>,
        BTreeMap<(NodeId, selector::PseudoElement), ComputedStyle>,
    ) {
        let mut out: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        let mut pseudo_out: BTreeMap<(NodeId, selector::PseudoElement), ComputedStyle> = BTreeMap::new();
        let state = PseudoState::default();
        for el in doc.get_elements_by_tag_name("*") {
            let mut matched: Vec<MatchedDeclaration> = Vec::new();
            let mut pseudo_matched: Vec<(selector::PseudoElement, MatchedDeclaration)> = Vec::new();
            let mut order: u64 = 0;
            for rule in &self.flat_rules {
                if !media_all_match(&rule.media, self.viewport_width.get(), self.viewport_height.get()) {
                    continue;
                }
                let hits = if rule.pseudo.is_some() {
                    rule.selectors.iter().any(|s| selector::matches_selector(doc, el, s, &state))
                } else {
                    selector::selector_list_matches(doc, el, &rule.selectors, &state)
                };
                if hits {
                    for d in &rule.declarations {
                        let m = MatchedDeclaration {
                            decl: d.clone(),
                            specificity: rule.specificity,
                            order,
                            important: d.important,
                            inline: false,
                        };
                        match &rule.pseudo {
                            Some(pe) => pseudo_matched.push((pe.clone(), m)),
                            None => matched.push(m),
                        }
                        order += 1;
                    }
                }
            }
            // inline style attribute beats any selector (unless !important
            // elsewhere, handled by the rank tuple)
            if let Some(style) = doc.get_attribute(el, "style") {
                for (i, d) in parser::parse_declarations(style).into_iter().enumerate() {
                    matched.push(MatchedDeclaration {
                        decl: d.clone(),
                        specificity: Specificity { a: 1, b: 0, c: 0 },
                        order: 1_000_000 + i as u64,
                        important: d.important,
                        inline: true,
                    });
                }
            }
            let resolve_winners = |matched: &[MatchedDeclaration]| -> BTreeMap<String, String> {
                let mut winners: BTreeMap<String, (String, Rank)> = BTreeMap::new();
                for m in matched {
                    let rank: Rank = (m.important, m.inline, m.specificity, m.order);
                    let better = match winners.get(&m.decl.name) {
                        None => true,
                        Some((_, existing)) => rank > *existing,
                    };
                    if better {
                        winners.insert(m.decl.name.clone(), (tokens_to_string(&m.decl.value), rank));
                    }
                }
                winners.into_iter().map(|(k, (v, _))| (k, v)).collect()
            };
            let mut cs = ComputedStyle {
                props: resolve_winners(&matched),
            };
            if let Some(parent) = doc.parent(el) {
                if let Some(parent_cs) = out.get(&parent) {
                    let inherited: Vec<(String, String)> = parent_cs
                        .props
                        .iter()
                        .filter(|(k, _)| is_inherited_property(k))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    for (k, v) in inherited {
                        cs.props.entry(k).or_insert(v);
                    }
                }
            }
            out.insert(el, cs);
            // pseudo-element styles (no inheritance from the element itself,
            // but they do inherit in CSS — approximate with the element style)
            for pe in [selector::PseudoElement::Before, selector::PseudoElement::After] {
                let ms: Vec<MatchedDeclaration> = pseudo_matched
                    .iter()
                    .filter(|(p, _)| *p == pe)
                    .map(|(_, m)| m.clone())
                    .collect();
                if ms.is_empty() {
                    continue;
                }
                let mut pcs = ComputedStyle {
                    props: resolve_winners(&ms),
                };
                // pseudo-elements inherit from their originating element
                if let Some(el_cs) = out.get(&el) {
                    for (k, v) in &el_cs.props {
                        if is_inherited_property(k) {
                            pcs.props.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                pseudo_out.insert((el, pe), pcs);
            }
        }
        (out, pseudo_out)
    }
}

impl Default for StyleEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn collect_rules(rules: &[Rule], out: &mut Vec<OwnedRule>, media: &mut Vec<Vec<ComponentValue>>) {
    for rule in rules {
        match rule {
            Rule::Qualified(q) => {
                if let Ok(sels) = selector::parse_selector_list(&q.prelude) {
                    // split off :before/:after selectors into their own rule
                    let (pe_sels, el_sels): (Vec<Selector>, Vec<Selector>) = sels
                        .into_iter()
                        .partition(|s| matches!(s.pseudo_element(), Some(selector::PseudoElement::Before) | Some(selector::PseudoElement::After)));
                    if !el_sels.is_empty() {
                        let spec = el_sels.iter().map(|s| s.specificity()).max().unwrap_or(Specificity::ZERO);
                        out.push(OwnedRule {
                            selectors: el_sels,
                            specificity: spec,
                            declarations: q.block.clone(),
                            media: media.clone(),
                            pseudo: None,
                        });
                    }
                    for pe in [selector::PseudoElement::Before, selector::PseudoElement::After] {
                        let subset: Vec<Selector> = pe_sels
                            .iter()
                            .filter(|s| s.pseudo_element() == Some(&pe))
                            .cloned()
                            .collect();
                        if !subset.is_empty() {
                            let spec = subset.iter().map(|s| s.specificity()).max().unwrap_or(Specificity::ZERO);
                            out.push(OwnedRule {
                                selectors: subset,
                                specificity: spec,
                                declarations: q.block.clone(),
                                media: media.clone(),
                                pseudo: Some(pe),
                            });
                        }
                    }
                }
            }
            Rule::At(a) => {
                if let AtRuleBlock::Rules(rs) = &a.block {
                    if a.name.eq_ignore_ascii_case("media") {
                        media.push(a.prelude.clone());
                        collect_rules(rs, out, media);
                        media.pop();
                    } else {
                        collect_rules(rs, out, media);
                    }
                }
            }
        }
    }
}

/// Do all enclosing `@media` preludes match the current viewport?
fn media_all_match(preludes: &[Vec<ComponentValue>], vw: Option<f64>, vh: Option<f64>) -> bool {
    preludes.iter().all(|p| media_prelude_matches(p, vw, vh))
}

/// One comma-separated media query list (OR). With no viewport width set,
/// every media block applies (legacy behavior).
fn media_prelude_matches(prelude: &[ComponentValue], vw: Option<f64>, vh: Option<f64>) -> bool {
    let vw = match vw {
        None => return true,
        Some(w) => w,
    };
    let mut groups: Vec<Vec<ComponentValue>> = vec![Vec::new()];
    for t in prelude {
        if matches!(t, Token::Delim(',')) {
            groups.push(Vec::new());
        } else {
            groups.last_mut().unwrap().push(t.clone());
        }
    }
    groups.iter().any(|g| media_query_matches(g, vw, vh))
}

/// One media query: `[not|only] mediatype? (and feature)*` — a bare feature
/// list implies media type `all`. Media types other than `all`/`screen`
/// do not match a screen renderer; unknown features do not match.
fn media_query_matches(tokens: &[ComponentValue], vw: f64, vh: Option<f64>) -> bool {
    let toks = tokens;
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < toks.len() && matches!(toks[*i], Token::WhiteSpace) {
            *i += 1;
        }
    };
    skip_ws(&mut i);
    let mut negate = false;
    if let Some(Token::Ident(id)) = toks.get(i) {
        let l = id.to_ascii_lowercase();
        if l == "not" {
            negate = true;
            i += 1;
            skip_ws(&mut i);
        } else if l == "only" {
            i += 1;
            skip_ws(&mut i);
        }
    }
    let mut result = true;
    // optional media type
    if let Some(Token::Ident(id)) = toks.get(i) {
        match id.to_ascii_lowercase().as_str() {
            "all" | "screen" => {
                i += 1;
                skip_ws(&mut i);
            }
            // print, speech, tv, projection, handheld, ... never match a screen
            // renderer; unknown identifiers don't match either
            _ => return if negate { true } else { false },
        }
    }
    // remaining: (and feature)* — bare features without a type imply `all`
    while i < toks.len() {
        match &toks[i] {
            Token::WhiteSpace => i += 1,
            Token::Ident(id) if id.eq_ignore_ascii_case("and") => {
                i += 1;
                skip_ws(&mut i);
            }
            Token::Delim('(') => {
                let mut depth = 1;
                let mut inner: Vec<Token> = Vec::new();
                i += 1;
                while i < toks.len() && depth > 0 {
                    match &toks[i] {
                        Token::Delim('(') => depth += 1,
                        Token::Delim(')') => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        t => inner.push(t.clone()),
                    }
                    i += 1;
                }
                i += 1; // past ')'
                if !media_feature_matches(&inner, vw, vh) {
                    result = false;
                    break;
                }
            }
            _ => {
                result = false;
                break;
            }
        }
    }
    if negate {
        !result
    } else {
        result
    }
}

fn media_feature_matches(inner: &[Token], vw: f64, vh: Option<f64>) -> bool {
    let colon = inner.iter().position(|t| matches!(t, Token::Delim(':')));
    let name = inner.iter().find_map(|t| match t {
        Token::Ident(id) => Some(id.to_ascii_lowercase()),
        _ => None,
    });
    let value: String = match colon {
        Some(c) => inner[c + 1..]
            .iter()
            .filter(|t| !matches!(t, Token::WhiteSpace))
            .map(|t| match t {
                Token::Ident(s) | Token::Function(s) => s.clone(),
                Token::Number(n) => n.to_string(),
                Token::Percentage(p) => format!("{}%", p),
                Token::Dimension(v, u) => format!("{}{}", v, u),
                Token::Str(s) => s.clone(),
                Token::Delim(c) => c.to_string(),
                _ => String::new(),
            })
            .collect(),
        None => String::new(),
    };
    let len = parse_media_length(&value);
    match name.as_deref() {
        Some("min-width") | Some("min-device-width") => len.map(|l| vw >= l).unwrap_or(false),
        Some("max-width") | Some("max-device-width") => len.map(|l| vw <= l).unwrap_or(false),
        Some("width") | Some("device-width") => len.map(|l| (vw - l).abs() < 0.5).unwrap_or(false),
        Some("min-height") | Some("min-device-height") => {
            vh.and_then(|h| len.map(|l| h >= l)).unwrap_or(false)
        }
        Some("max-height") | Some("max-device-height") => {
            vh.and_then(|h| len.map(|l| h <= l)).unwrap_or(false)
        }
        Some("height") | Some("device-height") => {
            vh.and_then(|h| len.map(|l| (h - l).abs() < 0.5)).unwrap_or(false)
        }
        Some("orientation") => match vh {
            Some(h) => match value.to_ascii_lowercase().as_str() {
                "landscape" => vw >= h,
                "portrait" => vw < h,
                _ => false,
            },
            None => false,
        },
        _ => false,
    }
}

fn parse_media_length(v: &str) -> Option<f64> {
    let v = v.trim();
    if let Some(px) = v.strip_suffix("px") {
        return px.parse().ok();
    }
    if let Some(em) = v.strip_suffix("em") {
        return em.parse::<f64>().ok().map(|e| e * 16.0);
    }
    if let Some(pct) = v.strip_suffix('%') {
        return pct.parse::<f64>().ok().map(|p| p / 100.0 * 1024.0);
    }
    v.parse().ok()
}

/// Convenience: parse `css`, style `doc`, return computed styles.
pub fn compute_styles(doc: &Document, css: &str) -> BTreeMap<NodeId, ComputedStyle> {
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(css);
    engine.compute_all(doc)
}
