//! Suggestion collection and popup state for `<input list>` controls.

use std::collections::HashSet;

use donnatella_dom::{Document, NodeId};

use crate::form_state::NodePath;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub(crate) option: NodeId,
    pub(crate) value: String,
    pub(crate) label: String,
}

pub(crate) struct ActivePopup {
    pub(crate) input: NodePath,
    pub(crate) popup: crate::form_widgets::DatalistPopup,
}

pub(crate) fn is_suggestible_input(doc: &Document, input: NodeId) -> bool {
    doc.is_html_element(input, "input")
        && doc.has_attribute(input, "list")
        && !doc.has_attribute(input, "readonly")
        && !crate::forms::is_disabled(doc, input)
        && matches!(
            crate::form_state::input_type(doc, input).as_str(),
            "text" | "search" | "url" | "tel" | "email" | "number"
        )
}

/// Return options associated with an input's referenced datalist, filtered by
/// the current value using the prefix match used by native suggestion menus.
pub(crate) fn suggestions(doc: &Document, input: NodeId, current: &str) -> Vec<Suggestion> {
    if !doc.is_html_element(input, "input") {
        return Vec::new();
    }
    let list_id = doc.get_attribute(input, "list").filter(|id| !id.is_empty());
    let Some(list) = list_id
        .and_then(|id| doc.get_element_by_id(id))
        .filter(|&node| doc.is_html_element(node, "datalist"))
    else {
        return Vec::new();
    };
    let prefix = current.to_lowercase();
    let mut seen = HashSet::new();
    doc.get_elements_by_tag_name("option")
        .into_iter()
        .filter(|&option| {
            doc.is_in_subtree(option, list) && !crate::forms::is_disabled(doc, option)
        })
        .filter_map(|option| {
            let text = doc
                .text_content(option)
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let value = doc
                .get_attribute(option, "value")
                .unwrap_or(&text)
                .to_owned();
            if !value.to_lowercase().starts_with(&prefix) || !seen.insert(value.clone()) {
                return None;
            }
            let label = doc
                .get_attribute(option, "label")
                .filter(|label| !label.is_empty())
                .unwrap_or(&text)
                .to_owned();
            Some(Suggestion {
                option,
                value,
                label,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_resolve_list_id_filter_prefix_and_skip_disabled_duplicates() {
        let doc = donnatella_html::parse(
            "<input id='city' list='cities'><datalist id='cities'><option value='London' label='UK capital'><option value='Londonderry'><option value='Paris'><option value='London' disabled><option value='Long Beach'></datalist><datalist id='other'><option value='Lodz'></datalist>",
        );
        let input = doc.get_element_by_id("city").unwrap();
        let items = suggestions(&doc, input, "lon");
        assert_eq!(
            items
                .iter()
                .map(|item| item.value.as_str())
                .collect::<Vec<_>>(),
            ["London", "Londonderry", "Long Beach"]
        );
        assert_eq!(items[0].label, "UK capital");
    }

    #[test]
    fn unresolved_or_non_datalist_ids_produce_no_suggestions() {
        let doc = donnatella_html::parse(
            "<input list='missing'><div id='wrong'><option value='x'></div>",
        );
        let input = doc.get_elements_by_tag_name("input")[0];
        assert!(suggestions(&doc, input, "").is_empty());
        let doc =
            donnatella_html::parse("<input list='wrong'><div id='wrong'><option value='x'></div>");
        let input = doc.get_elements_by_tag_name("input")[0];
        assert!(suggestions(&doc, input, "").is_empty());
    }
}
