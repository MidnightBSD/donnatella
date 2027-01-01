//! Cascade and computed styles.
//!
//! Collects declarations from all stylesheets (and inline `style`
//! attributes), matches selectors against the DOM, resolves conflicts by
//! (importance, inline-style, specificity, source order), then applies
//! inheritance for inherited properties.

use crate::grid::{GRID_TEMPLATE_LONGHANDS, expand_grid_template, grid_custom_ident, grid_ident, grid_parts, grid_single_ident};
use crate::lists::LONGHANDS;
use crate::{borders, condition, lists, logical};
use crate::parse::{
    expand_box, font_size_keyword, parse_font_shorthand, parse_length, split_shorthand,
};
use crate::parser;
use crate::selector::{self, PseudoElement, PseudoState, Selector, Specificity};
use crate::tokenizer::{Token, Tokenizer};
use crate::values::{tokens_to_string, AtRuleBlock, ComponentValue, Declaration, Rule, Stylesheet};
use donnatella_dom::{Document, Namespace, NodeId};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::ops::Bound;

const RUBY_ALIGN_KEYWORDS: &[&str] = &["start", "center", "space-between", "space-around"];
const RUBY_POSITION_KEYWORDS: &[&str] = &["alternate", "over", "under", "inter-character"];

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

/// Validate and canonicalize the ruby-overhang property, including its legacy alias.
pub fn parse_ruby_overhang(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "auto" => Some("auto".into()),
        "spaces" | "none" => Some("spaces".into()),
        _ => None,
    }
}

/// Validate and serialize ruby-position for declarations and the inline CSSOM.
pub fn parse_ruby_position(value: &str) -> Option<String> {
    let tokens = Tokenizer::tokenize(value);
    if tokens.iter().any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var"))) {
        return Some(value.trim().into());
    }
    parse_ruby_position_tokens(&tokens)
}

fn parse_ruby_position_tokens(tokens: &[Token]) -> Option<String> {
    let mut tokens = tokens.iter().filter(|token| !matches!(token, Token::WhiteSpace | Token::Eof));
    match (tokens.next(), tokens.next(), tokens.next()) {
        (Some(Token::Ident(keyword)), None, None) => {
            let keyword = keyword.to_ascii_lowercase();
            (RUBY_POSITION_KEYWORDS.contains(&keyword.as_str()) || crate::values::css_wide(&keyword))
                .then_some(keyword)
        }
        (Some(Token::Ident(first)), Some(Token::Ident(second)), None) => {
            let side = if first.eq_ignore_ascii_case("alternate") {
                second.to_ascii_lowercase()
            } else if second.eq_ignore_ascii_case("alternate") {
                first.to_ascii_lowercase()
            } else {
                return None;
            };
            matches!(side.as_str(), "over" | "under").then(|| format!("alternate {side}"))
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
    /// A declaration on this element supplies its vertical alignment.
    pub vertical_align_declared: bool,
    /// A local declaration supplies text alignment in place of inheritance.
    pub text_align_declared: bool,
    /// A local cursor declaration overrides the cursor inherited by a map region.
    pub cursor_declared: bool,
    /// A local color value takes precedence over inherited first-line color.
    pub color_declared: bool,
    /// The original pixel dimensions for the image, before author CSS.
    pub image_attr_size: Option<(f64, f64)>,
    /// The winning background image URL uses the document's HTML encoding.
    pub html_background_image: bool,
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

const BOX_PSEUDOS: [PseudoElement; 14] = [
    PseudoElement::Before,
    PseudoElement::After,
    PseudoElement::Marker,
    PseudoElement::FirstLetter,
    PseudoElement::FirstLine,
    PseudoElement::Backdrop,
    PseudoElement::DetailsContent,
    PseudoElement::DetailsContentBefore,
    PseudoElement::DetailsContentAfter,
    PseudoElement::FileSelectorButton,
    PseudoElement::Checkmark,
    PseudoElement::SelectPicker,
    PseudoElement::PickerIcon,
    PseudoElement::Placeholder,
];

struct OwnedRule {
    selectors: Vec<Selector>,
    user_agent: bool,
    declarations: Vec<Declaration>,
    /// Enclosing conditions, all of which must hold.
    conditions: Vec<Condition>,
    /// The pseudo-element styled by this rule, if any.
    pseudo: Option<crate::selector::PseudoElement>,
}

/// The prelude of an enclosing conditional rule.
#[derive(Clone)]
enum Condition {
    Media(Arc<[ComponentValue]>),
    Container(Arc<[ComponentValue]>),
}

/// A Bloom filter of ids and classes. It can tell that a name is absent.
#[derive(Clone, Copy, Default)]
struct NameFilter([u64; 4]);

impl NameFilter {
    fn add(&mut self, kind: u8, name: &str) {
        // FNV-1a
        let hash = name.bytes().fold(0xcbf29ce484222325 ^ u64::from(kind), |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        for bits in [hash >> 48, hash >> 32] {
            self.0[(bits >> 6 & 3) as usize] |= 1 << (bits & 63);
        }
    }

    fn add_element(&mut self, doc: &Document, el: NodeId) {
        if let Some(id) = doc.get_attribute(el, "id") {
            self.add(0, id);
        }
        for class in doc.get_attribute(el, "class").unwrap_or_default().split_ascii_whitespace() {
            self.add(1, class);
        }
    }

    fn may_contain(&self, names: &NameFilter) -> bool {
        self.0.iter().zip(names.0).all(|(own, names)| own & names == names)
    }
}

/// The names that a selector requires of ancestors. Everything to the left
/// of a child or descendant combinator is an ancestor of the element, also
/// when it is reached through siblings.
fn required_ancestors(selector: &Selector) -> NameFilter {
    let mut names = NameFilter::default();
    for (compound, combinator) in selector.compounds.iter().zip(&selector.combinators) {
        if matches!(combinator, selector::Combinator::Child | selector::Combinator::Descendant) {
            for id in &compound.id {
                names.add(0, id);
            }
            for class in &compound.classes {
                names.add(1, class);
            }
        }
    }
    names
}

/// The rules that apply at the current viewport, keyed by the most selective
/// part of each selector's rightmost compound. An element only has to be
/// tested against the rules filed under its own id, classes and type, plus
/// the ones that no key can rule out.
struct RuleIndex<'a> {
    rules: &'a [OwnedRule],
    /// For each rule, what the ancestors of a match have in common: one
    /// filter per selector.
    ancestors: Vec<Vec<NameFilter>>,
    by_id: HashMap<&'a str, Vec<usize>>,
    by_class: HashMap<&'a str, Vec<usize>>,
    by_type: HashMap<&'a str, Vec<usize>>,
    universal: Vec<usize>,
}

impl<'a> RuleIndex<'a> {
    fn new(rules: &'a [OwnedRule], vw: Option<f64>, vh: Option<f64>) -> Self {
        let mut index = RuleIndex {
            rules,
            ancestors: rules.iter().map(|rule| rule.selectors.iter().map(required_ancestors).collect()).collect(),
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_type: HashMap::new(),
            universal: Vec::new(),
        };
        for (position, rule) in rules.iter().enumerate() {
            if !media_all_match(&rule.conditions, vw, vh) {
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
    ) -> impl Iterator<Item = (usize, &'a OwnedRule)> + 's {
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
        positions.iter().map(|&position| (position, &self.rules[position]))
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
            | "text-transform"
            | "word-break"
            | "line-break"
            | "white-space"
            | "tab-size"
            | "visibility"
            | "cursor"
            | "direction"
            | "writing-mode"
            | "text-orientation"
            | "text-combine-upright"
            | "ruby-position"
            | "ruby-align"
            | "ruby-overhang"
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
    /// The content sizes that container queries are evaluated against.
    containers: RefCell<HashMap<NodeId, [f64; 2]>>,
    /// The rules that match each element, from the first computation, if they
    /// are to be used again.
    matches: RefCell<Option<HashMap<NodeId, Vec<(usize, Specificity)>>>>,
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
            containers: RefCell::default(),
            matches: RefCell::default(),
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
                        let applies = match at.name.to_ascii_lowercase().as_str() {
                            "media" => media_prelude_matches(&at.prelude, vw, vh),
                            "supports" => condition::supports(&at.prelude),
                            _ => true,
                        };
                        if applies {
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
        self.containers.borrow_mut().clear();
        if let Some(matches) = self.matches.get_mut() {
            matches.clear();
        }
        if let Some(sheet) = &self.user_agent_sheet {
            collect_rules(&sheet.rules, &mut self.flat_rules, &mut Vec::new(), true);
        }
        for sheet in &self.sheets {
            collect_rules(&sheet.rules, &mut self.flat_rules, &mut Vec::new(), false);
        }
    }

    /// Whether styles depend on [`StyleEngine::set_container_sizes`].
    /// Stylesheets in shadow roots are not considered.
    pub fn has_container_queries(&self) -> bool {
        self.flat_rules.iter().any(|rule| {
            rule.conditions.iter().any(|condition| matches!(condition, Condition::Container(_)))
        })
    }

    /// Remember which selectors match, to compute styles again for other
    /// container sizes. The document must not change in between.
    pub fn reuse_matches(&self) {
        self.matches.replace(Some(HashMap::new()));
    }

    /// Match every selector again from now on.
    pub fn forget_matches(&self) {
        self.matches.replace(None);
    }

    /// Set the content width and height of the elements that are query
    /// containers. Conditions on any other element do not hold.
    pub fn set_container_sizes(&self, sizes: HashMap<NodeId, [f64; 2]>) {
        self.containers.replace(sizes);
    }

    /// Whether the `@container` rules around a rule apply inside `nearest`,
    /// the closest possible container.
    fn containers_match(
        &self, doc: &Document, rule: &OwnedRule, nearest: Option<NodeId>, styles: &BTreeMap<NodeId, ComputedStyle>,
    ) -> bool {
        rule.conditions.iter().all(|condition| {
            let Condition::Container(prelude) = condition else { return true };
            let (name, query) = condition::split_container_prelude(prelude);
            let container = std::iter::successors(nearest, |&node| doc.flat_parent(node).or_else(|| doc.parent(node)))
                .filter_map(|node| Some((node, styles.get(&node)?)))
                .find(|(_, style)| is_size_container(style) && name.is_none_or(|name| {
                    style.get("container-name").is_some_and(|names| names.split_ascii_whitespace().any(|own| own == name))
                }));
            let Some((container, style)) = container else { return false };
            let Some([width, height]) = self.containers.borrow().get(&container).copied() else { return false };
            let height = container_type(style).eq_ignore_ascii_case("size").then_some(height);
            condition::evaluate(query, &|feature| condition::size_feature(feature, &|name| match name {
                "width" | "inline-size" => Some(width),
                "height" | "block-size" => height,
                "aspect-ratio" => height.map(|height| width / height),
                _ => None,
            })) == Some(true)
        })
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
        self.compute_elements(doc, doc.style_order())
    }

    /// Like [`compute_all_pseudo`](Self::compute_all_pseudo) for some of the
    /// elements, given in document order. All ancestors have to be included.
    pub fn compute_elements(
        &self,
        doc: &Document,
        order: Vec<NodeId>,
    ) -> (
        BTreeMap<NodeId, ComputedStyle>,
        BTreeMap<(NodeId, selector::PseudoElement), ComputedStyle>,
    ) {
        self.compute_elements_inner(doc, order, None)
    }

    /// Calculate hypothetical foregrounds for links and their descendants.
    /// The caller supplies ordinary styles, never a visit-history snapshot.
    /// Only a text-paint color and its associated anchor leave this pass.
    pub fn link_paint_colors(
        &self, doc: &Document, normal: &BTreeMap<NodeId, ComputedStyle>,
    ) -> HashMap<NodeId, (NodeId, crate::Color)> {
        let mut links = HashMap::new();
        let order: Vec<_> = doc.style_order().into_iter().filter(|&node| {
            if doc.tree_root(node) != donnatella_dom::DOCUMENT_NODE {
                return false;
            }
            let link = if doc.is_html_element(node, "a") && doc.has_attribute(node, "href") {
                Some(node)
            } else {
                doc.flat_parent(node).and_then(|parent| links.get(&parent).copied())
            };
            if let Some(link) = link {
                links.insert(node, link);
            }
            link.is_some()
        }).collect();
        let (inks, _) = self.compute_elements_inner(doc, order, Some((normal, &links)));
        inks.into_iter().filter_map(|(node, style)| {
            let value = style.get("color")?;
            let color = crate::parse::parse_color(&Tokenizer::tokenize(value))?;
            Some((node, (links[&node], color)))
        }).collect()
    }

    fn compute_elements_inner(
        &self, doc: &Document, order: Vec<NodeId>,
        ink: Option<(&BTreeMap<NodeId, ComputedStyle>, &HashMap<NodeId, NodeId>)>,
    ) -> (
        BTreeMap<NodeId, ComputedStyle>,
        BTreeMap<(NodeId, selector::PseudoElement), ComputedStyle>,
    ) {
        let mut out: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        let mut ruby_inline_flows = BTreeSet::new();
        let mut custom_properties = CustomPropertyCache {
            registry: registered::Registry::new(self.user_agent_sheet.iter().chain(&self.sheets)),
            ..CustomPropertyCache::default()
        };
        let mut pseudo_out: BTreeMap<(NodeId, selector::PseudoElement), ComputedStyle> = BTreeMap::new();
        let body_link_colors = crate::presentational::BodyLinkColors::new(doc);
        let inset_quirks = doc.quirks_mode == donnatella_dom::QuirksMode::Quirks;
        let shadow_dom = doc.has_shadow_roots();
        let shadow_rules = if shadow_dom {
            self.shadow_rules(doc, &doc.shadow_including_elements())
        } else {
            BTreeMap::new()
        };
        let index = RuleIndex::new(&self.flat_rules, self.viewport_width.get(), self.viewport_height.get());
        let mut positions = Vec::new();
        // The ids and classes of each element and its ancestors. Selectors
        // can reach across shadow boundaries, so shadow trees do without.
        let mut filters = HashMap::<NodeId, NameFilter>::new();
        for el in order {
            let state = PseudoState { visited_link: ink.map(|(_, links)| links[&el]), ..Default::default() };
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
            let mut pseudo_matched: Vec<(selector::PseudoElement, MatchedDeclaration, &OwnedRule)> = Vec::new();
            let flat_parent = if shadow_dom { doc.flat_parent(el).or_else(|| doc.parent(el)) } else { doc.parent(el) };
            // These UA defaults apply to HTML elements, including XHTML.
            let mut add_ua_default = |name: &str, value: Token, important| {
                matched.push(MatchedDeclaration {
                    decl: Cow::Owned(Declaration {
                        name: name.into(), value: vec![value], important,
                    }),
                    specificity: Specificity::ZERO,
                    order: 0,
                    important,
                    inline: false,
                    user_agent: true,
                    encapsulation_depth: depth,
                });
            };
            match doc.element_name(el) {
                Some("marquee") if doc.is_html_element(el, "marquee") => {
                    for (name, value, important) in [
                        ("display", "inline-block", false),
                        ("width", "stretch", false),
                        ("text-align", "initial", false),
                        ("overflow-x", "hidden", true),
                        ("overflow-y", "hidden", true),
                    ] {
                        add_ua_default(name, Token::Ident(value.into()), important);
                    }
                }
                Some("table") if doc.is_html_element(el, "table") => {
                    add_ua_default("border-collapse", Token::Ident("separate".into()), false);
                    add_ua_default("border-spacing", Token::Dimension(2.0, "px".into()), false);
                }
                _ => {}
            }
            let hints = crate::presentational::for_element(
                doc, el, self.viewport_width.get().unwrap_or(800.0), self.viewport_height.get(),
            );
            let table_background_hint = matches!(doc.element_name(el),
                Some("table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th"))
                && hints.iter().any(|hint| hint.name == "background-color");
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
            let ancestors = (!shadow_dom && ink.is_none()).then(|| {
                let above = doc.parent(el).and_then(|parent| filters.get(&parent)).copied().unwrap_or_default();
                let mut own = above;
                own.add_element(doc, el);
                filters.insert(el, own);
                above
            });
            let known = ink.is_none().then(|| {
                self.matches.borrow().as_ref().and_then(|matches| matches.get(&el).cloned())
            }).flatten();
            let mut found = Vec::new();
            let rules = index.candidates(doc, el, &mut positions)
                .filter(|(_, rule)| rule.user_agent || depth.unwrap_or(0) == 0)
                .map(|(position, rule)| (None, Some(position), rule));
            let scoped_rules = shadow_scopes.iter().filter_map(|root| {
                shadow_rules.get(root).map(|rules| (*root, rules))
            }).flat_map(|(root, rules)| rules.iter().map(move |rule| (Some(root), None, rule)));
            for (root, position, rule) in rules.chain(scoped_rules) {
                if ink.is_some() && (rule.pseudo.is_some() || !rule.declarations.iter().any(|d| d.name == "color")) {
                    continue;
                }
                // The index has already dropped rules for other viewports.
                if root.is_some()
                    && !media_all_match(&rule.conditions, self.viewport_width.get(), self.viewport_height.get())
                {
                    continue;
                }
                // A selector list ranks by the most specific selector that
                // matches this element, not by the most specific one listed.
                let known = position.and_then(|position| {
                    let known = known.as_ref()?;
                    Some(known.binary_search_by_key(&position, |entry| entry.0).ok().map(|found| known[found].1))
                });
                let specificity = known.unwrap_or_else(|| rule.selectors.iter().enumerate()
                    .filter(|(number, s)| match (root, &ancestors, position) {
                        (Some(root), ..) => selector::matches_scoped_selector(doc, el, s, &state, root),
                        (None, Some(ancestors), Some(position)) => {
                            ancestors.may_contain(&index.ancestors[position][*number])
                                && selector::matches_selector(doc, el, s, &state)
                        }
                        _ => selector::matches_selector(doc, el, s, &state),
                    })
                    .map(|(_, s)| s.specificity())
                    .max());
                if let (Some(position), Some(specificity), None) = (position, specificity, known) {
                    found.push((position, specificity));
                }
                if let Some(specificity) = specificity {
                    // The element itself can be the container of its
                    // pseudo-elements; those are checked once it has a style.
                    let container_styles = ink.map_or(&out, |(normal, _)| normal);
                    if rule.pseudo.is_none() && !self.containers_match(doc, rule, flat_parent, container_styles) {
                        continue;
                    }
                    let encapsulation_depth = root.map(|root| doc.shadow_depth(root)).or(scoped_cascade.then_some(0));
                    for d in &rule.declarations {
                        if !inset_quirks && crate::inset::requires_quirks(d) {
                            continue;
                        }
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
                            Some(pe) => pseudo_matched.push((pe.clone(), m, rule)),
                            None => matched.push(m),
                        }
                        order += 1;
                    }
                }
            }
            if known.is_none() && ink.is_none() {
                if let Some(matches) = self.matches.borrow_mut().as_mut() {
                    matches.insert(el, found);
                }
            }
            // inline style attribute beats any selector (unless !important
            // elsewhere, handled by the rank tuple)
            if let Some(style) = doc.get_attribute(el, "style")
                .filter(|text| doc.policy.inline("style-src-attr", text, None))
            {
                for (i, d) in parser::parse_declarations(style)
                    .into_iter()
                    .flat_map(cascade_declarations)
                    .filter(|declaration| inset_quirks || !crate::inset::requires_quirks(declaration))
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
            if let Some((normal, _)) = ink {
                matched.retain(|declaration| declaration.decl.name == "color");
                let mut style = ComputedStyle { props: resolve_winners(&matched), ..Default::default() };
                let value = style.props.remove("color").and_then(|value| {
                    substitute_vars(&value, &mut |name| normal.get(&el)?.custom.get(name).cloned())
                });
                let parent_color = flat_parent.and_then(|parent| out.get(&parent).or_else(|| normal.get(&parent)))
                    .and_then(|style| style.get("color")).unwrap_or("CanvasText");
                let color = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None | Some("inherit" | "unset" | "currentcolor") => parent_color.to_owned(),
                    Some("initial") => "CanvasText".to_owned(),
                    Some(_) => value.unwrap(),
                };
                style.props.insert("color".to_owned(), color);
                body_link_colors.resolve(&mut style);
                out.insert(el, style);
                continue;
            }
            let mut cs = ComputedStyle {
                props: resolve_winners(&matched),
                custom: Arc::default(),
                image_attr_size,
                html_background_image: false,
                vertical_align_declared: false,
                text_align_declared: false,
                cursor_declared: false,
                color_declared: false,
                author_font_size: matched.iter()
                    .filter(|declaration| declaration.decl.name == "font-size")
                    .max_by_key(|declaration| declaration.rank())
                    .is_some_and(|declaration| !declaration.user_agent && !is_revert(declaration)),
            };
            // The HTML UA rule for noscript is namespace-scoped and important.
            if doc.hides_noscript(el) {
                cs.props.insert("display".into(), "none".into());
            }
            // The UA-important table form rule is specific to HTML documents.
            if !doc.is_xml && doc.is_html_element(el, "form") && doc.parent(el).is_some_and(|parent| {
                ["table", "thead", "tbody", "tfoot", "tr"].iter().any(|tag| doc.is_html_element(parent, tag))
            }) {
                cs.props.insert("display".into(), "none".into());
            }
            if doc.element_namespace(el) == Some(&Namespace::Html) {
                if cs.get("direction").is_none() {
                    if let Some(direction) = doc.directionality_hint(el) {
                        cs.props.insert("direction".into(), direction.as_str().into());
                    }
                }
                if cs.get("unicode-bidi").is_none() {
                    let dir = doc.content_attribute(el, "dir");
                    let bidi = match doc.element_name(el) {
                        Some("bdo") => Some("isolate-override"),
                        Some("pre") if dir.is_some_and(|value| value.eq_ignore_ascii_case("auto")) => Some("plaintext"),
                        Some("bdi") => Some("isolate"),
                        _ if dir.is_some_and(|value| ["ltr", "rtl", "auto"].iter()
                            .any(|keyword| value.eq_ignore_ascii_case(keyword))) => Some("isolate"),
                        _ => None,
                    };
                    if let Some(bidi) = bidi {
                        cs.props.insert("unicode-bidi".into(), bidi.into());
                    }
                }
            }
            let parent = flat_parent;
            let parent_style = parent.and_then(|parent| {
                pseudo_out.get(&(parent, PseudoElement::DetailsContent))
                    .filter(|_| doc.details_summary(parent) != Some(el))
                    .or_else(|| out.get(&parent))
            });
            // custom properties inherit by default; the parent's values are
            // already resolved (elements are processed in tree order)
            resolve_variables(&mut cs, parent_style, &mut custom_properties);
            apply_background_image(&mut cs, &matched, parent_style);
            apply_background_clip(&mut cs, &matched, parent_style);
            cs.cursor_declared = cs.get("cursor").is_some_and(|value| {
                value.eq_ignore_ascii_case("initial") || crate::cursor::CursorValue::parse(value).is_some()
            });
            cs.color_declared = declares_color(&cs);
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
            apply_logical_box_properties(&mut cs, &matched, parent_style, inset_quirks);
            body_link_colors.resolve(&mut cs);
            self.resolve_viewport_lengths(&mut cs);
            // `rem` on the root element itself refers to the initial size.
            let root_px = font_size_px(doc.document_element().and_then(|root| out.get(&root)));
            compute_font_size(&mut cs, parent_style, root_px);
            compute_border_spacing(&mut cs, parent_style, root_px);
            resolve_text_align(&mut cs, parent_style);
            if cs.get("text-align").is_none() && doc.is_html_element(el, "th")
                && parent_style.and_then(|parent| parent.get("text-align")).is_none_or(|value| value == "start")
            {
                cs.props.insert("text-align".into(), "center".into());
            }
            if let Some(parent_cs) = parent_style {
                for (k, v) in &parent_cs.props {
                    if is_inherited_property(k) && !cs.props.contains_key(k) {
                        cs.props.insert(k.clone(), v.clone());
                    }
                }
            }
            if doc.is_html_element(el, "select") && !doc.has_attribute(el, "multiple")
                && doc.select_display_size(el) == 1 && cs.get("display") == Some("inline-block")
                && cs.get("appearance").is_some_and(|value| value.eq_ignore_ascii_case("base-select")
                    || value.eq_ignore_ascii_case("base"))
                && matched.iter().filter(|declaration| declaration.decl.name == "display")
                    .max_by_key(|declaration| declaration.rank_for(true))
                    .is_none_or(|declaration| declaration.user_agent || is_revert(declaration))
            {
                cs.props.insert("display".into(), "inline-flex".into());
            }
            if table_background_hint {
                resolve_table_background_color(&mut cs, &matched, parent_style);
            }
            compute_line_height(&mut cs, root_px);
            apply_table_alignment_defaults(doc, el, parent_style, &mut cs);
            out.insert(el, cs);
            let root_px = font_size_px(doc.document_element().and_then(|root| out.get(&root)));
            // pseudo-element styles (no inheritance from the element itself,
            // but they do inherit in CSS — approximate with the element style)
            for pe in BOX_PSEUDOS {
                if pe.is_details_content() && !doc.is_html_element(el, "details")
                    || matches!(pe, PseudoElement::SelectPicker | PseudoElement::PickerIcon)
                        && !doc.is_html_element(el, "select")
                {
                    continue;
                }
                let ms: Vec<MatchedDeclaration> = pseudo_matched
                    .iter()
                    .filter(|(p, _, rule)| *p == pe && self.containers_match(doc, rule, Some(el), &out))
                    .map(|(_, m, _)| m.clone())
                    .collect();
                if ms.is_empty() {
                    continue;
                }
                let mut pcs = ComputedStyle {
                    props: resolve_winners(&ms),
                    ..Default::default()
                };
                // Typographic pseudo colors are applied by inline layout.
                if matches!(pe, PseudoElement::FirstLetter | PseudoElement::FirstLine) {
                    resolve_variables(&mut pcs, out.get(&el), &mut custom_properties);
                    pcs.props.retain(|name, _| name == "color");
                    if !pcs.props.is_empty() {
                        pseudo_out.insert((el, pe), pcs);
                    }
                    continue;
                }
                // Markers inherit the item's resolved font and color in
                // box construction, where relative lengths are already known.
                if pe == PseudoElement::Marker {
                    resolve_variables(&mut pcs, out.get(&el), &mut custom_properties);
                    pcs.custom = Arc::default();
                    resolve_inherited_keywords(&mut pcs, out.get(&el));
                    pcs.props.retain(|name, value| {
                        matches!(
                            name.as_str(),
                            "content" | "color" | "font" | "font-family" | "font-size"
                                | "font-style" | "font-weight" | "quotes" | "counter-reset" | "counter-increment" | "counter-set"
                        ) && !matches!(value.to_ascii_lowercase().as_str(), "inherit" | "unset")
                    });
                    body_link_colors.resolve(&mut pcs);
                    self.resolve_viewport_lengths(&mut pcs);
                    pseudo_out.insert((el, pe), pcs);
                    continue;
                }
                if pe == PseudoElement::Backdrop {
                    // The backdrop has no originating-element inheritance.
                    resolve_variables(&mut pcs, None, &mut custom_properties);
                    apply_background_image(&mut pcs, &ms, None);
                    apply_background_clip(&mut pcs, &ms, None);
                    resolve_inherited_keywords(&mut pcs, None);
                    resolve_text_align(&mut pcs, None);
                    apply_logical_box_properties(&mut pcs, &ms, None, inset_quirks);
                    body_link_colors.resolve(&mut pcs);
                    self.resolve_viewport_lengths(&mut pcs);
                    compute_font_size(&mut pcs, None, root_px);
                    compute_border_spacing(&mut pcs, None, root_px);
                    pseudo_out.insert((el, pe), pcs);
                    continue;
                }
                // pseudo-elements inherit from their originating element
                let element_style = match pe {
                    PseudoElement::DetailsContentBefore | PseudoElement::DetailsContentAfter =>
                        pseudo_out.get(&(el, PseudoElement::DetailsContent)).or_else(|| out.get(&el)),
                    _ => out.get(&el),
                };
                resolve_variables(&mut pcs, element_style, &mut custom_properties);
                pcs.color_declared = declares_color(&pcs);
                apply_background_image(&mut pcs, &ms, element_style);
                apply_background_clip(&mut pcs, &ms, element_style);
                resolve_inherited_keywords(&mut pcs, element_style);
                resolve_text_align(&mut pcs, element_style);
                let parent_display = element_style.and_then(|style| style.get("display"));
                resolve_ruby_display(
                    &mut pcs, parent_display,
                    parent_display.and_then(ruby_display).is_some() || ruby_inline_flows.contains(&el),
                    false,
                );
                apply_logical_box_properties(&mut pcs, &ms, element_style, inset_quirks);
                body_link_colors.resolve(&mut pcs);
                self.resolve_viewport_lengths(&mut pcs);
                compute_font_size(&mut pcs, element_style, root_px);
                compute_border_spacing(&mut pcs, element_style, root_px);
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
        // The replacement is a token sequence of its own: `var(--a)solid`
        // must not turn into `1pxsolid`.
        let separate = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '/' | ':' | '"' | '\'');
        if out.chars().next_back().is_some_and(|c| !separate(c)) && !replacement.is_empty() {
            out.push(' ');
        }
        out.push_str(&replacement);
        rest = &after[i + 1..];
        if out.chars().next_back().is_some_and(|c| !c.is_whitespace())
            && rest.chars().next().is_some_and(|c| !separate(c) || c == '(')
        {
            out.push(' ');
        }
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

mod registered;

type CustomProperties = BTreeMap<String, String>;

/// Results of [`inherit_custom_properties`] in one pass over a page. Utility
/// classes make many elements change the same few variables, and rules for `*`
/// change them back on every child; each time the whole map would be copied.
#[derive(Default)]
struct CustomPropertyCache {
    /// By parent's map and own declarations. The values keep the maps alive
    /// that the addresses stand for.
    results: HashMap<(usize, CustomProperties), (Arc<CustomProperties>, Arc<CustomProperties>)>,
    /// One map for each content.
    maps: HashSet<Arc<CustomProperties>>,
    registry: registered::Registry,
}

impl CustomPropertyCache {
    fn inherit(&mut self, own: CustomProperties, inherited: Arc<CustomProperties>) -> Arc<CustomProperties> {
        let inherited = self.registry.base(inherited);
        if own.is_empty() {
            return inherited;
        }
        let key = (Arc::as_ptr(&inherited) as usize, own);
        if let Some((_, result)) = self.results.get(&key) {
            return result.clone();
        }
        let mut result = inherit_custom_properties(&key.1, inherited.clone());
        if !Arc::ptr_eq(&result, &inherited) {
            match self.maps.get(&result) {
                Some(same) => result = same.clone(),
                None => { self.maps.insert(result.clone()); }
            }
        }
        self.results.insert(key, (inherited, result.clone()));
        result
    }
}

/// The custom properties of an element that declares `own`.
fn inherit_custom_properties(
    own: &BTreeMap<String, String>,
    inherited: Arc<BTreeMap<String, String>>,
) -> Arc<BTreeMap<String, String>> {
    let resolved = if own.values().any(|value| find_var_function(value).is_some()) {
        let mut resolved = BTreeMap::new();
        for name in own.keys() {
            resolve_custom(name, own, &inherited, &mut resolved, &mut Vec::new());
        }
        Cow::Owned(resolved)
    } else {
        Cow::Borrowed(own)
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
fn resolve_variables(style: &mut ComputedStyle, parent: Option<&ComputedStyle>, cache: &mut CustomPropertyCache) {
    let own = take_custom_properties(&mut style.props);
    style.custom = cache.inherit(own, parent.map(|parent| parent.custom.clone()).unwrap_or_default());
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
                    None if crate::counters::CounterProperty::from_name(&key).is_some() => {
                        props.insert(key, "none".into());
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
            Some(winner) => {
                let value = if crate::inset::requires_quirks(&winner.decl) {
                    crate::inset::specified(&winner.decl.value)
                } else {
                    tokens_to_string(&winner.decl.value)
                };
                Some((name.into(), value))
            }
            None => borders::initial(name).or_else(|| borders::outline_initial(name))
                .or_else(|| crate::counters::CounterProperty::from_name(name).map(|_| "none"))
                .map(|value| (name.into(), value.into())),
        }
    }).collect()
}

/// Rank the image longhand against the shorthand without changing the
/// shorthand values still used for background positioning and sizing.
fn apply_background_image(
    style: &mut ComputedStyle, matched: &[MatchedDeclaration], parent: Option<&ComputedStyle>,
) {
    let candidates = matched.iter().filter(|entry| {
        matches!(entry.decl.name.as_str(), "background" | "background-image")
    });
    let Some(winner) = candidates.clone().max_by_key(|entry| entry.rank_for(true)) else { return };
    let winner = if is_revert(winner) {
        candidates.filter(|entry| entry.user_agent && !is_revert(entry))
            .max_by_key(|entry| entry.rank_for(true))
    } else {
        Some(winner)
    };
    let value = winner.and_then(|entry| {
        let value = tokens_to_string(&entry.decl.value);
        substitute_vars(&value, &mut |name| style.custom.get(name).cloned())
    }).unwrap_or_else(|| "none".into());
    let value = if value.eq_ignore_ascii_case("inherit") {
        style.html_background_image = parent.is_some_and(|parent| parent.html_background_image);
        parent.and_then(|parent| parent.get("background-image")).unwrap_or("none").into()
    } else if matches!(value.to_ascii_lowercase().as_str(), "initial" | "unset") {
        "none".into()
    } else if winner.is_some_and(|entry| entry.decl.name == "background") {
        background_image_from_shorthand(&value)
    } else {
        style.html_background_image = winner.is_some_and(|entry| entry.order == 0
            && matches!(entry.decl.value.as_slice(), [Token::Url(_)]));
        value
    };
    style.props.insert("background-image".into(), value);
}

const BACKGROUND_BOXES: &[&str] = &["border-box", "padding-box", "content-box"];

fn apply_background_clip(
    style: &mut ComputedStyle, matched: &[MatchedDeclaration], parent: Option<&ComputedStyle>,
) {
    if style.get("background").is_none() && style.get("background-clip").is_none() { return; }
    let candidates = || matched.iter()
        .filter(|entry| matches!(entry.decl.name.as_str(), "background" | "background-clip"));
    let Some(winner) = candidates().max_by_key(|entry| entry.rank_for(true)) else { return };
    let winner = if is_revert(winner) {
        candidates().filter(|entry| entry.user_agent && !is_revert(entry))
            .max_by_key(|entry| entry.rank_for(true))
    } else { Some(winner) };
    let value = winner.and_then(|entry| {
        let raw = tokens_to_string(&entry.decl.value);
        substitute_vars(&raw, &mut |name| style.custom.get(name).cloned())
    }).unwrap_or_default();
    let initial = "border-box";
    let value = value.trim().to_ascii_lowercase();
    let clip = match value.as_str() {
        "inherit" => parent.and_then(|parent| parent.get("background-clip")).unwrap_or(initial),
        "" | "initial" | "unset" => initial,
        _ if winner.is_some_and(|entry| entry.decl.name == "background") => {
            // One geometry box sets both origin and clip. With two, the
            // second is the clip. Only a single background layer is painted.
            let mut depth = 0usize;
            let mut boxes = 0;
            let mut clip = initial;
            for token in Tokenizer::tokenize(&value) {
                match token {
                    Token::Function(_) | Token::Delim('(') => depth += 1,
                    Token::Delim(')') => depth = depth.saturating_sub(1),
                    Token::Delim(',') if depth == 0 => { clip = initial; break; }
                    Token::Ident(name) if depth == 0 => {
                        if let Some(&geometry) = BACKGROUND_BOXES.iter().find(|&&box_name| box_name == name) {
                            boxes += 1;
                            clip = geometry;
                        }
                    }
                    _ => {}
                }
            }
            if boxes <= 2 { clip } else { initial }
        }
        _ if BACKGROUND_BOXES.contains(&value.as_str()) => value.as_str(),
        _ => initial,
    };
    style.props.insert("background-clip".into(), clip.into());
}

fn background_image_from_shorthand(value: &str) -> String {
    let mut images = Vec::new();
    let mut depth = 0;
    let mut image = Vec::new();
    let mut copying_function = false;
    for token in Tokenizer::tokenize(value).into_iter().chain([Token::Eof]) {
        if depth == 0 {
            match &token {
                Token::Delim(',') | Token::Eof => {
                    if image.is_empty() { image.push(Token::Ident("none".into())); }
                    images.push(tokens_to_string(&image));
                    image.clear();
                }
                Token::Url(_) if image.is_empty() => image.push(token.clone()),
                Token::Function(name) if image.is_empty() && (name.ends_with("gradient")
                    || matches!(name.as_str(), "image" | "image-set" | "cross-fade" | "element")) =>
                {
                    copying_function = true;
                }
                _ => {}
            }
        }
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') if depth > 0 => depth -= 1,
            _ => {}
        }
        if copying_function {
            image.push(token);
            copying_function = depth > 0;
        }
    }
    images.join(", ")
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
            if !logical::PHYSICAL_BOX_PROPERTIES.contains(&name) && borders::initial(name).is_none() {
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
    inset_quirks: bool,
) {
    let has_border_expansion = matched.iter().any(|m| {
        borders::logical_longhand(&m.decl.name).is_some() || borders::is_logical_shorthand(&m.decl.name)
            || borders::is_shorthand(&m.decl.name) && m.decl.value.iter()
                .any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var")))
    });
    if !has_border_expansion && !matched.iter().any(|m| {
        logical::is_box_property(&m.decl.name) || is_logical_edge_shorthand(&m.decl.name)
            || (matches!(m.decl.name.as_str(), "padding" | "overscroll-behavior")
                || crate::inset::properties(&m.decl.name).is_some()) && m.decl.value.iter()
                .any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var")))
    }) {
        return;
    }
    let mut lookup = |name: &str| style.custom.get(name).cloned();
    // Expand shorthands after substitution and preserve declaration rank.
    let mut expanded = None;
    for (index, m) in matched.iter().enumerate().filter(|(_, m)| matches!(m.decl.name.as_str(), "padding" | "overscroll-behavior")
        || crate::inset::properties(&m.decl.name).is_some()
        || is_logical_edge_shorthand(&m.decl.name)
        || has_border_expansion && (borders::is_shorthand(&m.decl.name)
            || borders::initial(&m.decl.name).is_some()
            || borders::logical_longhand(&m.decl.name).is_some()))
    {
        let raw = tokens_to_string(&m.decl.value);
        if find_var_function(&raw).is_none() {
            continue;
        }
        let value = substitute_vars(&raw, &mut lookup).unwrap_or_else(|| "unset".into());
        let mut declaration = m.decl.as_ref().clone();
        declaration.value = Tokenizer::tokenize(&value);
        let expand = |declaration| {
            if crate::inset::properties(&m.decl.name).is_some() {
                crate::inset::expand(&declaration, inset_quirks).unwrap_or_default()
            } else if m.decl.name == "padding" {
                box_declarations(declaration)
            } else if m.decl.name == "overscroll-behavior" {
                cascade_declarations(declaration)
            } else if is_logical_edge_shorthand(&m.decl.name) {
                logical_edge_declarations(declaration)
            } else {
                borders::cascade_declarations(declaration)
            }
        };
        let mut longhands = expand(declaration.clone());
        if longhands.is_empty() {
            declaration.value = vec![Token::Ident("unset".into())];
            longhands = expand(declaration);
        }
        let mut computed = longhands.into_iter()
            .map(|decl| MatchedDeclaration { decl: Cow::Owned(decl), ..m.clone() });
        let declarations = expanded.get_or_insert_with(|| matched.to_vec());
        if let Some(first) = computed.next() {
            declarations[index] = first;
            declarations.extend(computed);
        }
    }
    let axes = style.axes(parent);
    let values: Vec<_> = winning_declarations(expanded.as_deref().unwrap_or(matched), Some(axes))
        .into_iter()
        .filter(|(name, _)| has_border_expansion || borders::initial(name).is_none())
        .map(|(name, winner)| {
            let initial = borders::initial(name).unwrap_or_else(|| logical::initial(name));
            let value = winner.map_or_else(|| initial.into(), |winner| {
                if crate::inset::requires_quirks(&winner.decl) {
                    return crate::inset::specified(&winner.decl.value);
                }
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

/// A background shorthand competes with the HTML color hint at its own
/// cascade rank, even when the shorthand resets the color to transparent.
fn resolve_table_background_color(
    style: &mut ComputedStyle, matched: &[MatchedDeclaration], parent: Option<&ComputedStyle>,
) {
    let candidates = || matched.iter()
        .filter(|entry| matches!(entry.decl.name.as_str(), "background" | "background-color"));
    let mut winner = candidates().max_by_key(|entry| entry.rank_for(true));
    if winner.is_some_and(is_revert) {
        winner = candidates().filter(|entry| entry.user_agent && !is_revert(entry))
            .max_by_key(|entry| entry.rank_for(true));
    }
    let raw = winner.map(|entry| tokens_to_string(&entry.decl.value)).unwrap_or_default();
    let color = substitute_vars(&raw, &mut |name| style.custom.get(name).cloned()).unwrap_or_default();
    let color = match color.trim().to_ascii_lowercase().as_str() {
        "inherit" => parent.and_then(|parent| parent.get("background-color")).unwrap_or("transparent").to_owned(),
        "" | "initial" | "unset" => "transparent".to_owned(),
        _ if winner.is_some_and(|entry| entry.decl.name == "background") => {
            shorthand_background_color(&color).unwrap_or_else(|| "transparent".to_owned())
        }
        _ => color,
    };
    let color = if color.eq_ignore_ascii_case("currentcolor") {
        style.get("color").unwrap_or("CanvasText").to_owned()
    } else {
        color
    };
    style.props.insert("background-color".into(), color);
}

/// Only the final layer of a background shorthand can carry the color.
fn shorthand_background_color(value: &str) -> Option<String> {
    let tokens = Tokenizer::tokenize(value);
    let mut depth = 0usize;
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.saturating_sub(1),
            Token::Delim(',') if depth == 0 => start = index + 1,
            _ => {}
        }
    }
    split_shorthand(&tokens[start..]).iter()
        .find(|part| crate::parse::parse_color(part).is_some())
        .map(|part| tokens_to_string(part))
}

fn apply_table_alignment_defaults(
    doc: &Document, node: NodeId, parent: Option<&ComputedStyle>, style: &mut ComputedStyle,
) {
    // On HTML tables the UA applies middle to row groups and inherits that
    // alignment through rows and cells. Keep this default distinct from a
    // declaration so that a legacy column can supply the fallback.
    if style.props.contains_key("vertical-align") {
        style.vertical_align_declared = true;
        return;
    }
    if doc.element_namespace(node) != Some(&Namespace::Html) {
        return;
    }
    let value = match doc.element_name(node) {
        Some("thead" | "tbody" | "tfoot") => "middle",
        Some("tr" | "td" | "th") => {
            let inherits = doc.parent(node).and_then(|parent| doc.element_name(parent))
                .is_some_and(|tag| matches!(tag, "tr" | "thead" | "tbody" | "tfoot"));
            parent.filter(|_| inherits).and_then(|parent| parent.get("vertical-align"))
                .unwrap_or("middle")
        }
        _ => return,
    };
    style.props.insert("vertical-align".into(), value.into());
}

fn has_origin_rank(name: &str) -> bool {
    matches!(name, "display" | "color" | "font-family" | "font-size" | "empty-cells" | "visibility" | "width" | "min-width"
        | "contain" | "contain-intrinsic-size" | "border-collapse" | "border-spacing" | "vertical-align" | "text-align" | "white-space"
        | "content-visibility" | "object-fit" | "object-position" | "overflow-x" | "overflow-y" | "box-shadow" | "quotes"
        | "line-height" | "overscroll-behavior-x" | "overscroll-behavior-y"
        | "top" | "right" | "bottom" | "left")
        // any author `* { margin: 0 }` beats a more specific built-in rule
        || name.starts_with("margin")
        || name.starts_with("padding")
        || name.starts_with("grid-")
        || borders::initial(name).is_some()
        || borders::outline_initial(name).is_some()
        || LONGHANDS.iter().any(|(property, _)| name == *property)
        || crate::counters::CounterProperty::from_name(name).is_some()
}

pub fn is_overscroll_behavior(name: &str) -> bool {
    matches!(name, "overscroll-behavior" | "overscroll-behavior-x" | "overscroll-behavior-y"
        | "overscroll-behavior-inline" | "overscroll-behavior-block")
}

/// Validate and serialize an overscroll-behavior declaration for inline CSSOM.
pub fn parse_overscroll_behavior(name: &str, value: &str) -> Option<String> {
    let tokens = Tokenizer::tokenize(value);
    if tokens.iter().any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var"))) {
        return Some(value.trim().into());
    }
    let longhands = cascade_declarations(Declaration { name: name.into(), value: tokens, important: false });
    let first = tokens_to_string(&longhands.first()?.value).to_ascii_lowercase();
    if let Some(second) = longhands.get(1) {
        let second = tokens_to_string(&second.value).to_ascii_lowercase();
        if first != second {
            return Some(format!("{first} {second}"));
        }
    }
    Some(first)
}

fn cascade_declarations(declaration: Declaration) -> Vec<Declaration> {
    // The names that these properties had in earlier drafts.
    let declaration = match declaration.name.as_str() {
        "grid-gap" | "grid-row-gap" | "grid-column-gap" => {
            Declaration { name: declaration.name["grid-".len()..].into(), ..declaration }
        }
        _ => declaration,
    };
    // A var() reference cannot be split into longhands at parse time; keep
    // the declaration whole. var() is substituted at computed-value time and
    // consumers read the shorthand directly.
    if declaration.value.iter().any(|t| {
        matches!(t, Token::Function(name) if name.eq_ignore_ascii_case("var"))
    }) {
        return vec![declaration];
    }
    if crate::inset::properties(&declaration.name).is_some() {
        // This rule may be shared across documents with different quirks modes.
        return crate::inset::expand(&declaration, true).unwrap_or_default();
    }
    if declaration.name == "box-shadow" && !crate::shadows::valid_box_shadow(&declaration.value) {
        return Vec::new();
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
            ("outline", Token::Ident("initial".into())),
            ("outline-offset", Token::Ident("initial".into())),
            ("box-shadow", Token::Ident("none".into())),
            ("background-clip", Token::Ident("initial".into())),
            ("overscroll-behavior", Token::Ident("initial".into())),
            ("inset", Token::Ident("initial".into())),
            ("min-width", Token::Ident("auto".into())),
            ("object-fit", Token::Ident("initial".into())),
            ("object-position", Token::Ident("initial".into())),
        ] {
            expanded.extend(cascade_declarations(Declaration { name: name.into(), value: vec![value], important }));
        }
        return expanded;
    }
    if matches!(declaration.name.as_str(), "object-fit" | "object-position") {
        let css_wide = matches!(declaration.value.as_slice(), [Token::Ident(value)]
            if crate::values::css_wide(&value.to_ascii_lowercase()));
        let valid = css_wide || match declaration.name.as_str() {
            "object-fit" => crate::ObjectFit::parse(&tokens_to_string(&declaration.value)).is_some(),
            _ => crate::ObjectPosition::valid_syntax(&declaration.value),
        };
        return valid.then_some(declaration).into_iter().collect();
    }
    if crate::parse::accepts_inline_fit_content_limit(&declaration.name)
        && matches!(declaration.value.first(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("fit-content"))
    {
        return crate::parse::valid_fit_content_limit(&declaration.value)
            .then_some(declaration).into_iter().collect();
    }
    if crate::table_values::initial(&declaration.name).is_some() {
        return crate::table_values::valid(&declaration.name, &declaration.value)
            .then_some(declaration).into_iter().collect();
    }
    if declaration.name == "ruby-position" {
        return parse_ruby_position_tokens(&declaration.value).is_some()
            .then_some(declaration).into_iter().collect();
    }
    if declaration.name == "ruby-overhang" {
        let value = tokens_to_string(&declaration.value);
        let valid = crate::values::css_wide(&value.to_ascii_lowercase())
            || parse_ruby_overhang(&value).is_some();
        return valid.then_some(declaration).into_iter().collect();
    }
    let keywords: &[_] = match declaration.name.as_str() {
        "overflow-x" | "overflow-y" => &["visible", "hidden", "clip", "scroll", "auto", "overlay"],
        "overscroll-behavior-x" | "overscroll-behavior-y" | "overscroll-behavior-inline" | "overscroll-behavior-block" =>
            &["auto", "contain", "none", "chain"],
        "ruby-align" => RUBY_ALIGN_KEYWORDS,
        "background-clip" => BACKGROUND_BOXES,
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
    if matches!(declaration.name.as_str(), "overflow" | "overscroll-behavior") {
        let axes = match declaration.name.as_str() {
            "overflow" => ["overflow-x", "overflow-y"],
            _ => ["overscroll-behavior-x", "overscroll-behavior-y"],
        };
        let parts = split_shorthand(&declaration.value);
        if !(1..=2).contains(&parts.len()) || declaration.name == "overscroll-behavior"
            && parts.len() == 2 && parts.iter().any(|part| matches!(part.as_slice(), [Token::Ident(keyword)]
                if crate::values::css_wide(&keyword.to_ascii_lowercase())))
        {
            return Vec::new();
        }
        let mut expanded = Vec::new();
        for (axis, name) in axes.into_iter().enumerate() {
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
    if is_logical_edge_shorthand(&declaration.name) {
        return logical_edge_declarations(declaration);
    }
    if matches!(declaration.name.as_str(), "grid" | "grid-template") {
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
    if let Some(property) = declaration.name.strip_prefix("place-") {
        let parts = split_shorthand(&declaration.value);
        if !matches!(property, "content" | "items" | "self") || !(1..=2).contains(&parts.len()) {
            return Vec::new();
        }
        return ["align", "justify"].into_iter().zip([&parts[0], &parts[parts.len() - 1]])
            .map(|(axis, value)| Declaration {
                name: format!("{axis}-{property}"), value: value.clone(), important: declaration.important,
            })
            .collect();
    }
    if declaration.name == "container" {
        return container_declarations(declaration);
    }
    if declaration.name.starts_with("border") {
        borders::cascade_declarations(declaration)
    } else if declaration.name == "outline" || borders::outline_initial(&declaration.name).is_some() {
        borders::outline_declarations(declaration)
    } else {
        lists::cascade_declarations(declaration)
    }
}

/// Split `container: name / type`.
fn container_declarations(declaration: Declaration) -> Vec<Declaration> {
    let slash = declaration.value.iter().position(|token| *token == Token::Delim('/'));
    let (names, kind) = match slash {
        Some(slash) => (&declaration.value[..slash], declaration.value[slash + 1..].to_vec()),
        None => (declaration.value.as_slice(), vec![Token::Ident("normal".into())]),
    };
    [("container-name", names.to_vec()), ("container-type", kind)].into_iter()
        .map(|(name, value)| Declaration { name: name.into(), value, important: declaration.important })
        .collect()
}

fn grid_push(result: &mut Vec<Declaration>, name: &str, value: Vec<Token>, important: bool) {
    result.push(Declaration { name: name.into(), value, important });
}

/// Expand the explicit grid forms. The grid shorthand also resets implicit tracks.
fn grid_template_declarations(declaration: Declaration) -> Vec<Declaration> {
    let grid = declaration.name == "grid";
    let important = declaration.important;
    let Some([rows, columns, areas]) = expand_grid_template(&declaration.value) else {
        // Keep the unexpanded shorthand available for the existing auto-flow path.
        return if grid { vec![declaration] } else { Vec::new() };
    };
    let keyword = grid_single_ident(&declaration.value)
        .map(str::to_ascii_lowercase)
        .filter(|word| crate::values::css_wide(word));
    let mut result = vec![declaration];
    for (name, value) in GRID_TEMPLATE_LONGHANDS.into_iter().zip([rows, columns, areas]) {
        grid_push(&mut result, name, value, important);
    }
    if grid {
        for (name, initial) in [("grid-auto-rows", "auto"), ("grid-auto-columns", "auto"), ("grid-auto-flow", "row")] {
            grid_push(&mut result, name, grid_ident(keyword.as_deref().unwrap_or(initial)), important);
        }
    }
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

fn is_logical_edge_shorthand(name: &str) -> bool {
    matches!(name, "margin-inline" | "margin-block" | "padding-inline" | "padding-block")
}

fn logical_edge_declarations(declaration: Declaration) -> Vec<Declaration> {
    let parts = split_shorthand(&declaration.value);
    let padding = declaration.name.starts_with("padding-");
    let usable = |tokens: &[Token]| crate::parse::parse_length_raw(tokens)
        .is_some_and(|length| !padding || length != crate::Length::Auto)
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
        keyword if crate::values::css_wide(keyword) => {
            ["font-style", "font-weight", "font-size", "line-height", "font-family"]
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
                    ("line-height", vec![font.line_height.unwrap_or_else(|| Token::Ident("normal".into()))]),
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

/// Resolve border spacing where it is declared, so cells inherit absolute lengths.
fn compute_border_spacing(style: &mut ComputedStyle, parent: Option<&ComputedStyle>, root_px: f64) {
    let Some(value) = style.get("border-spacing") else { return };
    let font_px = font_size_px(Some(&*style).filter(|style| style.get("font-size").is_some()).or(parent));
    let spacing = crate::table_values::spacing_lengths(&Tokenizer::tokenize(value)).and_then(|lengths| {
        let [first, second] = lengths.map(|length| length.to_px(font_px, root_px, None));
        (first.is_finite() && second.is_finite()).then(|| {
            let (first, second) = (first.max(0.0), second.max(0.0));
            if first == second { format!("{first}px") } else { format!("{first}px {second}px") }
        })
    });
    if let Some(spacing) = spacing {
        style.props.insert("border-spacing".into(), spacing);
    } else if let Some(inherited) = parent.and_then(|parent| parent.get("border-spacing")) {
        style.props.insert("border-spacing".into(), inherited.into());
    } else {
        style.props.remove("border-spacing");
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

fn resolve_text_align(style: &mut ComputedStyle, parent: Option<&ComputedStyle>) {
    let Some(alignment) = style.get("text-align") else { return };
    if !alignment.eq_ignore_ascii_case("match-parent") {
        style.text_align_declared = true;
        return;
    }

    // Report the computed value, while allowing a parent’s legacy table
    // alignment to propagate when it is applied during grid placement.
    let resolved = if let Some(parent) = parent {
        let rtl = parent.get("direction").is_some_and(|value| value.eq_ignore_ascii_case("rtl"));
        let alignment = parent.get("text-align").unwrap_or("start");
        match alignment.to_ascii_lowercase().as_str() {
            "start" if rtl => "right",
            "start" => "left",
            "end" if rtl => "left",
            "end" => "right",
            _ => alignment,
        }
    } else {
        "start"
    };
    style.props.insert("text-align".into(), resolved.into());
}

fn declares_color(style: &ComputedStyle) -> bool {
    style.get("color").is_some_and(|color| {
        color.eq_ignore_ascii_case("initial")
            || crate::parse_color(&crate::Tokenizer::tokenize(color)).is_some()
    })
}

fn resolve_inherited_keywords(style: &mut ComputedStyle, parent: Option<&ComputedStyle>) {
    for (name, initial) in LONGHANDS.into_iter().chain([
        ("quotes", "auto"), ("direction", "ltr"), ("writing-mode", "horizontal-tb"),
        ("ruby-align", "space-around"), ("ruby-position", "alternate"), ("text-align", "start"), ("text-justify", "auto"),
        ("line-height", "normal"),
        ("visibility", "visible"), ("cursor", "auto"),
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
    for (name, initial) in crate::table_values::INITIAL {
        let Some(value) = style.get(name) else { continue };
        let inherited = || parent.and_then(|parent| parent.get(name)).unwrap_or(initial);
        let unset = || if is_inherited_property(name) { inherited() } else { initial };
        let resolved = match value.to_ascii_lowercase().as_str() {
            "inherit" => inherited().into(),
            "initial" | "revert" | "revert-layer" => initial.into(),
            "unset" => unset().into(),
            _ if name == "border-spacing" => continue,
            _ => crate::table_values::specified(name, &Tokenizer::tokenize(value))
                .unwrap_or_else(|| unset().into()),
        };
        style.props.insert(name.into(), resolved);
    }
    // These layout properties are not inherited by default. `inherit` still reads the
    // parent's computed value, while `unset` and the revert keywords use the
    // initial value when there is no lower-priority declaration to recover.
    for (name, initial) in [
        ("width", "auto"),
        ("vertical-align", "baseline"),
        ("object-fit", "fill"),
        ("object-position", "50% 50%"),
        ("overscroll-behavior-x", "auto"),
        ("overscroll-behavior-y", "auto"),
        ("top", "auto"), ("right", "auto"), ("bottom", "auto"), ("left", "auto"),
        ("box-shadow", "none"),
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
    for property in crate::counters::CounterProperty::ALL {
        let name = property.name();
        let Some(value) = style.get(name) else { continue };
        let computed = if value.eq_ignore_ascii_case("inherit") {
            parent.and_then(|parent| parent.get(name)).unwrap_or("none").into()
        } else {
            crate::counters::serialize_computed(value, property)
        };
        style.props.insert(name.into(), computed);
    }
    // The rest have no table of initial values: without a value the property
    // has its initial one, or is inherited in the next step.
    style.props.retain(|name, value| {
        if !value.eq_ignore_ascii_case("inherit") || borders::initial(name).is_some()
            || borders::outline_initial(name).is_some() || name == "font" {
            return true;
        }
        match parent.and_then(|parent| parent.get(name)) {
            Some(inherited) if !is_inherited_property(name) => {
                *value = inherited.into();
                true
            }
            _ => false,
        }
    });
    // Invalid values substituted by var() unset this inherited property.
    if let Some(value) = style.get("ruby-align") {
        let resolved = parse_ruby_align(value)
            .filter(|value| RUBY_ALIGN_KEYWORDS.contains(&value.as_str()))
            .unwrap_or_else(|| parent.and_then(|parent| parent.get("ruby-align")).unwrap_or("space-around").into());
        style.props.insert("ruby-align".into(), resolved);
    }
    if let Some(value) = style.get("ruby-position") {
        let resolved = parse_ruby_position(value)
            .filter(|value| !crate::values::css_wide(value) && !value.contains('('))
            .unwrap_or_else(|| parent.and_then(|parent| parent.get("ruby-position")).unwrap_or("alternate").into());
        style.props.insert("ruby-position".into(), resolved);
    }
    if let Some(value) = style.get("ruby-overhang") {
        let resolved = parse_ruby_overhang(value)
            .unwrap_or_else(|| parent.and_then(|parent| parent.get("ruby-overhang")).unwrap_or("auto").into());
        style.props.insert("ruby-overhang".into(), resolved);
    }
    for (name, value) in &mut style.props {
        let Some(initial) = borders::initial(name).or_else(|| borders::outline_initial(name)) else { continue };
        let resolved = match value.to_ascii_lowercase().as_str() {
            "initial" | "unset" => initial,
            "inherit" => parent.and_then(|parent| parent.get(name)).unwrap_or(initial),
            _ => continue,
        };
        *value = resolved.into();
    }
}

fn collect_rules(
    rules: &[Rule], out: &mut Vec<OwnedRule>, conditions: &mut Vec<Condition>, user_agent: bool,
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
                            conditions: conditions.clone(),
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
                                conditions: conditions.clone(),
                                pseudo: Some(pe),
                            });
                        }
                    }
                }
            }
            Rule::At(a) => {
                if let AtRuleBlock::Rules(rs) = &a.block {
                    if a.name.eq_ignore_ascii_case("media") {
                        conditions.push(Condition::Media(a.prelude.as_slice().into()));
                        collect_rules(rs, out, conditions, user_agent);
                        conditions.pop();
                    } else if a.name.eq_ignore_ascii_case("container") {
                        conditions.push(Condition::Container(a.prelude.as_slice().into()));
                        collect_rules(rs, out, conditions, user_agent);
                        conditions.pop();
                    } else if !a.name.eq_ignore_ascii_case("supports") || condition::supports(&a.prelude) {
                        collect_rules(rs, out, conditions, user_agent);
                    }
                }
            }
        }
    }
}

/// Do all enclosing `@media` preludes match the current viewport?
fn media_all_match(conditions: &[Condition], vw: Option<f64>, vh: Option<f64>) -> bool {
    conditions.iter().all(|condition| match condition {
        Condition::Media(prelude) => media_prelude_matches(prelude, vw, vh),
        Condition::Container(_) => true,
    })
}

fn container_type(style: &ComputedStyle) -> &str {
    style.get("container-type").unwrap_or("normal")
}

fn is_size_container(style: &ComputedStyle) -> bool {
    container_type(style).split_ascii_whitespace()
        .any(|word| word.eq_ignore_ascii_case("size") || word.eq_ignore_ascii_case("inline-size"))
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
    // optional media type
    if let Some(Token::Ident(id)) = toks.get(i) {
        match id.to_ascii_lowercase().as_str() {
            "all" | "screen" => {
                i += 1;
                skip_ws(&mut i);
            }
            // print, speech, tv, projection, handheld, ... never match a screen
            // renderer; unknown identifiers don't match either
            _ => return negate,
        }
        if matches!(toks.get(i), Some(Token::Ident(id)) if id.eq_ignore_ascii_case("and")) {
            i += 1;
        }
    }
    if toks[i..].iter().all(|token| matches!(token, Token::WhiteSpace)) {
        return !negate;
    }
    // A condition that cannot be evaluated never matches, even when negated.
    condition::evaluate(&toks[i..], &|feature| media_feature_matches(feature, vw, vh))
        .is_some_and(|result| result != negate)
}

fn media_feature_matches(feature: &[Token], vw: f64, vh: Option<f64>) -> Option<bool> {
    let words: Vec<&Token> = feature.iter().filter(|token| !matches!(token, Token::WhiteSpace)).collect();
    // Features with keyword values, for a desktop screen.
    if let [Token::Ident(name), Token::Delim(':'), Token::Ident(value)] = words.as_slice() {
        let value = value.to_ascii_lowercase();
        let actual = match name.to_ascii_lowercase().as_str() {
            "orientation" => if vw >= vh? { "landscape" } else { "portrait" },
            "hover" | "any-hover" => "hover",
            "pointer" | "any-pointer" => "fine",
            "prefers-color-scheme" => "light",
            "prefers-reduced-motion" | "prefers-contrast" | "prefers-reduced-transparency" => "no-preference",
            "forced-colors" => "none",
            "scripting" => "enabled",
            _ => return None,
        };
        return Some(value == actual);
    }
    if let [Token::Ident(name)] = words.as_slice() {
        match name.to_ascii_lowercase().as_str() {
            "hover" | "any-hover" | "pointer" | "any-pointer" | "color" => return Some(true),
            "prefers-reduced-motion" | "monochrome" => return Some(false),
            _ => {}
        }
    }
    condition::size_feature(feature, &|name| match name {
        "width" | "device-width" => Some(vw),
        "height" | "device-height" => vh,
        "aspect-ratio" | "device-aspect-ratio" => vh.map(|height| vw / height),
        _ => None,
    })
}

/// Convenience: parse `css`, style `doc`, return computed styles.
pub fn compute_styles(doc: &Document, css: &str) -> BTreeMap<NodeId, ComputedStyle> {
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(css);
    engine.compute_all(doc)
}
