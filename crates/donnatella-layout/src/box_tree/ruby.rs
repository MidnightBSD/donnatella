//! Associate HTML ruby base runs with their annotation rows.

use super::{
    group_inline_runs, only_collapsible_whitespace, BoxKind, BoxNode, Display, ResolvedProps,
    TextAlign, WhiteSpace,
};
use donnatella_css::ComputedStyle;
use donnatella_dom::{Document, NodeId};
use std::collections::BTreeMap;

pub(super) fn is_container(style: &ComputedStyle) -> bool {
    let mut words = style.get("display").unwrap_or("").split_ascii_whitespace();
    matches!((words.next(), words.next(), words.next()),
        (Some("ruby"), None | Some("block" | "inline"), None)
        | (Some("block" | "inline"), Some("ruby"), None))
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
    let display = item
        .element
        .and_then(|node| styles.get(&node))
        .and_then(|style| style.get("display"));
    match display {
        Some("ruby-base") => Role::Base,
        Some("ruby-base-container") => Role::BaseContainer,
        Some("ruby-text") => Role::Text,
        Some("ruby-text-container") => Role::TextContainer,
        _ => Role::Normal,
    }
}

struct Annotation {
    row: BoxNode,
    under: bool,
}

enum Level {
    Units(Vec<Annotation>),
    Span(Annotation),
}

#[derive(Default)]
struct Column {
    base: Vec<BoxNode>,
    separator: Vec<BoxNode>,
    annotations: Vec<Annotation>,
}

#[derive(Default)]
struct Segment {
    bases: Vec<Column>,
    annotations: Vec<Annotation>,
    levels: Vec<Level>,
    pending_base: Vec<BoxNode>,
}

impl Segment {
    fn split_base(&mut self, keep_separator: bool) {
        let content = std::mem::take(&mut self.pending_base);
        if !only_collapsible_whitespace(&content) {
            self.bases.push(Column {
                base: content,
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

    fn flush(
        &mut self,
        out: &mut Vec<BoxNode>,
        ruby: NodeId,
        props: &ResolvedProps,
        align: TextAlign,
    ) {
        self.split_base(false);
        let levels: Vec<_> = std::iter::once(Level::Units(std::mem::take(&mut self.annotations)))
            .chain(self.levels.drain(..))
            .collect();
        let count = levels
            .iter()
            .filter_map(|level| match level {
                Level::Units(units) => Some(units.len()),
                Level::Span(_) => None,
            })
            .fold(self.bases.len(), usize::max);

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
                        let under = units.first()?.under;
                        let mut cells = units.into_iter().map(|unit| unit.row);
                        let row = track_row(columns.len(), props, |_, spacer| {
                            if spacer {
                                row(Vec::new(), props, align)
                            } else {
                                cells
                                    .next()
                                    .unwrap_or_else(|| row(Vec::new(), props, align))
                            }
                        });
                        Some(Annotation { row, under })
                    }
                })
                .collect();
            let base = track_row(columns.len(), props, |index, spacer| {
                let column = &mut columns[index];
                if spacer {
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
                } else {
                    row(std::mem::take(&mut column.base), props, align)
                }
            });
            out.push(ruby_column(ruby, props, base, annotations));
            out.extend(trailing);
            return;
        }

        self.bases.resize_with(count, Column::default);
        for level in levels {
            if let Level::Units(units) = level {
                for (column, annotation) in self.bases.iter_mut().zip(units) {
                    column.annotations.push(annotation);
                }
            }
        }
        for column in self.bases.drain(..) {
            if column.annotations.is_empty() {
                out.extend(column.base);
            } else {
                out.push(ruby_column(
                    ruby,
                    props,
                    row(column.base, props, align),
                    column.annotations,
                ));
            }
            out.extend(column.separator);
        }
    }
}

pub(super) fn segments(
    doc: &Document,
    ruby: NodeId,
    boxes: Vec<BoxNode>,
    props: &ResolvedProps,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> Vec<BoxNode> {
    let style = styles.get(&ruby);
    let under = style.and_then(|style| style.get("ruby-position")) == Some("under");
    let align = if style.and_then(|style| style.get("ruby-align")) == Some("start") {
        TextAlign::Start
    } else {
        TextAlign::Center
    };
    if !boxes
        .iter()
        .any(|b| matches!(role(styles, b), Role::Text | Role::TextContainer))
    {
        return boxes;
    }
    let mut children = Vec::new();
    for child in boxes {
        if role(styles, &child) == Role::BaseContainer {
            split_container(child, &mut children);
        } else {
            children.push(child);
        }
    }
    let mut out = Vec::new();
    let mut segment = Segment::default();
    for child in children {
        match role(styles, &child) {
            Role::Text => segment.annotations.push(annotation(child, under, align)),
            Role::TextContainer => {
                let under = child
                    .element
                    .and_then(|id| styles.get(&id))
                    .and_then(|style| style.get("ruby-position"))
                    .map_or(under, |position| position == "under");
                let props = child.props.clone();
                let mut children = Vec::new();
                split_container(child, &mut children);
                let level = annotation_level(children, &props, styles, under, align);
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
                    segment.flush(&mut out, ruby, props, align);
                }
                if kind == Role::Base {
                    segment.split_base(true);
                    segment.bases.push(Column {
                        base: vec![child],
                        ..Column::default()
                    });
                } else {
                    segment.pending_base.push(child);
                }
            }
        }
    }
    segment.flush(&mut out, ruby, props, align);
    out
}

fn annotation_level(
    children: Vec<BoxNode>,
    props: &ResolvedProps,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    under: bool,
    align: TextAlign,
) -> Level {
    if !children
        .iter()
        .any(|child| role(styles, child) == Role::Text)
    {
        return if only_collapsible_whitespace(&children) {
            Level::Units(Vec::new())
        } else {
            Level::Span(Annotation {
                row: row(children, props, align),
                under,
            })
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
            units.push(Annotation {
                row: row(std::mem::take(&mut anonymous), props, align),
                under,
            });
        }
        anonymous.clear();
        units.push(annotation(child, under, align));
    }
    if !only_collapsible_whitespace(&anonymous) {
        units.push(Annotation {
            row: row(anonymous, props, align),
            under,
        });
    }
    Level::Units(units)
}

fn annotation(child: BoxNode, under: bool, align: TextAlign) -> Annotation {
    let props = child.props.clone();
    Annotation {
        row: row(vec![child], &props, align),
        under,
    }
}

fn ruby_column(
    ruby: NodeId,
    props: &ResolvedProps,
    base: BoxNode,
    annotations: Vec<Annotation>,
) -> BoxNode {
    let mut inline = BoxNode::new(
        BoxKind::InlineBlock,
        Some(ruby),
        ResolvedProps {
            display: Display::InlineBlock,
            font: props.font.clone(),
            direction: props.direction,
            visibility: props.visibility,
            ..Default::default()
        },
    );
    let mut below = Vec::new();
    for annotation in annotations {
        if annotation.under {
            below.push(annotation.row);
        } else {
            inline.children.push(annotation.row);
        }
    }
    // The closest annotation level is first in the source.
    inline.children.reverse();
    inline.ruby_base_row = Some(inline.children.len());
    inline.children.push(base);
    inline.children.extend(below);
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
    result.ruby_track_row = true;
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
        direction: parent.direction,
        visibility: parent.visibility,
        white_space: WhiteSpace::Nowrap,
        ..Default::default()
    };
    let mut row = BoxNode::new(BoxKind::Block, None, props);
    row.children = group_inline_runs(contents, &row.props);
    row
}
