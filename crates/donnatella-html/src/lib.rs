//! # donnatella-html
//!
//! HTML parsing for the donnatella engine: a WHATWG-style tokenizer plus tree
//! construction, producing a [`donnatella_dom::Document`].
//!
//! ```
//! let doc = donnatella_html::parse("<!DOCTYPE html><title>T</title><p>hi &amp; bye");
//! let body = doc.body().expect("body");
//! assert!(doc.text_content(body).contains("hi & bye"));
//! ```
//!
//! * [`parse`] — HTML5 (the default modern mode).
//! * [`parse_with_mode`] with [`ParserMode::Html4`] — HTML 4 tag soup with
//!   HTML 4 quirks rules.
//! * XHTML is handled by the sibling crate `donnatella-xml`.

pub mod entities;
mod encoding;
pub mod tokenizer;
pub mod tree;
pub mod webvtt;

pub use tokenizer::{Token, Tokenizer};
pub use encoding::{DecodedMarkup, content_type_charset_parameter, decode_markup, decode_markup_with_scripting};
pub use tree::{
    parse, parse_document, parse_document_with_scripting, parse_fragment_into, parse_fragment_with_shadow_roots, parse_with_mode,
    parse_inert_document, parse_with_scripting, ParseProgress, ParserMode, ScriptedParser,
};
