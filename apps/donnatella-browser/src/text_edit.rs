//! Pure text-control editing decisions over live DOM values and selections.

use std::ops::Range;

use donnatella_dom::{Document, NodeId, SelectionDirection, TextSelection};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Insert(String),
    Paste(String),
    Cut,
    Backspace,
    Delete,
    Left { extend: bool },
    Right { extend: bool },
    Home { extend: bool },
    End { extend: bool },
    Vertical { down: bool, extend: bool },
    MoveTo { offset: u32, extend: bool, upstream: bool },
    SelectAll,
    Place(u32),
    Drag { anchor: u32, focus: u32, scroll: Option<[u32; 2]> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    pub(crate) value: String,
    pub(crate) selection: TextSelection,
    pub(crate) value_changed: bool,
    pub(crate) selection_changed: bool,
}

impl Edit {
    /// Apply after keydown/beforeinput handlers have accepted the edit. The
    /// caller must re-plan if those handlers changed the control in between.
    pub(crate) fn apply(&self, doc: &mut Document, node: NodeId) -> bool {
        if !doc.text_selection_applies(node) {
            return false;
        }
        if self.value_changed && !doc.set_user_text_control_value(node, &self.value) {
            return false;
        }
        doc.set_text_selection(
            node,
            self.selection.start,
            self.selection.end,
            self.selection.direction,
        )
    }
}

/// Compute an edit without mutating DOM or form state. Read-only controls can
/// move their selection, but cannot replace or delete text.
pub(crate) fn plan(doc: &Document, node: NodeId, action: Action) -> Option<Edit> {
    if !doc.is_live_node(node) || doc.form_control_disabled(node) {
        return None;
    }
    let value = doc.text_control_edit_value(node)?;
    let old = doc.text_selection(node)?;
    let units: Vec<u16> = value.encode_utf16().collect();
    let length = u32::try_from(units.len()).unwrap_or(u32::MAX);
    let mut selection = old;
    let mut next_value = value.clone();
    let readonly = doc.has_attribute(node, "readonly");
    match action {
        Action::SelectAll => {
            selection = TextSelection {
                start: 0,
                end: length,
                direction: SelectionDirection::None,
            }
        }
        Action::Place(offset) => selection = caret_selection(offset.min(length)),
        Action::Drag { anchor, focus, .. } => selection = moved(anchor.min(length), focus.min(length), true),
        Action::MoveTo { offset, extend, .. } => {
            selection = moved(anchor_focus(old).0, offset.min(length), extend);
        }
        Action::Left { extend } => {
            let (anchor, focus) = anchor_focus(old);
            let destination = if !extend && old.start != old.end {
                old.start
            } else {
                adjacent_grapheme(&value, focus, false).start
            };
            selection = moved(anchor, destination, extend);
        }
        Action::Right { extend } => {
            let (anchor, focus) = anchor_focus(old);
            let destination = if !extend && old.start != old.end {
                old.end
            } else {
                adjacent_grapheme(&value, focus, true).end
            };
            selection = moved(anchor, destination, extend);
        }
        Action::Home { extend } | Action::End { extend } => {
            let (_, focus) = anchor_focus(old);
            let end = matches!(action, Action::End { .. });
            let destination = if doc.is_html_element(node, "textarea") {
                line_edge(&units, focus, end)
            } else if end {
                length
            } else {
                0
            };
            selection = moved(anchor_focus(old).0, destination, extend);
        }
        Action::Insert(text) | Action::Paste(text) if !readonly => {
            let inserted = if doc.is_html_element(node, "textarea") {
                text.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                text.replace(['\r', '\n'], "")
            };
            let (new_value, caret) = replace(&units, old.start, old.end, &inserted);
            next_value = new_value;
            selection = caret_selection(caret);
        }
        Action::Cut if !readonly && old.start != old.end && !doc.is_input_type(node, "password") => {
            let (new_value, caret) = replace(&units, old.start, old.end, "");
            next_value = new_value;
            selection = caret_selection(caret);
        }
        Action::Backspace | Action::Delete if !readonly => {
            let range = if old.start == old.end {
                adjacent_grapheme(&value, old.start, matches!(action, Action::Delete))
            } else {
                old.start..old.end
            };
            let (new_value, caret) = replace(&units, range.start, range.end, "");
            next_value = new_value;
            selection = caret_selection(caret);
        }
        _ => {}
    }
    if let Some(max) = doc
        .content_attribute(node, "maxlength")
        .and_then(|n| n.trim().parse::<usize>().ok())
    {
        let size = next_value.encode_utf16().count();
        if size > max && size > units.len() {
            next_value = value.clone();
            selection = old;
        }
    }
    Some(Edit {
        value_changed: next_value != value,
        selection_changed: selection != old,
        value: next_value,
        selection,
    })
}

pub(crate) fn selected_text(doc: &Document, node: NodeId) -> Option<String> {
    if doc.is_input_type(node, "password") { return None; }
    let selection = doc.text_selection(node)?;
    if selection.start == selection.end { return None; }
    let units: Vec<_> = doc.text_control_edit_value(node)?.encode_utf16().collect();
    let selected = units.get(selection.start as usize..selection.end as usize)?;
    Some(String::from_utf16_lossy(selected))
}

pub(crate) fn anchor_focus(selection: TextSelection) -> (u32, u32) {
    if selection.direction == SelectionDirection::Backward {
        (selection.end, selection.start)
    } else {
        (selection.start, selection.end)
    }
}

fn moved(anchor: u32, focus: u32, extend: bool) -> TextSelection {
    if !extend {
        return caret_selection(focus);
    }
    TextSelection {
        start: anchor.min(focus),
        end: anchor.max(focus),
        direction: if focus < anchor {
            SelectionDirection::Backward
        } else if focus > anchor {
            SelectionDirection::Forward
        } else {
            SelectionDirection::None
        },
    }
}

fn caret_selection(caret: u32) -> TextSelection {
    TextSelection {
        start: caret,
        end: caret,
        direction: SelectionDirection::None,
    }
}

/// Find the cluster in the given direction, or the cluster containing a caret
/// placed between its UTF-16 units. Empty ranges mark the edges of the value.
fn adjacent_grapheme(value: &str, position: u32, forward: bool) -> Range<u32> {
    if position == 0 && !forward {
        return 0..0;
    }
    let mut start: u32 = 0;
    for grapheme in value.graphemes(true) {
        let len = u32::try_from(grapheme.encode_utf16().count()).unwrap_or(u32::MAX);
        let end = start.saturating_add(len);
        if end > position || (end == position && !forward) {
            return start..end;
        }
        start = end;
    }
    start..start
}

/// Backspace at the end of controls without live selection state.
pub(crate) fn remove_last_grapheme(value: &mut String) {
    if let Some((start, _)) = value.grapheme_indices(true).next_back() {
        value.truncate(start);
    }
}

fn line_edge(units: &[u16], position: u32, end: bool) -> u32 {
    let index = (position as usize).min(units.len());
    if end {
        (index
            + units[index..]
                .iter()
                .position(|unit| *unit == b'\n' as u16)
                .unwrap_or(units.len() - index)) as u32
    } else {
        units[..index]
            .iter()
            .rposition(|unit| *unit == b'\n' as u16)
            .map_or(0, |position| position + 1) as u32
    }
}

fn replace(units: &[u16], start: u32, end: u32, replacement: &str) -> (String, u32) {
    let inserted: Vec<_> = replacement.encode_utf16().collect();
    let start = (start as usize).min(units.len());
    let end = (end as usize).min(units.len()).max(start);
    let mut value = Vec::with_capacity(units.len() - (end - start) + inserted.len());
    value.extend_from_slice(&units[..start]);
    value.extend_from_slice(&inserted);
    value.extend_from_slice(&units[end..]);
    (
        String::from_utf16_lossy(&value),
        u32::try_from(start + inserted.len()).unwrap_or(u32::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use donnatella_dom::Namespace;

    #[test]
    fn edits_use_live_selection_and_utf16_boundaries() {
        let mut doc = Document::new();
        let input = doc.create_element("input", Namespace::Html);
        doc.set_text_control_value(input, "A😀BC");
        doc.set_text_selection(input, 1, 3, SelectionDirection::Forward);
        let edit = plan(&doc, input, Action::Insert("X".into())).unwrap();
        assert_eq!(doc.text_control_value(input).as_deref(), Some("A😀BC"));
        assert_eq!(edit.value, "AXBC");
        assert!(edit.apply(&mut doc, input));
        assert_eq!(doc.text_selection(input).unwrap().start, 2);
        let edit = plan(&doc, input, Action::Backspace).unwrap();
        assert_eq!(edit.value, "ABC");
        edit.apply(&mut doc, input);
        doc.set_text_control_value(input, "A😀B");
        doc.set_text_selection(input, 3, 3, SelectionDirection::None);
        assert_eq!(plan(&doc, input, Action::Backspace).unwrap().value, "AB");
    }

    #[test]
    fn keyboard_moves_and_deletes_extended_grapheme_clusters() {
        let mut doc = Document::new();
        for tag in ["input", "textarea"] {
            let control = doc.create_element(tag, Namespace::Html);
            for (grapheme, units) in [("e\u{301}", 2), ("👩🏾‍🔬", 7), ("🇺🇳", 4)] {
                let value = format!("A{grapheme}B");
                let end = 1 + units;
                doc.set_text_control_value(control, &value);
                doc.set_text_selection(control, 1, 1, SelectionDirection::None);

                let forward = plan(&doc, control, Action::Right { extend: true }).unwrap();
                assert_eq!(forward.selection.start, 1);
                assert_eq!(forward.selection.end, end);
                assert_eq!(forward.selection.direction, SelectionDirection::Forward);
                let delete = plan(&doc, control, Action::Delete).unwrap();
                assert_eq!(delete.value, "AB");
                assert_eq!(delete.selection, caret_selection(1));

                doc.set_text_selection(control, end, end, SelectionDirection::None);
                let left = plan(&doc, control, Action::Left { extend: false }).unwrap();
                assert_eq!(left.selection, caret_selection(1));
                let backward = plan(&doc, control, Action::Backspace).unwrap();
                assert_eq!(backward.value, "AB");
                assert_eq!(backward.selection, caret_selection(1));

                doc.set_text_selection(control, 2, 2, SelectionDirection::None);
                for action in [Action::Backspace, Action::Delete] {
                    let edit = plan(&doc, control, action).unwrap();
                    assert_eq!(edit.value, "AB");
                    assert_eq!(edit.selection, caret_selection(1));
                }

                let mut fallback = format!("A{grapheme}");
                remove_last_grapheme(&mut fallback);
                assert_eq!(fallback, "A");
            }
        }
    }

    #[test]
    fn shift_extends_and_reverses_and_readonly_keeps_value() {
        let mut doc = Document::new();
        let input = doc.create_element("input", Namespace::Html);
        doc.set_text_control_value(input, "abcd");
        doc.set_text_selection(input, 2, 2, SelectionDirection::None);
        plan(&doc, input, Action::Left { extend: true })
            .unwrap()
            .apply(&mut doc, input);
        assert_eq!(
            doc.text_selection(input).unwrap(),
            TextSelection {
                start: 1,
                end: 2,
                direction: SelectionDirection::Backward
            }
        );
        plan(&doc, input, Action::Right { extend: true })
            .unwrap()
            .apply(&mut doc, input);
        assert_eq!(doc.text_selection(input).unwrap().start, 2);
        plan(&doc, input, Action::Right { extend: true })
            .unwrap()
            .apply(&mut doc, input);
        assert_eq!(
            doc.text_selection(input).unwrap().direction,
            SelectionDirection::Forward
        );
        doc.set_attribute(input, "readonly", "");
        assert!(!plan(&doc, input, Action::Delete).unwrap().value_changed);
        assert_eq!(
            plan(&doc, input, Action::SelectAll).unwrap().selection.end,
            4
        );
    }

    #[test]
    fn home_end_follow_textarea_lines_and_delete_selection() {
        let mut doc = Document::new();
        let area = doc.create_element("textarea", Namespace::Html);
        doc.set_text_control_value(area, "one\ntwo\nthree");
        doc.set_text_selection(area, 5, 5, SelectionDirection::None);
        assert_eq!(
            plan(&doc, area, Action::Home { extend: false })
                .unwrap()
                .selection
                .start,
            4
        );
        assert_eq!(
            plan(&doc, area, Action::End { extend: false })
                .unwrap()
                .selection
                .start,
            7
        );
        doc.set_text_selection(area, 4, 7, SelectionDirection::Forward);
        assert_eq!(
            plan(&doc, area, Action::Delete).unwrap().value,
            "one\n\nthree"
        );
    }
}
