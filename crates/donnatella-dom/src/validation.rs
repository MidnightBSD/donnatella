//! HTML form constraint state shared by the DOM and browser.

mod step;
mod value;

use crate::{Document, Namespace, NodeId, NodeKind};
use value::{NumericType, trim_html_space};

/// Constraint states tracked for controls that fall outside a parsed range.
#[derive(Clone, Copy, Default)]
pub struct RangeValidity {
    pub underflow: bool,
    pub overflow: bool,
}

impl RangeValidity {
    pub fn out_of_range(self) -> bool {
        self.underflow || self.overflow
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SelectOption {
    pub node: NodeId,
    pub label: String,
    pub value: String,
    pub selected: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporalInputKind {
    Date,
    Month,
    Week,
    Time,
    DateTimeLocal,
}

impl Document {
    pub fn form_submission_skips_validation(&self, form: NodeId, submitter: Option<NodeId>) -> bool {
        self.has_attribute(form, "novalidate")
            || submitter.is_some_and(|node| self.has_attribute(node, "formnovalidate"))
    }

    pub fn control_validation_fails(&self, control: NodeId) -> bool {
        self.will_validate(control) && !self.control_satisfies_constraints(control)
    }

    pub fn control_satisfies_constraints(&self, control: NodeId) -> bool {
        self.custom_form_error(control).is_none()
            && !self.required_value_missing(control)
            && !self.input_type_mismatch(control)
            && !self.input_pattern_mismatch(control)
            && !self.input_bad_numeric_value(control)
            && !self.input_step_mismatch(control)
            && !self.input_range_validity(control).is_some_and(RangeValidity::out_of_range)
    }

    pub fn input_pattern_mismatch(&self, control: NodeId) -> bool {
        if !self.is_html_element(control, "input") {
            return false;
        }
        let Some(pattern) = self.get_attribute(control, "pattern") else { return false };
        let kind = self.get_attribute(control, "type").unwrap_or_default().to_ascii_lowercase();
        if matches!(kind.as_str(), "hidden" | "date" | "month" | "week" | "time" | "datetime-local"
            | "number" | "range" | "color" | "checkbox" | "radio" | "file" | "submit" | "image" | "reset" | "button")
        {
            return false;
        }
        let input = self.get_attribute(control, "value").unwrap_or_default();
        value::pattern_mismatch(&kind, input, self.has_attribute(control, "multiple"), pattern)
    }

    pub fn input_type_mismatch(&self, control: NodeId) -> bool {
        if !self.is_html_element(control, "input") {
            return false;
        }
        let kind = self.get_attribute(control, "type").unwrap_or_default();
        if !kind.eq_ignore_ascii_case("email") && !kind.eq_ignore_ascii_case("url") {
            return false;
        }
        let input = self.get_attribute(control, "value").unwrap_or_default();
        value::type_mismatch(kind, input, self.has_attribute(control, "multiple"))
    }

    pub fn input_range_validity(&self, control: NodeId) -> Option<RangeValidity> {
        let kind = self.numeric_input_type(control)?;
        let min = self.get_attribute(control, "min").and_then(|value| kind.attribute_number(value));
        let max = self.get_attribute(control, "max").and_then(|value| kind.attribute_number(value));
        let (min, max) = if kind == NumericType::Range {
            let min = min.unwrap_or(0.0);
            (Some(min), Some(max.unwrap_or(100.0).max(min)))
        } else {
            (min, max)
        };
        if min.is_none() && max.is_none() {
            return None;
        }
        let Some(value) = self.numeric_input_value(control).and_then(|value| kind.parse(&value)) else {
            return Some(RangeValidity::default());
        };
        let mut underflow = min.is_some_and(|min| value < min);
        let mut overflow = max.is_some_and(|max| value > max);
        if kind == NumericType::Time && min.zip(max).is_some_and(|(min, max)| max < min) {
            let outside = underflow && overflow;
            underflow = outside;
            overflow = outside;
        }
        Some(RangeValidity { underflow, overflow })
    }

    /// State used by the :valid and :invalid pseudo-classes.
    pub fn element_constraint_validity(&self, node: NodeId) -> Option<bool> {
        if self.is_html_element(node, "form") {
            return Some(!self.form_controls(node).any(|control| self.control_validation_fails(control)));
        }
        if self.is_html_element(node, "fieldset") {
            let mut pending = self.children(node).to_vec();
            while let Some(child) = pending.pop() {
                if self.control_validation_fails(child) {
                    return Some(false);
                }
                pending.extend(self.children(child).iter().copied());
            }
            return Some(true);
        }
        self.will_validate(node).then(|| !self.control_validation_fails(node))
    }

    fn html_form_tag(&self, node: NodeId) -> Option<&str> {
        match self.kind(node) {
            NodeKind::Element { name, namespace: Namespace::Html, .. } => Some(name),
            _ => None,
        }
    }

    pub fn form_control_disabled(&self, control: NodeId) -> bool {
        let tag = self.html_form_tag(control);
        if !matches!(tag, Some("button" | "fieldset" | "input" | "optgroup" | "option" | "select" | "textarea")) {
            return false;
        }
        if self.has_attribute(control, "disabled") {
            return true;
        }
        if tag == Some("optgroup") {
            return false;
        }
        if tag == Some("option") {
            for parent in std::iter::successors(self.parent(control), |&node| self.parent(node)) {
                match self.html_form_tag(parent) {
                    Some("select" | "hr" | "datalist" | "option") => break,
                    Some("optgroup") => return self.has_attribute(parent, "disabled"),
                    _ => {}
                }
            }
            return false;
        }
        let mut branch = control;
        while let Some(parent) = self.parent(branch) {
            if self.is_html_element(parent, "fieldset") && self.has_attribute(parent, "disabled")
                && self.children(parent).iter().copied().find(|&node| self.is_html_element(node, "legend")) != Some(branch) {
                return true;
            }
            branch = parent;
        }
        false
    }

    pub fn will_validate(&self, control: NodeId) -> bool {
        let candidate = match self.html_form_tag(control) {
            Some("input") => !["hidden", "button", "reset"].iter().any(|kind| self.is_input_type(control, kind))
                && !self.has_attribute(control, "readonly"),
            Some("textarea") => !self.has_attribute(control, "readonly"),
            Some("select") => true,
            Some("button") => self.is_submit_button(control),
            _ => false,
        };
        candidate && !self.form_control_disabled(control)
            && !std::iter::successors(self.parent(control), |&node| self.parent(node))
                .any(|node| self.is_html_element(node, "datalist"))
    }

    pub fn required_value_missing(&self, control: NodeId) -> bool {
        if self.is_input_type(control, "radio") {
            let mut required = false;
            for radio in self.radio_group(control) {
                if self.has_attribute(radio, "checked") {
                    return false;
                }
                required |= self.has_attribute(radio, "required");
            }
            return required;
        }
        if !self.has_attribute(control, "required") {
            return false;
        }
        match self.html_form_tag(control) {
            Some("select") => {
                let options = self.select_options(control);
                let placeholder = options.first().filter(|option| !self.has_attribute(control, "multiple")
                    && self.select_display_size(control) == 1 && self.parent(option.node) == Some(control)
                    && option.value.is_empty()).map(|option| option.node);
                !options.iter().any(|option| option.selected && Some(option.node) != placeholder)
            }
            Some("textarea") => !self.has_attribute(control, "readonly") && !self.form_control_disabled(control)
                && self.textarea_value(control).is_empty(),
            Some("input") if self.is_input_type(control, "checkbox") => !self.has_attribute(control, "checked"),
            Some("input") if self.is_input_type(control, "file") => self.selected_files(control).is_empty(),
            Some("input") => {
                let kind = self.get_attribute(control, "type").unwrap_or_default().to_ascii_lowercase();
                if self.has_attribute(control, "readonly") || self.form_control_disabled(control) || matches!(kind.as_str(),
                    "hidden" | "button" | "reset" | "submit" | "image" | "color" | "range") {
                    return false;
                }
                let value = self.get_attribute(control, "value").unwrap_or_default();
                if let Some(value) = self.numeric_input_value(control) {
                    return value.is_empty();
                }
                match kind.as_str() {
                    "email" | "url" => trim_html_space(value).is_empty(),
                    _ => value.is_empty(),
                }
            }
            _ => false,
        }
    }

    fn option_text(&self, option: NodeId) -> String {
        let mut text = String::new();
        let mut pending: Vec<_> = self.children(option).iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            match self.kind(node) {
                NodeKind::Text { data } => text.push_str(data),
                NodeKind::Element { name, namespace: Namespace::Html | Namespace::Svg, .. } if name == "script" => {}
                _ => pending.extend(self.children(node).iter().rev().copied()),
            }
        }
        text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn select_display_size(&self, select: NodeId) -> usize {
        if let Some(size) = self.get_attribute(select, "size") {
            let size = size.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let size = size.strip_prefix('+').unwrap_or(size);
            let digits = size.bytes().take_while(u8::is_ascii_digit).count();
            if digits != 0 {
                return size[..digits].parse().unwrap_or(usize::MAX);
            }
        }
        if self.has_attribute(select, "multiple") { 4 } else { 1 }
    }

    pub fn select_options(&self, select: NodeId) -> Vec<SelectOption> {
        if !self.is_html_element(select, "select") {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut pending: Vec<_> = self.children(select).iter().rev().map(|&node| (node, false)).collect();
        while let Some((node, in_optgroup)) = pending.pop() {
            let tag = self.html_form_tag(node);
            match tag {
                Some("option") => {
                    let text = self.option_text(node);
                    let label = self.get_attribute(node, "label").filter(|label| !label.is_empty());
                    result.push(SelectOption {
                        node,
                        label: label.unwrap_or(&text).to_owned(),
                        value: self.get_attribute(node, "value").unwrap_or(&text).to_owned(),
                        selected: self.has_attribute(node, "selected"),
                        disabled: self.form_control_disabled(node),
                    });
                }
                Some("select" | "hr" | "datalist" | "selectedcontent") => {}
                Some("optgroup") if in_optgroup => {}
                _ => {
                    let in_optgroup = in_optgroup || tag == Some("optgroup");
                    pending.extend(self.children(node).iter().rev().map(|&child| (child, in_optgroup)));
                }
            }
        }
        if !self.has_attribute(select, "multiple") {
            let mut selected = result.iter().rposition(|option| option.selected);
            if selected.is_none() && self.select_display_size(select) == 1 {
                selected = result.iter().position(|option| !option.disabled);
            }
            for (index, option) in result.iter_mut().enumerate() {
                option.selected = selected == Some(index);
            }
        }
        result
    }
}
