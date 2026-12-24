//! # loom-layout (phase 3)
//!
//! Builds a box tree from a [`loom_dom::Document`] + computed styles
//! ([`loom_css`]) and lays it out (block + inline) into absolute
//! coordinates. Text measurement goes through the [`FontMetrics`] trait,
//! so this crate has no rendering-toolkit dependency; `loom-render`
//! supplies a pango-backed implementation.
//!
//! ```
//! let doc = loom_html::parse("<body><p>hello world</p></body>");
//! let mut tree = loom_layout::build_and_layout(&doc, "p { color: red }", 400.0, &loom_layout::MockMetrics);
//! assert!(tree.root.height > 0.0);
//! ```

pub mod box_tree;
pub mod layout;

pub use box_tree::{build_box_tree, BoxKind, BoxNode, BoxTree, Display, LineHeight, ResolvedProps, TextAlign};
pub use layout::{layout_inline_run, FontMetrics, Layout};

use loom_css::{ComputedStyle, StyleEngine};
use loom_dom::{Document, NodeId};
use std::collections::BTreeMap;

/// Minimal user-agent stylesheet (CSS 2.1 Appendix A, trimmed).
pub const UA_STYLESHEET: &str = r#"
html, body, div, p, h1, h2, h3, h4, h5, h6, ul, ol, li, dl, dt, dd, blockquote, pre,
form, fieldset, table, section, article, header, footer, nav, aside, main, figure,
figcaption, address { display: block }
head, title, script, style, meta, link, base, template, noscript { display: none }
li { display: list-item }
a, span, b, i, em, strong, code, small, u, s { display: inline }
img, input, select, textarea, button, iframe, video, canvas, embed, object { display: inline-block }
body { margin: 8px }
h1 { font-size: 2em; font-weight: bold; margin: 0.67em 0 }
h2 { font-size: 1.5em; font-weight: bold; margin: 0.83em 0 }
h3 { font-size: 1.17em; font-weight: bold; margin: 1em 0 }
h4 { font-size: 1em; font-weight: bold; margin: 1.33em 0 }
h5 { font-size: 0.83em; font-weight: bold; margin: 1.67em 0 }
h6 { font-size: 0.67em; font-weight: bold; margin: 2.33em 0 }
p { margin: 1em 0 }
ul, ol { margin: 1em 0; padding-left: 40px }
blockquote { margin: 1em 40px }
pre { font-family: monospace; white-space: pre; margin: 1em 0 }
a { color: blue }
"#;

/// Compute styles with the UA sheet plus author CSS.
pub fn style_document(doc: &Document, author_css: &str) -> BTreeMap<NodeId, ComputedStyle> {
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(UA_STYLESHEET);
    engine.add_stylesheet_text(author_css);
    engine.compute_all(doc)
}

/// Build and layout a document in one call. `viewport_width` is the initial
/// containing block width.
pub fn build_and_layout(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    metrics: &dyn FontMetrics,
) -> BoxTree {
    let styles = style_document(doc, author_css);
    let mut tree = build_box_tree(doc, &styles);
    Layout::new(metrics).run(&mut tree, viewport_width);
    tree
}

/// Deterministic mock metrics for tests: every char is `size/2` wide,
/// line height is `size * 1.2`.
pub struct MockMetrics;

impl FontMetrics for MockMetrics {
    fn text_width(&self, text: &str, font: &loom_css::FontSpec) -> f64 {
        text.chars().count() as f64 * font.size_px / 2.0
    }
    fn natural_line_height(&self, font: &loom_css::FontSpec) -> f64 {
        font.size_px * 1.2
    }
}
