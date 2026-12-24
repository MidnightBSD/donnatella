//! # loom-css (phase 2)
//!
//! CSS for the loom engine: tokenizer ([CSS Syntax 3]), parser for
//! stylesheets and inline styles, selector parsing + specificity + matching
//! against a [`loom_dom::Document`], and the cascade with inheritance
//! producing per-element [`ComputedStyle`]s for `loom-layout`.
//!
//! Depends only on `loom-dom`; testable standalone:
//!
//! ```
//! let doc = loom_html::parse("<p class=\"x\">hi</p>");
//! let styles = loom_css::compute_styles(&doc, "p.x { color: red; }");
//! let p = doc.get_elements_by_tag_name("p")[0];
//! assert_eq!(styles[&p].get("color"), Some("red"));
//! ```

pub mod cascade;
pub mod colors;
pub mod parse;
pub mod parser;
pub mod selector;
pub mod tokenizer;
pub mod values;

pub use cascade::{compute_styles, ComputedStyle, StyleEngine};
pub use parse::{expand_box, font_from_props, parse_color, parse_length, parse_length_raw, split_shorthand, Color, FontSpec, Length};
pub use parser::{parse_declarations, parse_stylesheet, ParseError, Parser};
pub use selector::{
    matches_selector, parse_an_plus_b, parse_selector_list, AnPlusB, AttrSelector, Combinator,
    Compound, PseudoClass, PseudoElement, PseudoState, Selector, SelectorError, Specificity,
};
pub use tokenizer::{Token, Tokenizer};
pub use values::{
    tokens_to_string, AtRule, AtRuleBlock, Declaration, QualifiedRule, Rule, Stylesheet,
};
