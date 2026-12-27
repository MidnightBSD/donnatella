//! Compute caption text runs from WebVTT markup and cue styles.

use std::{collections::HashMap, ops::Range};

use donnatella_css::{
    matches_screen_media, matches_selector, normalize_family_list, parse_color,
    parse_font_shorthand, parse_length_raw, parse_selector_list, parse_stylesheet,
    tokens_to_string, AtRuleBlock, Color, Compound, CueTiming, Declaration, Length, PseudoElement,
    PseudoState, Rule, Selector, Specificity, Token,
};
use donnatella_dom::{Document, NodeId, NodeKind};

use super::CueTimestampPhase;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CueStyleSheet(Vec<CueRule>);

#[derive(Clone, Debug, PartialEq)]
struct CueRule {
    selectors: Vec<CueSelector>,
    declarations: Vec<(bool, Property)>,
}

#[derive(Clone, Debug, PartialEq)]
struct CueSelector {
    video: Option<Selector>,
    target: Target,
    specificity: Specificity,
    timed: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Root,
    Node(Selector),
    Region(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
enum Property {
    Foreground(Color),
    Background(Color),
    Bold(bool),
    Italic(bool),
    Family(String),
    SmallCaps(bool),
    FontSize(StyleLength),
    LineHeight(LineHeight),
    Opacity(f64),
    Visibility(bool),
    RubyPosition(RubyPosition),
    Decoration {
        underline: bool,
        strike: bool,
        overline: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum StyleLength {
    Length(Length),
    ViewportHeight(f64),
    ViewportWidth(f64),
}

impl StyleLength {
    fn pixels(self, font_size: f64, width: f64, height: f64) -> f64 {
        match self {
            Self::Length(length) => length.to_px(font_size, 16.0, Some(font_size)),
            Self::ViewportHeight(value) => height * value / 100.0,
            Self::ViewportWidth(value) => width * value / 100.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum LineHeight {
    Normal,
    Factor(f64),
    Length(StyleLength),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RegionStyle {
    pub background: Color,
    pub opacity: f64,
    pub visible: bool,
    text: TextStyle,
    font_size: Option<StyleLength>,
    line_height: LineHeight,
}

impl Default for RegionStyle {
    fn default() -> Self {
        let text = TextStyle::default();
        Self {
            background: text.background,
            opacity: 1.0,
            visible: true,
            text,
            font_size: None,
            line_height: LineHeight::Normal,
        }
    }
}

impl RegionStyle {
    pub fn font_metrics(&self, width: f32, height: f32) -> (f32, Option<f32>) {
        let (width, height) = (f64::from(width), f64::from(height));
        let default_size = (height * 0.05).max(1.0);
        let size = self.font_size.map_or(default_size, |size| {
            size.pixels(default_size, width, height)
        });
        let size = size.clamp(0.0, f64::from(i32::MAX) / 1024.0);
        let line_height = match self.line_height {
            LineHeight::Normal => None,
            LineHeight::Factor(factor) => Some(factor * size),
            LineHeight::Length(length) => Some(length.pixels(size, width, height)),
        };
        (size as f32, line_height.map(|height| height as f32))
    }

    pub(super) fn inherited_text(&self) -> &TextStyle {
        &self.text
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RubyPosition {
    #[default]
    Over,
    Under,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub foreground: Color,
    pub background: Color,
    pub bold: bool,
    pub italic: bool,
    pub small_caps: bool,
    pub underline: bool,
    pub strike: bool,
    pub overline: bool,
    pub family: Option<String>,
    pub language: Option<String>,
    pub ruby_position: RubyPosition,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            foreground: Color::WHITE,
            background: Color {
                a: 0.8,
                ..Color::BLACK
            },
            bold: false,
            italic: false,
            small_caps: false,
            underline: false,
            strike: false,
            overline: false,
            family: None,
            language: None,
            ruby_position: RubyPosition::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TextRun {
    pub bytes: Range<usize>,
    pub style: TextStyle,
}

#[derive(Clone, Debug, Default)]
pub struct StyledText {
    pub text: String,
    pub runs: Vec<TextRun>,
    pub ruby: Vec<RubyAnnotation>,
}

/// An annotation and the inline base text it annotates.
#[derive(Clone, Debug)]
pub struct RubyAnnotation {
    pub base: Range<usize>,
    pub nested_base: Vec<RubyAnnotation>,
    pub annotation: StyledText,
    pub position: RubyPosition,
}

impl CueStyleSheet {
    pub(super) fn append(&mut self, css: &str) {
        self.collect(parse_stylesheet(css).rules, None);
    }

    /// Compile cue rules from the page's already selected author stylesheets.
    pub fn from_document_css(css: &str, viewport: crate::ImageViewport) -> Self {
        let mut sheet = Self::default();
        if css
            .as_bytes()
            .windows(3)
            .any(|bytes| bytes.eq_ignore_ascii_case(b"cue"))
            || css.contains('\\')
        {
            sheet.collect(parse_stylesheet(css).rules, Some(viewport));
        }
        sheet
    }

    /// Resolve the originating element of each pseudo-element against a video.
    pub fn for_video(&self, doc: &Document, video: NodeId) -> Self {
        if !doc.is_html_element(video, "video") {
            return Self::default();
        }
        let state = PseudoState::default();
        let rules =
            self.0
                .iter()
                .filter_map(|rule| {
                    let selectors: Vec<_> =
                        rule.selectors
                            .iter()
                            .filter_map(|selector| {
                                if selector.video.as_ref().is_some_and(|outer| {
                                    !matches_selector(doc, video, outer, &state)
                                }) {
                                    return None;
                                }
                                Some(CueSelector {
                                    video: None,
                                    target: selector.target.clone(),
                                    specificity: selector.specificity,
                                    timed: selector.timed,
                                })
                            })
                            .collect();
                    (!selectors.is_empty()).then(|| CueRule {
                        selectors,
                        declarations: rule.declarations.clone(),
                    })
                })
                .collect();
        Self(rules)
    }

    fn collect(&mut self, rules: Vec<Rule>, viewport: Option<crate::ImageViewport>) {
        for rule in rules {
            let rule = match rule {
                Rule::Qualified(rule) => rule,
                Rule::At(rule) => {
                    if let (Some(viewport), AtRuleBlock::Rules(rules)) = (viewport, rule.block) {
                        if rule.name.eq_ignore_ascii_case("media")
                            && matches_screen_media(&rule.prelude, viewport.width, viewport.height)
                        {
                            self.collect(rules, Some(viewport));
                        }
                    }
                    continue;
                }
            };
            let Some(selectors) = cue_selectors(&rule.prelude, viewport.is_some()) else {
                continue;
            };
            if selectors.is_empty() {
                continue;
            }
            let mut declarations = Vec::new();
            for declaration in &rule.block {
                if declaration.name == "font" {
                    declarations.extend(
                        font_properties(&declaration.value)
                            .into_iter()
                            .flatten()
                            .map(|property| (declaration.important, property)),
                    );
                } else if let Some(property) = property(declaration) {
                    declarations.push((declaration.important, property));
                }
            }
            if !declarations.is_empty() {
                self.0.push(CueRule {
                    selectors,
                    declarations,
                });
            }
        }
    }

    pub(super) fn region(sheets: &[&Self], id: &str) -> RegionStyle {
        let mut style = RegionStyle::default();
        for value in Self::cascade(sheets, |selector| match &selector.target {
            Target::Region(None) => true,
            Target::Region(Some(target)) => !id.is_empty() && target == id,
            _ => false,
        }) {
            match value {
                Property::Background(color) => style.background = *color,
                Property::FontSize(size) => style.font_size = Some(*size),
                Property::LineHeight(height) => style.line_height = *height,
                Property::Opacity(opacity) => style.opacity = *opacity,
                Property::Visibility(visible) => style.visible = *visible,
                _ => apply_text_property(&mut style.text, value),
            }
        }
        style
    }

    fn apply(
        sheets: &[&Self],
        doc: &Document,
        root: NodeId,
        node: NodeId,
        state: &PseudoState<'_>,
        style: &mut TextStyle,
    ) {
        for value in Self::cascade(sheets, |selector| match &selector.target {
            Target::Root => node == root,
            Target::Node(selector) => matches_selector(doc, node, selector, state),
            Target::Region(_) => false,
        }) {
            apply_text_property(style, value);
        }
    }

    fn cascade<'a>(
        sheets: &[&'a Self],
        matches: impl Fn(&CueSelector) -> bool,
    ) -> impl Iterator<Item = &'a Property> {
        let mut cascade = Vec::new();
        for rule in sheets.iter().flat_map(|sheet| &sheet.0) {
            let mut specificity = None;
            let mut font_specificity = None;
            for selector in rule.selectors.iter().filter(|selector| matches(selector)) {
                let rank = Some(selector.specificity);
                specificity = specificity.max(rank);
                if !selector.timed {
                    font_specificity = font_specificity.max(rank);
                }
            }
            cascade.extend(rule.declarations.iter().filter_map(|(important, value)| {
                let rank = match value {
                    Property::Bold(_)
                    | Property::Italic(_)
                    | Property::Family(_)
                    | Property::SmallCaps(_)
                    | Property::FontSize(_)
                    | Property::LineHeight(_)
                    | Property::RubyPosition(_) => font_specificity,
                    _ => specificity,
                }?;
                Some(((*important, rank), value))
            }));
        }
        // Stable sorting preserves declaration and rule order at equal priority.
        cascade.sort_by_key(|(priority, _)| *priority);
        cascade.into_iter().map(|(_, property)| property)
    }
}

fn apply_text_property(style: &mut TextStyle, value: &Property) {
    match value {
        Property::Foreground(color) => style.foreground = *color,
        Property::Background(color) => style.background = *color,
        Property::Bold(value) => style.bold = *value,
        Property::Italic(value) => style.italic = *value,
        Property::Family(family) => style.family = Some(family.clone()),
        Property::SmallCaps(value) => style.small_caps = *value,
        Property::RubyPosition(value) => style.ruby_position = *value,
        Property::Decoration {
            underline,
            strike,
            overline,
        } => {
            style.underline = *underline;
            style.strike = *strike;
            style.overline = *overline;
        }
        Property::FontSize(_)
        | Property::LineHeight(_)
        | Property::Opacity(_)
        | Property::Visibility(_) => {}
    }
}

fn cue_selectors(tokens: &[Token], document: bool) -> Option<Vec<CueSelector>> {
    let selectors = parse_selector_list(tokens).ok()?;
    let mut cues = Vec::new();
    for mut selector in selectors {
        let region = match selector.pseudo_element() {
            Some(PseudoElement::Cue) => false,
            Some(PseudoElement::CueRegion) => true,
            _ if !document => return None,
            _ => continue,
        };
        let specificity = selector.specificity();
        let last = selector
            .compounds
            .last_mut()
            .expect("parsed selector has a compound");
        let argument = last.cue_selector.take();
        let target = if region {
            if let Some(argument) = argument {
                let [compound] = argument.compounds.as_slice() else {
                    continue;
                };
                let Some(id) = compound.id.clone() else {
                    continue;
                };
                if *compound
                    != (Compound {
                        id: Some(id.clone()),
                        ..Default::default()
                    })
                {
                    continue;
                }
                Target::Region(Some(id))
            } else {
                Target::Region(None)
            }
        } else {
            argument.map_or(Target::Root, |argument| Target::Node(*argument))
        };
        last.pseudo_element = None;
        if !document
            && (selector.compounds.len() != 1 || selector.compounds[0] != Default::default())
        {
            return None;
        }
        let timed = matches!(&target, Target::Node(selector) if selector.uses_cue_timing());
        cues.push(CueSelector {
            video: document.then_some(selector),
            target,
            specificity,
            timed,
        });
    }
    Some(cues)
}

fn trim(tokens: &[Token]) -> &[Token] {
    let begin = tokens
        .iter()
        .position(|token| !matches!(token, Token::WhiteSpace))
        .unwrap_or(tokens.len());
    let tokens = &tokens[begin..];
    let end = tokens
        .iter()
        .rposition(|token| !matches!(token, Token::WhiteSpace))
        .map_or(0, |index| index + 1);
    &tokens[..end]
}

fn style_length(tokens: &[Token]) -> Option<StyleLength> {
    match tokens {
        [Token::Dimension(value, unit)] if *value >= 0.0 && unit.eq_ignore_ascii_case("vh") => {
            Some(StyleLength::ViewportHeight(*value))
        }
        [Token::Dimension(value, unit)] if *value >= 0.0 && unit.eq_ignore_ascii_case("vw") => {
            Some(StyleLength::ViewportWidth(*value))
        }
        [Token::Number(value)] if *value != 0.0 => None,
        _ => parse_length_raw(tokens)
            .filter(|length| *length != Length::Auto && length.to_px(1.0, 1.0, Some(100.0)) >= 0.0)
            .map(StyleLength::Length),
    }
}

fn line_height(tokens: &[Token]) -> Option<LineHeight> {
    match tokens {
        [Token::Ident(value)] if value.eq_ignore_ascii_case("normal") => Some(LineHeight::Normal),
        [Token::Number(value)] if *value >= 0.0 => Some(LineHeight::Factor(*value)),
        _ => style_length(tokens).map(LineHeight::Length),
    }
}

fn font_properties(tokens: &[Token]) -> Option<[Property; 6]> {
    let font = parse_font_shorthand(&tokens_to_string(tokens))?;
    let size = style_length(std::slice::from_ref(&font.size))?;
    let height = match &font.line_height {
        Some(value) => line_height(std::slice::from_ref(value))?,
        None => LineHeight::Normal,
    };
    let family = normalize_family_list(&tokens_to_string(&font.family));
    if family.is_empty() {
        return None;
    }
    Some([
        Property::Italic(font.italic),
        Property::Bold(font.weight >= 600),
        Property::SmallCaps(font.small_caps),
        Property::FontSize(size),
        Property::LineHeight(height),
        Property::Family(family),
    ])
}

fn property(declaration: &Declaration) -> Option<Property> {
    let tokens = trim(&declaration.value);
    match declaration.name.as_str() {
        "color" => parse_color(tokens).map(Property::Foreground),
        "background" | "background-color" => parse_color(tokens).map(Property::Background),
        "ruby-position" => {
            let [Token::Ident(value)] = tokens else {
                return None;
            };
            Some(Property::RubyPosition(
                match value.to_ascii_lowercase().as_str() {
                    "over" => RubyPosition::Over,
                    "under" => RubyPosition::Under,
                    "left" => RubyPosition::Left,
                    "right" => RubyPosition::Right,
                    _ => return None,
                },
            ))
        }
        "font-size" => style_length(tokens).map(Property::FontSize),
        "line-height" => line_height(tokens).map(Property::LineHeight),
        "font-variant" | "font-variant-caps" => match tokens {
            [Token::Ident(value)] if value.eq_ignore_ascii_case("small-caps") => {
                Some(Property::SmallCaps(true))
            }
            [Token::Ident(value)] if value.eq_ignore_ascii_case("normal") => {
                Some(Property::SmallCaps(false))
            }
            _ => None,
        },
        "opacity" => match tokens {
            [Token::Number(value)] => Some(Property::Opacity(value.clamp(0.0, 1.0))),
            [Token::Percentage(value)] => Some(Property::Opacity((value / 100.0).clamp(0.0, 1.0))),
            _ => None,
        },
        "visibility" => match tokens {
            [Token::Ident(value)] if value.eq_ignore_ascii_case("visible") => {
                Some(Property::Visibility(true))
            }
            [Token::Ident(value)]
                if value.eq_ignore_ascii_case("hidden")
                    || value.eq_ignore_ascii_case("collapse") =>
            {
                Some(Property::Visibility(false))
            }
            _ => None,
        },
        "font-weight" => match tokens {
            [Token::Ident(value)] if value.eq_ignore_ascii_case("bold") => {
                Some(Property::Bold(true))
            }
            [Token::Ident(value)] if value.eq_ignore_ascii_case("normal") => {
                Some(Property::Bold(false))
            }
            [Token::Number(value)] if (1.0..=1000.0).contains(value) => {
                Some(Property::Bold(*value >= 600.0))
            }
            _ => None,
        },
        "font-style" => match tokens {
            [Token::Ident(value)]
                if value.eq_ignore_ascii_case("italic")
                    || value.eq_ignore_ascii_case("oblique") =>
            {
                Some(Property::Italic(true))
            }
            [Token::Ident(value)] if value.eq_ignore_ascii_case("normal") => {
                Some(Property::Italic(false))
            }
            _ => None,
        },
        "font-family"
            if !tokens.is_empty()
                && tokens.iter().all(|token| {
                    matches!(
                        token,
                        Token::Ident(_) | Token::Str(_) | Token::WhiteSpace | Token::Delim(',')
                    )
                }) =>
        {
            Some(Property::Family(normalize_family_list(&tokens_to_string(
                tokens,
            ))))
        }
        "text-decoration" | "text-decoration-line" => {
            let mut underline = false;
            let mut strike = false;
            let mut overline = false;
            for token in tokens {
                match token {
                    Token::WhiteSpace => {}
                    Token::Ident(value) if value.eq_ignore_ascii_case("underline") => {
                        underline = true
                    }
                    Token::Ident(value) if value.eq_ignore_ascii_case("line-through") => {
                        strike = true
                    }
                    Token::Ident(value) if value.eq_ignore_ascii_case("overline") => {
                        overline = true
                    }
                    Token::Ident(value)
                        if tokens.len() == 1 && value.eq_ignore_ascii_case("none") => {}
                    _ => return None,
                }
            }
            (!tokens.is_empty()).then_some(Property::Decoration {
                underline,
                strike,
                overline,
            })
        }
        _ => None,
    }
}

fn builtin_color(name: &str) -> Option<Color> {
    let (r, g, b) = match name {
        "white" => (255, 255, 255),
        "lime" => (0, 255, 0),
        "cyan" => (0, 255, 255),
        "red" => (255, 0, 0),
        "yellow" => (255, 255, 0),
        "magenta" => (255, 0, 255),
        "blue" => (0, 0, 255),
        "black" => (0, 0, 0),
        _ => return None,
    };
    Some(Color { r, g, b, a: 1.0 })
}

fn cue_timings(
    doc: &Document,
    root: NodeId,
    phase: CueTimestampPhase,
) -> HashMap<NodeId, CueTiming> {
    let mut timings: HashMap<NodeId, CueTiming> = HashMap::new();
    if phase == CueTimestampPhase::default() {
        return timings;
    }
    let mut seen = 0;
    let mut stack = vec![(root, false)];
    while let Some((node, leaving)) = stack.pop() {
        if leaving {
            // Timestamps inside the node's subtree are not entirely after it.
            timings.get_mut(&node).expect("visited cue element").past =
                phase.last_past.is_some_and(|ordinal| ordinal >= seen);
            continue;
        }
        match doc.kind(node) {
            NodeKind::Element { .. } => {
                timings.insert(
                    node,
                    CueTiming {
                        past: false,
                        future: phase.first_future.is_some_and(|ordinal| ordinal < seen),
                    },
                );
                stack.push((node, true));
                stack.extend(doc.children(node).iter().rev().map(|&child| (child, false)));
            }
            NodeKind::ProcessingInstruction { target, .. } if target == "timestamp" => {
                seen += 1;
            }
            _ => {}
        }
    }
    timings
}

pub(super) fn paint_text(
    text: &str,
    id: &str,
    sheets: &[&CueStyleSheet],
    phase: CueTimestampPhase,
) -> StyledText {
    paint_text_with_defaults(text, id, sheets, phase, TextStyle::default())
}

struct RubyGroup {
    start: usize,
    first_nested: usize,
}

enum CueWork {
    Node(NodeId, TextStyle),
    EndRuby,
    EndAnnotation {
        base: StyledText,
        whitespace: bool,
        position: RubyPosition,
    },
}

pub(super) fn paint_text_with_defaults(
    text: &str,
    id: &str,
    sheets: &[&CueStyleSheet],
    phase: CueTimestampPhase,
    defaults: TextStyle,
) -> StyledText {
    let mut doc = Document::new();
    let root = donnatella_html::webvtt::cue_style_tree(&mut doc, id, text);
    let timings = cue_timings(&doc, root, phase);
    let state = PseudoState {
        cue_timing: Some(&timings),
        ..PseudoState::default()
    };
    let mut output = StyledText::default();
    let mut stack = vec![CueWork::Node(root, defaults)];
    let mut ruby: Vec<RubyGroup> = Vec::new();
    let mut whitespace = false;
    while let Some(work) = stack.pop() {
        let (node, mut style) = match work {
            CueWork::Node(node, style) => (node, style),
            CueWork::EndRuby => {
                ruby.pop();
                continue;
            }
            CueWork::EndAnnotation {
                mut base,
                whitespace: before,
                position,
            } => {
                let group = ruby.last_mut().expect("annotation has a ruby base");
                let leading_space = base.text[group.start..].len()
                    - base.text[group.start..].trim_start_matches(' ').len();
                let trimmed = group.start + leading_space;
                let start = base
                    .ruby
                    .get(group.first_nested)
                    .map_or(trimmed, |first| trimmed.min(first.base.start));
                let end = base.text.len();
                if !output.text.is_empty() || !output.ruby.is_empty() {
                    let mut nested_base = base.ruby.split_off(group.first_nested);
                    for nested in &mut nested_base {
                        nested.base = nested.base.start - start..nested.base.end - start;
                    }
                    base.ruby.push(RubyAnnotation {
                        base: start..end,
                        nested_base,
                        annotation: output,
                        position,
                    });
                }
                group.start = end;
                group.first_nested = base.ruby.len();
                output = base;
                whitespace = before;
                continue;
            }
        };
        match doc.kind(node) {
            NodeKind::Element { name, .. } => {
                match name.as_str() {
                    "b" => style.bold = true,
                    "i" => style.italic = true,
                    "u" => style.underline = true,
                    "lang" => style.language = doc.get_attribute(node, "lang").map(str::to_owned),
                    "rt" => style.background = TextStyle::default().background,
                    _ => {}
                }
                if let Some(classes) = doc.get_attribute(node, "class") {
                    for class in classes.split_ascii_whitespace() {
                        if let Some(color) = builtin_color(class) {
                            style.foreground = color;
                        }
                        if let Some(color) = class.strip_prefix("bg_").and_then(builtin_color) {
                            style.background = color;
                        }
                    }
                }
                CueStyleSheet::apply(sheets, &doc, root, node, &state, &mut style);
                match name.as_str() {
                    "ruby" => {
                        ruby.push(RubyGroup {
                            start: output.text.len(),
                            first_nested: output.ruby.len(),
                        });
                        stack.push(CueWork::EndRuby);
                    }
                    // Keep layout and drawing recursion bounded for deeply nested cue markup.
                    "rt" if ruby.len() > 48 => continue,
                    "rt" => stack.push(CueWork::EndAnnotation {
                        base: std::mem::take(&mut output),
                        whitespace: std::mem::take(&mut whitespace),
                        position: style.ruby_position,
                    }),
                    _ => {}
                }
                stack.extend(
                    doc.children(node)
                        .iter()
                        .rev()
                        .map(|&child| CueWork::Node(child, style.clone())),
                );
            }
            NodeKind::Text { data } => {
                let begin = output.text.len();
                for ch in data.chars() {
                    if ch == '\n' {
                        whitespace = false;
                    } else if ch.is_ascii_whitespace() {
                        whitespace = !output.text.is_empty() && !output.text.ends_with('\n');
                        continue;
                    } else if whitespace {
                        output.text.push(' ');
                        whitespace = false;
                    }
                    output.text.push(if ch == '\0' { '\u{fffd}' } else { ch });
                }
                let end = output.text.len();
                if end > begin {
                    if let Some(last) = output.runs.last_mut().filter(|run| run.style == style) {
                        last.bytes.end = end;
                    } else {
                        output.runs.push(TextRun {
                            bytes: begin..end,
                            style,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_text(text: &str, id: &str, sheets: &[&CueStyleSheet]) -> StyledText {
        super::paint_text(text, id, sheets, CueTimestampPhase::default())
    }

    #[test]
    fn ruby_keeps_annotation_text_and_style_with_the_corresponding_base() {
        let mut styles = CueStyleSheet::default();
        styles.append("::cue { ruby-position: under; } ::cue(rt) { color: red; }");
        let caption = paint_text(
            "Before <ruby>.<rt>א<c>א</c></rt>ab)<rt>x</rt></ruby> after",
            "",
            &[&styles],
        );
        assert_eq!(caption.text, "Before .ab) after");
        assert_eq!(caption.ruby.len(), 2);
        let first = &caption.ruby[0];
        assert_eq!(&caption.text[first.base.clone()], ".");
        assert_eq!(first.annotation.text, "אא");
        assert_eq!(
            first.annotation.runs[0].style.foreground,
            builtin_color("red").unwrap()
        );
        assert_eq!(first.position, RubyPosition::Under);
        let second = &caption.ruby[1];
        assert_eq!(&caption.text[second.base.clone()], "ab)");
        assert_eq!(second.annotation.text, "x");
    }

    #[test]
    fn nested_ruby_pairs_keep_byte_ranges_relative_to_their_base() {
        let caption = paint_text(
            "é <ruby><ruby>界<rt>in</rt></ruby>字<rt><ruby>outer<rt>far</rt></ruby></rt></ruby>",
            "",
            &[],
        );
        assert_eq!(caption.text, "é 界字");
        let [pair] = caption.ruby.as_slice() else {
            panic!("expected one outer pair")
        };
        assert_eq!(&caption.text[pair.base.clone()], "界字");
        assert_eq!(pair.nested_base[0].base, 0..3);
        assert_eq!(pair.nested_base[0].annotation.text, "in");
        assert_eq!(pair.annotation.text, "outer");
        assert_eq!(pair.annotation.ruby[0].annotation.text, "far");
    }

    #[test]
    fn region_rules_inherit_text_and_keep_backgrounds_and_track_styles_scoped() {
        let doc = donnatella_html::parse("<video id=selected></video><video></video>");
        let videos = doc.get_elements_by_tag_name("video");
        let page = CueStyleSheet::from_document_css(
            r#"video#selected::cue-region(#\31) {
                font: italic small-caps bold 9px/18px sans-serif;
                color: yellow;
                background-color: blue;
                opacity: .5;
            }
            ::cue-region(.unsupported) { visibility: hidden; }
            ::cue(b) { font-weight: normal; }"#,
            crate::ImageViewport {
                width: 320.0,
                height: Some(180.0),
                device_pixel_ratio: 1.0,
            },
        );
        let doc_styles = page.for_video(&doc, videos[0]);
        let mut file_styles = CueStyleSheet::default();
        file_styles.append(r"::cue-region(#\32) { color: lime; background-color: red; }");
        let one = CueStyleSheet::region(&[&doc_styles, &file_styles], "1");
        let two = CueStyleSheet::region(&[&doc_styles, &file_styles], "2");
        let outside_file = CueStyleSheet::region(&[&doc_styles], "2");
        let outside_video = CueStyleSheet::region(&[&page.for_video(&doc, videos[1])], "1");
        assert_eq!(one.font_metrics(320.0, 180.0), (9.0, Some(18.0)));
        assert_eq!(one.background, builtin_color("blue").unwrap());
        assert_eq!(one.opacity, 0.5);
        assert!(one.visible);
        assert_eq!(two.text.foreground, builtin_color("lime").unwrap());
        assert_eq!(two.background, builtin_color("red").unwrap());
        assert_eq!(outside_file.text.foreground, Color::WHITE);
        assert_eq!(outside_video.background, TextStyle::default().background);

        let caption = paint_text_with_defaults(
            "Region <b>text</b>",
            "",
            &[&doc_styles, &file_styles],
            CueTimestampPhase::default(),
            one.inherited_text().clone(),
        );
        assert_eq!(
            caption.runs[0].style.foreground,
            builtin_color("yellow").unwrap()
        );
        assert_eq!(
            caption.runs[0].style.background,
            TextStyle::default().background
        );
        assert!(
            caption.runs[0].style.bold
                && caption.runs[0].style.small_caps
                && caption.runs[0].style.italic
        );
        assert!(!caption.runs[1].style.bold);
        let ordinary = paint_text("Ordinary text", "", &[&doc_styles, &file_styles]);
        assert_eq!(ordinary.runs[0].style, TextStyle::default());
    }

    #[test]
    fn timestamps_style_nested_nodes_and_respect_timed_property_restrictions() {
        let text = "<00:00.000><c.before><b>early</b><00:02.000><i>middle</i></c> \
                    <00:04.000><c.after><i>late</i></c>";
        let mut sheet = CueStyleSheet::default();
        sheet.append(
            "::cue(:past) { color: red; font-weight: normal; font-style: normal; }
             ::cue(:future) { color: lime; }
             ::cue(.before:past i) { background-color: cyan; }
             ::cue(i), ::cue(.after:future i:future) { font-style: normal; }
             ::cue(.after i) { font-style: italic; }
             ::cue(b:not(:is(:future)):past) { color: blue; }",
        );
        let render =
            |seconds| super::paint_text(text, "", &[&sheet], CueTimestampPhase::at(text, seconds));
        let style_at = |caption: &StyledText, needle: &str| {
            let offset = caption.text.find(needle).unwrap();
            caption
                .runs
                .iter()
                .find(|run| run.bytes.contains(&offset))
                .unwrap()
                .style
                .clone()
        };
        let frame = render(1.0);
        assert_eq!(style_at(&frame, "early").foreground, Color::WHITE);
        assert_eq!(
            style_at(&frame, "middle").foreground,
            builtin_color("lime").unwrap()
        );
        assert!(style_at(&frame, "late").italic);
        let frame = render(2.0);
        assert_eq!(style_at(&frame, "middle").foreground, Color::WHITE);
        assert_eq!(style_at(&frame, "early").foreground, Color::WHITE);
        let frame = render(3.0);
        let early = style_at(&frame, "early");
        assert_eq!(early.foreground, builtin_color("blue").unwrap());
        assert!(early.bold);
        assert_eq!(
            style_at(&frame, "middle").background,
            TextStyle::default().background
        );
        let frame = render(5.0);
        let middle = style_at(&frame, "middle");
        assert_eq!(middle.foreground, builtin_color("red").unwrap());
        assert_eq!(middle.background, builtin_color("cyan").unwrap());
        assert_eq!(style_at(&frame, "late").foreground, Color::WHITE);
        assert_eq!(
            CueTimestampPhase::at(text, 2.1),
            CueTimestampPhase::at(text, 3.9)
        );
        assert_ne!(
            CueTimestampPhase::at(text, 2.0),
            CueTimestampPhase::at(text, 2.1)
        );
        assert!(
            parse_selector_list(&donnatella_css::Tokenizer::tokenize("div:not(:past)")).is_err()
        );
    }

    #[test]
    fn page_rules_match_their_video_and_cascade_with_track_styles() {
        let doc = donnatella_html::parse(
            "<main><video class=selected></video></main><video id=other></video><audio></audio>",
        );
        let videos = doc.get_elements_by_tag_name("video");
        let main = doc.get_elements_by_tag_name("main")[0];
        let styles = donnatella_css::compute_styles(&doc, "video::cue, main { color: red }");
        assert_eq!(styles[&main].get("color"), Some("red"));
        assert_ne!(styles[&videos[1]].get("color"), Some("red"));
        let audio = doc.get_elements_by_tag_name("audio")[0];
        let css = "
            ::cue { background: blue; }
            main > video.selected::cue { color: yellow; }
            #other::cue(b), main ::cue(b), p { color: red; }
            video.selected::cue(b) { color: fuchsia; }
            video.selected::cue(.blue) { color: blue !important; }
            ::cue, :unknown { background: black !important; }
            @media (min-width: 500px) {
                @media screen { video.selected::cue(b) { font-style: italic; } }
            }
            @media print { ::cue { background: white !important; } }
        ";
        let mut track = CueStyleSheet::default();
        track.append("::cue { background: green; } video::cue { background: black !important; }");
        let page = |width| {
            CueStyleSheet::from_document_css(
                css,
                crate::ImageViewport {
                    width,
                    height: None,
                    device_pixel_ratio: 1.0,
                },
            )
        };
        let selected = page(600.0).for_video(&doc, videos[0]);
        let selected = paint_text(
            "Root <b>bold</b> <b.blue>blue</b>",
            "",
            &[&selected, &track],
        );
        let root = &selected.runs[0].style;
        let bold = &selected.runs[1].style;
        let blue = &selected.runs[2].style;
        assert_eq!(root.foreground, builtin_color("yellow").unwrap());
        assert_eq!(root.background.g, 128);
        assert_eq!(bold.foreground, builtin_color("magenta").unwrap());
        assert!(bold.italic);
        assert_eq!(blue.foreground, builtin_color("blue").unwrap());

        let narrow = page(300.0).for_video(&doc, videos[0]);
        assert!(
            !paint_text("<b>bold</b>", "", &[&narrow]).runs[0]
                .style
                .italic
        );
        let other = page(600.0).for_video(&doc, videos[1]);
        assert_eq!(
            paint_text("<b>bold</b>", "", &[&other]).runs[0]
                .style
                .foreground,
            builtin_color("red").unwrap()
        );
        assert_eq!(page(600.0).for_video(&doc, audio), CueStyleSheet::default());
    }

    #[test]
    fn parses_safe_styled_runs_with_entities_voice_classes_and_cue_id() {
        let mut sheet = CueStyleSheet::default();
        sheet.append(
            "@import url(/external.css);
             ::cue { color: yellow; }
             ::cue(#intro) { color: aqua; }
             ::cue(v[voice=\"Guide\"] .accent) { color: blue !important; font-style: italic; }
             ::cue(.accent) { color: green; text-decoration: underline; }
             ::cue(.accent), ::cue(.other) { background-color: transparent; }",
        );
        let caption = paint_text(
            "Intro &copy; <v Guide><c.accent><b>Guide</b></c></v> <c.red.bg_blue>Alert</c>",
            "intro",
            &[&sheet],
        );
        assert_eq!(caption.text, "Intro © Guide Alert");
        let style_at = |needle: &str| {
            let offset = caption.text.find(needle).unwrap();
            &caption
                .runs
                .iter()
                .find(|run| run.bytes.contains(&offset))
                .unwrap()
                .style
        };
        assert_eq!(
            style_at("Intro").foreground,
            Color {
                r: 0,
                g: 255,
                b: 255,
                a: 1.0
            }
        );
        let guide = style_at("Guide");
        assert_eq!(
            guide.foreground,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 1.0
            }
        );
        assert_eq!(guide.background, Color::TRANSPARENT);
        assert!(guide.bold && guide.italic && guide.underline);
        let alert = style_at("Alert");
        assert_eq!(
            alert.foreground,
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 1.0
            }
        );
        assert_eq!(
            alert.background,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 1.0
            }
        );
    }

    #[test]
    fn applies_valid_style_blocks_only_to_their_own_track() {
        let file = super::super::parse(b"WEBVTT\n\nSTYLE\n::cue { color: red }\n\n00:00.000 --> 00:01.000\nFirst\n\nSTYLE\n::cue { color: blue }\n\n00:01.000 --> 00:02.000\nSecond").unwrap();
        let separate = super::super::parse(b"WEBVTT\n\n00:00.000 --> 00:02.000\nFirst").unwrap();
        let expected = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 1.0,
        };
        for cue in &file.cues {
            assert_eq!(
                paint_text(&cue.text, &cue.id, &[&file.styles]).runs[0]
                    .style
                    .foreground,
                expected
            );
        }
        let cue = &separate.cues[0];
        assert_eq!(
            paint_text(&cue.text, &cue.id, &[&separate.styles]).runs[0]
                .style
                .foreground,
            Color::WHITE
        );
    }
}
