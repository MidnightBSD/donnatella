//! Associate HTML ruby base runs with their annotation rows.

use super::{
    group_inline_runs, only_collapsible_whitespace, BoxKind, BoxNode, Display, ResolvedProps,
    RubySpacing, RubyTrackRow, TextAlign, VAlign, Visibility, WhiteSpace, WritingMode,
};
use donnatella_css::ComputedStyle;
use donnatella_dom::{Document, NodeId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;

pub(super) fn is_container(style: &ComputedStyle) -> bool {
    let mut words = style.get("display").unwrap_or("").split_ascii_whitespace();
    matches!(
        (words.next(), words.next(), words.next()),
        (Some("ruby"), None | Some("block" | "inline"), None)
            | (Some("block" | "inline"), Some("ruby"), None)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Base,
    BaseContainer,
    Text,
    TextContainer,
    Normal,
}

fn role(styles: &BTreeMap<NodeId, ComputedStyle>, item: &BoxNode) -> Role {
    style_role(box_style(item, styles))
}

fn style_role(style: Option<&ComputedStyle>) -> Role {
    match style.and_then(|style| style.get("display")) {
        Some("ruby-base") => Role::Base,
        Some("ruby-base-container") => Role::BaseContainer,
        Some("ruby-text") => Role::Text,
        Some("ruby-text-container") => Role::TextContainer,
        _ => Role::Normal,
    }
}

fn alignment(style: Option<&ComputedStyle>, annotation: bool) -> TextAlign {
    let value = |name| style.and_then(|style| style.get(name));
    match value("ruby-align") {
        Some("start") => TextAlign::Start,
        Some("center") => TextAlign::Center,
        mode => {
            let spacing = match value("text-justify") {
                Some("none") => RubySpacing::None,
                Some("inter-word") => RubySpacing::InterWord,
                Some("inter-character" | "distribute") => RubySpacing::InterCharacter,
                Some("ruby") => RubySpacing::Annotation,
                None if annotation => RubySpacing::Annotation,
                _ => RubySpacing::Auto,
            };
            TextAlign::RubyJustify {
                around: mode != Some("space-between"),
                spacing,
            }
        }
    }
}

fn box_style<'a>(
    box_node: &BoxNode,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
) -> Option<&'a ComputedStyle> {
    box_node.element.and_then(|node| styles.get(&node))
}

struct Annotation {
    row: BoxNode,
    text: String,
    under: bool,
    inter_character: bool,
    hidden: bool,
    span: usize,
}

impl Annotation {
    fn new(
        doc: &Document,
        content: Vec<BoxNode>,
        props: &ResolvedProps,
        align: TextAlign,
        under: bool,
        inter_character: bool,
    ) -> Self {
        let text = original_text(doc, &content);
        let mut row = row(content, props, align);
        row.props.margin = props.margin;
        if inter_character || props.writing_mode.is_vertical() {
            row.props.padding = props.padding;
            row.props.border_width = props.border_width;
            row.props.border_style = props.border_style;
            row.props.border_color = props.border_color;
            row.props.border_radius = props.border_radius;
            row.props.background = props.background;
        }
        Self {
            row,
            text,
            under,
            inter_character,
            hidden: props.visibility == Visibility::Collapse,
            span: 1,
        }
    }

    fn hide_if_identical(&mut self, base: &str) {
        self.hidden |= !self.text.is_empty() && self.text == base;
    }
}

/// Compare the source text, not the transformed text runs used for painting.
fn original_text(doc: &Document, boxes: &[BoxNode]) -> String {
    fn collect(doc: &Document, boxes: &[BoxNode], seen: &mut BTreeSet<NodeId>, text: &mut String) {
        for item in boxes.iter().filter(|item| item.generated_from.is_none()) {
            if let Some(node) = item.element {
                if seen.insert(node) {
                    text.push_str(&doc.text_content(node));
                }
            } else {
                collect(doc, &item.children, seen, text);
            }
        }
    }
    let mut text = String::new();
    collect(doc, boxes, &mut BTreeSet::new(), &mut text);
    text
}

enum Level {
    Units(Vec<Annotation>),
    Span(Annotation),
}

fn base_tracks(columns: &mut [Column], props: &ResolvedProps, align: TextAlign) -> BoxNode {
    track_row(columns.len(), props, |index, spacer| {
        let column = &mut columns[index];
        if !spacer {
            return column.base_row(props, align);
        }
        let mut contents = std::mem::take(&mut column.separator);
        contents.truncate(1);
        if let Some(item) = contents.first_mut() {
            item.text = " ".into();
            item.props.white_space = WhiteSpace::Pre;
            item.props.white_space_pre = true;
        }
        let mut spacing = row(contents, props, TextAlign::Start);
        spacing.props.white_space = WhiteSpace::Pre;
        spacing
    })
}

#[derive(Default)]
struct Column {
    base: Vec<BoxNode>,
    separator: Vec<BoxNode>,
    annotations: Vec<Annotation>,
    align: Option<TextAlign>,
    explicit: bool,
    paired: bool,
}

impl Column {
    fn base_row(&mut self, props: &ResolvedProps, align: TextAlign) -> BoxNode {
        let base = std::mem::take(&mut self.base);
        let props = if self.explicit { &base[0].props } else { props };
        let mut result = row(Vec::new(), props, self.align.unwrap_or(align));
        result.children = group_inline_runs(base, &result.props);
        result
    }
}

#[derive(Default)]
struct Segment {
    bases: Vec<Column>,
    annotations: Vec<Annotation>,
    levels: Vec<Level>,
    last_under: Option<bool>,
    pending_base: Vec<BoxNode>,
    pending_align: Option<TextAlign>,
}

impl Segment {
    fn position(&mut self, value: Option<&str>) -> bool {
        let under = match value {
            Some("over" | "inter-character") => false,
            Some("under") => true,
            alternate => self.last_under.map_or(alternate == Some("alternate under"), |under| !under),
        };
        if value != Some("inter-character") {
            self.last_under = Some(under);
        }
        under
    }

    fn finish_implicit_level(&mut self) {
        if !self.annotations.is_empty() {
            self.levels.push(Level::Units(std::mem::take(&mut self.annotations)));
        }
    }

    fn split_base(&mut self, keep_separator: bool) {
        let content = std::mem::take(&mut self.pending_base);
        let align = self.pending_align.take();
        if !only_collapsible_whitespace(&content) {
            self.bases.push(Column {
                base: content,
                align,
                ..Column::default()
            });
        } else if keep_separator {
            if let Some(previous) = self.bases.last_mut() {
                previous.separator = content;
            }
        }
    }

    fn has_annotation(&self) -> bool {
        !self.annotations.is_empty() || !self.levels.is_empty()
    }

    fn hide_annotations(&self, doc: &Document, levels: &mut Vec<Level>) {
        let bases: Vec<_> = self
            .bases
            .iter()
            .map(|column| original_text(doc, &column.base))
            .collect();
        let span_text = || {
            let mut text = String::new();
            for (index, base) in bases.iter().enumerate() {
                text.push_str(base);
                if index + 1 < bases.len() {
                    text.push_str(&original_text(doc, &self.bases[index].separator));
                }
            }
            text
        };
        let span = levels
            .iter()
            .any(|level| matches!(level, Level::Span(_)))
            .then(span_text);
        levels.retain_mut(|level| match level {
            Level::Units(units) => {
                for (annotation, base) in units.iter_mut().zip(&bases) {
                    annotation.hide_if_identical(base);
                }
                true
            }
            Level::Span(annotation) => {
                annotation.hide_if_identical(span.as_deref().unwrap_or(""));
                !annotation.hidden
            }
        });
    }

    fn flush_explicit_spans(
        &mut self,
        doc: &Document,
        out: &mut Vec<BoxNode>,
        ruby: NodeId,
        props: &ResolvedProps,
        align: TextAlign,
        count: usize,
        levels: Vec<Level>,
    ) {
        self.bases.resize_with(count, Column::default);
        let mut columns = std::mem::take(&mut self.bases);
        let base_text: Vec<_> = columns.iter().map(|col| original_text(doc, &col.base)).collect();
        let mut span_ends: Vec<_> = (1..=count).collect();
        let mut levels: Vec<VecDeque<(Range<usize>, Annotation)>> = levels.into_iter().map(|level| {
            let mut start = 0;
            let units = match level {
                Level::Units(units) => units,
                Level::Span(mut annotation) => {
                    annotation.span = count;
                    vec![annotation]
                }
            };
            let unit_count = units.len();
            units.into_iter().enumerate().filter_map(|(index, mut annotation)| {
                // Reserve a base for each later annotation even if an authored
                // span exceeds the remaining bases in a malformed document.
                let available = count - start - (unit_count - index - 1);
                let end = start + annotation.span.min(available);
                let range = start..end;
                columns[start..end].iter_mut().for_each(|column| column.paired = true);
                if !annotation.text.is_empty() {
                    let mut paired = String::new();
                    for index in range.clone() {
                        if index > start {
                            paired.push_str(&original_text(doc, &columns[index - 1].separator));
                        }
                        paired.push_str(&base_text[index]);
                    }
                    annotation.hide_if_identical(&paired);
                }
                if !annotation.hidden {
                    span_ends[start] = span_ends[start].max(end);
                }
                start = end;
                (!annotation.hidden).then_some((range, annotation))
            }).collect()
        }).collect();

        let mut start = 0;
        while start < count {
            let mut end = span_ends[start];
            let mut index = start + 1;
            // Overlapping annotations on separate levels form one unbroken group.
            while index < end {
                end = end.max(span_ends[index]);
                index += 1;
            }
            let group = &mut columns[start..end];
            let trailing = std::mem::take(&mut group.last_mut().unwrap().separator);
            let mut annotations = Vec::new();
            for level in &mut levels {
                let mut cells = Vec::new();
                let mut tracks = Vec::new();
                while level.front().is_some_and(|(range, _)| range.start < end) {
                    let (range, annotation) = level.pop_front().unwrap();
                    if group.len() == 1 {
                        annotations.push(annotation);
                    } else {
                        tracks.push(2 * (range.start - start)..2 * (range.end - start) - 1);
                        cells.push(annotation);
                    }
                }
                if let Some(first) = cells.first() {
                    let under = first.under;
                    let inter_character = first.inter_character;
                    let mut row = row(Vec::new(), props, align);
                    row.ruby_track_row = RubyTrackRow::Spanning(tracks.into_boxed_slice());
                    row.children = cells.into_iter().map(|cell| cell.row).collect();
                    annotations.push(Annotation {
                        row,
                        under,
                        inter_character,
                        text: String::new(),
                        hidden: false,
                        span: 1,
                    });
                }
            }
            if group.len() > 1 {
                out.push(ruby_column(ruby, props, base_tracks(group, props, align), annotations));
            } else if group[0].paired {
                out.push(ruby_column(ruby, props, group[0].base_row(props, align), annotations));
            } else {
                out.append(&mut group[0].base);
            }
            out.extend(trailing);
            start = end;
        }
    }

    fn flush(
        &mut self,
        doc: &Document,
        out: &mut Vec<BoxNode>,
        ruby: NodeId,
        props: &ResolvedProps,
        align: TextAlign,
    ) {
        self.split_base(false);
        self.finish_implicit_level();
        let mut levels = std::mem::take(&mut self.levels);
        self.last_under = None;
        let count = levels
            .iter()
            .filter_map(|level| match level {
                Level::Units(units) => Some(units.len()),
                Level::Span(_) => None,
            })
            .fold(self.bases.len(), usize::max);
        if levels.iter().any(|level| matches!(level, Level::Units(units) if units.iter().any(|unit| unit.span > 1))) {
            self.flush_explicit_spans(doc, out, ruby, props, align, count, levels);
            return;
        }
        if levels.iter().any(|level| match level {
            Level::Units(units) => !units.is_empty(),
            Level::Span(_) => true,
        }) {
            self.hide_annotations(doc, &mut levels);
        }

        if levels.iter().any(|level| matches!(level, Level::Span(_))) {
            self.bases.resize_with(count.max(1), Column::default);
            let mut columns = std::mem::take(&mut self.bases);
            let trailing = columns
                .last_mut()
                .map(|column| std::mem::take(&mut column.separator))
                .unwrap_or_default();
            let annotations = levels
                .into_iter()
                .filter_map(|level| match level {
                    Level::Span(annotation) => Some(annotation),
                    Level::Units(units) => {
                        let under = units.iter().find(|unit| !unit.hidden)?.under;
                        let inter_character = units.iter().any(|unit| unit.inter_character);
                        let mut cells = units
                            .into_iter()
                            .map(|unit| (!unit.hidden).then_some(unit.row));
                        let row = track_row(columns.len(), props, |_, spacer| {
                            if spacer {
                                row(Vec::new(), props, align)
                            } else {
                                cells
                                    .next()
                                    .flatten()
                                    .unwrap_or_else(|| row(Vec::new(), props, align))
                            }
                        });
                        Some(Annotation {
                            row,
                            under,
                            inter_character,
                            text: String::new(),
                            hidden: false,
                            span: 1,
                        })
                    }
                })
                .collect();
            let base = base_tracks(&mut columns, props, align);
            out.push(ruby_column(ruby, props, base, annotations));
            out.extend(trailing);
            return;
        }

        self.bases.resize_with(count, Column::default);
        for level in levels {
            if let Level::Units(units) = level {
                for (column, annotation) in self.bases.iter_mut().zip(units) {
                    column.paired = true;
                    if !annotation.hidden {
                        column.annotations.push(annotation);
                    }
                }
            }
        }
        for mut column in self.bases.drain(..) {
            if column.paired {
                out.push(ruby_column(
                    ruby,
                    props,
                    column.base_row(props, align),
                    column.annotations,
                ));
            } else {
                out.extend(column.base);
            }
            out.extend(column.separator);
        }
    }
}

/// Group improperly contained ruby boxes into anonymous ruby segments, and
/// pair the bases and annotations of explicit ruby containers.
pub(super) fn fixup(
    doc: &Document,
    element: NodeId,
    mut boxes: Vec<BoxNode>,
    props: &ResolvedProps,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    rendered_legend: bool,
) -> Vec<BoxNode> {
    let style = styles.get(&element);
    // A rendered legend no longer has an internal ruby role after
    // blockification. Its children can still form anonymous ruby boxes.
    let parent = if rendered_legend { Role::Normal } else { style_role(style) };
    let container = style.is_some_and(is_container);
    if parent != Role::Normal || container {
        suppress_markup_breaks(&mut boxes);
    }
    if matches!(parent, Role::Text | Role::TextContainer) {
        collapse_annotation_newlines(&mut boxes);
    }
    if container {
        return segments(doc, element, boxes, props, styles);
    }
    let orphan = |item: &BoxNode| match role(styles, item) {
        Role::Normal => false,
        Role::Base if parent == Role::BaseContainer => false,
        Role::Text if parent == Role::TextContainer => false,
        _ => true,
    };
    let Some(first) = boxes.iter().position(orphan) else {
        return boxes;
    };
    let mut out: Vec<_> = boxes.drain(..first).collect();
    let mut run = Vec::new();
    let mut spacing = Vec::new();
    for child in boxes {
        if orphan(&child) {
            run.append(&mut spacing);
            run.push(child);
        } else if !run.is_empty() && only_collapsible_whitespace(std::slice::from_ref(&child)) {
            spacing.push(child);
        } else {
            if !run.is_empty() {
                out.extend(segments(
                    doc,
                    element,
                    std::mem::take(&mut run),
                    props,
                    styles,
                ));
                out.append(&mut spacing);
            }
            out.push(child);
        }
    }
    if !run.is_empty() {
        out.extend(segments(doc, element, run, props, styles));
        out.append(&mut spacing);
    }
    out
}

/// Break elements do not create an independent ruby base or annotation.
fn suppress_markup_breaks(boxes: &mut Vec<BoxNode>) {
    boxes.retain(|item| !item.forced_break && !item.soft_break);
    for item in boxes
        .iter_mut()
        .filter(|item| matches!(item.kind, BoxKind::Inline | BoxKind::AnonymousBlock))
    {
        suppress_markup_breaks(&mut item.children);
    }
}

fn collapse_annotation_newlines(boxes: &mut [BoxNode]) {
    for item in boxes {
        match item.kind {
            BoxKind::TextRun => {
                if item.text.contains(['\r', '\n']) {
                    item.text = item.text.replace("\r\n", " ").replace(['\r', '\n'], " ");
                }
            }
            BoxKind::Inline | BoxKind::AnonymousBlock => {
                collapse_annotation_newlines(&mut item.children)
            }
            _ => {}
        }
    }
}

fn segments(
    doc: &Document,
    ruby: NodeId,
    boxes: Vec<BoxNode>,
    props: &ResolvedProps,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> Vec<BoxNode> {
    let style = styles.get(&ruby);
    let position = style.and_then(|style| style.get("ruby-position"));
    let align = alignment(style, false);
    if !boxes
        .iter()
        .any(|b| matches!(role(styles, b), Role::Text | Role::TextContainer))
    {
        return boxes;
    }
    let mut children = Vec::new();
    for child in boxes {
        if role(styles, &child) == Role::BaseContainer {
            let align = alignment(box_style(&child, styles), false);
            let mut bases = Vec::new();
            split_container(child, &mut bases);
            children.extend(bases.into_iter().map(|item| (item, align)));
        } else {
            children.push((child, align));
        }
    }
    let mut out = Vec::new();
    let mut segment = Segment::default();
    for (child, base_align) in children {
        match role(styles, &child) {
            Role::Text => {
                let align = alignment(box_style(&child, styles), true);
                let under = match segment.annotations.first() {
                    Some(annotation) => annotation.under,
                    None => segment.position(position),
                };
                let inter_character =
                    position == Some("inter-character") && !props.writing_mode.is_vertical();
                segment
                    .annotations
                    .push(annotation(doc, child, under, align, inter_character));
            }
            Role::TextContainer => {
                segment.finish_implicit_level();
                let style = box_style(&child, styles);
                let position = style.and_then(|style| style.get("ruby-position")).or(position);
                let under = segment.position(position);
                let inter_character =
                    position == Some("inter-character") && !props.writing_mode.is_vertical();
                let align = alignment(style, true);
                let props = child.props.clone();
                let mut children = Vec::new();
                split_container(child, &mut children);
                let level = annotation_level(
                    doc,
                    children,
                    &props,
                    styles,
                    under,
                    inter_character,
                    align,
                );
                segment.levels.push(level);
            }
            kind => {
                if child
                    .element
                    .is_some_and(|node| doc.is_html_element(node, "rp"))
                {
                    continue;
                }
                if segment.has_annotation() {
                    if only_collapsible_whitespace(std::slice::from_ref(&child)) {
                        continue;
                    }
                    segment.flush(doc, &mut out, ruby, props, align);
                }
                if kind == Role::Base {
                    segment.split_base(true);
                    segment.bases.push(Column {
                        align: Some(alignment(box_style(&child, styles), false)),
                        explicit: true,
                        base: vec![child],
                        ..Column::default()
                    });
                } else {
                    segment.pending_align.get_or_insert(base_align);
                    segment.pending_base.push(child);
                }
            }
        }
    }
    segment.flush(doc, &mut out, ruby, props, align);
    out
}

fn annotation_level(
    doc: &Document,
    children: Vec<BoxNode>,
    props: &ResolvedProps,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    under: bool,
    inter_character: bool,
    align: TextAlign,
) -> Level {
    if !children
        .iter()
        .any(|child| role(styles, child) == Role::Text)
    {
        return if only_collapsible_whitespace(&children) {
            Level::Units(Vec::new())
        } else {
            Level::Span(Annotation::new(doc, children, props, align, under, inter_character))
        };
    }
    let mut units = Vec::new();
    let mut anonymous = Vec::new();
    for child in children {
        if role(styles, &child) != Role::Text {
            anonymous.push(child);
            continue;
        }
        if !only_collapsible_whitespace(&anonymous) {
            units.push(Annotation::new(
                doc,
                std::mem::take(&mut anonymous),
                props,
                align,
                under,
                inter_character,
            ));
        }
        anonymous.clear();
        let align = alignment(box_style(&child, styles), true);
        let span = child.element.and_then(|node| xhtml_annotation_span(doc, node)).unwrap_or(1);
        let mut annotation = annotation(doc, child, under, align, inter_character);
        annotation.span = span;
        units.push(annotation);
    }
    if !only_collapsible_whitespace(&anonymous) {
        units.push(Annotation::new(doc, anonymous, props, align, under, inter_character));
    }
    Level::Units(units)
}

fn xhtml_annotation_span(doc: &Document, annotation: NodeId) -> Option<usize> {
    if !doc.is_xml || !doc.is_html_element(annotation, "rt") {
        return None;
    }
    let span = doc.get_attribute(annotation, "rbspan")?.trim().parse::<usize>().ok()?;
    let container = doc.parent(annotation).filter(|&parent| doc.is_html_element(parent, "rtc"))?;
    let ruby = doc.parent(container).filter(|&parent| doc.is_html_element(parent, "ruby"))?;
    (span > 1 && doc.children(ruby).iter().any(|&base| doc.is_html_element(base, "rbc")))
        .then_some(span)
}

fn annotation(
    doc: &Document,
    child: BoxNode,
    under: bool,
    align: TextAlign,
    inter_character: bool,
) -> Annotation {
    let props = child.props.clone();
    Annotation::new(doc, vec![child], &props, align, under, inter_character)
}

fn force_inter_character_writing_mode(boxes: &mut [BoxNode]) {
    for item in boxes {
        item.props.writing_mode = WritingMode::VerticalRl;
        item.props.mixed_vertical_text = true;
        force_inter_character_writing_mode(&mut item.children);
    }
}

fn ruby_column(
    ruby: NodeId,
    props: &ResolvedProps,
    base: BoxNode,
    annotations: Vec<Annotation>,
) -> BoxNode {
    let ruby_overhang = if props.ruby_overhang == super::RubyOverhang::Spaces
        || annotations.iter().any(|annotation| annotation.row.props.ruby_overhang == super::RubyOverhang::Spaces)
    {
        super::RubyOverhang::Spaces
    } else {
        super::RubyOverhang::Auto
    };
    let mut inline = BoxNode::new(
        BoxKind::InlineBlock,
        Some(ruby),
        ResolvedProps {
            display: Display::InlineBlock,
            font: props.font.clone(),
            direction: props.direction,
            ruby_overhang,
            visibility: props.visibility,
            writing_mode: props.writing_mode,
            mixed_vertical_text: props.mixed_vertical_text,
            upright_vertical_text: props.upright_vertical_text,
            ..Default::default()
        },
    );
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut inter_character = Vec::new();
    for annotation in annotations {
        if annotation.inter_character && !props.writing_mode.is_vertical() {
            inter_character.push(annotation);
            continue;
        }
        // Horizontal over is before the base. Vertical ruby over is on the
        // right and under on the left, independent of vertical-rl versus
        // vertical-lr block progression.
        let before_base = if props.writing_mode.is_vertical() {
            (props.writing_mode == super::WritingMode::VerticalRl) != annotation.under
        } else {
            !annotation.under
        };
        if before_base {
            before.push(annotation.row);
        } else {
            after.push(annotation.row);
        }
    }
    // The closest annotation level is first in the source.
    before.reverse();
    inline.children = before;
    inline.ruby_base_row = Some(inline.children.len());
    let base_index = inline.children.len();
    inline.children.push(base);
    for annotation in inter_character {
        let mut row = annotation.row;
        let mut atom_props = row.props.clone();
        atom_props.display = Display::InlineBlock;
        atom_props.writing_mode = WritingMode::VerticalRl;
        atom_props.mixed_vertical_text = true;
        atom_props.vertical_align = if atom_props.text_align == TextAlign::Start {
            VAlign::Top
        } else {
            VAlign::Middle
        };
        atom_props.height = Some(match inline.children[base_index].props.line_height {
            super::LineHeight::Length(length) => length,
            super::LineHeight::Number(number) => {
                super::Length::Px(number * inline.props.font.size_px)
            }
            super::LineHeight::Normal => super::Length::Px(inline.props.font.size_px * 1.2),
        });
        row.props.writing_mode = WritingMode::VerticalRl;
        row.props.mixed_vertical_text = true;
        row.props.margin = [super::Length::Px(0.0); 4];
        row.props.padding = [super::Length::Px(0.0); 4];
        row.props.border_width = [super::Length::Px(0.0); 4];
        force_inter_character_writing_mode(&mut row.children);
        let mut atom = BoxNode::new(BoxKind::InlineBlock, None, atom_props);
        atom.ruby_inter_character = true;
        atom.children = vec![row];
        atom.ruby_source_rows = Some(atom.children.clone().into());
        let base = &mut inline.children[base_index];
        if let Some(container) = base
            .children
            .iter_mut()
            .find(|child| child.kind == BoxKind::AnonymousBlock)
        {
            container.children.push(atom);
        } else {
            base.children.push(atom);
        }
    }
    inline.children.extend(after);
    if props.writing_mode.is_vertical() {
        inline.ruby_source_rows = Some(inline.children.clone().into());
    }
    inline
}

/// Rows with one cell per column share widths. Odd tracks keep inter-base
/// space separate so spanning annotations expand only the ruby columns.
fn track_row(
    columns: usize,
    props: &ResolvedProps,
    mut cell: impl FnMut(usize, bool) -> BoxNode,
) -> BoxNode {
    let mut result = row(Vec::new(), props, TextAlign::Start);
    result.ruby_track_row = RubyTrackRow::OneCellPerTrack;
    result.children = (0..2 * columns - 1)
        .map(|track| cell(track / 2, track % 2 != 0))
        .collect();
    result
}

fn split_container(container: BoxNode, out: &mut Vec<BoxNode>) {
    for child in container.children {
        if child.kind == BoxKind::AnonymousBlock {
            split_container(child, out);
        } else {
            out.push(child);
        }
    }
}

fn row(contents: Vec<BoxNode>, parent: &ResolvedProps, align: TextAlign) -> BoxNode {
    let props = ResolvedProps {
        display: Display::Block,
        font: parent.font.clone(),
        line_height: parent.line_height,
        color: parent.color,
        text_align: align,
        ruby_overhang: parent.ruby_overhang,
        direction: parent.direction,
        visibility: parent.visibility,
        writing_mode: parent.writing_mode,
        mixed_vertical_text: parent.mixed_vertical_text,
        upright_vertical_text: parent.upright_vertical_text,
        white_space: WhiteSpace::Nowrap,
        ..Default::default()
    };
    let mut row = BoxNode::new(BoxKind::Block, None, props);
    row.children = group_inline_runs(contents, &row.props);
    row
}
