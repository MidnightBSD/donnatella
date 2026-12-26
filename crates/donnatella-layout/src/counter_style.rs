//! Text representations for selected predefined CSS counter styles.
//!
//! Symbol sets and ranges follow CSS Counter Styles Level 3, sections 6.1 and 6.2.

use donnatella_css::{AtRuleBlock, Rule, Token};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

const LOWER_LATIN: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const LOWER_GREEK: &[char] = &[
    'α', 'β', 'γ', 'δ', 'ε', 'ζ', 'η', 'θ', 'ι', 'κ', 'λ', 'μ', 'ν', 'ξ', 'ο', 'π', 'ρ', 'σ', 'τ',
    'υ', 'φ', 'χ', 'ψ', 'ω',
];
const ROMAN: &[(i32, &str)] = &[
    (1000, "m"),
    (900, "cm"),
    (500, "d"),
    (400, "cd"),
    (100, "c"),
    (90, "xc"),
    (50, "l"),
    (40, "xl"),
    (10, "x"),
    (9, "ix"),
    (5, "v"),
    (4, "iv"),
    (1, "i"),
];

// Each group indexes the nonzero digits at one decimal place, most
// significant place first. Zero contributes no symbol.
const ARMENIAN: &[&str] = &["ՌՍՎՏՐՑՒՓՔ", "ՃՄՅՆՇՈՉՊՋ", "ԺԻԼԽԾԿՀՁՂ", "ԱԲԳԴԵԶԷԸԹ"];
const GEORGIAN: &[&str] = &["ჵ", "ჩცძწჭხჴჯჰ", "რსტჳფქღყშ", "იკლმნჲოპჟ", "აბგდევზჱთ"];

/// Return the unadorned counter text, using decimal for values outside a
/// supported style's range. An unrecognized name is left to the caller.
pub(crate) fn format_builtin(name: &str, ordinal: i32) -> Option<String> {
    let name = name.to_ascii_lowercase();
    let text = match name.as_str() {
        "decimal" => ordinal.to_string(),
        // An existing minus sign counts toward the two-character minimum.
        "decimal-leading-zero" => format!("{ordinal:02}"),
        "lower-alpha" | "lower-latin" | "upper-alpha" | "upper-latin" => {
            let text = alphabetic(ordinal, LOWER_LATIN.len(), |index| {
                char::from(LOWER_LATIN[index])
            });
            if name.starts_with("upper-") {
                text.to_ascii_uppercase()
            } else {
                text
            }
        }
        "lower-greek" => alphabetic(ordinal, LOWER_GREEK.len(), |index| LOWER_GREEK[index]),
        "lower-roman" | "upper-roman" => {
            let text = roman(ordinal);
            if name == "upper-roman" {
                text.to_ascii_uppercase()
            } else {
                text
            }
        }
        "armenian" | "upper-armenian" | "lower-armenian" => {
            let text = additive_decimal(ordinal, 9999, ARMENIAN);
            if name == "lower-armenian" {
                text.to_lowercase()
            } else {
                text
            }
        }
        "georgian" => additive_decimal(ordinal, 19999, GEORGIAN),
        _ => return None,
    };
    Some(text)
}

fn alphabetic(ordinal: i32, radix: usize, symbol: impl Fn(usize) -> char) -> String {
    if ordinal < 1 {
        return ordinal.to_string();
    }

    let mut value = ordinal as usize;
    let mut reversed = Vec::new();
    // This is bijective base-radix numbering: every digit is in 1..=radix.
    while value != 0 {
        value -= 1;
        reversed.push(symbol(value % radix));
        value /= radix;
    }
    reversed.into_iter().rev().collect()
}

fn roman(mut ordinal: i32) -> String {
    if !(1..=3999).contains(&ordinal) {
        return ordinal.to_string();
    }

    let mut text = String::new();
    for (weight, symbol) in ROMAN {
        for _ in 0..ordinal / weight {
            text.push_str(symbol);
        }
        ordinal %= weight;
    }
    text
}

fn additive_decimal(ordinal: i32, maximum: i32, symbols: &[&str]) -> String {
    if !(1..=maximum).contains(&ordinal) {
        return ordinal.to_string();
    }

    let digits = ordinal.to_string();
    let places = &symbols[symbols.len() - digits.len()..];
    let mut text = String::new();
    for (digit, symbols) in digits.bytes().zip(places) {
        if digit != b'0' {
            let index = usize::from(digit - b'1');
            text.push(symbols.chars().nth(index).expect("predefined digit symbol"));
        }
    }
    text
}

#[derive(Clone)]
enum Algorithm {
    Builtin(String),
    Cyclic(Arc<[String]>),
    Symbolic(Arc<[String]>),
    Fixed(i32, Arc<[String]>),
}

impl Algorithm {
    fn representation(&self, ordinal: i32) -> Option<String> {
        let ordinal_wide = i64::from(ordinal);
        match self {
            Self::Builtin(name) => match builtin_bullet(name) {
                Some(bullet) => Some(bullet.into()),
                None if builtin_accepts(name, ordinal) => format_builtin(name, ordinal),
                None => None,
            },
            Self::Cyclic(symbols) => {
                let index = (ordinal_wide - 1).rem_euclid(symbols.len() as i64);
                Some(symbols[index as usize].clone())
            }
            Self::Symbolic(symbols) => {
                let index = ordinal_wide.unsigned_abs().checked_sub(1)? as usize;
                let symbol = &symbols[index % symbols.len()];
                let repeats = index / symbols.len() + 1;
                // CSS allows fallback for representations over 60 codepoints.
                let sign = if ordinal < 0 { "-" } else { "" };
                if symbol.is_empty() {
                    return Some(sign.into());
                }
                let length = symbol
                    .chars()
                    .take(61)
                    .count()
                    .saturating_mul(repeats)
                    .saturating_add(sign.len());
                if length > 60 {
                    return None;
                }
                Some(format!("{sign}{}", symbol.repeat(repeats)))
            }
            Self::Fixed(first, symbols) => {
                let index = usize::try_from(ordinal_wide - i64::from(*first)).ok()?;
                symbols.get(index).cloned()
            }
        }
    }
}

fn builtin_bullet(name: &str) -> Option<&'static str> {
    match name {
        "disc" => Some("•"),
        "circle" => Some("◦"),
        "square" => Some("▪"),
        _ => None,
    }
}

fn builtin_accepts(name: &str, ordinal: i32) -> bool {
    match name {
        "lower-roman" | "upper-roman" => (1..=3999).contains(&ordinal),
        "armenian" | "upper-armenian" | "lower-armenian" => (1..=9999).contains(&ordinal),
        "georgian" => (1..=19999).contains(&ordinal),
        "lower-alpha" | "lower-latin" | "upper-alpha" | "upper-latin" | "lower-greek" => {
            ordinal >= 1
        }
        _ => true,
    }
}

fn canonical_name(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|byte| byte.is_ascii_uppercase())
        && (format_builtin(name, 1).is_some()
            || builtin_bullet(&name.to_ascii_lowercase()).is_some()
            || name.eq_ignore_ascii_case("disclosure-open")
            || name.eq_ignore_ascii_case("disclosure-closed"))
    {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

type Ranges = Arc<[RangeInclusive<i32>]>;

#[derive(Clone)]
struct Style {
    algorithm: Algorithm,
    ranges: Option<Ranges>,
    prefix: Arc<str>,
    suffix: Arc<str>,
    fallback: Arc<str>,
}

impl Style {
    fn new(algorithm: Algorithm) -> Self {
        Self {
            algorithm,
            ranges: None,
            prefix: "".into(),
            suffix: ". ".into(),
            fallback: "decimal".into(),
        }
    }

    fn builtin(name: &str) -> Self {
        let name = canonical_name(name);
        let bullet = builtin_bullet(&name).is_some();
        let mut style = if bullet || format_builtin(&name, 1).is_some() {
            Self::new(Algorithm::Builtin(name.into_owned()))
        } else {
            Self::new(Algorithm::Builtin("decimal".into()))
        };
        if bullet {
            style.suffix = " ".into();
        }
        style
    }

    fn generate(&self, ordinal: i32) -> Option<String> {
        if self
            .ranges
            .as_ref()
            .is_some_and(|ranges| !ranges.iter().any(|range| range.contains(&ordinal)))
        {
            return None;
        }
        if self.ranges.is_none() && matches!(self.algorithm, Algorithm::Symbolic(_)) && ordinal < 1
        {
            return None;
        }
        self.algorithm.representation(ordinal)
    }

    fn with_descriptors(mut self, descriptors: &Descriptors) -> Self {
        if let Some(range) = &descriptors.range {
            self.ranges = range.clone();
        }
        if let Some(prefix) = &descriptors.prefix {
            self.prefix = Arc::clone(prefix);
        }
        if let Some(suffix) = &descriptors.suffix {
            self.suffix = Arc::clone(suffix);
        }
        if let Some(fallback) = &descriptors.fallback {
            self.fallback = Arc::clone(fallback);
        }
        self
    }
}

#[derive(Default)]
struct Descriptors {
    // No declaration inherits the extended style's range. `auto` explicitly
    // clears a custom range and leaves the algorithm's own limits in place.
    range: Option<Option<Ranges>>,
    prefix: Option<Arc<str>>,
    suffix: Option<Arc<str>>,
    fallback: Option<Arc<str>>,
}

enum Source {
    Extends(String),
    Own(Algorithm),
}

enum System {
    Extends(String),
    Cyclic,
    Symbolic,
    Fixed(i32),
    Unsupported,
}

struct Definition {
    source: Source,
    descriptors: Descriptors,
}

fn custom_ident(text: &str) -> bool {
    !matches!(
        text.to_ascii_lowercase().as_str(),
        "default" | "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}

fn style_name(token: &Token) -> Option<Cow<'_, str>> {
    match token {
        Token::Ident(name) if custom_ident(name) && !name.eq_ignore_ascii_case("none") => {
            Some(canonical_name(name))
        }
        _ => None,
    }
}

fn symbol(token: &Token) -> Option<&str> {
    match token {
        Token::Str(text) => Some(text),
        Token::Ident(text) if custom_ident(text) => Some(text),
        _ => None,
    }
}

fn integer(token: &Token) -> Option<i32> {
    let Token::Number(number) = token else {
        return None;
    };
    if number.fract() != 0.0 {
        return None;
    }
    Some(*number as i32)
}

fn system(tokens: &[&Token]) -> Option<System> {
    let Some(Token::Ident(name)) = tokens.first() else {
        return None;
    };
    match (name.to_ascii_lowercase().as_str(), &tokens[1..]) {
        ("extends", [name]) => Some(System::Extends(style_name(name)?.into_owned())),
        ("cyclic", []) => Some(System::Cyclic),
        ("fixed", []) => Some(System::Fixed(1)),
        ("fixed", [first]) => Some(System::Fixed(integer(first)?)),
        ("symbolic", []) => Some(System::Symbolic),
        ("numeric" | "alphabetic" | "additive", []) => Some(System::Unsupported),
        _ => None,
    }
}

fn ranges(tokens: &[&Token]) -> Option<Option<Ranges>> {
    let infinite = |token: &Token| matches!(token, Token::Ident(name) if name.eq_ignore_ascii_case("infinite"));
    if matches!(tokens, [Token::Ident(name)] if name.eq_ignore_ascii_case("auto")) {
        return Some(None);
    }
    let values = tokens
        .split(|token| matches!(token, Token::Delim(',')))
        .map(|pair| {
            let [lower, upper] = pair else {
                return None;
            };
            let lower = if infinite(lower) {
                i32::MIN
            } else {
                integer(lower)?
            };
            let upper = if infinite(upper) {
                i32::MAX
            } else {
                integer(upper)?
            };
            (lower <= upper).then_some(lower..=upper)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Some(values.into()))
}

fn definition(rule: &Rule) -> Option<(String, Definition)> {
    let Rule::At(at) = rule else { return None };
    if !at.name.eq_ignore_ascii_case("counter-style") {
        return None;
    }
    let mut prelude = at
        .prelude
        .iter()
        .filter(|token| !matches!(token, Token::WhiteSpace));
    let name = style_name(prelude.next()?)?;
    if prelude.next().is_some()
        || matches!(
            name.as_ref(),
            "decimal" | "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed"
        )
    {
        return None;
    }
    let AtRuleBlock::Declarations(declarations) = &at.block else {
        return None;
    };
    let mut descriptors = Descriptors::default();
    let mut choice = System::Symbolic;
    let mut symbols: Option<Arc<[String]>> = None;
    for declaration in declarations
        .iter()
        .filter(|declaration| !declaration.important)
    {
        let tokens: Vec<_> = declaration
            .value
            .iter()
            .filter(|token| !matches!(token, Token::WhiteSpace))
            .collect();
        match (declaration.name.as_str(), tokens.as_slice()) {
            ("system", tokens) => {
                if let Some(parsed) = system(tokens) {
                    choice = parsed;
                }
            }
            ("symbols", tokens) if !tokens.is_empty() => {
                if let Some(parsed) = tokens
                    .iter()
                    .map(|token| symbol(token).map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                {
                    symbols = Some(parsed.into());
                }
            }
            ("prefix" | "suffix", [token]) => {
                if let Some(text) = symbol(token) {
                    if declaration.name == "prefix" {
                        descriptors.prefix = Some(text.into());
                    } else {
                        descriptors.suffix = Some(text.into());
                    }
                }
            }
            ("fallback", [token]) => {
                if let Some(name) = style_name(token) {
                    descriptors.fallback = Some(name.as_ref().into());
                }
            }
            ("range", tokens) => {
                if let Some(parsed) = ranges(tokens) {
                    descriptors.range = Some(parsed);
                }
            }
            _ => {}
        }
    }
    let source = match choice {
        System::Extends(name) if symbols.is_none() => Source::Extends(name),
        System::Cyclic => Source::Own(Algorithm::Cyclic(symbols?)),
        System::Symbolic => Source::Own(Algorithm::Symbolic(symbols?)),
        System::Fixed(first) => Source::Own(Algorithm::Fixed(first, symbols?)),
        _ => return None,
    };
    Some((
        name.into_owned(),
        Definition {
            source,
            descriptors,
        },
    ))
}

/// Author counter styles belonging to one document's active style rules.
#[derive(Default)]
pub(crate) struct CounterStyles {
    styles: BTreeMap<String, Style>,
}

impl CounterStyles {
    /// Collect active rules in cascade order. A valid later definition
    /// replaces the entire earlier definition rather than merging descriptors.
    pub(crate) fn from_rules<'a>(rules: impl IntoIterator<Item = &'a Rule>) -> Self {
        let definitions: BTreeMap<_, _> = rules.into_iter().filter_map(definition).collect();
        let mut styles: BTreeMap<String, Style> = BTreeMap::new();
        for name in definitions.keys() {
            if styles.contains_key(name) {
                continue;
            }
            let mut chain: Vec<&str> = Vec::new();
            let mut positions = BTreeMap::new();
            let mut current = name.as_str();
            let mut base = loop {
                if let Some(style) = styles.get(current) {
                    break style.clone();
                }
                let Some(definition) = definitions.get(current) else {
                    break Style::builtin(current);
                };
                if let Some(start) = positions.insert(current, chain.len()) {
                    // Each member of an extends cycle independently extends decimal.
                    for member in chain.drain(start..) {
                        let style = Style::builtin("decimal")
                            .with_descriptors(&definitions[member].descriptors);
                        styles.insert(member.into(), style);
                    }
                    break styles[current].clone();
                }
                match &definition.source {
                    Source::Extends(parent) => {
                        chain.push(current);
                        current = parent;
                    }
                    Source::Own(algorithm) => {
                        let style =
                            Style::new(algorithm.clone()).with_descriptors(&definition.descriptors);
                        styles.insert(current.into(), style.clone());
                        break style;
                    }
                }
            };
            for member in chain.into_iter().rev() {
                base = base.with_descriptors(&definitions[member].descriptors);
                styles.insert(member.into(), base.clone());
            }
        }
        Self { styles }
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.styles.contains_key(canonical_name(name).as_ref())
    }

    /// Format generated counter contents without marker affixes.
    pub(crate) fn representation(&self, name: &str, ordinal: i32) -> String {
        if name.eq_ignore_ascii_case("none") {
            return String::new();
        }
        let name = canonical_name(name);
        let mut current = name.as_ref();
        let mut visited = BTreeSet::new();
        while let Some(style) = self.styles.get(current) {
            if !visited.insert(current) {
                return ordinal.to_string();
            }
            if let Some(text) = style.generate(ordinal) {
                return text;
            }
            current = &style.fallback;
        }
        Style::builtin(current)
            .generate(ordinal)
            .unwrap_or_else(|| ordinal.to_string())
    }

    /// Format the default marker, keeping the requested style's affixes even
    /// when its representation comes from a fallback.
    pub(crate) fn marker(&self, name: &str, ordinal: i32) -> String {
        if name.eq_ignore_ascii_case("none") {
            return String::new();
        }
        let canonical = canonical_name(name);
        let builtin;
        let style = if let Some(style) = self.styles.get(canonical.as_ref()) {
            style
        } else {
            builtin = Style::builtin(&canonical);
            &builtin
        };
        format!(
            "{}{}{}",
            style.prefix,
            self.representation(name, ordinal),
            style.suffix
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{format_builtin, CounterStyles};
    use donnatella_css::parse_stylesheet;

    fn styles(css: &str) -> CounterStyles {
        CounterStyles::from_rules(&parse_stylesheet(css).rules)
    }

    fn check(name: &str, cases: &[(i32, &str)]) {
        for &(ordinal, expected) in cases {
            assert_eq!(
                format_builtin(name, ordinal).as_deref(),
                Some(expected),
                "{name}, ordinal {ordinal}",
            );
        }
    }

    #[test]
    fn decimal_padding_counts_the_minus_sign() {
        check("decimal", &[(0, "0"), (i32::MIN, "-2147483648")]);
        check(
            "decimal-leading-zero",
            &[
                (0, "00"),
                (9, "09"),
                (10, "10"),
                (-9, "-9"),
                (i32::MIN, "-2147483648"),
            ],
        );
    }

    #[test]
    fn alphabetic_styles_roll_over_and_fall_back_for_nonpositive_ordinals() {
        check(
            "lower-alpha",
            &[
                (-1, "-1"),
                (0, "0"),
                (26, "z"),
                (27, "aa"),
                (702, "zz"),
                (703, "aaa"),
            ],
        );
        check("LOWER-LATIN", &[(28, "ab")]);
        check("upper-alpha", &[(27, "AA")]);
        check("upper-latin", &[(52, "AZ")]);
        check(
            "lower-greek",
            &[(0, "0"), (17, "ρ"), (18, "σ"), (24, "ω"), (25, "αα")],
        );
    }

    #[test]
    fn roman_styles_use_subtractive_forms_and_their_defined_range() {
        check(
            "lower-roman",
            &[(-1, "-1"), (0, "0"), (49, "xlix"), (944, "cmxliv")],
        );
        check("upper-roman", &[(3999, "MMMCMXCIX"), (4000, "4000")]);
    }

    #[test]
    fn armenian_and_georgian_use_additive_symbols_and_decimal_fallback() {
        check(
            "armenian",
            &[
                (0, "0"),
                (1865, "ՌՊԿԵ"),
                (7005, "ՒԵ"),
                (9999, "ՔՋՂԹ"),
                (10000, "10000"),
            ],
        );
        check("upper-armenian", &[(222, "ՄԻԲ")]);
        check("lower-armenian", &[(9999, "քջղթ")]);
        check(
            "georgian",
            &[
                (-19, "-19"),
                (8, "ჱ"),
                (460, "ჳჲ"),
                (10000, "ჵ"),
                (19999, "ჵჰშჟთ"),
                (20000, "20000"),
            ],
        );
    }

    #[test]
    fn unknown_styles_are_left_to_the_caller() {
        assert_eq!(format_builtin("custom-style", 1), None);
    }

    #[test]
    fn custom_styles_extend_builtin_algorithms_and_inherit_descriptors() {
        let styles = styles(
            r#"
            @counter-style my-disc { system: extends DISC; }
            @counter-style first { system: extends decimal-leading-zero; prefix: "["; suffix: "] "; }
            @counter-style second { system: extends first; suffix: "!"; }
            "#,
        );
        assert!(styles.contains("my-disc"));
        assert!(!styles.contains("MY-DISC"));
        assert_eq!(styles.representation("my-disc", 0), "•");
        assert_eq!(styles.marker("my-disc", 0), "• ");
        assert_eq!(styles.marker("second", 5), "[05!");
        assert_eq!(styles.representation("second", 5), "05");
        assert_eq!(styles.marker("missing", 5), "5. ");
    }

    #[test]
    fn last_valid_definition_replaces_the_whole_style() {
        let styles = styles(
            r#"
            @counter-style label { system: extends alpha; prefix: "["; }
            @counter-style label {
                system: extends lower-roman;
                system: nonsense;
                suffix: "!";
                suffix: "ignored" "invalid";
            }
            @counter-style label { system: cyclic; }
            @counter-style decimal { system: extends lower-roman; suffix: "!"; }
            @counter-style UPPER-ROMAN { system: fixed; symbols: one; }
            "#,
        );
        assert_eq!(styles.marker("label", 4), "iv!");
        assert_eq!(styles.marker("decimal", 4), "4. ");
        assert_eq!(styles.marker("upper-roman", 1), "one. ");
    }

    #[test]
    fn fixed_and_cyclic_styles_handle_the_full_signed_counter_range() {
        let styles = styles(
            r#"
            @counter-style labels { system: fixed -1; symbols: negative zero positive; }
            @counter-style loop { system: cyclic; symbols: "A" "B"; range: infinite 3; }
            "#,
        );
        assert_eq!(styles.representation("labels", -1), "negative");
        assert_eq!(styles.representation("labels", 0), "zero");
        assert_eq!(styles.representation("labels", 1), "positive");
        assert_eq!(styles.representation("labels", 2), "2");
        assert_eq!(styles.representation("labels", i32::MAX), "2147483647");
        assert_eq!(styles.representation("loop", i32::MIN), "B");
        assert_eq!(styles.representation("loop", 3), "A");
        assert_eq!(styles.representation("loop", 4), "4");
    }

    #[test]
    fn default_symbolic_styles_repeat_up_to_the_representation_limit() {
        let styles = styles(
            r#"
            @counter-style repeat { symbols: "AB" "ç"; }
            @counter-style signed { system: extends repeat; range: -4 4; }
            "#,
        );
        assert_eq!(styles.representation("repeat", 3), "ABAB");
        assert_eq!(styles.representation("repeat", 60), "ç".repeat(30));
        assert_eq!(styles.representation("repeat", 61), "61");
        assert_eq!(styles.representation("repeat", -4), "-4");
        assert_eq!(styles.representation("signed", -4), "-çç");
    }

    #[test]
    fn fallback_uses_the_requested_styles_marker_affixes() {
        let styles = styles(
            r#"
            @counter-style small { system: fixed; symbols: one; prefix: "["; suffix: "]"; fallback: lower-roman; }
            @counter-style narrow { system: extends small; range: 1 1; }
            @counter-style wide { system: extends narrow; range: auto; }
            @counter-style roman { system: extends upper-roman; fallback: lower-alpha; }
            "#,
        );
        assert_eq!(styles.representation("small", 2), "ii");
        assert_eq!(styles.marker("small", 2), "[ii]");
        assert_eq!(styles.marker("wide", 1), "[one]");
        assert_eq!(styles.representation("roman", 4000), "ewv");
    }

    #[test]
    fn custom_style_cycles_use_decimal_without_inheriting_cyclic_descriptors() {
        let styles = styles(
            r#"
            @counter-style first { system: extends second; prefix: "A"; }
            @counter-style second { system: extends first; suffix: "B"; }
            @counter-style other { system: extends second; prefix: "C"; }
            @counter-style short { system: fixed; symbols: one; fallback: longer; suffix: "!"; }
            @counter-style longer { system: fixed 2; symbols: two; fallback: short; }
            "#,
        );
        assert_eq!(styles.marker("first", 3), "A3. ");
        assert_eq!(styles.marker("second", 3), "3B");
        assert_eq!(styles.marker("other", 3), "C3B");
        assert_eq!(styles.marker("short", 2), "two!");
        assert_eq!(styles.marker("short", 3), "3!");
    }
}
