//! Cascade and computed styles.
//!
//! Collects declarations from all stylesheets (and inline `style`
//! attributes), matches selectors against the DOM, resolves conflicts by
//! (importance, inline-style, specificity, source order), then applies
//! inheritance for inherited properties.

use crate::parser;
use crate::selector::{self, PseudoState, Selector, Specificity};
use crate::values::{tokens_to_string, AtRuleBlock, Declaration, Rule, Stylesheet};
use donnatella_dom::{Document, NodeId};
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
}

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
}

impl StyleEngine {
    pub fn new() -> Self {
        StyleEngine {
            sheets: Vec::new(),
            flat_rules: Vec::new(),
        }
    }

    pub fn add_stylesheet_text(&mut self, css: &str) {
        let sheet = parser::parse_stylesheet(css);
        self.add_stylesheet(sheet);
    }

    pub fn add_stylesheet(&mut self, sheet: Stylesheet) {
        self.flat_rules.clear();
        self.sheets.push(sheet);
        for sheet in &self.sheets {
            collect_rules(&sheet.rules, &mut self.flat_rules);
        }
    }

    /// Compute styles for every element in the document, in document order
    /// (so parents are resolved before children for inheritance).
    pub fn compute_all(&self, doc: &Document) -> BTreeMap<NodeId, ComputedStyle> {
        let mut out: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        let state = PseudoState::default();
        for el in doc.get_elements_by_tag_name("*") {
            let mut matched: Vec<MatchedDeclaration> = Vec::new();
            let mut order: u64 = 0;
            for rule in &self.flat_rules {
                if selector::selector_list_matches(doc, el, &rule.selectors, &state) {
                    for d in &rule.declarations {
                        matched.push(MatchedDeclaration {
                            decl: d.clone(),
                            specificity: rule.specificity,
                            order,
                            important: d.important,
                            inline: false,
                        });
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
            let mut winners: BTreeMap<String, (String, Rank)> = BTreeMap::new();
            for m in &matched {
                let rank: Rank = (m.important, m.inline, m.specificity, m.order);
                let better = match winners.get(&m.decl.name) {
                    None => true,
                    Some((_, existing)) => rank > *existing,
                };
                if better {
                    winners.insert(m.decl.name.clone(), (tokens_to_string(&m.decl.value), rank));
                }
            }
            let mut cs = ComputedStyle {
                props: winners
                    .into_iter()
                    .map(|(k, (v, _))| (k, v))
                    .collect(),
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
        }
        out
    }
}

impl Default for StyleEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn collect_rules(rules: &[Rule], out: &mut Vec<OwnedRule>) {
    for rule in rules {
        match rule {
            Rule::Qualified(q) => {
                if let Ok(sels) = selector::parse_selector_list(&q.prelude) {
                    let spec = sels
                        .iter()
                        .map(|s| s.specificity())
                        .max()
                        .unwrap_or(Specificity::ZERO);
                    out.push(OwnedRule {
                        selectors: sels,
                        specificity: spec,
                        declarations: q.block.clone(),
                    });
                }
            }
            Rule::At(a) => {
                if let AtRuleBlock::Rules(rs) = &a.block {
                    collect_rules(rs, out);
                }
            }
        }
    }
}

/// Convenience: parse `css`, style `doc`, return computed styles.
pub fn compute_styles(doc: &Document, css: &str) -> BTreeMap<NodeId, ComputedStyle> {
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(css);
    engine.compute_all(doc)
}
