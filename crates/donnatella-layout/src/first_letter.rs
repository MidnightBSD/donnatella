//! Foreground color of the initial typographic unit in ordinary inline flow.

use crate::box_tree::{
    BoxKind, BoxNode, Display, FirstLetterColor, FloatSide, Position, is_collapsible_space,
};
use donnatella_css::{Color, ComputedStyle, Tokenizer, parse_color};
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory as Category, GeneralCategoryGroup as Group},
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn apply_color(container: &mut BoxNode, style: &ComputedStyle) {
    if !supports_initial_line(container) {
        return;
    }
    let Some(color) = resolved_color(style) else {
        return;
    };
    let Some(run) = initial_inline_run(container) else {
        return;
    };
    if run.first_letter_color.is_none() {
        run.first_letter_color = Some(Box::new(FirstLetterColor::Line(color)));
    }
}

pub(crate) fn supports_initial_line(container: &BoxNode) -> bool {
    matches!(
        container.kind,
        BoxKind::Block | BoxKind::InlineBlock | BoxKind::TableCell
    ) && matches!(
        container.props.display,
        Display::Block
            | Display::ListItem
            | Display::InlineBlock
            | Display::TableCell
            | Display::TableCaption
    )
}

pub(crate) fn initial_inline_run(container: &mut BoxNode) -> Option<&mut BoxNode> {
    let child = container.children.iter_mut().find(|child| {
        child.props.float == FloatSide::None
            && !matches!(child.props.position, Position::Absolute | Position::Fixed)
    })?;
    match child.kind {
        BoxKind::AnonymousBlock => Some(child),
        BoxKind::Block if !crate::layout::has_own_floats(child) => initial_inline_run(child),
        _ => None,
    }
}

pub(crate) fn resolved_color(style: &ComputedStyle) -> Option<Color> {
    let value = style.get("color")?;
    if value.eq_ignore_ascii_case("initial") {
        Some(Color::BLACK)
    } else {
        parse_color(&Tokenizer::tokenize(value))
    }
}

pub(crate) enum InitialText {
    Empty,
    Blocked,
    Prefix(Range<usize>),
    Letter(Range<usize>),
}

pub(crate) fn initial_text(text: &str) -> InitialText {
    let trimmed = text.trim_start_matches(is_collapsible_space);
    let start = text.len() - trimmed.len();
    let categories = CodePointMapData::<Category>::new();
    let mut punctuation = false;
    let mut units = trimmed.grapheme_indices(true);
    while let Some((offset, unit)) = units.next() {
        let ch = unit.chars().next().expect("nonempty grapheme");
        let category = categories.get(ch);
        if Group::Punctuation.contains(category) {
            punctuation = true;
        } else if Group::Letter.contains(category)
            || Group::Number.contains(category)
            || Group::Symbol.contains(category)
        {
            let mut end = offset + unit.len();
            for (offset, unit) in units {
                let ch = unit.chars().next().expect("nonempty grapheme");
                let category = categories.get(ch);
                if Group::Punctuation.contains(category)
                    && !matches!(
                        category,
                        Category::OpenPunctuation | Category::DashPunctuation
                    )
                {
                    end = offset + unit.len();
                } else if category != Category::SpaceSeparator
                    || matches!(ch, ' ' | '\u{00a0}' | '\u{3000}')
                {
                    break;
                }
            }
            return InitialText::Letter(start..start + end);
        } else if !punctuation || category != Category::SpaceSeparator || ch == '\u{3000}' {
            return InitialText::Blocked;
        }
    }
    if punctuation {
        InitialText::Prefix(start..text.len())
    } else {
        InitialText::Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_keeps_the_first_extended_grapheme_together() {
        for (text, expected) in [
            ("  ‘E\u{0301}!’rest", "‘E\u{0301}!’"),
            ("«\u{202f}9»", "«\u{202f}9»"),
            ("A\u{2009}?rest", "A\u{2009}?"),
            ("A !rest", "A"),
            ("A—rest", "A"),
        ] {
            let InitialText::Letter(range) = initial_text(text) else {
                panic!("missing first letter for {text}");
            };
            assert_eq!(&text[range], expected);
        }
    }
}
