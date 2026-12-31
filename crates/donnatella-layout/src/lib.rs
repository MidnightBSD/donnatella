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
mod find;
pub mod frameset;
mod first_letter;
mod first_line;
mod inline_text;
mod counter_style;
mod counters;
mod quote_delimiters;
pub mod image_map;
pub mod layout;
pub mod marquee;
mod scroll;
mod table_border;
mod table_axes;

pub use box_tree::{
    build_box_tree, parse_grid_template, parse_track_list, AlignContent, AlignItems, AlignSelf, BorderStyle, BoxKind, BoxNode, BoxSizing,
    BoxTree, BgRepeat, CaptionSide, ClearSide, Display, FlexBasis, FlexDirection, FlexWrap, FloatSide, GridAutoFlow,
    GridLine, GridTemplate, GridTrack, JustifyContent, JustifyItems, LineHeight, ListStylePosition, ListStyleType, Position,
    Overflow, ResolvedProps, TableLayout, TableRules, TextAlign, TextDecoration, TextTransform, VAlign, Visibility, WritingMode,
};
pub use find::{find_text, TextMatch};
pub use layout::{layout_inline_run, resolve_grid_line, FloatRect, FontMetrics, Layout};
pub use scroll::{Scrollport, apply_scroll_offsets, shift_fieldset_scrollport};


use donnatella_css::{ComputedStyle, StyleEngine};
use donnatella_dom::{Document, NodeId, QuirksMode};
use std::collections::BTreeMap;

/// Minimal user-agent stylesheet (CSS 2.1 Appendix A, trimmed).
pub const UA_STYLESHEET: &str = r#"
html, body, div, p, h1, h2, h3, h4, h5, h6, ul, ol, li, dl, dt, dd, blockquote, plaintext, pre,
listing, xmp, menu, dir, form, fieldset, section, article, header, footer, nav, aside, main, figure,
figcaption, address, center, details, summary, dialog, search, hgroup { display: block }
search, hgroup { unicode-bidi: isolate }
fieldset {
    margin: 0 2px;
    border: 2px groove ThreeDFace;
    padding: 0.35em 0.75em 0.625em;
    min-inline-size: min-content;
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
[popover]:not(:popover-open):not(dialog[open]) { display: none }
dialog:popover-open { display: block }
[popover] {
    position: fixed; top: 0; right: 0; bottom: 0; left: 0; width: fit-content; height: fit-content; margin: auto;
    border: solid; padding: 0.25em; overflow: auto; color: CanvasText; background: Canvas;
}
:popover-open::backdrop { position: fixed; top: 0; right: 0; bottom: 0; left: 0; pointer-events: none !important; background: transparent }

details > summary:first-of-type {
    display: list-item;
    counter-increment: list-item 0;
    list-style: disclosure-closed inside;
}
details[open] > summary:first-of-type { list-style-type: disclosure-open; }
details::details-content { display: block; }
details:not([open])::details-content { content-visibility: hidden; }
table { display: table; box-sizing: border-box }
caption { display: table-caption; text-align: center }
thead { display: table-header-group }
tbody { display: table-row-group }
tfoot { display: table-footer-group }
tr { display: table-row }
td, th { display: table-cell; padding: 1px }
th { font-weight: bold }
col { display: table-column }
colgroup { display: table-column-group }
table:is([rules="none" i], [rules="groups" i], [rules="rows" i], [rules="cols" i], [rules="all" i]) {
    border-collapse: collapse; border-color: black;
}
table:is([rules="none" i], [rules="groups" i], [rules="rows" i], [rules="cols" i], [rules="all" i]):not([border]):not([frame]) { border-style: hidden }
table:is([rules="none" i], [rules="groups" i], [rules="rows" i]) > :is(thead, tbody, tfoot) > tr > :is(td, th),
table:is([rules="none" i], [rules="groups" i], [rules="rows" i]) > tr > :is(td, th) {
    border-width: 1px; border-style: none; border-color: black;
}
table[rules="cols" i] > :is(thead, tbody, tfoot) > tr > :is(td, th),
table[rules="cols" i] > tr > :is(td, th) {
    border-width: 1px; border-block-style: none; border-inline-style: solid; border-color: black;
}
table[rules="all" i] > :is(thead, tbody, tfoot) > tr > :is(td, th),
table[rules="all" i] > tr > :is(td, th) {
    border: 1px solid black;
}
table[rules="rows" i] > :is(thead, tbody, tfoot) > tr,
table[rules="rows" i] > tr {
    border-block-width: 1px; border-block-style: solid; border-color: inherit;
}
table[rules="groups" i] > colgroup {
    border-inline-width: 1px;
    border-inline-style: solid;
}
table[rules="groups" i] > :is(thead, tbody, tfoot) {
    border-block-width: 1px;
    border-block-style: solid;
    border-color: inherit;
}
area, base, basefont, datalist, head, link, meta, noembed, noframes, param, rp,
script, style, template, title { display: none }
img[sizes="auto" i], img[sizes^="auto," i] {
    contain: size !important;
    contain-intrinsic-size: 300px 150px;
}
li { display: list-item; text-align: match-parent }
ol, ul, menu { counter-reset: list-item }
ol { list-style-type: decimal }
ul, menu, dir { list-style-type: disc }
:is(dir, menu, ol, ul) :is(dir, menu, ul) { list-style-type: circle }
:is(dir, menu, ol, ul) :is(dir, menu, ol, ul) :is(dir, menu, ul) { list-style-type: square }
a, span, b, i, em, strong, code, kbd, samp, tt, cite, dfn, var, small, big, u, s,
strike, del, ins, q, abbr, acronym { display: inline }
ruby { display: ruby }
rb { display: ruby-base }
rt { display: ruby-text }
rtc { display: ruby-text-container }
ruby > rbc { display: ruby-base-container }
rt, rtc { font-size: 50% }
rtc rt { font-size: inherit }
input, select, textarea, button, iframe, audio, video, canvas, embed, object { display: inline-block }
input[type=file i]::file-selector-button { padding: 2px 6px; margin-inline-end: 4px }
textarea { padding: 3px; border: 1px solid #757575; white-space: pre-wrap }
input::placeholder, textarea::placeholder { color: #999 }
slot { display: contents }
select { appearance: auto }
select::picker(select) { display: block; overflow: auto; box-sizing: border-box; background: white; border: 1px solid currentColor }
select::picker-icon { display: block; content: "▾"; margin-inline-start: auto }
option::checkmark { content: "✓"; display: inline-block }
option:not(:checked)::checkmark { visibility: hidden }
selectedcontent > option:not(:checked) { display: none }
progress, meter { appearance: auto; display: inline-block; inline-size: 10em; block-size: 1em; vertical-align: -0.2em }
meter { inline-size: 5em }
audio:not([controls]) { display: none }
audio { width: 300px; height: 32px }
input[type=hidden] { display: none !important }
[hidden]:not([hidden="until-found" i]):not(embed):not(:where(colgroup, col, thead, tbody, tfoot, tr)) {
    display: none;
}
:is(colgroup, col, thead, tbody, tfoot, tr)[hidden] { visibility: collapse }
[hidden="until-found" i]:not(embed) { content-visibility: hidden }
embed[hidden] { display: inline; width: 0px; height: 0px }
body { margin: 8px }
h1 { font-size: 2em; font-weight: bold; margin-block: 0.67em }
h2 { font-size: 1.5em; font-weight: bold; margin-block: 0.83em }
h3 { font-size: 1.17em; font-weight: bold; margin-block: 1em }
h4 { font-size: 1em; font-weight: bold; margin-block: 1.33em }
h5 { font-size: 0.83em; font-weight: bold; margin-block: 1.67em }
h6 { font-size: 0.67em; font-weight: bold; margin-block: 2.33em }
blockquote, p, plaintext, pre, listing, xmp { margin-block: 1em }
hr { display: block; margin-block: 0.5em; margin-inline: auto; color: gray; border: 1px inset currentcolor; overflow: hidden; unicode-bidi: isolate }
dir, dl, menu, ol, ul { margin-block: 1em }
:is(dir, dl, menu, ol, ul) :is(dir, dl, menu, ol, ul) { margin-block: 0 }
dir, menu, ol, ul { padding-inline-start: 40px }
blockquote { margin-inline: 40px }
q::before { content: open-quote }
q::after { content: close-quote }
q q { quotes: match-parent }
plaintext, pre, listing, xmp { font-family: monospace; white-space: pre }
dd { margin-inline-start: 40px }
center { text-align: center }
address { font-style: italic }
nobr { white-space: nowrap }
b, strong { font-weight: bold }
i, em, cite, dfn, var { font-style: italic }
code, kbd, samp, tt { font-family: monospace }
small { font-size: smaller }
big { font-size: larger }
sub, sup { line-height: normal; font-size: smaller }
sub { vertical-align: sub }
sup { vertical-align: super }
mark { background-color: yellow; color: black }
u, ins { text-decoration: underline }
s, strike, del { text-decoration: line-through }
a:link, area:link { color: LinkText }
a:visited, area:visited { color: VisitedText }
a:link:active, area:link:active, a:visited:active, area:visited:active { color: ActiveText }
"#;

const QUIRKS_LIST_RULES: &str = r#"
li { list-style-position: inside }
li :is(dir, menu, ol, ul) { list-style-position: outside }
:is(dir, menu, ol, ul) :is(dir, menu, ol, ul, li) { list-style-position: unset }
"#;

/// Compute styles with the UA sheet plus author CSS.
pub fn style_document(doc: &Document, author_css: &str) -> BTreeMap<NodeId, ComputedStyle> {
    document_style_engine(doc.quirks_mode, author_css, None, None).compute_all(doc)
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
    document_style_engine(doc.quirks_mode, author_css, viewport_width, viewport_height).compute_all_pseudo(doc)
}

fn document_style_engine(
    quirks_mode: QuirksMode,
    author_css: &str,
    viewport_width: Option<f64>,
    viewport_height: Option<f64>,
) -> StyleEngine {
    let mut engine = StyleEngine::new();
    if quirks_mode == QuirksMode::Quirks {
        engine.set_user_agent_stylesheet_text(&format!("{UA_STYLESHEET}{QUIRKS_LIST_RULES}"));
    } else {
        engine.set_user_agent_stylesheet_text(UA_STYLESHEET);
    }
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
    pub pseudo: box_tree::PseudoStyles,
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
    let engine = document_style_engine(doc.quirks_mode, author_css, viewport_width, viewport_height);
    let (elements, pseudo) = engine.compute_all_pseudo(doc);
    let counter_styles = counter_style::CounterStyles::from_rules(engine.active_counter_style_rules());
    PageStyles { elements, pseudo, counter_styles }
}

/// Like [`style_page`], for stylesheets that may have container queries.
/// Those depend on the layout that the styles lead to, so the page is laid
/// out until the containers keep their sizes. Containers rarely depend on
/// images, which are taken to be empty here.
pub fn style_page_for_layout(
    doc: &Document,
    author_css: &str,
    viewport_width: f64,
    viewport_height: Option<f64>,
    metrics: &dyn FontMetrics,
) -> PageStyles {
    PageStyler::default().style(doc, author_css, viewport_width, viewport_height, metrics)
}

/// [`style_page_for_layout`] for a page that is styled again and again. It
/// keeps the parsed stylesheets, and tries the last container sizes first.
#[derive(Default)]
pub struct PageStyler {
    engine: Option<(String, [Option<f64>; 2], QuirksMode, StyleEngine)>,
    sizes: std::collections::HashMap<NodeId, [f64; 2]>,
}

impl PageStyler {
    fn prepare(
        &mut self, doc: &Document, author_css: &str, viewport_width: f64, viewport_height: Option<f64>,
    ) {
        let viewport = [Some(viewport_width), viewport_height];
        if self.engine.as_ref().is_none_or(|(css, size, quirks_mode, _)| {
            css != author_css || *size != viewport || *quirks_mode != doc.quirks_mode
        }) {
            let engine = document_style_engine(doc.quirks_mode, author_css, Some(viewport_width), viewport_height);
            self.engine = Some((author_css.to_owned(), viewport, doc.quirks_mode, engine));
        }
    }

    /// Styles that render `element` and its ancestors, but nothing else in
    /// them. This takes a fraction of the time of the whole page. Size
    /// containers have the sizes of the last [`style`](Self::style) call.
    pub fn style_alone(
        &mut self,
        doc: &Document,
        element: NodeId,
        author_css: &str,
        viewport_width: f64,
        viewport_height: Option<f64>,
    ) -> PageStyles {
        self.prepare(doc, author_css, viewport_width, viewport_height);
        let engine = &self.engine.as_ref().unwrap().3;
        // Those are for the document as it was then.
        engine.forget_matches();
        let above = |node: NodeId| doc.flat_parent(node).or_else(|| doc.parent(node));
        let ancestors: Vec<NodeId> = std::iter::successors(above(element), |&node| above(node)).collect();
        let mut wanted: std::collections::HashSet<NodeId> = ancestors.iter().copied().collect();
        let mut pending = vec![element];
        while let Some(node) = pending.pop() {
            wanted.insert(node);
            pending.extend_from_slice(&doc.flat_children(node));
        }
        let order = doc.style_order().into_iter().filter(|node| wanted.contains(node)).collect();
        let (mut elements, mut pseudo) = engine.compute_elements(doc, order);
        pseudo.retain(|(node, _), _| !ancestors.contains(node));
        let hidden = donnatella_css::ComputedStyle {
            props: [("display".to_owned(), "none".to_owned())].into(),
            ..Default::default()
        };
        for &ancestor in &ancestors {
            for &child in doc.flat_children(ancestor).iter().filter(|child| !wanted.contains(child)) {
                elements.insert(child, hidden.clone());
            }
        }
        let counter_styles = counter_style::CounterStyles::from_rules(engine.active_counter_style_rules());
        PageStyles { elements, pseudo, counter_styles }
    }

    /// Foregrounds for the optional visited-link text paint pass. The
    /// normal cascade computed by `style` remains the source for layout.
    pub fn link_paint_colors(
        &self, doc: &Document, normal: &PageStyles,
    ) -> std::collections::HashMap<NodeId, (NodeId, donnatella_css::Color)> {
        self.engine.as_ref().map_or_else(Default::default, |(_, _, _, engine)| {
            engine.link_paint_colors(doc, &normal.elements)
        })
    }

    pub fn style(
        &mut self,
        doc: &Document,
        author_css: &str,
        viewport_width: f64,
        viewport_height: Option<f64>,
        metrics: &dyn FontMetrics,
    ) -> PageStyles {
        // Sizes settle from the outermost container inwards.
        const PASSES: usize = 4;
        self.prepare(doc, author_css, viewport_width, viewport_height);
        let engine = &self.engine.as_ref().unwrap().3;
        let counter_styles = counter_style::CounterStyles::from_rules(engine.active_counter_style_rules());
        let queries = engine.has_container_queries();
        if queries {
            engine.reuse_matches();
            engine.set_container_sizes(self.sizes.clone());
        }
        let (elements, pseudo) = engine.compute_all_pseudo(doc);
        let mut page = PageStyles { elements, pseudo, counter_styles };
        if !queries {
            return page;
        }
        for _ in 0..PASSES {
            let mut tree = page.build_box_tree(doc, box_tree::ImageSizes {
                replaced: &Default::default(),
                unavailable: &Default::default(),
                markers: &Default::default(),
                objects: &Default::default(),
                object_images: &Default::default(),
            });
            Layout::new(metrics).run_with_viewport(&mut tree, viewport_width, viewport_height);
            let mut sizes = std::collections::HashMap::new();
            collect_container_sizes(&tree.root, viewport_width, &mut sizes);
            if sizes == self.sizes {
                break;
            }
            engine.set_container_sizes(sizes.clone());
            self.sizes = sizes;
            (page.elements, page.pseudo) = engine.compute_all_pseudo(doc);
        }
        page
    }
}

fn collect_container_sizes(
    node: &BoxNode, containing_width: f64, sizes: &mut std::collections::HashMap<NodeId, [f64; 2]>,
) {
    let props = &node.props;
    let edges = |start: usize, end: usize| [start, end].into_iter().map(|side| {
        props.padding[side].to_px(props.font.size_px, 16.0, Some(containing_width))
            + props.border_width[side].to_px(props.font.size_px, 16.0, None)
    }).sum::<f64>();
    let width = (node.width - edges(1, 3)).max(0.0);
    if let Some(element) = node.element.filter(|_| props.inline_size_containment
        && !matches!(node.kind, BoxKind::TextRun | BoxKind::Line | BoxKind::AnonymousBlock | BoxKind::Marker))
    {
        // Rounded so that tiny differences between passes do not matter.
        sizes.insert(element, [width, (node.height - edges(0, 2)).max(0.0)].map(|size| (size * 64.0).round() / 64.0));
    }
    for child in &node.children {
        collect_container_sizes(child, width, sizes);
    }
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
    let page = style_page_for_layout(doc, author_css, viewport_width, viewport_height, metrics);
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
    hit_test_box(b, x, y, false, Layer::Root)
}

/// Hit test within a known viewport clip, including overflowing content that
/// is visible outside any unclipped ancestor's box.
pub fn hit_test_visible_overflow(b: &BoxNode, x: f64, y: f64) -> Option<NodeId> {
    hit_test_box(b, x, y, true, Layer::Root)
}

/// Which part of a box's subtree is being painted. A box that does not
/// establish a stacking context is painted in its place without its
/// descendants of other stack levels; the context it belongs to then visits
/// it once for each of those levels, painting only the way down to them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layer {
    /// The root of the tree, which is a stacking context.
    Root,
    Normal,
    Level(i32),
}

/// The children of a box from bottom to top, with what to paint of each.
pub fn paint_order(b: &BoxNode, layer: Layer) -> Vec<(&BoxNode, Layer)> {
    let mut children: Vec<&BoxNode> = b.children.iter()
        .filter(|child| child.legend_paint_parent_width.is_none())
        .collect();
    if let Some(legend) = rendered_legend(b) {
        fn collect<'a>(b: &'a BoxNode, order: &mut Vec<&'a BoxNode>) {
            if !can_defer_legend_children(b) {
                return;
            }
            for child in &b.children {
                if child.legend_paint_parent_width.is_some() {
                    order.push(child);
                } else if child.props.position == Position::Static {
                    collect(child, order);
                }
            }
        }
        collect(legend, &mut children);
    }
    let item_container = flex_or_grid_container(b);
    let context = match layer {
        Layer::Root => true,
        Layer::Normal => context_level(b, false).is_some(),
        Layer::Level(_) => false,
    };
    let mut order = Vec::with_capacity(children.len());
    for child in children {
        let top_layer = matches!(child.dialog_box, Some(
            box_tree::DialogBox::Modal | box_tree::DialogBox::Popover
                | box_tree::DialogBox::SelectPicker | box_tree::DialogBox::Backdrop,
        ));
        let item = participates_in_item_order(child, item_container);
        let positioned = child.props.position != Position::Static || child.props.layout_containment
            || child.props.filter_invert.is_some()
            || (item && child.props.z_index.is_some());
        let css_order = if item { child.props.order } else { 0 };
        // Layout appends out-of-flow children after laying out the in-flow
        // children. Use their source indexes within each stacking band.
        let source_index = if positioned { child.measure_id } else { 0 };
        // the top layer is already in entry order, including backdrops
        let key = |level: i32| if top_layer {
            (true, 0, false, 0, 0)
        } else if level != 0 {
            (false, level, true, css_order, child.measure_id)
        } else {
            (false, 0, positioned, css_order, source_index)
        };
        match (context_level(child, item), layer) {
            (Some(level), Layer::Level(wanted)) => {
                if level == wanted {
                    order.push((key(0), child, Layer::Normal));
                }
            }
            (Some(level), _) => {
                if context || level == 0 || top_layer {
                    order.push((key(level), child, Layer::Normal));
                }
            }
            (None, Layer::Level(wanted)) => {
                if levels_within(child).contains(&wanted) {
                    order.push((key(0), child, Layer::Level(wanted)));
                }
            }
            (None, _) => {
                order.push((key(0), child, Layer::Normal));
                if context {
                    for level in levels_within(child) {
                        order.push((key(level), child, Layer::Level(level)));
                    }
                }
            }
        }
    }
    order.sort_by_key(|(key, ..)| *key);
    order.into_iter().map(|(_, child, layer)| (child, layer)).collect()
}

/// The stack level of a box that establishes a stacking context, which
/// holds the levels of its descendants.
fn context_level(b: &BoxNode, item: bool) -> Option<i32> {
    match b.props.z_index {
        Some(z) if item || b.props.position != Position::Static => Some(z),
        _ => (b.props.position == Position::Fixed
            || b.props.layout_containment
            || b.props.filter_invert.is_some()
            || b.props.opacity < 1.0
            || !b.props.transform.is_empty()
            || b.props.clip_inset.is_some()
            || b.dialog_box.is_some())
        .then_some(0),
    }
}

/// The non-zero stack levels below a box that belong to an outer context.
fn levels_within(b: &BoxNode) -> std::collections::BTreeSet<i32> {
    fn collect(b: &BoxNode, levels: &mut std::collections::BTreeSet<i32>) {
        let item_container = flex_or_grid_container(b);
        for child in &b.children {
            match context_level(child, participates_in_item_order(child, item_container)) {
                Some(0) => {}
                Some(level) => { levels.insert(level); }
                None => collect(child, levels),
            }
        }
    }
    let mut levels = std::collections::BTreeSet::new();
    collect(b, &mut levels);
    levels
}

fn flex_or_grid_container(b: &BoxNode) -> bool {
    b.fieldset.is_none() && matches!(
        b.props.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid,
    )
}

fn participates_in_item_order(b: &BoxNode, item_container: bool) -> bool {
    item_container && !matches!(b.props.position, Position::Absolute | Position::Fixed)
}

fn rendered_legend(b: &BoxNode) -> Option<&BoxNode> {
    b.fieldset.as_ref()?;
    b.children.first().filter(|legend| legend.rendered_legend)
}

fn can_defer_legend_children(b: &BoxNode) -> bool {
    matches!(b.kind, BoxKind::Block | BoxKind::InlineBlock | BoxKind::AnonymousBlock | BoxKind::Inline | BoxKind::Line)
        && b.fieldset.is_none()
        && b.props.visibility == Visibility::Visible
        && b.props.opacity == 1.0
        && b.props.transform.is_empty()
        && b.props.clip_inset.is_none()
        && b.props.outline.is_none()
        && !b.props.layout_containment
        && b.props.filter_invert.is_none()
        && b.overflow_clip_axes() == [false; 2]
        && !flex_or_grid_container(b)
        && (b.props.z_index.is_none() || b.props.position == Position::Static)
}

/// Transfer zero-level positioned legend descendants to the fieldset's
/// positioned paint phase. The layout tree still owns them in the legend
/// so inherited style, positioning and scroll adjustments stay in place.
pub(crate) fn defer_legend_positioned_descendants(fieldset: &mut BoxNode) {
    fn defer(b: &mut BoxNode, contains_fixed: bool) {
        if !can_defer_legend_children(b) {
            return;
        }
        for child in &mut b.children {
            let position = child.props.position;
            let positioned_here = position == Position::Absolute || (contains_fixed && position == Position::Fixed);
            if positioned_here && child.dialog_box.is_none() && context_level(child, false).unwrap_or(0) == 0 && levels_within(child).is_empty() {
                child.legend_paint_parent_width = Some(b.width);
            } else if position == Position::Static {
                defer(child, contains_fixed);
            }
        }
    }

    if fieldset.props.visibility != Visibility::Visible {
        return;
    }
    let contains_fixed = fieldset.establishes_fixed_containing_block();
    if let Some(legend) = fieldset.children.first_mut().filter(|legend| legend.rendered_legend) {
        defer(legend, contains_fixed);
    }
}

fn hit_test_box(b: &BoxNode, x: f64, y: f64, visible_overflow: bool, layer: Layer) -> Option<NodeId> {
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
    let outside = (clip_x && !in_x) || (clip_y && !in_y);
    let fieldset_viewport = b.fieldset_content_viewport();
    if outside && (!visible_overflow || fieldset_viewport.is_none()) {
        return None;
    }
    if b.table_cell_fully_collapsed {
        return None;
    }
    if b.clip_path_rect().is_some_and(|[left, top, width, height]| {
        x < left || y < top || x >= left + width || y >= top + height
    }) {
        return None;
    }
    // A side caption is part of the wrapper, while grid overflow is clipped
    // to the grid itself. Mirror the renderer when hit-testing row children.
    let side_grid = b.table_grid_rect.filter(|_| b.children.iter().any(|caption| {
        matches!(caption.props.caption_side, CaptionSide::Left | CaptionSide::Right)
    }));
    let [grid_clip_x, grid_clip_y] = b.overflow_clip_axes();
    let outside_fieldset_viewport = fieldset_viewport.is_some_and(|[left, top, width, height]| {
        (grid_clip_x && (x < left || x >= left + width))
            || (grid_clip_y && (y < top || y >= top + height))
    });
    let outside_paint_containment = b.paint_containment_rect().is_some_and(|[left, top, width, height]| {
        x < left || y < top || x >= left + width || y >= top + height
    });
    // later children paint on top, so the last matching descendant wins
    let mut found = None;
    for (c, below) in paint_order(b, layer) {
        if outside_paint_containment || !c.paints_with_fieldset_legend() && outside_fieldset_viewport {
            continue;
        }
        if c.kind == BoxKind::TableRow {
            if let Some([gx, gy, width, height]) = side_grid {
                let outside_x = x < b.x + gx || x > b.x + gx + width;
                let outside_y = y < b.y + gy || y > b.y + gy + height;
                if (grid_clip_x && outside_x) || (grid_clip_y && outside_y) { continue; }
            }
        }
        if let Some(n) = hit_test_box(c, x, y, visible_overflow, below) {
            found = Some(n);
        }
    }
    if matches!(layer, Layer::Level(_)) || !contained || b.props.visibility != Visibility::Visible {
        return found;
    }
    found.or(b.element).or_else(|| b.select_picker_owner())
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
