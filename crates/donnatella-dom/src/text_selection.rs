//! Text-control selections use UTF-16 code-unit offsets, as exposed by HTML.
use std::borrow::Cow;

use crate::{Document, NodeId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionDirection {
    Forward,
    Backward,
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSelection {
    pub start: u32,
    pub end: u32,
    pub direction: SelectionDirection,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StoredTextSelection {
    range: TextSelection,
    upstream: bool,
    view_offset: Option<[u32; 2]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionMode {
    Select,
    Start,
    End,
    #[default]
    Preserve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSelectionError {
    InvalidState,
    IndexSize,
}

impl Document {
    /// Text controls that can hold a rendered caret or selection, including
    /// email inputs. Unknown input types use the text state.
    pub fn text_selection_applies(&self, node: NodeId) -> bool {
        if !self.is_live_node(node) {
            return false;
        }
        if self.is_html_element(node, "textarea") {
            return true;
        }
        if !self.is_html_element(node, "input") {
            return false;
        }
        let kind = self
            .content_attribute(node, "type")
            .unwrap_or("")
            .to_ascii_lowercase();
        !matches!(
            kind.as_str(),
            "hidden"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
                | "number"
                | "range"
                | "color"
                | "checkbox"
                | "radio"
                | "file"
                | "submit"
                | "image"
                | "reset"
                | "button"
        )
    }

    /// The range APIs are narrower than select(): email inputs can select
    /// their rendered text, but expose null/InvalidStateError for ranges.
    pub fn text_selection_range_applies(&self, node: NodeId) -> bool {
        self.text_selection_applies(node) && !self.is_input_type(node, "email")
    }

    pub fn text_control_value(&self, node: NodeId) -> Option<String> {
        let value = self.text_control_edit_value(node)?;
        if self.is_input_type(node, "email") && !value.is_ascii() {
            let addresses = email_addresses(&value, self.has_attribute(node, "multiple"));
            let addresses = addresses
                .map(|address| ascii_email_address(address).unwrap_or(Cow::Borrowed(address)))
                .collect::<Vec<_>>();
            return Some(addresses.join(","));
        }
        Some(value)
    }

    /// Text displayed and edited by native controls. In an email field the
    /// user can keep editing an international domain while scripts read ASCII.
    pub fn text_control_edit_value(&self, node: NodeId) -> Option<String> {
        if !self.text_selection_applies(node) && !self.is_input_type(node, "email") {
            return None;
        }
        if self.is_html_element(node, "textarea") {
            return Some(self.textarea_value(node));
        }
        let raw = self
            .live_input_values
            .get(&node)
            .map(String::as_str)
            .or_else(|| self.content_attribute(node, "value"))
            .unwrap_or("");
        let value = raw.replace(['\r', '\n'], "");
        Some(self.sanitize_text_input_value(node, value))
    }

    pub(crate) fn input_bad_email_value(&self, node: NodeId) -> bool {
        if !self.is_input_type(node, "email") || !self.user_edited_text_controls.contains(&node) {
            return false;
        }
        self.text_control_edit_value(node).is_some_and(|value| {
            email_addresses(&value, self.has_attribute(node, "multiple"))
                .any(|address| ascii_email_address(address).is_err())
        })
    }

    fn sanitize_text_input_value(&self, node: NodeId, value: String) -> String {
        if self.is_input_type(node, "email") && self.has_attribute(node, "multiple") {
            value.split(',').map(trim_input_space).collect::<Vec<_>>().join(",")
        } else if self.is_input_type(node, "url") || self.is_input_type(node, "email") {
            trim_input_space(&value).to_owned()
        } else {
            value
        }
    }

    /// Set the live value and dirty flag without changing the default value.
    pub fn set_text_control_value(&mut self, node: NodeId, value: &str) -> bool {
        let Some(before) = self.text_control_edit_value(node) else {
            return false;
        };
        self.user_edited_text_controls.remove(&node);
        if self.is_html_element(node, "textarea") {
            self.set_textarea_value(node, value);
        } else {
            let value = value.replace(['\r', '\n'], "");
            let value = self.sanitize_text_input_value(node, value);
            self.live_input_values.insert(node, value);
            if self.text_control_edit_value(node).as_deref() != Some(before.as_str()) {
                self.collapse_text_selection_to_end(node);
            }
        }
        true
    }

    /// Record a native user edit, distinct from the value and range script setters.
    pub fn set_user_text_control_value(&mut self, node: NodeId, value: &str) -> bool {
        if !self.set_text_control_value(node, value) { return false; }
        self.user_edited_text_controls.insert(node);
        true
    }

    pub fn text_selection(&self, node: NodeId) -> Option<TextSelection> {
        if !self.text_selection_applies(node) { return None; }
        let length = utf16_len(&self.text_control_edit_value(node)?);
        let mut selection = self.text_selections.get(&node).map(|stored| stored.range).unwrap_or_default();
        selection.end = selection.end.min(length);
        selection.start = selection.start.min(selection.end);
        Some(selection)
    }

    /// Selection exposed by selectionStart/End/Direction and range methods.
    pub fn text_selection_range(&self, node: NodeId) -> Option<TextSelection> {
        if !self.text_selection_range_applies(node) {
            return None;
        }
        self.text_selection(node)
    }

    /// Return false for unsupported controls. Reversed endpoints collapse to end.
    pub fn set_text_selection(
        &mut self,
        node: NodeId,
        start: u32,
        end: u32,
        direction: SelectionDirection,
    ) -> bool {
        if !self.text_selection_applies(node) { return false; }
        let Some(value) = self.text_control_edit_value(node) else {
            return false;
        };
        let end = end.min(utf16_len(&value));
        self.text_selections.insert(
            node,
            StoredTextSelection {
                range: TextSelection { start: start.min(end), end, direction },
                ..Default::default()
            },
        );
        true
    }

    /// Whether the native focus endpoint belongs to the earlier visual line
    /// when two wrapped lines share the same logical offset.
    pub fn text_caret_upstream(&self, node: NodeId) -> bool {
        self.text_selections.get(&node).is_some_and(|stored| stored.upstream)
    }

    /// Visual affinity is private to native editing, outside the HTML range APIs.
    pub fn set_text_caret_upstream(&mut self, node: NodeId, upstream: bool) {
        if let Some(stored) = self.text_selections.get_mut(&node) {
            stored.upstream = upstream;
        }
    }

    /// The control's native text viewport after a pointer scroll, in CSS pixels.
    pub fn text_control_view_offset(&self, node: NodeId) -> Option<[u32; 2]> {
        self.text_selections.get(&node)?.view_offset
    }

    pub fn set_text_control_view_offset(&mut self, node: NodeId, offset: Option<[u32; 2]>) {
        if let Some(stored) = self.text_selections.get_mut(&node) {
            stored.view_offset = offset;
        }
    }

    pub(crate) fn clamp_text_selection(&mut self, node: NodeId) {
        if !self.text_selections.contains_key(&node) {
            return;
        }
        if let Some(selection) = self.text_selection(node) {
            self.text_selections.insert(node, StoredTextSelection { range: selection, ..Default::default() });
        }
    }

    /// Email keeps a selection that scripts cannot read. A control that gains
    /// the range APIs on leaving it starts with the cursor at the start.
    pub(crate) fn left_email_state(&mut self, node: NodeId) {
        if !self.is_input_type(node, "email") {
            self.text_selections.remove(&node);
        }
    }

    pub(crate) fn input_type_selection_changed(&mut self, node: NodeId) {
        if !self.is_input_type(node, "file") {
            self.selected_files.remove(&node);
        }
        if self.text_selection_applies(node) {
            self.clamp_text_selection(node);
            return;
        }
        self.text_selections.remove(&node);
        if self.has_numeric_input_value(node) || self.is_input_type(node, "color") {
            return;
        }
        let value = self.live_input_values.remove(&node);
        if let Some(value) =
            value.filter(|value| !value.is_empty() && !self.is_input_type(node, "file"))
        {
            self.set_attribute(node, "value", &value);
        }
    }

    pub(crate) fn collapse_text_selection_to_end(&mut self, node: NodeId) {
        if !self.text_selection_applies(node) { return; }
        if let Some(value) = self.text_control_edit_value(node) {
            let end = utf16_len(&value);
            self.text_selections.insert(
                node,
                StoredTextSelection {
                    range: TextSelection { start: end, end, direction: SelectionDirection::None },
                    ..Default::default()
                },
            );
        }
    }

    /// Replace a code-unit range. A split surrogate is represented as U+FFFD
    /// because DOM strings are presently stored as Rust UTF-8 strings.
    pub fn replace_text_range(
        &mut self,
        node: NodeId,
        replacement: &str,
        start: u32,
        end: u32,
        mode: SelectionMode,
    ) -> Result<(), TextSelectionError> {
        if !self.text_selection_range_applies(node) { return Err(TextSelectionError::InvalidState); }
        let Some(value) = self.text_control_value(node) else {
            return Err(TextSelectionError::InvalidState);
        };
        if start > end {
            self.set_text_control_value(node, &value);
            return Err(TextSelectionError::IndexSize);
        }
        let old = self.text_selection(node).expect("applicable control");
        let units: Vec<u16> = value.encode_utf16().collect();
        let start = start.min(units.len() as u32);
        let end = end.min(units.len() as u32);
        let inserted: Vec<u16> = replacement.encode_utf16().collect();
        let mut result = Vec::with_capacity(units.len() + inserted.len());
        result.extend_from_slice(&units[..start as usize]);
        result.extend_from_slice(&inserted);
        result.extend_from_slice(&units[end as usize..]);
        let value = String::from_utf16_lossy(&result);
        self.set_text_control_value(node, &value);
        let replacement_end = start.saturating_add(inserted.len() as u32);
        let adjust = |position: u32, inside: u32| {
            if position > end {
                (i64::from(position) + i64::from(replacement_end) - i64::from(end)).max(0) as u32
            } else if position > start {
                inside
            } else {
                position
            }
        };
        let (new_start, new_end) = match mode {
            SelectionMode::Select => (start, replacement_end),
            SelectionMode::Start => (start, start),
            SelectionMode::End => (replacement_end, replacement_end),
            SelectionMode::Preserve => (adjust(old.start, start), adjust(old.end, replacement_end)),
        };
        self.set_text_selection(node, new_start, new_end, SelectionDirection::None);
        Ok(())
    }
}

fn email_addresses(value: &str, multiple: bool) -> impl Iterator<Item = &str> {
    value.splitn(if multiple { usize::MAX } else { 1 }, ',')
}

fn ascii_email_address(address: &str) -> Result<Cow<'_, str>, idna::Errors> {
    let Some((local, domain)) = address.split_once('@') else {
        return Ok(Cow::Borrowed(address));
    };
    if domain.is_ascii() {
        return Ok(Cow::Borrowed(address));
    }
    let domain = idna::domain_to_ascii_strict(domain)?;
    Ok(Cow::Owned(format!("{local}@{domain}")))
}

fn trim_input_space(value: &str) -> &str {
    value.trim_matches(['\t', '\n', '\x0c', '\r', ' '])
}

fn utf16_len(value: &str) -> u32 {
    u32::try_from(value.encode_utf16().count()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Namespace;

    #[test]
    fn editing_email_keeps_unicode_while_validation_uses_ascii() {
        let mut doc = Document::new();
        let email = doc.create_element("input", Namespace::Html);
        doc.set_attribute(email, "type", "email");
        assert!(doc.set_user_text_control_value(email, "test@お"));
        assert!(doc.set_user_text_control_value(email, "test@お.com"));
        assert_eq!(doc.text_control_edit_value(email).as_deref(), Some("test@お.com"));
        assert_eq!(doc.text_control_value(email).as_deref(), Some("test@xn--t8j.com"));
        assert_eq!(doc.text_selection(email).unwrap().end, utf16_len("test@お.com"));
        assert!(doc.control_satisfies_constraints(email));

        let invalid = "test@one\u{200d}.com";
        assert!(doc.set_user_text_control_value(email, invalid));
        assert!(doc.input_bad_value(email));
        assert_eq!(doc.text_control_value(email).as_deref(), Some(invalid));
        assert!(doc.set_text_control_value(email, invalid));
        assert!(!doc.input_bad_value(email));
        assert!(doc.input_type_mismatch(email));
    }
    #[test]
    fn selection_is_utf16_and_value_changes_only_collapse_when_changed() {
        let mut doc = Document::new();
        let input = doc.create_element("input", Namespace::Html);
        assert_eq!(doc.text_selection(input).unwrap().start, 0);
        assert!(doc.set_text_control_value(input, "a😀b"));
        assert_eq!(doc.text_selection(input).unwrap().start, 4);
        assert!(doc.set_text_selection(input, 1, 3, SelectionDirection::Forward));
        assert!(doc.set_text_control_value(input, "a😀b"));
        assert_eq!(doc.text_selection(input).unwrap().start, 1);
        doc.replace_text_range(input, "xy", 1, 3, SelectionMode::Select)
            .unwrap();
        assert_eq!(doc.text_control_value(input).as_deref(), Some("axyb"));
        assert_eq!(
            doc.text_selection(input).unwrap(),
            TextSelection {
                start: 1,
                end: 3,
                direction: SelectionDirection::None
            }
        );
        assert_eq!(doc.get_attribute(input, "value"), None);
        assert_eq!(
            doc.replace_text_range(input, "", 4, 2, SelectionMode::Preserve),
            Err(TextSelectionError::IndexSize)
        );
    }

    #[test]
    fn preserve_range_and_type_transitions() {
        let mut doc = Document::new();
        let input = doc.create_element("input", Namespace::Html);
        doc.set_text_control_value(input, "foobar");
        doc.set_text_selection(input, 0, 5, SelectionDirection::None);
        doc.replace_text_range(input, "", 3, 6, SelectionMode::Preserve)
            .unwrap();
        assert_eq!(doc.text_control_value(input).as_deref(), Some("foo"));
        assert_eq!(doc.text_selection(input).unwrap().end, 3);
        doc.set_attribute(input, "type", "password");
        assert_eq!(doc.text_selection(input).unwrap().end, 3);
        doc.set_attribute(input, "type", "number");
        assert!(doc.text_selection(input).is_none());
        doc.set_attribute(input, "type", "text");
        assert_eq!(doc.text_selection(input).unwrap().start, 0);
    }

    #[test]
    fn textarea_default_mutations_clamp_and_transfer_retains_selection() {
        let mut source = Document::new();
        let node = source.create_element("textarea", Namespace::Html);
        source.set_text_content(node, "abcdef");
        source.set_text_selection(node, 3, 5, SelectionDirection::Backward);
        source.set_text_content(node, "x");
        assert_eq!(source.text_selection(node).unwrap().end, 0);
        source.set_text_control_value(node, "a😀b");
        source.set_text_selection(node, 1, 3, SelectionDirection::Backward);
        let mut destination = Document::new();
        let moved = destination
            .transfer_subtree_from(&mut source, node)
            .unwrap()
            .root;
        assert_eq!(
            destination.text_control_value(moved).as_deref(),
            Some("a😀b")
        );
        assert_eq!(
            destination.text_selection(moved).unwrap(),
            TextSelection {
                start: 1,
                end: 3,
                direction: SelectionDirection::Backward
            }
        );
        assert!(source.text_selection(node).is_none());
    }
    #[test]
    fn user_length_constraints_track_edits_and_utf16_values() {
        let mut doc = Document::new();
        let input = doc.create_element("input", Namespace::Html);
        doc.set_attribute(input, "minlength", "5");
        doc.set_attribute(input, "maxlength", "8");
        assert!(doc.set_text_control_value(input, "a"));
        assert!(!doc.text_length_too_short(input), "script value is not a user edit");
        assert!(doc.set_user_text_control_value(input, "a😀"));
        assert!(doc.text_length_too_short(input));
        assert!(!doc.control_satisfies_constraints(input));
        doc.set_attribute(input, "maxlength", "2");
        assert!(doc.text_length_too_long(input), "limits are live after edits");
        assert!(doc.set_text_control_value(input, "a"));
        assert!(!doc.text_length_too_short(input));
        assert!(doc.set_user_text_control_value(input, ""));
        assert!(!doc.text_length_too_short(input), "optional empty values are valid");
        doc.reset_live_input_value(input);
        assert!(!doc.text_length_too_short(input));

        let area = doc.create_element("textarea", Namespace::Html);
        doc.set_attribute(area, "minlength", "4");
        assert!(doc.set_user_text_control_value(area, "a\r\nb"));
        assert_eq!(doc.textarea_value(area), "a\nb");
        assert!(doc.text_length_too_short(area), "textarea measures normalized LF");
        doc.set_text_content(area, "new default");
        assert!(doc.text_length_too_short(area), "default content does not replace a dirty value");
        doc.set_textarea_value(area, "a");
        assert!(!doc.text_length_too_short(area), "script value clears the user-edit state");
        doc.reset_textarea_value(area);
        assert!(!doc.text_length_too_short(area));

        let email = doc.create_element("input", Namespace::Html);
        doc.set_attribute(email, "type", "email");
        doc.set_attribute(email, "minlength", "9");
        assert!(doc.set_user_text_control_value(email, "a@b.co"));
        assert!(doc.text_length_too_short(email));
        assert!(doc.text_selection_range(email).is_none(), "email range API remains unsupported");
        assert!(doc.set_text_control_value(email, "a@b.co"));
        assert!(!doc.text_length_too_short(email));
    }

}
