//! Text pieces shared by preferred inline measurement and line fitting.

use crate::box_tree::{Direction, is_collapsible_space};
use crate::layout::FontMetrics;
use donnatella_css::FontSpec;

pub(crate) struct LineSegment<'a> {
    pub text: &'a str,
    pub forced_break: bool,
}

pub(crate) fn line_segments(
    text: &str,
    preserve_newlines: bool,
) -> impl Iterator<Item = LineSegment<'_>> {
    text.split_inclusive(move |ch| preserve_newlines && ch == '\n')
        .map(move |segment| {
            let text = if preserve_newlines {
                segment.strip_suffix('\n').unwrap_or(segment)
            } else {
                segment
            };
            LineSegment {
                text,
                forced_break: text.len() != segment.len(),
            }
        })
}

pub(crate) fn collapse_whitespace(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    for character in text.chars() {
        if is_collapsible_space(character) {
            if !collapsed.ends_with(' ') {
                collapsed.push(' ');
            }
        } else {
            collapsed.push(character);
        }
    }
    collapsed
}

#[derive(Clone, Copy)]
pub(crate) enum WordSeparators {
    /// Tabs and other collapsible whitespace have already become spaces.
    Collapsed,
    Preserved,
}

impl WordSeparators {
    fn contains(self, ch: char) -> bool {
        ch == ' ' || matches!(self, Self::Preserved) && ch == '\t'
    }
}

pub(crate) struct WordPiece<'a> {
    pub source: &'a str,
    pub separator: Option<char>,
}

impl<'a> WordPiece<'a> {
    pub(crate) fn text(&self) -> &'a str {
        self.separator.map_or(self.source, |ch| {
            &self.source[..self.source.len() - ch.len_utf8()]
        })
    }
}

/// A separator ends its piece, even when the piece has no preceding text.
/// Consumers decide whether to retain, collapse, or wrap at that separator.
pub(crate) fn word_pieces(
    text: &str,
    separators: WordSeparators,
) -> impl Iterator<Item = WordPiece<'_>> {
    text.split_inclusive(move |ch| separators.contains(ch))
        .map(move |piece| {
            let separator = piece
                .chars()
                .next_back()
                .filter(|&ch| separators.contains(ch));
            WordPiece {
                source: piece,
                separator,
            }
        })
}

pub(crate) enum TextShaping {
    Plain,
    ResolvedLevel(u8),
    Override(Option<Direction>),
}

pub(crate) struct TextMeasurement<'a> {
    pub font: &'a FontSpec,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    pub shaping: TextShaping,
}

impl TextMeasurement<'_> {
    pub(crate) fn can_join(&self) -> bool {
        self.letter_spacing == 0.0
            && self.word_spacing == 0.0
            && matches!(
                self.shaping,
                TextShaping::Plain | TextShaping::Override(None)
            )
    }

    pub(crate) fn width(&self, text: &str, metrics: &dyn FontMetrics) -> f64 {
        let (font, letter, word) = (self.font, self.letter_spacing, self.word_spacing);
        match self.shaping {
            TextShaping::Plain => metrics.text_width_spacing(text, font, letter, word),
            TextShaping::ResolvedLevel(level) => {
                metrics.text_width_bidi_level(text, font, letter, word, level)
            }
            TextShaping::Override(direction) => {
                metrics.text_width_override(text, font, letter, word, direction)
            }
        }
    }
}

pub(crate) const MAX_JOINED_FRAGMENTS: usize = 32;
pub(crate) const MAX_JOINED_BYTES: usize = 256;

/// Limit the first advance-only backend to short horizontal words. Separators
/// and controls can change line breaking or shaping independent of the font.
pub(crate) fn joined_advances(
    metrics: &dyn FontMetrics,
    fragments: &[&str],
    font: &FontSpec,
) -> Option<Vec<f64>> {
    if fragments.len() < 2
        || fragments.len() > MAX_JOINED_FRAGMENTS
        || fragments.iter().map(|text| text.len()).sum::<usize>() > MAX_JOINED_BYTES
        || fragments.iter().any(|text| {
            text.is_empty() || text.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        })
    {
        return None;
    }
    metrics.joined_text_advances(fragments, font)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_keep_explicit_breaks_and_preserved_separators() {
        let text = " α\t\tb \n\n c\u{a0}d\n";
        let lines: Vec<_> = line_segments(text, true)
            .map(|line| (line.text, line.forced_break))
            .collect();
        assert_eq!(lines, [(" α\t\tb ", true), ("", true), (" c\u{a0}d", true)]);
        let words: Vec<_> = word_pieces(lines[0].0, WordSeparators::Preserved)
            .map(|piece| (piece.text(), piece.separator))
            .collect();
        assert_eq!(
            words,
            [
                ("", Some(' ')),
                ("α", Some('\t')),
                ("", Some('\t')),
                ("b", Some(' '))
            ]
        );
        let collapsed = collapse_whitespace(text);
        let words: Vec<_> = word_pieces(&collapsed, WordSeparators::Collapsed)
            .map(|piece| (piece.text(), piece.separator))
            .collect();
        assert_eq!(
            words,
            [
                ("", Some(' ')),
                ("α", Some(' ')),
                ("b", Some(' ')),
                ("c\u{a0}d", Some(' '))
            ]
        );
    }
}
