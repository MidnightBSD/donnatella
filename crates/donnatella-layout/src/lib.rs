//! # donnatella-layout (phase 3)
//!
//! Builds a box tree from a [`donnatella_dom::Document`] + computed styles
//! ([`donnatella_css`]) and lays it out (block + inline) into absolute
//! coordinates. Text measurement goes through the [`FontMetrics`] trait,
//! so this crate has no rendering-toolkit dependency; `donnatella-render`
//! supplies a pango-backed implementation.
//!
//! ```
//! let doc = donnatella_html::parse("<body><p>hello world</p></body>");
//! let mut tree = donnatella_layout::build_and_layout(&doc, "p { color: red }", 400.0, &donnatella_layout::MockMetrics);
//! assert!(tree.root.height > 0.0);
//! ```

pub mod box_tree;
mod counter_style;
mod counters;
pub mod layout;
mod scroll;
mod table_border;

pub use box_tree::{
    build_box_tree, parse_grid_template, parse_track_list, AlignContent, AlignItems, AlignSelf, BorderStyle, BoxKind, BoxNode, BoxSizing,
    BoxTree, BgRepeat, CaptionSide, ClearSide, Display, FlexBasis, FlexDirection, FlexWrap, FloatSide, GridAutoFlow,
    GridLine, GridTemplate, GridTrack, JustifyContent, JustifyItems, LineHeight, ListStylePosition, ListStyleType, Position,
    Overflow, ResolvedProps, TableLayout, TableRules, TextAlign, TextDecoration, TextTransform, VAlign, Visibility,
};
pub use layout::{layout_inline_run, resolve_grid_line, FloatRect, FontMetrics, Layout};
pub use scroll::{Scrollport, apply_scroll_offsets};


use donnatella_css::{ComputedStyle, StyleEngine};
use donnatella_dom::{Document, NodeId};
use std::collections::BTreeMap;

/// Minimal user-agent stylesheet (CSS 2.1 Appendix A, trimmed).
pub const UA_STYLESHEET: &str = r#"
html, body, div, p, h1, h2, h3, h4, h5, h6, ul, ol, li, dl, dt, dd, blockquote, pre,
listing, xmp, menu, dir, form, fieldset, section, article, header, footer, nav, aside, main, figure,
figcaption, address, center, details, summary, dialog { display: block }
fieldset {
    margin: 0 2px;
    border: 2px groove ThreeDFace;
    padding: 0.35em 0.75em 0.625em;
    min-width: min-content;
}
legend { display: block; padding: 0 2px; }
dialog:not([open]) { display: none }
dialog {
    position: absolute;
    left: 0;
    right: 0;
    margin: auto;
    padding: 1em;
    border: 3px solid;
    background: white;
    color: black;
}
dialog:modal {
    position: fixed;
    top: 0;
    bottom: 0;
}
dialog::backdrop { background: rgba(0, 0, 0, 0.1); }
details > summary:first-of-type {
    display: list-item;
    counter-increment: list-item 0;
    list-style: disclosure-closed inside;
}
details[open] > summary:first-of-type { list-style-type: disclosure-open; }
details::details-content { display: block; }
details:not([open])::details-content { content-visibility: hidden; }
table { display: table }
caption { display: table-caption; text-align: center }
thead { display: table-header-group }
tbody { display: table-row-group }
tfoot { display: table-footer-group }
tr { display: table-row }
td, th { display: table-cell }
th { font-weight: bold; text-align: center }
col { display: table-column }
colgroup { display: table-column-group }
head, title, script, style, meta, link, base, basefont, template, source, datalist, param { display: none }
img[sizes="auto" i], img[sizes^="auto," i] {
    contain: size !important;
    contain-intrinsic-size: 300px 150px;
}
li { display: list-item }
ol { list-style-type: decimal }
ul, menu, dir { list-style-type: disc }
ol[type="a"] { list-style-type: lower-alpha }
ol[type="A"] { list-style-type: upper-alpha }
ol[type="i"] { list-style-type: lower-roman }
ol[type="I"] { list-style-type: upper-roman }
a, span, b, i, em, strong, code, kbd, samp, tt, cite, dfn, var, small, big, u, s,
strike, del, ins, q, abbr, acronym { display: inline }
ruby { display: ruby }
rb { display: ruby-base }
rt { display: ruby-text }
rtc { display: ruby-text-container }
rt, rtc { font-size: 50% }
rtc rt { font-size: inherit }
ruby rp { display: none }
input, select, textarea, button, iframe, audio, video, canvas, embed, object { display: inline-block }
slot { display: contents }
selectedcontent > option:not(:checked) { display: none }
progress, meter { display: inline-block; width: 10em; height: 1em; vertical-align: -0.2em }
audio:not([controls]), source, track { display: none }
audio { width: 300px; height: 32px }
input[type=hidden] { display: none }
[hidden] { display: none }
body { margin: 8px }
h1 { font-size: 2em; font-weight: bold; margin: 0.67em 0 }
h2 { font-size: 1.5em; font-weight: bold; margin: 0.83em 0 }
h3 { font-size: 1.17em; font-weight: bold; margin: 1em 0 }
h4 { font-size: 1em; font-weight: bold; margin: 1.33em 0 }
h5 { font-size: 0.83em; font-weight: bold; margin: 1.67em 0 }
h6 { font-size: 0.67em; font-weight: bold; margin: 2.33em 0 }
p { margin: 1em 0 }
hr { display: block; margin: 0.5em auto; color: gray; border: 1px inset currentcolor; overflow: hidden; unicode-bidi: isolate }
ul, ol { margin: 1em 0; padding-left: 40px }
blockquote { margin: 1em 40px }
q::before { content: open-quote }
q::after { content: close-quote }
pre, listing, xmp { font-family: monospace; white-space: pre; margin: 1em 0 }
menu, dir { margin: 1em 0; padding-left: 40px }
center { text-align: center }
address { font-style: italic; margin: 1em 0 }
b, strong { font-weight: bold }
i, em, cite, dfn, var { font-style: italic }
code, kbd, samp, tt { font-family: monospace }
small { font-size: smaller }
big { font-size: larger }
u, ins { text-decoration: underline }
s, strike, del { text-decoration: line-through }
a { color: blue }
"#;

/// Compute styles with the UA sheet plus author CSS.
pub fn style_document(doc: &Document, author_css: &str) -> BTreeMap<NodeId, ComputedStyle> {
    let mut engine = StyleEngine::new();
    engine.set_user_agent_stylesheet_text(UA_STYLESHEET);
    engine.add_stylesheet_text(author_css);
    engine.compute_all(doc)
}

/// Like [`style_document`], but `@media (min/max-width: ...)` rules are
/// evaluated against `viewport_width`.
pub fn style_document_with_viewport(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
) -> BTreeMap<NodeId, ComputedStyle> {
    style_document_full(doc, author_css, Some(viewport_width)).0
}

/// Full style computation: element styles plus `:before`/`:after`
/// pseudo-element styles. `viewport_width` `None` applies all `@media`.
pub fn style_document_full(
    doc: &Document,
    author_css: &str,
    viewport_width: Option<f64>,
) -> (BTreeMap<NodeId, ComputedStyle>, box_tree::PseudoStyles) {
    style_document_full_vh(doc, author_css, viewport_width, None)
}

/// Like [`style_document_full`], but `viewport_height` (when `Some`) is also
/// used for `@media` height features and `orientation`.
pub fn style_document_full_vh(
    doc: &Document,
    author_css: &str,
    viewport_width: Option<f64>,
    viewport_height: Option<f64>,
) -> (BTreeMap<NodeId, ComputedStyle>, box_tree::PseudoStyles) {
    document_style_engine(author_css, viewport_width, viewport_height).compute_all_pseudo(doc)
}

fn document_style_engine(
    author_css: &str,
    viewport_width: Option<f64>,
    viewport_height: Option<f64>,
) -> StyleEngine {
    let mut engine = StyleEngine::new();
    engine.set_user_agent_stylesheet_text(UA_STYLESHEET);
    engine.add_stylesheet_text(author_css);
    if let Some(w) = viewport_width {
        engine.set_viewport_width(w);
    }
    if let Some(h) = viewport_height {
        engine.set_viewport_height(h);
    }
    engine
}

/// Computed styles and active counter style definitions for a single document.
pub struct PageStyles {
    pub elements: BTreeMap<NodeId, ComputedStyle>,
    pseudo: box_tree::PseudoStyles,
    counter_styles: counter_style::CounterStyles,
}

impl PageStyles {
    pub fn build_box_tree(&self, doc: &Document, images: box_tree::ImageSizes<'_>) -> BoxTree {
        box_tree::build_box_tree_full_with_counter_styles(
            doc, &self.elements, &self.pseudo, images, &self.counter_styles,
        )
    }
}

pub fn style_page(
    doc: &Document,
    author_css: &str,
    viewport_width: Option<f64>,
    viewport_height: Option<f64>,
) -> PageStyles {
    let engine = document_style_engine(author_css, viewport_width, viewport_height);
    let (elements, pseudo) = engine.compute_all_pseudo(doc);
    let counter_styles = counter_style::CounterStyles::from_rules(engine.active_counter_style_rules());
    PageStyles { elements, pseudo, counter_styles }
}

/// Build and layout a document in one call. `viewport_width` is the initial
/// containing block width.
pub fn build_and_layout(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    metrics: &dyn FontMetrics,
) -> BoxTree {
    build_and_layout_with_images(doc, author_css, viewport_width, metrics, &std::collections::HashMap::new())
}

/// Like [`build_and_layout`], but `natural` maps `<img>` element ids to
/// their intrinsic pixel size (used for replaced-box sizing).
pub fn build_and_layout_with_images(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    metrics: &dyn FontMetrics,
    natural: &std::collections::HashMap<NodeId, (u32, u32)>,
) -> BoxTree {
    build_and_layout_with_images_vh(doc, author_css, viewport_width, None, metrics, natural)
}

/// Like [`build_and_layout`], but `viewport_height` (when `Some`) is used
/// to resolve percentage heights (`height: 100%` etc.).
pub fn build_and_layout_vh(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    viewport_height: Option<f64>,
    metrics: &dyn FontMetrics,
) -> BoxTree {
    build_and_layout_with_images_vh(doc, author_css, viewport_width, viewport_height, metrics, &std::collections::HashMap::new())
}

/// Like [`build_and_layout_with_images`], but `viewport_height` (when
/// `Some`) is used to resolve percentage heights.
pub fn build_and_layout_with_images_vh(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    viewport_height: Option<f64>,
    metrics: &dyn FontMetrics,
    natural: &std::collections::HashMap<NodeId, (u32, u32)>,
) -> BoxTree {
    let page = style_page(doc, author_css, Some(viewport_width), viewport_height);
    let mut tree = page.build_box_tree(doc, box_tree::ImageSizes {
        replaced: natural,
        unavailable: &std::collections::HashSet::new(),
        markers: &std::collections::HashMap::new(),
        objects: &std::collections::HashSet::new(),
        object_images: &std::collections::HashSet::new(),
    });
    Layout::new(metrics).run_with_viewport(&mut tree, viewport_width, viewport_height);
    tree
}

/// Hit test: deepest element box whose rect contains `(x, y)` (absolute
/// coordinates, same space the renderer paints in). `visibility: hidden`
/// boxes are skipped. Returns the element's `NodeId`, or `None` when the
/// point is outside the root box. Used by the front end for link clicks,
/// form submits and devtools hover highlight.
pub fn hit_test(b: &BoxNode, x: f64, y: f64) -> Option<NodeId> {
    hit_test_box(b, x, y, false)
}

/// Hit test within a known viewport clip, including overflowing content that
/// is visible outside any unclipped ancestor's box.
pub fn hit_test_visible_overflow(b: &BoxNode, x: f64, y: f64) -> Option<NodeId> {
    hit_test_box(b, x, y, true)
}

/// The children of a box from bottom to top: by stack level, then tree order.
pub fn paint_order(b: &BoxNode) -> Vec<&BoxNode> {
    let mut order: Vec<&BoxNode> = b.children.iter().collect();
    order.sort_by_cached_key(|child| stack_level(child));
    order
}

/// Where a box sorts among its siblings. A positioned box with a `z-index`
/// uses it. Any other box rises with its highest descendant, so that one
/// nested `z-index` still wins over a lower sibling of an ancestor. (A full
/// implementation would paint that descendant alone, not its whole subtree.)
fn stack_level(b: &BoxNode) -> i32 {
    match b.props.z_index {
        Some(z) if b.props.position != Position::Static => z,
        _ => b.children.iter().map(stack_level).fold(0, i32::max),
    }
}

fn hit_test_box(b: &BoxNode, x: f64, y: f64, visible_overflow: bool) -> Option<NodeId> {
    let in_x = x >= b.x && x <= b.x + b.width;
    let in_y = y >= b.y && y <= b.y + b.height;
    let contained = in_x && in_y;
    // zero-size containers (line boxes, empty cells) are layout artifacts:
    // don't reject on their bounds, but don't claim the point themselves
    let [clip_x, clip_y] = if visible_overflow {
        b.overflow_clip_axes()
    } else {
        [b.table_cell_clip || (b.width > 0.0 && b.height > 0.0); 2]
    };
    if (clip_x && !in_x) || (clip_y && !in_y) {
        return None;
    }
    if b.table_cell_fully_collapsed {
        return None;
    }
    // later children paint on top, so the last matching descendant wins
    let mut found = None;
    for c in paint_order(b) {
        if let Some(n) = hit_test_box(c, x, y, visible_overflow) {
            found = Some(n);
        }
    }
    if !contained || b.props.visibility != Visibility::Visible {
        return found;
    }
    found.or(b.element)
}

/// Deterministic mock metrics for tests: every char is `size/2` wide,
/// line height is `size * 1.2`.
pub struct MockMetrics;

impl FontMetrics for MockMetrics {
    fn text_width(&self, text: &str, font: &donnatella_css::FontSpec) -> f64 {
        text.chars().count() as f64 * font.size_px / 2.0
    }
    fn natural_line_height(&self, font: &donnatella_css::FontSpec) -> f64 {
        font.size_px * 1.2
    }
}
