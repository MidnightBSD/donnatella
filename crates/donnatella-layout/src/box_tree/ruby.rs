//! Associate HTML ruby base runs with their annotation rows.

use super::{
    BoxKind, BoxNode, Display, ResolvedProps, TextAlign, WhiteSpace, group_inline_runs,
    only_collapsible_whitespace,
};
use donnatella_css::ComputedStyle;
use donnatella_dom::{Document, NodeId};
use std::collections::BTreeMap;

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
    content: BoxNode,
    under: bool,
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
    pending_base: Vec<BoxNode>,
    annotations: Vec<Annotation>,
    levels: Vec<Vec<Annotation>>,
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

    fn flush(&mut self, columns: &mut Vec<Column>) {
        self.split_base(false);
        let width = self
            .levels
            .iter()
            .map(Vec::len)
            .chain([self.bases.len(), self.annotations.len()])
            .max()
            .unwrap_or(0);
        let start = columns.len();
        columns.resize_with(start + width, Column::default);
        let columns = &mut columns[start..];
        for (column, base) in columns.iter_mut().zip(self.bases.drain(..)) {
            *column = base;
        }
        for level in
            std::iter::once(std::mem::take(&mut self.annotations)).chain(self.levels.drain(..))
        {
            for (column, annotation) in columns.iter_mut().zip(level) {
                column.annotations.push(annotation);
            }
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
    let mut columns = Vec::new();
    let mut segment = Segment::default();
    for child in children {
        match role(styles, &child) {
            Role::Text => segment.annotations.push(Annotation {
                content: child,
                under,
            }),
            Role::TextContainer => {
                let under = child
                    .element
                    .and_then(|id| styles.get(&id))
                    .and_then(|style| style.get("ruby-position"))
                    .map_or(under, |position| position == "under");
                let mut annotations = Vec::new();
                split_container(child, &mut annotations);
                let level = annotations
                    .into_iter()
                    .filter(|item| !only_collapsible_whitespace(std::slice::from_ref(item)))
                    .map(|content| Annotation { content, under })
                    .collect();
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
                    segment.flush(&mut columns);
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
    segment.flush(&mut columns);

    let mut out = Vec::new();
    for column in columns {
        if column.annotations.is_empty() {
            out.extend(column.base);
            out.extend(column.separator);
            continue;
        }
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
        for annotation in column.annotations {
            let annotation_props = annotation.content.props.clone();
            let row = row(vec![annotation.content], &annotation_props, align);
            if annotation.under {
                below.push(row);
            } else {
                inline.children.push(row);
            }
        }
        // The closest annotation level is first in the source.
        inline.children.reverse();
        inline.ruby_base_row = Some(inline.children.len());
        inline.children.push(row(column.base, props, align));
        inline.children.extend(below);
        out.push(inline);
        out.extend(column.separator);
    }
    out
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
