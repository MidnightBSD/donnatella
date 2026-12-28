//! Resolve the implicit list-item counter in document order, before box fixups.

use std::collections::BTreeMap;

use donnatella_css::counters::{counter_name, parse_counter_values, CounterProperty as Property};
use donnatella_css::{ComputedStyle, PseudoElement, Token, Tokenizer};
use donnatella_dom::{Document, Namespace, NodeId, NodeKind, DOCUMENT_NODE};

use crate::box_tree::{list_display, PseudoStyles};
use crate::counter_style::CounterStyles;

const LIST_ITEM: &str = "list-item";

#[derive(Clone, Copy)]
enum Change {
    Reset { reversed: bool, start: Option<i64> },
    Increment(i32),
    Set(i32),
}

struct Directive {
    name: String,
    change: Change,
}

fn parse_directives(value: &str, property: Property) -> Option<Vec<Directive>> {
    if value.eq_ignore_ascii_case("initial") || value.eq_ignore_ascii_case("unset") {
        return Some(Vec::new());
    }
    let tokens = Tokenizer::tokenize(value);
    let values = parse_counter_values(&tokens, property)?;
    let mut directives = Vec::<Directive>::new();
    for value in values {
        let change = match property {
            Property::Reset => {
                directives.retain(|directive| directive.name != value.name);
                Change::Reset {
                    reversed: value.reversed,
                    start: value.integer.map(i64::from).or((!value.reversed).then_some(0)),
                }
            }
            Property::Increment => Change::Increment(value.integer.unwrap_or(1)),
            Property::Set => Change::Set(value.integer.unwrap_or(0)),
        };
        directives.push(Directive { name: value.name.into(), change });
    }
    Some(directives)
}

fn html_hint(doc: &Document, node: NodeId, property: Property) -> Option<Directive> {
    let NodeKind::Element {
        name,
        namespace: Namespace::Html,
        ..
    } = doc.kind(node)
    else {
        return None;
    };
    let change = match (property, name.as_str()) {
        (Property::Reset, "ol") => {
            let reversed = doc.has_attribute(node, "reversed");
            let start = doc
                .get_attribute(node, "start")
                .and_then(donnatella_dom::parse_html_integer)
                .map(i64::from);
            let start = if reversed {
                start.map(|value| value + 1)
            } else {
                Some(start.unwrap_or(1) - 1)
            };
            Change::Reset { reversed, start }
        }
        (Property::Reset, "ul" | "menu") => Change::Reset {
            reversed: false,
            start: Some(0),
        },
        (Property::Set, "li") => {
            Change::Set(doc.get_attribute(node, "value").and_then(donnatella_dom::parse_html_integer)?)
        }
        _ => return None,
    };
    Some(Directive {
        name: LIST_ITEM.into(),
        change,
    })
}

fn directives(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    mut node: NodeId,
    property: Property,
) -> Vec<Directive> {
    loop {
        let value = styles
            .get(&node)
            .and_then(|style| style.get(property.name()));
        match value {
            Some(value) if value.eq_ignore_ascii_case("inherit") => {
                let Some(parent) = doc.flat_parent(node) else {
                    return Vec::new();
                };
                node = parent;
            }
            _ => {
                return value
                    .and_then(|value| parse_directives(value, property))
                    .unwrap_or_else(|| html_hint(doc, node, property).into_iter().collect())
            }
        }
    }
}

struct Instance {
    name: String,
    scope_parent: Option<NodeId>,
    reversed: bool,
    start: Option<i64>,
    reversed_sum: i64,
    last_nonzero: i64,
}

impl Instance {
    fn track_reversed_change(&mut self, delta: i64, set: Option<i32>) {
        if !self.reversed || self.start.is_some() {
            return;
        }
        if delta != 0 {
            self.last_nonzero = -delta;
        }
        if let Some(value) = set {
            self.start = Some(self.reversed_sum + i64::from(value) + self.last_nonzero);
        } else {
            self.reversed_sum -= delta;
        }
    }

    fn initial_value(&self) -> i64 {
        self.start.unwrap_or(self.reversed_sum + self.last_nonzero)
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Increment(usize, i32),
    Set(usize, i32),
}

#[derive(Clone, Copy)]
enum Quote {
    Open,
    Close,
    NoOpen,
    NoClose,
}

impl Quote {
    fn parse(keyword: &str) -> Option<Self> {
        match keyword.to_ascii_lowercase().as_str() {
            "open-quote" => Some(Self::Open),
            "close-quote" => Some(Self::Close),
            "no-open-quote" => Some(Self::NoOpen),
            "no-close-quote" => Some(Self::NoClose),
            _ => None,
        }
    }

    fn append(self, depth: &mut usize, pairs: &[String], text: &mut String) {
        let closing = matches!(self, Self::Close | Self::NoClose);
        if closing {
            if *depth == 0 {
                return;
            }
            *depth -= 1;
        }
        if !pairs.is_empty() && matches!(self, Self::Open | Self::Close) {
            let index = (*depth).min(pairs.len() / 2 - 1) * 2 + usize::from(closing);
            text.push_str(&pairs[index]);
        }
        if !closing {
            *depth += 1;
        }
    }
}

fn language(doc: &Document, mut node: Option<NodeId>) -> &str {
    while let Some(id) = node {
        if let Some(attrs) = doc.attributes(id) {
            let xml = attrs.iter().find(|attr| {
                (attr.name == "lang" && attr.namespace == Some(Namespace::Xml))
                    || attr.name == "xml:lang"
            });
            let html = attrs.iter().find(|attr| attr.name == "lang" && attr.namespace.is_none());
            if let Some(attr) = xml.or(html) {
                return &attr.value;
            }
        }
        node = doc.flat_parent(id);
    }
    ""
}

fn automatic_quotes(language: &str) -> [&'static str; 4] {
    let language = language.to_ascii_lowercase();
    let mut subtags = language.split('-');
    let primary = subtags.next().unwrap_or_default();
    // Region subtags can follow a script subtag, and extensions start with a singleton.
    let mut subtags = subtags.take_while(|subtag| subtag.len() > 1);
    match primary {
        "am" | "fa" => ["«", "»", "‹", "›"],
        "ar" => ["”", "“", "’", "‘"],
        "de" if subtags.any(|part| part == "ch" || part == "li") => ["«", "»", "‹", "›"],
        "de" => ["„", "“", "‚", "‘"],
        "el" => ["«", "»", "“", "”"],
        "fi" | "he" | "sv" => ["”", "”", "’", "’"],
        "fr" if subtags.any(|part| part == "ch") => ["«", "»", "‹", "›"],
        "fr" => ["«", "»", "«", "»"],
        "hu" => ["„", "”", "»", "«"],
        "ja" => ["「", "」", "『", "』"],
        "nl" => ["‘", "’", "‘", "’"],
        "zh" => {
            let traditional = subtags
                .find_map(|part| match part {
                    "hant" | "tw" | "hk" | "mo" => Some(true),
                    "hans" => Some(false),
                    _ => None,
                })
                .unwrap_or(false);
            if traditional { ["「", "」", "『", "』"] } else { ["“", "”", "‘", "’"] }
        }
        _ => ["“", "”", "‘", "’"],
    }
}

fn quote_pairs(input: &CounterInput<'_>, mut node: NodeId, pseudo: &ComputedStyle) -> Vec<String> {
    let element_quotes = |node| input.styles.get(&node).and_then(|style| style.get("quotes"));
    let mut value = element_quotes(node);
    if let Some(specified) = pseudo.get("quotes") {
        if !specified.eq_ignore_ascii_case("match-parent") {
            value = Some(specified);
        }
    }
    while value.is_some_and(|value| value.eq_ignore_ascii_case("match-parent")) {
        let Some(parent) = input.doc.flat_parent(node) else { break };
        node = parent;
        value = element_quotes(node);
    }

    if value.is_some_and(|value| value.eq_ignore_ascii_case("none")) {
        return Vec::new();
    }
    if let Some(value) = value {
        let pairs: Option<Vec<_>> = Tokenizer::tokenize(value)
            .into_iter()
            .filter(|token| *token != Token::WhiteSpace)
            .map(|token| match token {
                Token::Str(text) => Some(text),
                _ => None,
            })
            .collect();
        if let Some(pairs) = pairs.filter(|pairs| !pairs.is_empty() && pairs.len() % 2 == 0) {
            return pairs;
        }
    }
    let mut parent = input.doc.flat_parent(node);
    while parent.is_some_and(|parent| {
        input
            .styles
            .get(&parent)
            .and_then(|style| style.get("display"))
            .is_some_and(|display| display.eq_ignore_ascii_case("contents"))
    }) {
        parent = parent.and_then(|parent| input.doc.flat_parent(parent));
    }
    automatic_quotes(language(input.doc, parent))
        .map(str::to_owned)
        .into()
}

enum ContentPart {
    Text(String),
    Quote(Quote),
    Attribute { name: String, fallback: String },
    Counter {
        name: String,
        separator: Option<String>,
        style: String,
    },
}

fn generated_content_parts(value: &str) -> Option<Vec<ContentPart>> {
    let tokens = Tokenizer::tokenize(value);
    let mut tokens = tokens
        .into_iter()
        .filter(|token| *token != Token::WhiteSpace);
    let mut parts = Vec::new();
    let mut requires_resolution = false;
    while let Some(token) = tokens.next() {
        match token {
            Token::Str(text) => parts.push(ContentPart::Text(text)),
            Token::Ident(keyword) => {
                parts.push(ContentPart::Quote(Quote::parse(&keyword)?));
                requires_resolution = true;
            }
            Token::Function(function) if function.eq_ignore_ascii_case("attr") => {
                let Token::Ident(name) = tokens.next()? else {
                    return None;
                };
                let fallback = match tokens.next()? {
                    Token::Delim(')') => String::new(),
                    Token::Delim(',') => {
                        let Token::Str(fallback) = tokens.next()? else { return None };
                        if tokens.next()? != Token::Delim(')') {
                            return None;
                        }
                        fallback
                    }
                    _ => return None,
                };
                parts.push(ContentPart::Attribute { name, fallback });
                requires_resolution = true;
            }
            Token::Function(function)
                if function.eq_ignore_ascii_case("counter")
                    || function.eq_ignore_ascii_case("counters") =>
            {
                let name = counter_name(&tokens.next()?)?.to_string();
                let separator = if function.eq_ignore_ascii_case("counters") {
                    if tokens.next()? != Token::Delim(',') {
                        return None;
                    }
                    let Token::Str(separator) = tokens.next()? else {
                        return None;
                    };
                    Some(separator)
                } else {
                    None
                };
                let style = match tokens.next()? {
                    Token::Delim(')') => "decimal".to_string(),
                    Token::Delim(',') => {
                        let Token::Ident(style) = tokens.next()? else {
                            return None;
                        };
                        if tokens.next()? != Token::Delim(')') {
                            return None;
                        }
                        style
                    }
                    _ => return None,
                };
                parts.push(ContentPart::Counter {
                    name,
                    separator,
                    style,
                });
                requires_resolution = true;
            }
            _ => return None,
        }
    }
    requires_resolution.then_some(parts)
}

enum ContentRead {
    Text(String),
    Quote(Quote),
    Counters {
        ids: Vec<usize>,
        separator: String,
        style: String,
    },
}

struct GeneratedContent {
    key: (NodeId, PseudoElement),
    reads: Vec<ContentRead>,
    quotes: Vec<String>,
}

#[derive(Default)]
struct Event {
    operations: Vec<Operation>,
    ordinal: Option<(NodeId, usize)>,
    content: Option<GeneratedContent>,
}

#[derive(Default)]
pub(crate) struct CounterResults {
    pub(crate) ordinals: BTreeMap<NodeId, i32>,
    pub(crate) generated_content: BTreeMap<(NodeId, PseudoElement), String>,
}

fn bounded_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn generated_representation(counter_styles: &CounterStyles, style: &str, value: i64) -> String {
    let ordinal = bounded_i32(value);
    match style.to_ascii_lowercase().as_str() {
        "none" => String::new(),
        "disc" => "•".into(),
        "circle" => "◦".into(),
        "square" => "▪".into(),
        _ => counter_styles.representation(style, ordinal),
    }
}

struct CounterInput<'a> {
    doc: &'a Document,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    pseudo: &'a PseudoStyles,
}

#[derive(Default)]
struct CounterTree {
    instances: Vec<Instance>,
    events: Vec<Event>,
    preceding: Vec<usize>,
}

impl CounterTree {
    fn innermost(&self, scope: &[usize], name: &str) -> Option<usize> {
        scope
            .iter()
            .rev()
            .copied()
            .find(|&id| self.instances[id].name == name)
    }

    fn instantiate(
        &mut self,
        scope: &mut Vec<usize>,
        scope_parent: Option<NodeId>,
        name: String,
        reversed: bool,
        start: Option<i64>,
    ) -> usize {
        if let Some(index) = scope
            .iter()
            .rposition(|&id| self.instances[id].name == name)
        {
            // A reset replaces a same-name counter created by a preceding
            // sibling. An ancestor's same-name counter stays in the scope.
            if self.instances[scope[index]].scope_parent == scope_parent {
                scope.remove(index);
            }
        }
        let id = self.instances.len();
        self.instances.push(Instance {
            name,
            scope_parent,
            reversed,
            start,
            reversed_sum: 0,
            last_nonzero: 0,
        });
        scope.push(id);
        id
    }

    fn apply(
        &mut self,
        scope: &mut Vec<usize>,
        scope_parent: Option<NodeId>,
        event: &mut Event,
        directive: Directive,
    ) {
        let Directive { name, change } = directive;
        if let Change::Reset { reversed, start } = change {
            self.instantiate(scope, scope_parent, name, reversed, start);
            return;
        }
        let id = self
            .innermost(scope, &name)
            .unwrap_or_else(|| self.instantiate(scope, scope_parent, name, false, Some(0)));
        match change {
            Change::Increment(delta) => event.operations.push(Operation::Increment(id, delta)),
            Change::Set(value) => event.operations.push(Operation::Set(id, value)),
            Change::Reset { .. } => unreachable!("resets are handled before value changes"),
        }
    }

    fn inherit_scope(&self, source: &[usize]) -> Vec<usize> {
        self.preceding
            .iter()
            .copied()
            .filter(|id| source.contains(id))
            .collect()
    }

    fn apply_directives(
        &mut self,
        scope: &mut Vec<usize>,
        scope_parent: Option<NodeId>,
        event: &mut Event,
        list_item: bool,
        get: impl Fn(Property) -> Vec<Directive>,
    ) {
        for property in [Property::Reset, Property::Increment, Property::Set] {
            let mut directives = get(property);
            if property == Property::Increment
                && list_item
                && !directives
                    .iter()
                    .any(|directive| directive.name == LIST_ITEM)
            {
                let reversed = self
                    .innermost(scope, LIST_ITEM)
                    .is_some_and(|id| self.instances[id].reversed);
                directives.push(Directive {
                    name: LIST_ITEM.into(),
                    change: Change::Increment(if reversed { -1 } else { 1 }),
                });
            }
            for directive in directives {
                self.apply(scope, scope_parent, event, directive);
            }
        }
    }

    fn collect_generated(
        &mut self,
        input: &CounterInput<'_>,
        key: (NodeId, PseudoElement),
        scope_parent: Option<NodeId>,
        parent_scope: &[usize],
        sibling_scope: &mut Option<Vec<usize>>,
    ) {
        let Some(style) = input.pseudo.get(&key) else {
            return;
        };
        let marker = key.1 == PseudoElement::Marker;
        let content = style.get("content").unwrap_or("normal").trim();
        let default_content = matches!(
            content.to_ascii_lowercase().as_str(),
            "" | "normal" | "initial" | "unset" | "revert" | "revert-layer"
        );
        if content.eq_ignore_ascii_case("none") || (!marker && default_content) {
            return;
        }
        if marker && default_content && input.styles.get(&key.0).is_some_and(|item| {
            item.get("list-style-type").is_some_and(|value| value.eq_ignore_ascii_case("none"))
                && item.get("list-style-image").is_none_or(|value| value.eq_ignore_ascii_case("none"))
        }) {
            return;
        }
        let display = style.get("display").unwrap_or("inline");
        if !marker && display.eq_ignore_ascii_case("none") {
            return;
        }

        let mut event = Event::default();
        let mut scope = self.inherit_scope(sibling_scope.as_deref().unwrap_or(parent_scope));
        // Marker boxes ignore display. Other display:contents pseudos have
        // no box of their own on which to apply counter declarations.
        if marker || !display.eq_ignore_ascii_case("contents") {
            self.apply_directives(
                &mut scope,
                scope_parent,
                &mut event,
                !marker && list_display(display).is_some(),
                |property| match style.get(property.name()) {
                    Some(value) if value.eq_ignore_ascii_case("inherit") => {
                        directives(input.doc, input.styles, key.0, property)
                    }
                    Some(value) => parse_directives(value, property).unwrap_or_default(),
                    None => Vec::new(),
                },
            );
        }
        if marker && default_content {
            event.ordinal = self.innermost(&scope, LIST_ITEM).map(|id| (key.0, id));
        }
        // Store only the identities actually queried by the content. Replay
        // reads their values after this event's reset, increment, and set.
        if let Some(parts) = generated_content_parts(content) {
            let quotes = if parts.iter().any(|part| matches!(part, ContentPart::Quote(_))) {
                quote_pairs(input, key.0, style)
            } else {
                Vec::new()
            };
            let reads = parts
                .into_iter()
                .map(|part| match part {
                    ContentPart::Text(text) => ContentRead::Text(text),
                    ContentPart::Quote(quote) => ContentRead::Quote(quote),
                    ContentPart::Attribute { name, fallback } => ContentRead::Text(
                        input
                            .doc
                            .get_attribute(key.0, &name)
                            .unwrap_or(&fallback)
                            .to_owned(),
                    ),
                    ContentPart::Counter {
                        name,
                        separator,
                        style,
                    } => {
                        let mut ids: Vec<_> = scope
                            .iter()
                            .copied()
                            .filter(|&id| self.instances[id].name == name)
                            .collect();
                        if ids.is_empty() {
                            ids.push(self.instantiate(
                                &mut scope,
                                scope_parent,
                                name,
                                false,
                                Some(0),
                            ));
                        } else if separator.is_none() {
                            ids.drain(..ids.len() - 1);
                        }
                        ContentRead::Counters {
                            ids,
                            separator: separator.unwrap_or_default(),
                            style,
                        }
                    }
                })
                .collect();
            event.content = Some(GeneratedContent { key, reads, quotes });
        }
        if !event.operations.is_empty() || event.content.is_some() || event.ordinal.is_some() {
            self.events.push(event);
        }
        self.preceding.clone_from(&scope);
        *sibling_scope = Some(scope);
    }

    fn collect_children(
        &mut self,
        input: &CounterInput<'_>,
        node: NodeId,
        scope_parent: Option<NodeId>,
        parent_scope: &[usize],
        sibling_scope: &mut Option<Vec<usize>>,
    ) {
        let details = input.doc.is_html_element(node, "details");
        let summary = input.doc.details_summary(node);
        if let Some(summary) = summary {
            self.collect(input, summary, scope_parent, parent_scope, sibling_scope);
        }
        if details {
            let style = input.pseudo.get(&(node, PseudoElement::DetailsContent));
            if crate::box_tree::details_content_skipped(input.doc, node, style) {
                return;
            }
            self.collect_generated(input, (node, PseudoElement::DetailsContentBefore),
                scope_parent, parent_scope, sibling_scope);
        }
        for &child in input.doc.flat_children(node).iter().filter(|&&child| Some(child) != summary) {
            self.collect(input, child, scope_parent, parent_scope, sibling_scope);
        }
        if details {
            self.collect_generated(input, (node, PseudoElement::DetailsContentAfter),
                scope_parent, parent_scope, sibling_scope);
        }
    }

    fn collect(
        &mut self,
        input: &CounterInput<'_>,
        node: NodeId,
        scope_parent: Option<NodeId>,
        parent_scope: &[usize],
        sibling_scope: &mut Option<Vec<usize>>,
    ) {
        if !input.doc.kind(node).is_element() || input.doc.is_dormant_object_declaration(node) {
            return;
        }
        let display = input
            .styles
            .get(&node)
            .and_then(|style| style.get("display"))
            .unwrap_or("inline");
        if display.eq_ignore_ascii_case("none") {
            return;
        }
        if display.eq_ignore_ascii_case("contents") {
            // The wrapper has no counter properties of its own. Its children
            // participate in the surrounding list and affect later siblings.
            self.collect_generated(
                input,
                (node, PseudoElement::Before),
                scope_parent,
                parent_scope,
                sibling_scope,
            );
            self.collect_children(input, node, scope_parent, parent_scope, sibling_scope);
            self.collect_generated(
                input,
                (node, PseudoElement::After),
                scope_parent,
                parent_scope,
                sibling_scope,
            );
            return;
        }

        let source = sibling_scope.as_deref().unwrap_or(parent_scope);
        let mut scope = self.inherit_scope(source);
        let mut event = Event::default();
        let list_item = list_display(display).is_some();
        self.apply_directives(
            &mut scope,
            scope_parent,
            &mut event,
            list_item,
            |property| directives(input.doc, input.styles, node, property),
        );
        if list_item {
            event.ordinal = self.innermost(&scope, LIST_ITEM).map(|id| (node, id));
        }
        if !event.operations.is_empty() || event.ordinal.is_some() {
            self.events.push(event);
        }
        self.preceding.clone_from(&scope);
        *sibling_scope = Some(scope.clone());
        let mut child_sibling_scope = None;
        if list_item {
            self.collect_generated(
                input,
                (node, PseudoElement::Marker),
                Some(node),
                &scope,
                &mut child_sibling_scope,
            );
        }
        self.collect_generated(
            input,
            (node, PseudoElement::Before),
            Some(node),
            &scope,
            &mut child_sibling_scope,
        );
        self.collect_children(input, node, Some(node), &scope, &mut child_sibling_scope);
        self.collect_generated(
            input,
            (node, PseudoElement::After),
            Some(node),
            &scope,
            &mut child_sibling_scope,
        );
    }

    fn resolve(mut self, counter_styles: &CounterStyles) -> CounterResults {
        // The start of an omitted reversed counter depends on operations later
        // in its own scope. Accumulate those operations before reading ordinals.
        for event in &self.events {
            let mut changes = BTreeMap::<usize, (i64, Option<i32>)>::new();
            for operation in &event.operations {
                match *operation {
                    Operation::Increment(id, delta) if self.instances[id].start.is_none() => {
                        changes.entry(id).or_default().0 += i64::from(delta);
                    }
                    Operation::Set(id, value) if self.instances[id].start.is_none() => {
                        changes.entry(id).or_default().1 = Some(value);
                    }
                    _ => {}
                }
            }
            for (id, (delta, set)) in changes {
                self.instances[id].track_reversed_change(delta, set);
            }
        }
        let mut values: Vec<i64> = self.instances.iter().map(Instance::initial_value).collect();
        let mut results = CounterResults::default();
        let mut quote_depth = 0;
        for event in self.events {
            for operation in event.operations {
                match operation {
                    Operation::Increment(id, delta) => {
                        let candidate = values[id] + i64::from(delta);
                        // Ignore an increment outside the legal counter range.
                        if i32::try_from(candidate).is_ok() {
                            values[id] = candidate;
                        }
                    }
                    Operation::Set(id, value) => values[id] = i64::from(value),
                }
            }
            if let Some((node, id)) = event.ordinal {
                results.ordinals.insert(node, bounded_i32(values[id]));
            }
            if let Some(GeneratedContent { key, reads, quotes }) = event.content {
                let mut text = String::new();
                for read in reads {
                    match read {
                        ContentRead::Text(part) => text.push_str(&part),
                        ContentRead::Quote(quote) => quote.append(&mut quote_depth, &quotes, &mut text),
                        ContentRead::Counters {
                            ids,
                            separator,
                            style,
                        } => {
                            for (index, id) in ids.into_iter().enumerate() {
                                if index != 0 {
                                    text.push_str(&separator);
                                }
                                text.push_str(&generated_representation(counter_styles, &style, values[id]));
                            }
                        }
                    }
                }
                results.generated_content.insert(key, text);
            }
        }
        results
    }
}

pub(crate) fn resolve_counters(
    doc: &Document,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    pseudo: &PseudoStyles,
    counter_styles: &CounterStyles,
) -> CounterResults {
    let mut tree = CounterTree::default();
    let input = CounterInput {
        doc,
        styles,
        pseudo,
    };
    let mut sibling_scope = None;
    for &node in doc.children(DOCUMENT_NODE) {
        tree.collect(&input, node, None, &[], &mut sibling_scope);
    }
    tree.resolve(counter_styles)
}

#[cfg(test)]
mod tests {
    use super::{resolve_counters, CounterStyles, PseudoElement, PseudoStyles};
    use crate::{style_document, style_document_full};
    use donnatella_dom::Document;

    fn document_ordinals(doc: &Document, css: &str) -> Vec<Option<i32>> {
        let values =
            resolve_counters(doc, &style_document(doc, css), &PseudoStyles::new(), &CounterStyles::default()).ordinals;
        doc.get_elements_by_tag_name("li")
            .iter()
            .map(|id| values.get(id).copied())
            .collect()
    }

    fn ordinals(html: &str, css: &str) -> Vec<Option<i32>> {
        document_ordinals(&donnatella_html::parse(html), css)
    }

    #[test]
    fn reversed_seed_depends_on_first_explicit_value() {
        assert_eq!(
            ordinals("<ol reversed><li>seven<li value=6>six<li>five</ol>", ""),
            vec![Some(7), Some(6), Some(5)]
        );
    }

    #[test]
    fn nested_counter_scopes_and_non_list_siblings() {
        // Build the nested association explicitly so this test exercises
        // counter scoping independently of HTML tree construction.
        let mut doc = donnatella_html::parse(
            "<ol start=-2><li id=parent><li hidden><li></ol>             <ol id=nested reversed start=5><li><li></ol><ol><li></ol>",
        );
        let parent = doc.get_element_by_id("parent").unwrap();
        let nested = doc.get_element_by_id("nested").unwrap();
        doc.append_child(parent, nested);
        assert_eq!(
            document_ordinals(&doc, ""),
            vec![Some(-2), Some(5), Some(4), None, Some(-1), Some(1)]
        );
    }

    #[test]
    fn explicit_counter_declarations_beat_html_hints() {
        assert_eq!(
            ordinals(
                "<ol reversed start=7><li value=4><li value=5 class=set><li value=6 class=no-set><li></ol>",
                "ol { counter-reset: list-item 1 } li { counter-increment: list-item 2 } \
                 .set { counter-set: list-item 10 } .no-set { counter-set: none }",
            ),
            vec![Some(4), Some(10), Some(12), Some(14)]
        );
    }

    #[test]
    fn invalid_counter_winners_leave_the_previous_value_in_effect() {
        assert_eq!(
            ordinals(
                "<ol start=42><li><li value=42>",
                "ol { counter-reset: list-item 6; counter-reset: reversed(none) }
                 li { counter-increment: list-item 2; counter-increment: list-item 1.5 }
                 li[value] { counter-set: list-item 12; counter-set: reversed(list-item) !important }",
            ),
            vec![Some(8), Some(12)]
        );
    }

    #[test]
    fn increment_on_contents_wrapper_is_ignored_but_children_count() {
        assert_eq!(
            ordinals(
                "<ol><div><li></div><li hidden><li></ol>",
                "div { display: contents; counter-increment: list-item 80 }",
            ),
            vec![Some(1), None, Some(2)]
        );
    }

    #[test]
    fn reset_in_a_later_sibling_replaces_the_previous_scope() {
        assert_eq!(
            ordinals(
                "<ul><li class=reset><li><li class=other><li></ul>",
                ".reset { counter-reset: list-item 2 } .other { counter-reset: list-item 8 }",
            ),
            vec![Some(3), Some(4), Some(9), Some(10)]
        );
    }

    #[test]
    fn html_integer_edge_starts_and_counter_overflow() {
        assert_eq!(
            ordinals(
                "<ol start=-2147483648><li><li></ol><ol reversed start=2147483647><li><li></ol>                 <ol><li value=2100000000><li><li></ol>",
                "ol:last-of-type li { counter-increment: list-item 50000000 }",
            ),
            vec![Some(i32::MIN), Some(i32::MIN + 1), Some(i32::MAX), Some(i32::MAX - 1), Some(2_100_000_000), Some(2_100_000_000), Some(2_100_000_000)]
        );
    }
    #[test]
    fn generated_content_reads_counter_values_at_its_position() {
        let doc = donnatella_html::parse("<section><p id=one><b></b></p><p id=two></p></section>");
        let css = r#"section { counter-reset: chapter 2 }
            p, b { counter-increment: chapter }
            p::before { content: "[" counter(chapter, upper-roman) "]" }
            p::after { content: counters(chapter, ".") "!" }"#;
        let (styles, pseudo) = style_document_full(&doc, css, None);
        let generated = resolve_counters(&doc, &styles, &pseudo, &CounterStyles::default()).generated_content;
        let one = doc.get_element_by_id("one").unwrap();
        let two = doc.get_element_by_id("two").unwrap();
        assert_eq!(generated[&(one, PseudoElement::Before)], "[III]");
        assert_eq!(generated[&(one, PseudoElement::After)], "4!");
        assert_eq!(generated[&(two, PseudoElement::After)], "5!");
    }
    #[test]
    fn generated_marker_uses_the_resolved_list_item_counter() {
        let doc = donnatella_html::parse("<ol reversed start=7><li id=item>text</li></ol>");
        let css = r#"li::marker { content: counter(list-item, lower-roman) ". " }"#;
        let (styles, pseudo) = style_document_full(&doc, css, None);
        let generated = resolve_counters(&doc, &styles, &pseudo, &CounterStyles::default()).generated_content;
        let item = doc.get_element_by_id("item").unwrap();
        assert_eq!(generated[&(item, PseudoElement::Marker)], "vii. ");
    }
    #[test]
    fn reversed_counter_uses_pseudo_increments_in_tree_order() {
        let doc = donnatella_html::parse(
            "<div class=list><p class=item id=first></p><p class=item id=second></p></div>",
        );
        let css = r#".list { counter-reset: reversed(foo) }
            .item::before { counter-increment: foo -1; content: "B" counter(foo) }
            .item::after { counter-increment: foo -2; content: "A" counter(foo) }"#;
        let (styles, pseudo) = style_document_full(&doc, css, None);
        let generated = resolve_counters(&doc, &styles, &pseudo, &CounterStyles::default()).generated_content;
        let first = doc.get_element_by_id("first").unwrap();
        let second = doc.get_element_by_id("second").unwrap();
        assert_eq!(generated[&(first, PseudoElement::Before)], "B7");
        assert_eq!(generated[&(first, PseudoElement::After)], "A5");
        assert_eq!(generated[&(second, PseudoElement::Before)], "B4");
        assert_eq!(generated[&(second, PseudoElement::After)], "A2");
    }

    #[test]
    fn generated_pseudo_scopes_and_non_box_suppression() {
        let doc = donnatella_html::parse(
            "<section><p id=outer><span id=read data-label='item '></span>             <b id=no-content></b><b id=suppressed></b></p><p id=next></p></section>",
        );
        let css = r#"section { counter-reset: c 2 }
            #outer::before { content: ""; counter-reset: c 10; counter-increment: c 5; counter-set: c 7 }
            #read::before { content: attr(data-label) counters(c, ".") }
            #read::after { content: "!"; display: none; counter-increment: c 30 }
            #no-content::before { counter-increment: c 70 }
            #suppressed::before { content: none; counter-increment: c 80 }
            #outer::after, #next::before { content: counter(c) }"#;
        let (styles, pseudo) = style_document_full(&doc, css, None);
        let generated = resolve_counters(&doc, &styles, &pseudo, &CounterStyles::default()).generated_content;
        let read = doc.get_element_by_id("read").unwrap();
        let outer = doc.get_element_by_id("outer").unwrap();
        let next = doc.get_element_by_id("next").unwrap();
        assert_eq!(generated[&(read, PseudoElement::Before)], "item 2.7");
        assert_eq!(generated[&(outer, PseudoElement::After)], "7");
        assert_eq!(generated[&(next, PseudoElement::Before)], "2");
    }

    #[test]
    fn generated_quotes_follow_document_order_and_marker_overrides() {
        let doc = donnatella_html::parse(
            "<section id=outer><p id=inner>text</p><p id=hidden>text</p></section>\
             <ol><li id=item>text</li></ol>",
        );
        let css = r#"
            body { quotes: "<" ">" "[" "]"; }
            #outer::before { content: no-open-quote; }
            #outer::after { content: no-close-quote close-quote; }
            #inner::before { content: open-quote "text"; }
            #inner::after { content: close-quote; }
            #hidden::before { quotes: none; content: open-quote close-quote; }
            li::marker { content: open-quote counter(list-item) close-quote " "; }
            #item::marker { quotes: "«" "»"; }
        "#;
        let (styles, pseudo) = style_document_full(&doc, css, None);
        let generated = resolve_counters(&doc, &styles, &pseudo, &CounterStyles::default()).generated_content;
        let text = |id, element| generated[&(doc.get_element_by_id(id).unwrap(), element)].as_str();
        assert_eq!(text("outer", PseudoElement::Before), "");
        assert_eq!(text("inner", PseudoElement::Before), "[text");
        assert_eq!(text("inner", PseudoElement::After), "]");
        assert_eq!(text("hidden", PseudoElement::Before), "");
        assert_eq!(text("outer", PseudoElement::After), "");
        assert_eq!(text("item", PseudoElement::Marker), "«1» ");
    }

    #[test]
    fn marker_applies_counter_declarations_and_cannot_hide_with_display() {
        let doc = donnatella_html::parse("<ol><li id=item>text</li></ol>");
        let css = r#"li::marker {
                display: none;
                counter-set: list-item 10;
                content: counter(list-item);
            }
            li::before { content: attr(id) }"#;
        let (styles, pseudo) = style_document_full(&doc, css, None);
        let generated = resolve_counters(&doc, &styles, &pseudo, &CounterStyles::default()).generated_content;
        let node = doc.get_element_by_id("item").unwrap();
        assert_eq!(generated[&(node, PseudoElement::Marker)], "10");
        assert_eq!(generated[&(node, PseudoElement::Before)], "item");
    }
}
