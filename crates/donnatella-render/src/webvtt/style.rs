//! Compute caption text runs from WebVTT markup and file-scoped cue styles.

use std::ops::Range;

use donnatella_css::{
    Color, Declaration, PseudoState, Rule, Selector, Specificity, Token, matches_selector,
    normalize_family_list, parse_color, parse_selector_list, parse_stylesheet, tokens_to_string,
};
use donnatella_dom::{Document, NodeId, NodeKind};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CueStyleSheet(Vec<CueRule>);

#[derive(Clone, Debug, PartialEq)]
struct CueRule {
    selectors: Vec<Target>,
    declarations: Vec<(bool, Property)>,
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
        for rule in parse_stylesheet(css).rules {
            let Rule::Qualified(rule) = rule else {
                continue;
            };
            let Some(selectors) = cue_selectors(&rule.prelude) else {
                continue;
            };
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

    fn apply(&self, doc: &Document, root: NodeId, node: NodeId, style: &mut TextStyle) {
        let state = PseudoState::default();
        let mut cascade = Vec::new();
        for rule in &self.0 {
            let specificity = rule
                .selectors
                .iter()
                .filter_map(|selector| match selector {
                    Target::Root if node == root => Some(Specificity::ZERO),
                    Target::Node(selector) if matches_selector(doc, node, selector, &state) => {
                        Some(selector.specificity())
                    }
                    _ => None,
                })
                .max();
            if let Some(specificity) = specificity {
                cascade.extend(
                    rule.declarations
                        .iter()
                        .map(|(important, value)| ((*important, specificity), value)),
                );
            }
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

fn cue_selectors(mut tokens: &[Token]) -> Option<Vec<Target>> {
    let mut selectors = Vec::new();
    loop {
        let [Token::Delim(':'), Token::Delim(':'), cue, rest @ ..] = trim(tokens) else {
            return None;
        };
        tokens = match cue {
            Token::Ident(name) if name.eq_ignore_ascii_case("cue") => {
                selectors.push(Target::Root);
                rest
            }
            Token::Function(name) if name.eq_ignore_ascii_case("cue") => {
                let mut depth = 0;
                let end = rest.iter().position(|token| match token {
                    Token::Function(_) | Token::Delim('(') => {
                        depth += 1;
                        false
                    }
                    Token::Delim(')') if depth == 0 => true,
                    Token::Delim(')') => {
                        depth -= 1;
                        false
                    }
                    _ => false,
                })?;
                let mut nodes = parse_selector_list(&rest[..end]).ok()?;
                if nodes.len() != 1 || nodes[0].pseudo_element().is_some() {
                    return None;
                }
                selectors.push(Target::Node(nodes.remove(0)));
                &rest[end + 1..]
            }
            _ => return None,
        };
        match trim(tokens) {
            [] => return Some(selectors),
            [Token::Delim(','), rest @ ..] => tokens = rest,
            _ => return None,
        }
    }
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

pub(super) fn paint_text(text: &str, id: &str, sheet: &CueStyleSheet) -> StyledText {
    let mut doc = Document::new();
    let root = donnatella_html::webvtt::cue_style_tree(&mut doc, id, text);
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
                sheet.apply(&doc, root, node, &mut style);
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
            &sheet,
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
                paint_text(&cue.text, &cue.id, &file.styles).runs[0]
                    .style
                    .foreground,
                expected
            );
        }
        let cue = &separate.cues[0];
        assert_eq!(
            paint_text(&cue.text, &cue.id, &separate.styles).runs[0]
                .style
                .foreground,
            Color::WHITE
        );
    }
}
