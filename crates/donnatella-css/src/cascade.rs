//! Cascade and computed styles.
//!
//! Collects declarations from all stylesheets (and inline `style`
//! attributes), matches selectors against the DOM, resolves conflicts by
//! (importance, inline-style, specificity, source order), then applies
//! inheritance for inherited properties.

use crate::lists::LONGHANDS;
use crate::{borders, lists, logical};
use crate::parse::{
    expand_box, font_size_keyword, parse_font_shorthand, parse_length, split_shorthand,
};
use crate::parser;
use crate::selector::{self, PseudoElement, PseudoState, Selector, Specificity};
use crate::tokenizer::{Token, Tokenizer};
use crate::values::{tokens_to_string, AtRuleBlock, ComponentValue, Declaration, Rule, Stylesheet};
use donnatella_dom::{Document, Namespace, NodeId};
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::ops::Bound;

const RUBY_ALIGN_KEYWORDS: &[&str] = &["start", "center", "space-between", "space-around"];

/// Validate and canonicalize a ruby-align declaration for the inline CSSOM.
pub fn parse_ruby_align(value: &str) -> Option<String> {
    let tokens: Vec<_> = Tokenizer::tokenize(value).into_iter()
        .filter(|token| !matches!(token, Token::WhiteSpace | Token::Eof)).collect();
    match tokens.as_slice() {
        [Token::Ident(keyword)] => {
            let keyword = keyword.to_ascii_lowercase();
            (RUBY_ALIGN_KEYWORDS.contains(&keyword.as_str()) || crate::values::css_wide(&keyword))
                .then_some(keyword)
        }
        tokens if tokens.iter().any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var"))) => {
            Some(value.trim().into())
        }
        _ => None,
    }
}

fn ruby_display(display: &str) -> Option<&'static str> {
    let mut words = display.split_ascii_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("ruby"), None, None)
        | (Some("inline"), Some("ruby"), None)
        | (Some("ruby"), Some("inline"), None) => Some("ruby"),
        (Some("block"), Some("ruby"), None)
        | (Some("ruby"), Some("block"), None) => Some("block ruby"),
        (Some("ruby-base"), None, None) => Some("ruby-base"),
        (Some("ruby-text"), None, None) => Some("ruby-text"),
        (Some("ruby-base-container"), None, None) => Some("ruby-base-container"),
        (Some("ruby-text-container"), None, None) => Some("ruby-text-container"),
        _ => None,
    }
}

/// Apply ruby-related box type transformations to the computed value of display.
/// Returns true when an inlinified inline-flow box passes the transformation on.
fn resolve_ruby_display(style: &mut ComputedStyle, parent: Option<&str>, inlinify: bool, root: bool) -> bool {
    let specified = style.get("display").unwrap_or("inline").to_ascii_lowercase();
    let ruby = ruby_display(&specified);
    if ruby.is_none() && !inlinify {
        return false;
    }
    let out_of_flow = matches!(style.get("position"), Some("absolute" | "fixed"))
        || matches!(style.get("float"), Some("left" | "right" | "inline-start" | "inline-end"));
    let blockify = out_of_flow || root || matches!(
        parent,
        Some("flex" | "inline-flex" | "grid" | "inline-grid"
             | "block flex" | "inline flex" | "block grid" | "inline grid")
    );
    let display = match ruby {
        Some("ruby" | "block ruby") if blockify => "block ruby",
        Some("block ruby") if inlinify => "ruby",
        Some("ruby-base" | "ruby-text" | "ruby-base-container" | "ruby-text-container") if blockify => "block",
        Some(ruby) => ruby,
        None if blockify => return false,
        None => match specified.as_str() {
            "block" | "flow-root" | "block flow" | "block flow-root" => "inline-block",
            "table" | "block table" => "inline-table",
            "flex" | "block flex" => "inline-flex",
            "grid" | "block grid" => "inline-grid",
            "inline" | "inline flow" => return true,
            _ => return false,
        },
    };
    if style.get("display") != Some(display) {
        style.props.insert("display".into(), display.into());
    }
    false
}

/// A resolved style for one element: property name -> CSS text value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComputedStyle {
    /// Every property except custom ones.
    pub props: BTreeMap<String, String>,
    /// The custom properties (`--*`), inherited ones included. Sites define
    /// hundreds of them on the root, so elements that do not change any share
    /// their parent's map.
    pub custom: Arc<BTreeMap<String, String>>,
    /// A local author declaration supplies the element's font size.
    pub author_font_size: bool,
    /// The original pixel dimensions for the image, before author CSS.
    pub image_attr_size: Option<(f64, f64)>,
}

impl ComputedStyle {
    pub fn get(&self, name: &str) -> Option<&str> {
        if name.starts_with("--") {
            return self.custom.get(name).map(String::as_str);
        }
        let name: Cow<'_, str> = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            name.to_ascii_lowercase().into()
        } else {
            name.into()
        };
        let property = if logical::is_box_property(&name) {
            self.physical_box_property(&name).unwrap_or(&name)
        } else {
            &name
        };
        self.props.get(property).map(String::as_str)
    }

    pub fn physical_box_property(&self, name: &str) -> Option<&'static str> {
        self.axes(None).physical(name)
    }

    pub fn inline_start(&self) -> logical::PhysicalSide {
        self.axes(None).inline_start()
    }

    fn axes(&self, parent: Option<&Self>) -> logical::Axes {
        let value = |name| self.props.get(name)
            .or_else(|| parent.and_then(|parent| parent.props.get(name)))
            .map(String::as_str).unwrap_or("");
        logical::Axes::new(&value("writing-mode").to_ascii_lowercase(), value("direction"))
    }
}

const BOX_PSEUDOS: [PseudoElement; 7] = [
    PseudoElement::Before,
    PseudoElement::After,
    PseudoElement::Marker,
    PseudoElement::Backdrop,
    PseudoElement::DetailsContent,
    PseudoElement::DetailsContentBefore,
    PseudoElement::DetailsContentAfter,
];

struct OwnedRule {
    selectors: Vec<Selector>,
    user_agent: bool,
    declarations: Vec<Declaration>,
    /// enclosing `@media` preludes (AND-ed); empty = always applies
    media: Vec<Vec<ComponentValue>>,
    /// The pseudo-element styled by this rule, if any.
    pseudo: Option<crate::selector::PseudoElement>,
}

/// The rules that apply at the current viewport, keyed by the most selective
/// part of each selector's rightmost compound. An element only has to be
/// tested against the rules filed under its own id, classes and type, plus
/// the ones that no key can rule out.
struct RuleIndex<'a> {
    rules: &'a [OwnedRule],
    by_id: HashMap<&'a str, Vec<usize>>,
    by_class: HashMap<&'a str, Vec<usize>>,
    by_type: HashMap<&'a str, Vec<usize>>,
    universal: Vec<usize>,
}

impl<'a> RuleIndex<'a> {
    fn new(rules: &'a [OwnedRule], vw: Option<f64>, vh: Option<f64>) -> Self {
        let mut index = RuleIndex {
            rules,
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_type: HashMap::new(),
            universal: Vec::new(),
        };
        for (position, rule) in rules.iter().enumerate() {
            if !media_all_match(&rule.media, vw, vh) {
                continue;
            }
            for selector in &rule.selectors {
                let bucket = match selector.compounds.last().filter(|compound| compound.slotted.is_none()) {
                    Some(selector::Compound { id: Some(id), .. }) => index.by_id.entry(id).or_default(),
                    Some(compound) if !compound.classes.is_empty() => {
                        index.by_class.entry(&compound.classes[0]).or_default()
                    }
                    Some(selector::Compound { type_selector: Some(name), .. }) => {
                        index.by_type.entry(name).or_default()
                    }
                    _ => &mut index.universal,
                };
                if bucket.last() != Some(&position) {
                    bucket.push(position);
                }
            }
        }
        index
    }

    /// Rules that might match `el`, in source order. `positions` is scratch
    /// space reused between elements.
    fn candidates<'s>(
        &'s self, doc: &Document, el: NodeId, positions: &'s mut Vec<usize>,
    ) -> impl Iterator<Item = &'a OwnedRule> + 's {
        positions.clear();
        positions.extend_from_slice(&self.universal);
        if let Some(found) = doc.get_attribute(el, "id").and_then(|id| self.by_id.get(id)) {
            positions.extend_from_slice(found);
        }
        for class in doc.get_attribute(el, "class").unwrap_or_default().split_whitespace() {
            if let Some(found) = self.by_class.get(class) {
                positions.extend_from_slice(found);
            }
        }
        if let Some(name) = doc.element_name(el) {
            let found = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                self.by_type.get(name.to_ascii_lowercase().as_str())
            } else {
                self.by_type.get(name)
            };
            if let Some(found) = found {
                positions.extend_from_slice(found);
            }
        }
        // Declaration order numbers depend on visiting rules once, in order.
        positions.sort_unstable();
        positions.dedup();
        positions.iter().map(|&position| &self.rules[position])
    }
}

#[derive(Clone)]
struct MatchedDeclaration<'a> {
    decl: Cow<'a, Declaration>,
    specificity: Specificity,
    order: u64,
    important: bool,
    inline: bool,
    user_agent: bool,
    encapsulation_depth: Option<i32>,
}

/// Cascade rank: origin, encapsulation, inline status, specificity, source order.
type Rank = (u8, i32, bool, Specificity, u64);

impl MatchedDeclaration<'_> {
    fn rank(&self) -> Rank {
        self.rank_for(has_origin_rank(&self.decl.name))
    }

    fn rank_for(&self, origin_sensitive: bool) -> Rank {
        // Expanded border and list longhands cascade across stylesheet origins.
        let origin = match (self.important, self.user_agent && (origin_sensitive || self.encapsulation_depth.is_some())) {
            (false, true) => 0,
            (false, false) => 1,
            (true, false) => 2,
            (true, true) => 3,
        };
        let depth = self.encapsulation_depth.unwrap_or(0);
        let context = if self.important { depth } else { -depth };
        (origin, context, self.inline, self.specificity, self.order)
    }
}

/// Properties that inherit by default (CSS 2.1 inherited set + common CSS3).
pub fn is_inherited_property(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "accent-color"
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
            | "word-break"
            | "line-break"
            | "white-space"
            | "tab-size"
            | "visibility"
            | "cursor"
            | "direction"
            | "writing-mode"
            | "ruby-position"
            | "ruby-align"
            | "text-justify"
            | "list-style-type"
            | "list-style-position"
            | "list-style-image"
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
    user_agent_sheet: Option<Stylesheet>,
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
            user_agent_sheet: None,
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

    /// Set the default stylesheet at the user-agent cascade origin.
    pub fn set_user_agent_stylesheet_text(&mut self, css: &str) {
        self.user_agent_sheet = Some(parser::parse_stylesheet(css));
        self.rebuild_rules();
    }

    pub fn add_stylesheet(&mut self, sheet: Stylesheet) {
        self.sheets.push(sheet);
        self.rebuild_rules();
    }

    /// Active counter style definitions in stylesheet source order.
    pub fn active_counter_style_rules(&self) -> Vec<&Rule> {
        fn collect<'a>(rules: &'a [Rule], vw: Option<f64>, vh: Option<f64>, out: &mut Vec<&'a Rule>) {
            for rule in rules {
                if let Rule::At(at) = rule {
                    if at.name.eq_ignore_ascii_case("counter-style") {
                        out.push(rule);
                    } else if let AtRuleBlock::Rules(children) = &at.block {
                        if !at.name.eq_ignore_ascii_case("media") || media_prelude_matches(&at.prelude, vw, vh) {
                            collect(children, vw, vh, out);
                        }
                    }
                }
            }
        }
        let mut rules = Vec::new();
        for sheet in self.user_agent_sheet.iter().chain(&self.sheets) {
            collect(&sheet.rules, self.viewport_width.get(), self.viewport_height.get(), &mut rules);
        }
        rules
    }

    fn rebuild_rules(&mut self) {
        self.flat_rules.clear();
        if let Some(sheet) = &self.user_agent_sheet {
            collect_rules(&sheet.rules, &mut self.flat_rules, &mut Vec::new(), true);
        }
        for sheet in &self.sheets {
            collect_rules(&sheet.rules, &mut self.flat_rules, &mut Vec::new(), false);
        }
    }

    fn shadow_rules(&self, doc: &Document, elements: &[NodeId]) -> BTreeMap<NodeId, Vec<OwnedRule>> {
        let mut scopes = BTreeMap::<NodeId, Vec<OwnedRule>>::new();
        // Stylesheets cascade in DOM tree order within their own shadow root.
        for &element in elements {
            if !doc.is_css_style_element(element) || doc.style_element_disabled(element) {
                continue;
            }
            let root = doc.tree_root(element);
            if doc.shadow_host(root).is_none() {
                continue;
            }
            if let Some(width) = self.viewport_width.get() {
                let media = Tokenizer::tokenize(doc.get_attribute(element, "media").unwrap_or(""));
                if !matches_screen_media(&media, width, self.viewport_height.get()) {
                    continue;
                }
            }
            let sheet = parser::parse_stylesheet(&doc.text_content(element));
            collect_rules(&sheet.rules, scopes.entry(root).or_default(), &mut Vec::new(), false);
        }
        scopes
    }

    fn resolve_viewport_lengths(&self, style: &mut ComputedStyle) {
        let (width, height) = (self.viewport_width.get(), self.viewport_height.get());
        if width.is_none() && height.is_none() {
            return;
        }
        for (name, value) in &mut style.props {
            if !value.as_bytes().windows(2).any(|pair| {
                pair[0].eq_ignore_ascii_case(&b'v') && matches!(pair[1].to_ascii_lowercase(), b'w' | b'h' | b'm')
            }) {
                continue;
            }
            let mut tokens = Tokenizer::tokenize(value);
            let mut changed = false;
            for token in &mut tokens {
                if let Token::Dimension(amount, unit) = token {
                    if let Some(px) = crate::parse::viewport_length(*amount, unit, width, height) {
                        *token = Token::Dimension(px, "px".into());
                        changed = true;
                    }
                }
            }
            if changed {
                *value = tokens_to_string(&tokens);
            }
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
        let mut ruby_inline_flows = BTreeSet::new();
        let mut pseudo_out: BTreeMap<(NodeId, selector::PseudoElement), ComputedStyle> = BTreeMap::new();
        let state = PseudoState::default();
        let shadow_dom = doc.has_shadow_roots();
        let order = doc.style_order();
        let shadow_rules = if shadow_dom {
            self.shadow_rules(doc, &doc.shadow_including_elements())
        } else {
            BTreeMap::new()
        };
        let index = RuleIndex::new(&self.flat_rules, self.viewport_width.get(), self.viewport_height.get());
        let mut positions = Vec::new();
        for el in order {
            let scope = shadow_dom.then(|| doc.tree_root(el));
            let depth = scope.map(|root| doc.shadow_depth(root));
            let mut shadow_scopes = Vec::new();
            if shadow_dom {
                shadow_scopes.extend(scope);
                if let Some(root) = doc.shadow_root(el) {
                    shadow_scopes.push(root.node);
                }
                for slot in std::iter::successors(doc.assigned_slot(el), |&slot| doc.assigned_slot(slot)) {
                    let root = doc.tree_root(slot);
                    if !shadow_scopes.contains(&root) {
                        shadow_scopes.push(root);
                    }
                }
            }
            let scoped_cascade = shadow_scopes.iter().any(|root| doc.shadow_host(*root).is_some());
            let depth = depth.filter(|_| scoped_cascade);
            let mut matched: Vec<MatchedDeclaration> = Vec::new();
            let mut pseudo_matched: Vec<(selector::PseudoElement, MatchedDeclaration)> = Vec::new();
            let hints = crate::presentational::for_element(
                doc, el, self.viewport_width.get().unwrap_or(800.0), self.viewport_height.get(),
            );
            let image_attr_size = if doc.is_html_element(el, "img") || doc.is_input_type(el, "image") {
                let pixels = |name| hints.iter().find_map(|hint| {
                    match hint.value.as_slice() {
                        [Token::Dimension(value, unit)] if hint.name == name && unit == "px" => Some(*value),
                        _ => None,
                    }
                });
                match (pixels("width"), pixels("height")) {
                    (None, None) => None,
                    (width, height) => Some((width.unwrap_or(0.0), height.unwrap_or(0.0))),
                }
            } else {
                None
            };
            matched.extend(hints.into_iter().map(|decl| {
                MatchedDeclaration {
                    decl: Cow::Owned(decl),
                    specificity: Specificity::ZERO,
                    order: 0,
                    important: false,
                    inline: false,
                    user_agent: false,
                    encapsulation_depth: depth,
                }
            }));
            let mut order: u64 = 1;
            let rules = index.candidates(doc, el, &mut positions)
                .filter(|rule| rule.user_agent || depth.unwrap_or(0) == 0)
                .map(|rule| (None, rule));
            let scoped_rules = shadow_scopes.iter().filter_map(|root| {
                shadow_rules.get(root).map(|rules| (*root, rules))
            }).flat_map(|(root, rules)| rules.iter().map(move |rule| (Some(root), rule)));
            for (root, rule) in rules.chain(scoped_rules) {
                // The index has already dropped rules for other viewports.
                if root.is_some()
                    && !media_all_match(&rule.media, self.viewport_width.get(), self.viewport_height.get())
                {
                    continue;
                }
                // A selector list ranks by the most specific selector that
                // matches this element, not by the most specific one listed.
                let specificity = rule.selectors.iter()
                    .filter(|s| match root {
                        Some(root) => selector::matches_scoped_selector(doc, el, s, &state, root),
                        None => selector::matches_selector(doc, el, s, &state),
                    })
                    .map(Selector::specificity)
                    .max();
                if let Some(specificity) = specificity {
                    let encapsulation_depth = root.map(|root| doc.shadow_depth(root)).or(scoped_cascade.then_some(0));
                    for d in &rule.declarations {
                        let m = MatchedDeclaration {
                            decl: Cow::Borrowed(d),
                            specificity,
                            order,
                            important: d.important,
                            inline: false,
                            user_agent: rule.user_agent,
                            encapsulation_depth,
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
                for (i, d) in parser::parse_declarations(style)
                    .into_iter()
                    .flat_map(cascade_declarations)
                    .enumerate() {
                    matched.push(MatchedDeclaration {
                        important: d.important,
                        decl: Cow::Owned(d),
                        specificity: Specificity { a: 1, b: 0, c: 0 },
                        order: 1_000_000 + i as u64,
                        inline: true,
                        user_agent: false,
                        encapsulation_depth: depth,
                    });
                }
            }
            let mut cs = ComputedStyle {
                props: resolve_winners(&matched),
                custom: Arc::default(),
                image_attr_size,
                author_font_size: matched.iter()
                    .filter(|declaration| declaration.decl.name == "font-size")
                    .max_by_key(|declaration| declaration.rank())
                    .is_some_and(|declaration| !declaration.user_agent && !is_revert(declaration)),
            };
            // The HTML UA rule for noscript is namespace-scoped and important.
            if doc.hides_noscript(el) {
                cs.props.insert("display".into(), "none".into());
            }
            if doc.element_namespace(el) == Some(&Namespace::Html) && cs.get("direction").is_none() {
                if let Some(direction) = doc.directionality_hint(el) {
                    cs.props.insert("direction".into(), direction.as_str().into());
                }
            }
            let parent = if shadow_dom { doc.flat_parent(el).or_else(|| doc.parent(el)) } else { doc.parent(el) };
            let parent_style = parent.and_then(|parent| {
                pseudo_out.get(&(parent, PseudoElement::DetailsContent))
                    .filter(|_| doc.details_summary(parent) != Some(el))
                    .or_else(|| out.get(&parent))
            });
            // custom properties inherit by default; the parent's values are
            // already resolved (elements are processed in tree order)
            resolve_variables(&mut cs, parent_style);
            resolve_inherited_keywords(&mut cs, parent_style);
            let box_parent = std::iter::successors(parent, |&parent| {
                if shadow_dom { doc.flat_parent(parent).or_else(|| doc.parent(parent)) }
                else { doc.parent(parent) }
            }).find(|parent| out.get(parent).and_then(|style| style.get("display")) != Some("contents"));
            let parent_display = box_parent.and_then(|parent| out.get(&parent)).and_then(|style| style.get("display"));
            let inlinify = parent_display.and_then(ruby_display).is_some()
                || box_parent.is_some_and(|parent| ruby_inline_flows.contains(&parent));
            if resolve_ruby_display(&mut cs, parent_display, inlinify, doc.document_element() == Some(el)) {
                ruby_inline_flows.insert(el);
            }
            apply_logical_box_properties(&mut cs, &matched, parent_style);
            self.resolve_viewport_lengths(&mut cs);
            // `rem` on the root element itself refers to the initial size.
            let root_px = font_size_px(doc.document_element().and_then(|root| out.get(&root)));
            compute_font_size(&mut cs, parent_style, root_px);
            if let Some(parent_cs) = parent_style {
                for (k, v) in &parent_cs.props {
                    if is_inherited_property(k) && !cs.props.contains_key(k) {
                        cs.props.insert(k.clone(), v.clone());
                    }
                }
            }
            compute_line_height(&mut cs, root_px);
            out.insert(el, cs);
            let root_px = font_size_px(doc.document_element().and_then(|root| out.get(&root)));
            // pseudo-element styles (no inheritance from the element itself,
            // but they do inherit in CSS — approximate with the element style)
            for pe in BOX_PSEUDOS {
                if pe.is_details_content() && !doc.is_html_element(el, "details") {
                    continue;
                }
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
                    ..Default::default()
                };
                // Markers inherit the item's resolved font and color in
                // box construction, where relative lengths are already known.
                if pe == PseudoElement::Marker {
                    resolve_variables(&mut pcs, out.get(&el));
                    pcs.custom = Arc::default();
                    resolve_inherited_keywords(&mut pcs, out.get(&el));
                    pcs.props.retain(|name, value| {
                        matches!(
                            name.as_str(),
                            "content" | "color" | "font" | "font-family" | "font-size"
                                | "font-style" | "font-weight" | "quotes" | "counter-reset" | "counter-increment" | "counter-set"
                        ) && !matches!(value.to_ascii_lowercase().as_str(), "inherit" | "unset")
                    });
                    self.resolve_viewport_lengths(&mut pcs);
                    pseudo_out.insert((el, pe), pcs);
                    continue;
                }
                if pe == PseudoElement::Backdrop {
                    // The backdrop has no originating-element inheritance.
                    resolve_variables(&mut pcs, None);
                    resolve_inherited_keywords(&mut pcs, None);
                    apply_logical_box_properties(&mut pcs, &ms, None);
                    self.resolve_viewport_lengths(&mut pcs);
                    compute_font_size(&mut pcs, None, root_px);
                    pseudo_out.insert((el, pe), pcs);
                    continue;
                }
                // pseudo-elements inherit from their originating element
                let element_style = match pe {
                    PseudoElement::DetailsContentBefore | PseudoElement::DetailsContentAfter =>
                        pseudo_out.get(&(el, PseudoElement::DetailsContent)).or_else(|| out.get(&el)),
                    _ => out.get(&el),
                };
                resolve_variables(&mut pcs, element_style);
                resolve_inherited_keywords(&mut pcs, element_style);
                let parent_display = element_style.and_then(|style| style.get("display"));
                resolve_ruby_display(
                    &mut pcs, parent_display,
                    parent_display.and_then(ruby_display).is_some() || ruby_inline_flows.contains(&el),
                    false,
                );
                apply_logical_box_properties(&mut pcs, &ms, element_style);
                self.resolve_viewport_lengths(&mut pcs);
                compute_font_size(&mut pcs, element_style, root_px);
                if let Some(el_cs) = element_style {
                    for (k, v) in &el_cs.props {
                        if is_inherited_property(k) {
                            pcs.props.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                compute_line_height(&mut pcs, root_px);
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

/// Substitute `var(--name [, fallback])` references in `value` using
/// `lookup` to resolve custom property names (which returns the fully
/// substituted value). Returns `None` when a reference cannot be resolved —
/// the declaration is then invalid at computed-value time (CSS Variables 1).
fn substitute_vars(value: &str, lookup: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    loop {
        let Some(pos) = find_var_function(rest) else {
            out.push_str(rest);
            return Some(out);
        };
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 4..]; // skip "var("
        let bytes = after.as_bytes();
        let mut i = 0;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && is_custom_name_char(bytes[i]) {
            i += 1;
        }
        let name = &after[name_start..i];
        if !name.starts_with("--") {
            return None; // var() without a custom property name
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut fallback = None;
        if i < bytes.len() && bytes[i] == b',' {
            // fallback runs to the matching close paren, nested parens included
            let fb_start = i + 1;
            let mut depth = 1usize;
            let mut j = fb_start;
            while j < bytes.len() {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if depth != 0 {
                return None; // unbalanced var()
            }
            fallback = Some(after[fb_start..j].trim());
            i = j;
        }
        if i >= bytes.len() || bytes[i] != b')' {
            return None; // unbalanced var()
        }
        let replacement = match lookup(name) {
            Some(v) => v,
            None => match fallback {
                Some(fb) => substitute_vars(fb, lookup)?,
                None => return None,
            },
        };
        out.push_str(&replacement);
        rest = &after[i + 1..];
    }
}

/// Find `var(` at an identifier boundary (case-insensitive function name).
fn find_var_function(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].eq_ignore_ascii_case(b"var(")
            && (i == 0 || !is_custom_name_char(bytes[i - 1]))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn is_custom_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') || b >= 0x80
}

/// Resolve one of an element's own custom properties, following references
/// to others and to the parent's, which are resolved already. `visiting`
/// detects dependency cycles.
fn resolve_custom(
    name: &str,
    own: &BTreeMap<String, String>,
    inherited: &BTreeMap<String, String>,
    resolved: &mut BTreeMap<String, String>,
    visiting: &mut Vec<String>,
) -> Option<String> {
    if let Some(v) = resolved.get(name) {
        return Some(v.clone());
    }
    if visiting.iter().any(|n| n == name) {
        return None; // cyclic dependency: all involved properties are invalid
    }
    let Some(raw_value) = own.get(name) else {
        return inherited.get(name).cloned();
    };
    visiting.push(name.to_string());
    let mut lookup = |n: &str| resolve_custom(n, own, inherited, resolved, visiting);
    let result = substitute_vars(raw_value, &mut lookup);
    visiting.pop();
    if let Some(v) = &result {
        resolved.insert(name.to_string(), v.clone());
    }
    result
}

/// Move the `--*` entries, which are adjacent in the sorted map, out of it.
fn take_custom_properties(props: &mut BTreeMap<String, String>) -> BTreeMap<String, String> {
    if props.range::<str, _>((Bound::Included("--"), Bound::Unbounded)).next()
        .is_none_or(|(name, _)| !name.starts_with("--"))
    {
        return BTreeMap::new();
    }
    let mut custom = props.split_off("--");
    // '.' follows '-', so this is the first name that is not a custom one.
    props.append(&mut custom.split_off("-."));
    custom
}

/// The custom properties of an element that declares `own`.
fn inherit_custom_properties(
    own: BTreeMap<String, String>,
    inherited: Arc<BTreeMap<String, String>>,
) -> Arc<BTreeMap<String, String>> {
    let resolved = if own.values().any(|value| find_var_function(value).is_some()) {
        let mut resolved = BTreeMap::new();
        for name in own.keys() {
            resolve_custom(name, &own, &inherited, &mut resolved, &mut Vec::new());
        }
        Cow::Owned(resolved)
    } else {
        Cow::Borrowed(&own)
    };
    // Rules for `*` often declare the same values on every element.
    if own.keys().all(|name| inherited.get(name) == resolved.get(name)) {
        return inherited;
    }
    let mut custom = (*inherited).clone();
    // An unresolvable property is invalid; it does not inherit instead.
    for name in own.keys().filter(|name| !resolved.contains_key(*name)) {
        custom.remove(name);
    }
    custom.extend(resolved.into_owned());
    Arc::new(custom)
}

/// Resolve CSS custom properties (`--*`) and `var()` references in an
/// element's computed style. Custom properties inherit by default and are
/// resolved first (they may reference each other); a declaration whose
/// `var()` cannot be resolved becomes invalid at computed-value time, so it
/// falls back to the inherited value or is dropped (CSS Variables 1 §3).
fn resolve_variables(style: &mut ComputedStyle, parent: Option<&ComputedStyle>) {
    let own = take_custom_properties(&mut style.props);
    style.custom = inherit_custom_properties(own, parent.map(|parent| parent.custom.clone()).unwrap_or_default());
    let props = &mut style.props;
    let keys: Vec<String> = props.iter()
        .filter(|(_, v)| find_var_function(v).is_some())
        .map(|(k, _)| k.clone())
        .collect();
    for key in keys {
        let value = props.get(&key).cloned().unwrap_or_default();
        match substitute_vars(&value, &mut |name| style.custom.get(name).cloned()) {
            Some(v) => {
                props.insert(key, v);
            }
            None => {
                // invalid at computed-value time: the property becomes unset
                let inherited = parent
                    .and_then(|p| p.props.get(&key))
                    .filter(|_| is_inherited_property(&key))
                    .cloned();
                match inherited {
                    Some(v) => {
                        props.insert(key, v);
                    }
                    None => {
                        props.remove(&key);
                    }
                }
            }
        }
    }
}

fn resolve_winners(matched: &[MatchedDeclaration]) -> BTreeMap<String, String> {
    winning_declarations(matched, None).into_iter().filter_map(|(name, winner)| {
        match winner {
            Some(winner) => Some((name.into(), tokens_to_string(&winner.decl.value))),
            None => borders::initial(name).map(|value| (name.into(), value.into())),
        }
    }).collect()
}

fn winning_declarations<'a>(
    matched: &'a [MatchedDeclaration<'a>],
    axes: Option<logical::Axes>,
) -> BTreeMap<&'a str, Option<&'a MatchedDeclaration<'a>>> {
    let mut winners = BTreeMap::<&str, &MatchedDeclaration>::new();
    let mut ua_winners = BTreeMap::<&str, &MatchedDeclaration>::new();
    for declaration in matched {
        let mut name = declaration.decl.name.as_str();
        if let Some(axes) = axes {
            name = axes.physical(name).unwrap_or(name);
            if !logical::PHYSICAL_BOX_PROPERTIES.contains(&name) {
                continue;
            }
        }
        let origin_sensitive = axes.is_some() || has_origin_rank(name);
        let rank = declaration.rank_for(origin_sensitive);
        if winners.get(name).is_none_or(|previous| rank > previous.rank_for(origin_sensitive)) {
            winners.insert(name, declaration);
        }
        if declaration.user_agent && ua_winners.get(name).is_none_or(|previous| rank > previous.rank_for(origin_sensitive)) {
            ua_winners.insert(name, declaration);
        }
    }
    winners.into_iter().map(|(name, mut winner)| {
        if (axes.is_some() || has_origin_rank(name)) && is_revert(winner) {
            match ua_winners.get(name) {
                Some(ua) if !winner.user_agent && !is_revert(ua) => winner = ua,
                _ => return (name, None),
            }
        }
        (name, Some(winner))
    }).collect()
}

fn apply_logical_box_properties(
    style: &mut ComputedStyle,
    matched: &[MatchedDeclaration],
    parent: Option<&ComputedStyle>,
) {
    let is_margin_shorthand = |name: &str| matches!(name, "margin-inline" | "margin-block");
    if !matched.iter().any(|m| logical::is_box_property(&m.decl.name) || is_margin_shorthand(&m.decl.name)) {
        return;
    }
    let mut lookup = |name: &str| style.custom.get(name).cloned();
    // A variable can provide both halves of a logical margin shorthand.
    // Expand it after substitution, then retain the original declaration rank.
    let mut expanded = None;
    for m in matched.iter().filter(|m| is_margin_shorthand(&m.decl.name)) {
        let raw = tokens_to_string(&m.decl.value);
        if find_var_function(&raw).is_none() {
            continue;
        }
        let value = substitute_vars(&raw, &mut lookup).unwrap_or_else(|| "unset".into());
        let mut declaration = m.decl.as_ref().clone();
        declaration.value = Tokenizer::tokenize(&value);
        let mut longhands = logical_margin_declarations(declaration.clone());
        if longhands.is_empty() {
            declaration.value = vec![Token::Ident("unset".into())];
            longhands = logical_margin_declarations(declaration);
        }
        expanded.get_or_insert_with(|| matched.to_vec()).extend(longhands.into_iter()
            .map(|decl| MatchedDeclaration { decl: Cow::Owned(decl), ..m.clone() }));
    }
    let axes = style.axes(parent);
    let values: Vec<_> = winning_declarations(expanded.as_deref().unwrap_or(matched), Some(axes))
        .into_iter()
        .map(|(name, winner)| {
            let initial = logical::initial(name);
            let value = winner.map_or_else(|| initial.into(), |winner| {
                let raw = tokens_to_string(&winner.decl.value);
                let value = substitute_vars(&raw, &mut lookup).unwrap_or_else(|| "unset".into());
                match value.trim().to_ascii_lowercase().as_str() {
                    "inherit" => parent.and_then(|parent| parent.get(&winner.decl.name))
                        .unwrap_or(initial).into(),
                    "initial" | "unset" => initial.into(),
                    _ => value,
                }
            });
            (name.to_owned(), value)
        }).collect();
    style.props.retain(|name, _| !logical::is_box_property(name));
    style.props.extend(values);
}

fn has_origin_rank(name: &str) -> bool {
    matches!(name, "color" | "font-family" | "font-size" | "empty-cells" | "visibility" | "min-width"
        | "contain" | "contain-intrinsic-size")
        // any author `* { margin: 0 }` beats a more specific built-in rule
        || name.starts_with("margin")
        || name.starts_with("padding")
        || name.starts_with("grid-")
        || borders::initial(name).is_some()
        || LONGHANDS.iter().any(|(property, _)| name == *property)
}

fn cascade_declarations(declaration: Declaration) -> Vec<Declaration> {
    // A var() reference cannot be split into longhands at parse time; keep
    // the declaration whole. var() is substituted at computed-value time and
    // consumers read the shorthand directly.
    if declaration.value.iter().any(|t| {
        matches!(t, Token::Function(name) if name.eq_ignore_ascii_case("var"))
    }) {
        return vec![declaration];
    }
    if declaration.name == "all"
        && matches!(declaration.value.as_slice(), [Token::Ident(value)] if value.eq_ignore_ascii_case("initial"))
    {
        // Reset the supported non-inherited box defaults in source order.
        // Keep explicit declarations after the reset eligible to win.
        let important = declaration.important;
        let mut expanded = vec![declaration];
        for (name, value) in [
            ("display", Token::Ident("inline".into())),
            ("margin", Token::Number(0.0)),
            ("padding", Token::Number(0.0)),
            ("border", Token::Ident("initial".into())),
            ("min-width", Token::Ident("auto".into())),
        ] {
            expanded.extend(cascade_declarations(Declaration { name: name.into(), value: vec![value], important }));
        }
        return expanded;
    }
    let keywords: &[_] = match declaration.name.as_str() {
        "empty-cells" => &["hide", "show"],
        "overflow-x" | "overflow-y" => &["visible", "hidden", "clip", "scroll", "auto", "overlay"],
        "ruby-align" => RUBY_ALIGN_KEYWORDS,
        "visibility" => &["visible", "hidden", "collapse"],
        "direction" => &["ltr", "rtl"],
        "writing-mode" => &["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"],
        _ => &[],
    };
    if !keywords.is_empty() {
        let valid = matches!(
            declaration.value.as_slice(),
            [Token::Ident(value)] if {
                let value = value.to_ascii_lowercase();
                keywords.contains(&value.as_str()) || crate::values::css_wide(&value)
            }
        );
        return valid.then_some(declaration).into_iter().collect();
    }
    if matches!(declaration.name.as_str(), "margin" | "padding") {
        return box_declarations(declaration);
    }
    if declaration.name == "overflow" {
        let parts = split_shorthand(&declaration.value);
        if !(1..=2).contains(&parts.len()) {
            return Vec::new();
        }
        let mut expanded = Vec::new();
        for (axis, name) in ["overflow-x", "overflow-y"].into_iter().enumerate() {
            let value = parts[axis.min(parts.len() - 1)].clone();
            let declarations = cascade_declarations(Declaration {
                name: name.into(), value, important: declaration.important,
            });
            if declarations.is_empty() {
                return Vec::new();
            }
            expanded.extend(declarations);
        }
        expanded.push(declaration);
        return expanded;
    }
    if matches!(declaration.name.as_str(), "margin-inline" | "margin-block") {
        return logical_margin_declarations(declaration);
    }
    if declaration.name == "grid" {
        return grid_template_declarations(declaration);
    }
    if matches!(declaration.name.as_str(), "grid-column" | "grid-row") {
        return grid_axis_declarations(declaration);
    }
    if declaration.name == "grid-area" {
        return grid_area_declarations(declaration);
    }
    if declaration.name == "flex-flow" {
        return flex_flow_declarations(declaration);
    }
    if matches!(declaration.name.as_str(), "gap" | "row-gap" | "column-gap") {
        return gap_declarations(declaration);
    }
    if declaration.name == "font" {
        return font_declarations(declaration);
    }
    if declaration.name.starts_with("border") {
        borders::cascade_declarations(declaration)
    } else {
        lists::cascade_declarations(declaration)
    }
}

fn grid_single_ident(tokens: &[Token]) -> Option<&str> {
    let filtered: Vec<&Token> = tokens.iter()
        .filter(|token| !matches!(**token, Token::WhiteSpace | Token::Eof))
        .collect();
    match filtered.as_slice() {
        [Token::Ident(value)] => Some(value),
        _ => None,
    }
}

fn grid_custom_ident(tokens: &[Token]) -> bool {
    grid_single_ident(tokens).is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        value != "auto" && value != "span" && !crate::values::css_wide(&value)
    })
}

fn grid_parts(tokens: &[Token]) -> Vec<Vec<Token>> {
    let mut parts = vec![Vec::new()];
    let mut depth = 0usize;
    for token in tokens {
        match token {
            Token::Function(_) => {
                depth += 1;
                parts.last_mut().unwrap().push(token.clone());
            }
            Token::Delim(')') => {
                depth = depth.saturating_sub(1);
                parts.last_mut().unwrap().push(token.clone());
            }
            Token::Delim('/') if depth == 0 => parts.push(Vec::new()),
            _ => parts.last_mut().unwrap().push(token.clone()),
        }
    }
    parts
}

fn grid_ident(value: &str) -> Vec<Token> {
    vec![Token::Ident(value.into())]
}

fn grid_push(result: &mut Vec<Declaration>, name: &str, value: Vec<Token>, important: bool) {
    result.push(Declaration { name: name.into(), value, important });
}

/// Expand the simple `grid: <rows> / <columns>` form before cascade selection.
/// `grid-template`, auto-flow, and ASCII template forms remain on their existing path.
fn grid_template_declarations(declaration: Declaration) -> Vec<Declaration> {
    let important = declaration.important;
    let longhands = [
        "grid-template-rows", "grid-template-columns", "grid-template-areas",
        "grid-auto-rows", "grid-auto-columns", "grid-auto-flow",
    ];
    if let Some(keyword) = grid_single_ident(&declaration.value) {
        let keyword = keyword.to_owned();
        let lower = keyword.to_ascii_lowercase();
        if crate::values::css_wide(&lower) || lower == "none" {
            let mut result = vec![declaration];
            for name in longhands {
                let value = if name == "grid-auto-flow" && lower == "none" {
                    "row"
                } else if matches!(name, "grid-auto-rows" | "grid-auto-columns") && lower == "none" {
                    "auto"
                } else {
                    keyword.as_str()
                };
                grid_push(&mut result, name, grid_ident(value), important);
            }
            return result;
        }
    }
    let parts = grid_parts(&declaration.value);
    if parts.len() != 2 || tokens_to_string(&parts[0]).trim().is_empty() {
        return vec![declaration];
    }
    if parts[0].iter().any(|token| match token {
        Token::Str(_) => true,
        Token::Ident(value) => value.eq_ignore_ascii_case("auto-flow"),
        _ => false,
    }) {
        return vec![declaration];
    }
    let mut result = vec![declaration];
    grid_push(&mut result, "grid-template-rows", parts[0].clone(), important);
    let columns = if tokens_to_string(&parts[1]).trim().is_empty() {
        grid_ident("none")
    } else {
        parts[1].clone()
    };
    grid_push(&mut result, "grid-template-columns", columns, important);
    grid_push(&mut result, "grid-template-areas", grid_ident("none"), important);
    grid_push(&mut result, "grid-auto-rows", grid_ident("auto"), important);
    grid_push(&mut result, "grid-auto-columns", grid_ident("auto"), important);
    grid_push(&mut result, "grid-auto-flow", grid_ident("row"), important);
    result
}

fn grid_axis_declarations(declaration: Declaration) -> Vec<Declaration> {
    let important = declaration.important;
    let prefix = declaration.name.clone();
    if let Some(keyword) = grid_single_ident(&declaration.value) {
        let keyword = keyword.to_owned();
        if crate::values::css_wide(&keyword.to_ascii_lowercase()) {
            let mut result = vec![declaration];
            grid_push(&mut result, &format!("{prefix}-start"), grid_ident(&keyword), important);
            grid_push(&mut result, &format!("{prefix}-end"), grid_ident(&keyword), important);
            return result;
        }
    }
    let parts = grid_parts(&declaration.value);
    if !(1..=2).contains(&parts.len()) || parts.iter().any(|part| tokens_to_string(part).trim().is_empty()) {
        return vec![declaration];
    }
    let end = if parts.len() == 2 {
        parts[1].clone()
    } else if grid_custom_ident(&parts[0]) {
        parts[0].clone()
    } else {
        grid_ident("auto")
    };
    let mut result = vec![declaration];
    grid_push(&mut result, &format!("{prefix}-start"), parts[0].clone(), important);
    grid_push(&mut result, &format!("{prefix}-end"), end, important);
    result
}

fn grid_area_declarations(declaration: Declaration) -> Vec<Declaration> {
    let important = declaration.important;
    if let Some(keyword) = grid_single_ident(&declaration.value) {
        let keyword = keyword.to_owned();
        if crate::values::css_wide(&keyword.to_ascii_lowercase()) {
            let mut result = vec![declaration];
            for name in ["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"] {
                grid_push(&mut result, name, grid_ident(&keyword), important);
            }
            return result;
        }
    }
    let parts = grid_parts(&declaration.value);
    if !(1..=4).contains(&parts.len()) || parts.iter().any(|part| tokens_to_string(part).trim().is_empty()) {
        return vec![declaration];
    }
    let omitted_end = |start: &[Token]| {
        if grid_custom_ident(start) { start.to_vec() } else { grid_ident("auto") }
    };
    let values = if parts.len() == 1 && grid_custom_ident(&parts[0]) {
        vec![parts[0].clone(), parts[0].clone(), parts[0].clone(), parts[0].clone()]
    } else {
        let row_start = parts[0].clone();
        let column_start = parts.get(1).cloned().unwrap_or_else(|| grid_ident("auto"));
        let row_end = parts.get(2).cloned().unwrap_or_else(|| omitted_end(&row_start));
        let column_end = parts.get(3).cloned().unwrap_or_else(|| omitted_end(&column_start));
        vec![row_start, column_start, row_end, column_end]
    };
    let mut result = vec![declaration];
    for (name, value) in ["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"]
        .into_iter().zip(values)
    {
        grid_push(&mut result, name, value, important);
    }
    result
}

fn flex_flow_declarations(declaration: Declaration) -> Vec<Declaration> {
    let mut direction = None;
    let mut wrap = None;
    let mut words = declaration.value.iter().filter(|token| **token != Token::WhiteSpace).peekable();
    while let Some(token) = words.next() {
        let Token::Ident(value) = token else { return Vec::new() };
        let value = value.to_ascii_lowercase();
        match value.as_str() {
            "row" | "row-reverse" | "column" | "column-reverse" if direction.is_none() => direction = Some(value),
            "nowrap" | "wrap" | "wrap-reverse" if wrap.is_none() => wrap = Some(value),
            _ if direction.is_none() && wrap.is_none() && words.peek().is_none() && crate::values::css_wide(&value) => {
                direction = Some(value.clone());
                wrap = Some(value);
            }
            _ => return Vec::new(),
        }
    }
    if direction.is_none() && wrap.is_none() {
        return Vec::new();
    }
    let important = declaration.important;
    let mut result = vec![declaration];
    result.extend([
        ("flex-direction", direction.unwrap_or_else(|| "row".into())),
        ("flex-wrap", wrap.unwrap_or_else(|| "nowrap".into())),
    ].into_iter().map(|(name, value)| Declaration {
        name: name.into(), value: vec![Token::Ident(value)], important,
    }));
    result
}

fn gap_declarations(declaration: Declaration) -> Vec<Declaration> {
    let mut parts = split_shorthand(&declaration.value);
    if let [part] = parts.as_slice() {
        if matches!(part.as_slice(), [Token::Ident(keyword)] if crate::values::css_wide(&keyword.to_ascii_lowercase())) {
            if declaration.name != "gap" {
                return vec![declaration];
            }
        } else if crate::parse::parse_gap_component(part).is_none() {
            return Vec::new();
        }
    } else if declaration.name != "gap" || parts.len() != 2
        || parts.iter().any(|part| crate::parse::parse_gap_component(part).is_none())
    {
        return Vec::new();
    }
    if declaration.name != "gap" {
        return vec![declaration];
    }
    let important = declaration.important;
    if parts.len() == 1 {
        parts.push(parts[0].clone());
    }
    let mut result = vec![declaration];
    result.extend(["row-gap", "column-gap"].into_iter().zip(parts)
        .map(|(name, value)| Declaration { name: name.into(), value, important }));
    result
}

/// Add the per-side longhands of `margin` or `padding`, so that a shorthand
/// and a longhand compete in the cascade. The shorthand itself is kept.
fn box_declarations(declaration: Declaration) -> Vec<Declaration> {
    let parts = split_shorthand(&declaration.value);
    let mut declarations = vec![declaration];
    if (1..=4).contains(&parts.len()) {
        let sides = expand_box(&parts);
        for (side, value) in ["top", "right", "bottom", "left"].into_iter().zip(sides) {
            declarations.push(Declaration {
                name: format!("{}-{side}", declarations[0].name),
                value,
                important: declarations[0].important,
            });
        }
    }
    declarations
}

fn logical_margin_declarations(declaration: Declaration) -> Vec<Declaration> {
    let parts = split_shorthand(&declaration.value);
    let usable = |tokens: &[Token]| crate::parse::parse_length_raw(tokens).is_some()
        || matches!(tokens.first(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("calc"));
    let (start, end) = match parts.as_slice() {
        [one] if usable(one) || matches!(one.as_slice(), [Token::Ident(keyword)]
            if crate::values::css_wide(&keyword.to_ascii_lowercase())) => (one, one),
        [start, end] if usable(start) && usable(end) => (start, end),
        _ => return Vec::new(),
    };
    [("start", start), ("end", end)].into_iter().map(|(edge, value)| Declaration {
        name: format!("{}-{edge}", declaration.name),
        value: value.clone(),
        important: declaration.important,
    }).collect()
}

/// Add the longhands of a `font` shorthand, so that each one cascades and
/// inherits. The shorthand itself is kept for consumers that read it.
fn font_declarations(declaration: Declaration) -> Vec<Declaration> {
    // Longhand values are built from the tokens, never from re-parsed text:
    // a `;` inside a quoted family name must not start a new declaration.
    let value = tokens_to_string(&declaration.value);
    let longhands = match value.trim().to_ascii_lowercase().as_str() {
        keyword @ ("inherit" | "initial" | "unset") => {
            ["font-style", "font-weight", "font-size", "font-family"]
                .map(|name| (name, vec![Token::Ident(keyword.into())]))
                .to_vec()
        }
        _ => match parse_font_shorthand(&value) {
            Some(font) => {
                let style = if font.italic { "italic" } else { "normal" };
                let mut longhands = vec![
                    ("font-style", vec![Token::Ident(style.into())]),
                    ("font-weight", vec![Token::Number(font.weight.into())]),
                    ("font-size", vec![font.size]),
                ];
                if !font.family.is_empty() {
                    longhands.push(("font-family", font.family));
                }
                longhands
            }
            None => Vec::new(),
        },
    };
    let important = declaration.important;
    let mut declarations = vec![declaration];
    declarations.extend(longhands.into_iter().map(|(name, value)| Declaration {
        name: name.into(),
        value,
        important,
    }));
    declarations
}

/// Replace a specified `font-size` with its computed pixel value. This has to
/// happen before inheritance: a child inherits the size, not `90%` or `1.5em`.
fn compute_font_size(style: &mut ComputedStyle, parent: Option<&ComputedStyle>, root_px: f64) {
    let Some(value) = style.props.get("font-size") else { return };
    let parent_px = font_size_px(parent);
    let value = value.trim().to_ascii_lowercase();
    let px = if value == "initial" {
        Some(16.0)
    } else {
        font_size_keyword(&value, parent_px).or_else(|| {
            parse_length(&Tokenizer::tokenize(&value), parent_px, root_px, Some(parent_px))
        })
    };
    match px.filter(|px| *px >= 0.0 && value != "auto") {
        Some(px) => {
            style.props.insert("font-size".into(), format!("{px}px"));
        }
        // `inherit`, `unset` and unsupported values take the parent's size.
        None => {
            style.props.remove("font-size");
        }
    }
}

/// A `%` or `em` `line-height` computes to a length on the element that
/// declares it, and descendants inherit that length. Run this once the
/// element's `font-size` is known.
fn compute_line_height(style: &mut ComputedStyle, root_px: f64) {
    let Some(value) = style.props.get("line-height") else { return };
    let tokens = Tokenizer::tokenize(value.trim());
    if matches!(tokens.as_slice(), [Token::Percentage(_)])
        || matches!(tokens.as_slice(), [Token::Dimension(_, unit)] if unit.eq_ignore_ascii_case("em"))
    {
        let font_px = font_size_px(Some(style));
        if let Some(px) = parse_length(&tokens, font_px, root_px, Some(font_px)) {
            style.props.insert("line-height".into(), format!("{px}px"));
        }
    }
}

/// The pixel value of an already computed `font-size`.
fn font_size_px(style: Option<&ComputedStyle>) -> f64 {
    style
        .and_then(|style| style.get("font-size"))
        .and_then(|value| value.strip_suffix("px"))
        .and_then(|value| value.parse().ok())
        .unwrap_or(16.0)
}

fn is_revert(declaration: &MatchedDeclaration) -> bool {
    matches!(
        declaration.decl.value.as_slice(),
        [Token::Ident(value)] if value.eq_ignore_ascii_case("revert") || value.eq_ignore_ascii_case("revert-layer")
    )
}

fn resolve_inherited_keywords(style: &mut ComputedStyle, parent: Option<&ComputedStyle>) {
    for (name, initial) in LONGHANDS.into_iter().chain([
        ("quotes", "auto"), ("direction", "ltr"), ("writing-mode", "horizontal-tb"),
        ("ruby-align", "space-around"), ("text-justify", "auto"),
        ("empty-cells", "show"), ("visibility", "visible"),
        ("flex-direction", "row"), ("flex-wrap", "nowrap"), ("row-gap", "normal"), ("column-gap", "normal"),
    ]) {
        let resolved = match style.get(name).map(str::to_ascii_lowercase).as_deref() {
            Some("initial") => initial,
            Some("unset") if matches!(name, "flex-direction" | "flex-wrap" | "row-gap" | "column-gap") => initial,
            Some("inherit" | "unset") => {
                parent.and_then(|parent| parent.get(name)).unwrap_or(initial)
            }
            _ => continue,
        };
        style.props.insert(name.into(), resolved.into());
    }
    // Grid longhands are not inherited by default. `inherit` still reads the
    // parent's computed value, while `unset` and the revert keywords use the
    // initial value when there is no lower-priority declaration to recover.
    for (name, initial) in [
        ("grid-template-rows", "none"),
        ("grid-template-columns", "none"),
        ("grid-template-areas", "none"),
        ("grid-auto-rows", "auto"),
        ("grid-auto-columns", "auto"),
        ("grid-auto-flow", "row"),
        ("grid-row-start", "auto"),
        ("grid-column-start", "auto"),
        ("grid-row-end", "auto"),
        ("grid-column-end", "auto"),
    ] {
        let resolved = match style.get(name).map(str::to_ascii_lowercase).as_deref() {
            Some("initial" | "unset" | "revert" | "revert-layer") => initial,
            Some("inherit") => parent.and_then(|parent| parent.get(name)).unwrap_or(initial),
            _ => continue,
        };
        style.props.insert(name.into(), resolved.into());
    }
    // Invalid values substituted by var() unset this inherited property.
    if let Some(value) = style.get("ruby-align") {
        let resolved = parse_ruby_align(value)
            .filter(|value| RUBY_ALIGN_KEYWORDS.contains(&value.as_str()))
            .unwrap_or_else(|| parent.and_then(|parent| parent.get("ruby-align")).unwrap_or("space-around").into());
        style.props.insert("ruby-align".into(), resolved);
    }
    for (name, value) in &mut style.props {
        let Some(initial) = borders::initial(name) else { continue };
        let resolved = match value.to_ascii_lowercase().as_str() {
            "initial" | "unset" => initial,
            "inherit" => parent.and_then(|parent| parent.get(name)).unwrap_or(initial),
            _ => continue,
        };
        *value = resolved.into();
    }
}

fn collect_rules(
    rules: &[Rule], out: &mut Vec<OwnedRule>, media: &mut Vec<Vec<ComponentValue>>, user_agent: bool,
) {
    for rule in rules {
        match rule {
            Rule::Qualified(q) => {
                if let Ok(sels) = selector::parse_selector_list(&q.prelude) {
                    // Split selectors for generated boxes from element selectors.
                    let (pe_sels, el_sels): (Vec<Selector>, Vec<Selector>) = sels
                        .into_iter()
                        .filter(|s| !s.pseudo_element().is_some_and(PseudoElement::is_webvtt))
                        .partition(|s| s.pseudo_element().is_some_and(|pe| BOX_PSEUDOS.contains(pe)));
                    let declarations: Vec<_> = q.block.iter().cloned().flat_map(cascade_declarations).collect();
                    if !el_sels.is_empty() {
                        out.push(OwnedRule {
                            selectors: el_sels,
                            declarations: declarations.clone(),
                            user_agent,
                            media: media.clone(),
                            pseudo: None,
                        });
                    }
                    for pe in BOX_PSEUDOS {
                        let subset: Vec<Selector> = pe_sels
                            .iter()
                            .filter(|s| s.pseudo_element() == Some(&pe))
                            .cloned()
                            .collect();
                        if !subset.is_empty() {
                            out.push(OwnedRule {
                                selectors: subset,
                                declarations: declarations.clone(),
                            user_agent,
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
                        collect_rules(rs, out, media, user_agent);
                        media.pop();
                    } else {
                        collect_rules(rs, out, media, user_agent);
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

/// Whether a media query list matches the screen viewport.
pub fn matches_screen_media(prelude: &[Token], width: f64, height: Option<f64>) -> bool {
    media_prelude_matches(prelude, Some(width), height)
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
