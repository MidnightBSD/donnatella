//! Compute caption text runs from WebVTT markup and cue styles.

use std::{collections::HashMap, ops::Range};

use donnatella_css::{
    matches_screen_media, matches_selector, normalize_family_list, parse_color,
    parse_selector_list, parse_stylesheet, tokens_to_string, AtRuleBlock, Color, CueTiming,
    Declaration, PseudoElement, PseudoState, Rule, Selector, Specificity, Token,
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
}

#[derive(Clone, Debug, PartialEq)]
enum Property {
    Foreground(Color),
    Background(Color),
    Bold(bool),
    Italic(bool),
    Family(String),
    Decoration {
        underline: bool,
        strike: bool,
        overline: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub foreground: Color,
    pub background: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub overline: bool,
    pub family: Option<String>,
    pub language: Option<String>,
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
            underline: false,
            strike: false,
            overline: false,
            family: None,
            language: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TextRun {
    pub bytes: Range<usize>,
    pub style: TextStyle,
}

#[derive(Default)]
pub struct StyledText {
    pub text: String,
    pub runs: Vec<TextRun>,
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
            let declarations: Vec<_> = rule
                .block
                .iter()
                .filter_map(|declaration| Some((declaration.important, property(declaration)?)))
                .collect();
            if !declarations.is_empty() {
                self.0.push(CueRule {
                    selectors,
                    declarations,
                });
            }
        }
    }

    fn apply(
        sheets: &[&Self],
        doc: &Document,
        root: NodeId,
        node: NodeId,
        state: &PseudoState<'_>,
        style: &mut TextStyle,
    ) {
        let mut cascade = Vec::new();
        for rule in sheets.iter().flat_map(|sheet| &sheet.0) {
            let mut specificity = None;
            let mut font_specificity = None;
            for selector in rule
                .selectors
                .iter()
                .filter(|selector| match &selector.target {
                    Target::Root => node == root,
                    Target::Node(selector) => matches_selector(doc, node, selector, state),
                })
            {
                let rank = Some(selector.specificity);
                specificity = specificity.max(rank);
                if !selector.timed {
                    font_specificity = font_specificity.max(rank);
                }
            }
            cascade.extend(rule.declarations.iter().filter_map(|(important, value)| {
                let rank = match value {
                    Property::Bold(_) | Property::Italic(_) | Property::Family(_) => {
                        font_specificity
                    }
                    _ => specificity,
                }?;
                Some(((*important, rank), value))
            }));
        }
        // Stable sorting preserves declaration and rule order at equal priority.
        cascade.sort_by_key(|(priority, _)| *priority);
        for (_, value) in cascade {
            match value {
                Property::Foreground(color) => style.foreground = *color,
                Property::Background(color) => style.background = *color,
                Property::Bold(value) => style.bold = *value,
                Property::Italic(value) => style.italic = *value,
                Property::Family(family) => style.family = Some(family.clone()),
                Property::Decoration {
                    underline,
                    strike,
                    overline,
                } => {
                    style.underline = *underline;
                    style.strike = *strike;
                    style.overline = *overline;
                }
            }
        }
    }
}

fn cue_selectors(tokens: &[Token], document: bool) -> Option<Vec<CueSelector>> {
    let selectors = parse_selector_list(tokens).ok()?;
    let mut cues = Vec::new();
    for mut selector in selectors {
        if selector.pseudo_element() != Some(&PseudoElement::Cue) {
            if !document {
                return None;
            }
            continue;
        }
        let specificity = selector.specificity();
        let last = selector
            .compounds
            .last_mut()
            .expect("parsed selector has a compound");
        let target = last
            .cue_selector
            .take()
            .map_or(Target::Root, |arg| Target::Node(*arg));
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

fn property(declaration: &Declaration) -> Option<Property> {
    let tokens = trim(&declaration.value);
    match declaration.name.as_str() {
        "color" => parse_color(tokens).map(Property::Foreground),
        "background" | "background-color" => parse_color(tokens).map(Property::Background),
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
    let mut doc = Document::new();
    let root = donnatella_html::webvtt::cue_style_tree(&mut doc, id, text);
    let timings = cue_timings(&doc, root, phase);
    let state = PseudoState {
        cue_timing: Some(&timings),
        ..PseudoState::default()
    };
    let mut output = StyledText::default();
    let mut stack = vec![(root, TextStyle::default())];
    let mut whitespace = false;
    while let Some((node, mut style)) = stack.pop() {
        match doc.kind(node) {
            NodeKind::Element { name, .. } => {
                match name.as_str() {
                    "b" => style.bold = true,
                    "i" => style.italic = true,
                    "u" => style.underline = true,
                    "lang" => style.language = doc.get_attribute(node, "lang").map(str::to_owned),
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
                stack.extend(
                    doc.children(node)
                        .iter()
                        .rev()
                        .map(|&child| (child, style.clone())),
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
