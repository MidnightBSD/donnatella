//! # donnatella-css (phase 2)
//!
//! CSS for the donnatella engine: tokenizer ([CSS Syntax 3]), parser for
//! stylesheets and inline styles, selector parsing + specificity + matching
//! against a [`donnatella_dom::Document`], and the cascade with inheritance
//! producing per-element [`ComputedStyle`]s for `donnatella-layout`.
//!
//! Depends only on `donnatella-dom`; testable standalone:
//!
//! ```
//! let doc = donnatella_html::parse("<p class=\"x\">hi</p>");
//! let styles = donnatella_css::compute_styles(&doc, "p.x { color: red; }");
//! let p = doc.get_elements_by_tag_name("p")[0];
//! assert_eq!(styles[&p].get("color"), Some("red"));
//! ```

pub mod table_values;
pub mod cascade;
pub mod colors;
pub mod counters;
mod borders;
mod lists;
pub mod logical;
pub mod inset;
mod condition;
pub use condition::supports_condition;
pub mod cursor;
mod grid;
pub use grid::{
    GRID_TEMPLATE_LONGHANDS, grid_template_longhand, grid_template_longhands, grid_template_pending,
    parse_grid_template_areas, serialize_grid_template,
};
pub mod math;
mod media_query;
pub use media_query::serialize_media_queries;
mod object_style;
pub use object_style::{ObjectFit, ObjectPosition};
mod color_input;
mod color_space;
pub use color_input::{color_input_attribute_changed, color_input_color, color_input_value, sanitize_color_input_value, serialize_color_input};
mod presentational;
mod responsive_image;
pub use responsive_image::{ImageSourceSize, ImageViewport, allows_auto_sizes, select_image_candidate, select_image_candidate_with_size, select_image_preload_candidate, select_image_preload_source};
pub mod parse;
pub mod parser;
pub mod selector;
pub mod tokenizer;
pub mod values;
pub mod properties;
mod shadows;

pub use cascade::{
    compute_styles, is_overscroll_behavior, matches_screen_media, parse_overscroll_behavior,
    parse_ruby_align, parse_ruby_overhang, parse_ruby_position, ComputedStyle, StyleEngine,
};
pub use parse::{
    AspectRatio, parse_aspect_ratio,
    computed_relative_rgb, expand_box, font_from_props, normalize_family_list, parse_color, parse_font_shorthand, parse_length, parse_length_raw,
    split_shorthand, Color, FontShorthand, FontSpec, Length,
};
pub use parser::{parse_declarations, parse_stylesheet, ParseError, Parser};
pub use shadows::{parse_box_shadows, BoxShadow};
pub use presentational::{html_align_keyword, parse_legacy_color};
pub use selector::{
    matches_selector, parse_an_plus_b, parse_selector_list, AnPlusB, AttrSelector, Combinator,
    Compound, CueTiming, PseudoClass, PseudoElement, PseudoState, Selector, SelectorError, Specificity,
};
pub use tokenizer::{Token, Tokenizer};
pub use values::{
    collect_font_faces, expand_imports, expand_imports_with_context, expand_imports_with_response_url, tokens_to_string, AtRule, AtRuleBlock, Declaration, FontFaceRule,
    QualifiedRule, Rule, Stylesheet,
};
