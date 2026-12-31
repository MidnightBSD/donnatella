//! Find in page: where a phrase is painted in a laid-out box tree.
//!
//! Layout cuts text into one run per word and per space, and wraps a
//! paragraph over several lines, so a phrase is matched against the joined
//! text of a block and then mapped back to the pieces of the runs it covers.

use crate::box_tree::{BoxKind, BoxNode, Visibility};
use crate::layout::FontMetrics;

/// One occurrence of the phrase, in document order.
#[derive(Clone, Debug, PartialEq)]
pub struct TextMatch {
    /// The painted areas `[x, y, width, height]`, one for each line the
    /// occurrence is on.
    pub rects: Vec<[f64; 4]>,
}

/// A visible text run and the text it belongs with.
struct Run<'a> {
    node: &'a BoxNode,
    /// Runs of one block share a group; a phrase never spans two groups.
    group: usize,
    /// The line box the run is on.
    line: usize,
}

struct Walk<'a> {
    runs: Vec<Run<'a>>,
    group: usize,
    line: usize,
}

/// One character of a block's text, folded for comparison, and the bytes of
/// the run it came from. A space added between lines has no run.
struct Folded {
    character: char,
    source: Option<(usize, usize, usize)>,
}

/// Every place `query` is shown in the tree. Case is ignored unless
/// `match_case` is set, and any run of white space matches any other.
///
/// Text that is not painted is left out: `visibility: hidden`, and text
/// wholly outside a box that clips its overflow. Text inside form controls
/// and other replaced boxes is not searched.
pub fn find_text(root: &BoxNode, query: &str, match_case: bool, metrics: &dyn FontMetrics) -> Vec<TextMatch> {
    let needle = fold(query, match_case);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut walk = Walk { runs: Vec::new(), group: 0, line: 0 };
    collect(root, None, &mut walk);

    let mut matches = Vec::new();
    let mut start = 0;
    while start < walk.runs.len() {
        let group = walk.runs[start].group;
        let end = start + walk.runs[start..].iter().take_while(|run| run.group == group).count();
        search_block(&walk.runs, start..end, &needle, match_case, metrics, &mut matches);
        start = end;
    }
    matches
}

fn is_space(character: char) -> bool {
    character.is_whitespace() || character == '\u{a0}'
}

/// The characters to compare: lower case unless `match_case`, with each run
/// of white space as one space.
fn fold(text: &str, match_case: bool) -> Vec<char> {
    let mut folded = Vec::new();
    for character in text.chars() {
        if is_space(character) {
            if folded.last() != Some(&' ') {
                folded.push(' ');
            }
        } else if match_case {
            folded.push(character);
        } else {
            folded.extend(character.to_lowercase());
        }
    }
    folded
}

/// `[left, top, right, bottom]` of what both areas cover.
fn intersect(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn collect<'a>(b: &'a BoxNode, clip: Option<[f64; 4]>, walk: &mut Walk<'a>) {
    match b.kind {
        BoxKind::TextRun => {
            let shown = b.props.visibility == Visibility::Visible
                && b.width > 0.0 && b.height > 0.0 && !b.text.is_empty()
                && clip.is_none_or(|clip| {
                    let [left, top, right, bottom] = intersect(clip, [b.x, b.y, b.x + b.width, b.y + b.height]);
                    left < right && top < bottom
                });
            if shown {
                walk.runs.push(Run { node: b, group: walk.group, line: walk.line });
            }
            return;
        }
        // a control's text is its value, kept by the front end
        BoxKind::Replaced | BoxKind::Marker => {
            walk.group += 1;
            return;
        }
        BoxKind::Line => walk.line += 1,
        BoxKind::Inline => {}
        _ => walk.group += 1,
    }
    let [clip_x, clip_y] = b.overflow_clip_axes();
    let clip = if clip_x || clip_y {
        let own = [
            if clip_x { b.x } else { f64::NEG_INFINITY },
            if clip_y { b.y } else { f64::NEG_INFINITY },
            if clip_x { b.x + b.width } else { f64::INFINITY },
            if clip_y { b.y + b.height } else { f64::INFINITY },
        ];
        Some(clip.map_or(own, |outer| intersect(outer, own)))
    } else {
        clip
    };
    for child in &b.children {
        collect(child, clip, walk);
    }
    // text after a block inside this box does not continue the text before it
    if !matches!(b.kind, BoxKind::Line | BoxKind::Inline) {
        walk.group += 1;
    }
}

fn search_block(
    runs: &[Run<'_>],
    block: std::ops::Range<usize>,
    needle: &[char],
    match_case: bool,
    metrics: &dyn FontMetrics,
    matches: &mut Vec<TextMatch>,
) {
    let mut text: Vec<Folded> = Vec::new();
    let mut line = None;
    for index in block {
        let run = &runs[index];
        // a line break stands for the space that wrapping removed
        if line.is_some_and(|line| line != run.line) && text.last().is_some_and(|last| last.character != ' ') {
            text.push(Folded { character: ' ', source: None });
        }
        line = Some(run.line);
        for (at, character) in run.node.text.char_indices() {
            let source = Some((index, at, at + character.len_utf8()));
            if is_space(character) {
                if text.last().is_none_or(|last| last.character != ' ') {
                    text.push(Folded { character: ' ', source });
                }
            } else if match_case {
                text.push(Folded { character, source });
            } else {
                text.extend(character.to_lowercase().map(|character| Folded { character, source }));
            }
        }
    }

    let mut at = 0;
    while at + needle.len() <= text.len() {
        if text[at..at + needle.len()].iter().map(|folded| folded.character).ne(needle.iter().copied()) {
            at += 1;
            continue;
        }
        let rects = rects(runs, &text[at..at + needle.len()], metrics);
        if !rects.is_empty() {
            matches.push(TextMatch { rects });
        }
        at += needle.len();
    }
}

/// The areas the matched characters cover, joined where they touch on a line.
fn rects(runs: &[Run<'_>], matched: &[Folded], metrics: &dyn FontMetrics) -> Vec<[f64; 4]> {
    // the bytes matched in each run, in order
    let mut pieces: Vec<(usize, usize, usize)> = Vec::new();
    for (run, from, to) in matched.iter().filter_map(|folded| folded.source) {
        match pieces.last_mut() {
            Some(last) if last.0 == run => last.2 = last.2.max(to),
            _ => pieces.push((run, from, to)),
        }
    }
    let mut rects: Vec<[f64; 4]> = Vec::new();
    for (run, from, to) in pieces {
        let node = runs[run].node;
        let whole = from == 0 && to == node.text.len();
        let (x, width) = if whole || node.vertical_text {
            (node.x, node.width)
        } else {
            // measured parts are scaled to the run's own width, which also
            // holds its letter spacing and justification
            let full = metrics.text_width(&node.text, &node.props.font);
            let scale = if full > 0.0 { node.width / full } else { 0.0 };
            let before = metrics.text_width(&node.text[..from], &node.props.font) * scale;
            let through = metrics.text_width(&node.text[..to], &node.props.font) * scale;
            let (near, far) = if node.props.direction_rtl {
                (node.width - through, node.width - before)
            } else {
                (before, through)
            };
            (node.x + near.clamp(0.0, node.width), (far - near).clamp(0.0, node.width))
        };
        if width <= 0.0 {
            continue;
        }
        match rects.last_mut() {
            Some(last) if (last[1] - node.y).abs() < 0.5 && (last[3] - node.height).abs() < 0.5
                && (x - (last[0] + last[2])).abs() < 1.0 => last[2] = x + width - last[0],
            _ => rects.push([x, node.y, width, node.height]),
        }
    }
    rects
}
