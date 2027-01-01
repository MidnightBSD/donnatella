//! Named navigation within one containing document's live child contexts.

use std::sync::Arc;

use donnatella_dom::{Document, NodeId};

use super::{nested_navigation::NestedNavigation, ChildDocuments};
use crate::page_runtime::LinkPolicy;
use crate::{ControlAction, Submission};

pub(super) struct SiblingTarget {
    pub(super) node: NodeId,
    pub(super) name: String,
    pub(super) token: Arc<()>,
    source_security: String,
    target_security: String,
}

impl SiblingTarget {
    pub(super) fn allows(&self, url: &str) -> bool {
        crate::embedded::allowed_from(&self.source_security, url)
            && crate::embedded::allowed_from(&self.target_security, url)
    }
}

pub(super) fn is_other_context_name(name: &str, source_name: Option<&str>) -> bool {
    !name.is_empty() && !name.starts_with('_') && source_name != Some(name)
}

pub(super) fn targets_parent_context(
    name: Option<&str>,
    source_name: Option<&str>,
    parent_name: Option<&str>,
) -> bool {
    name.is_some_and(|name| {
        name.eq_ignore_ascii_case("_parent")
            || parent_name == Some(name) && is_other_context_name(name, source_name)
    })
}

pub(super) fn sibling_target(
    navigation: &NestedNavigation,
    children: &ChildDocuments,
    document: &Document,
    source: NodeId,
    containing_security: &str,
    containing_name: Option<&str>,
    action: &ControlAction,
) -> Option<SiblingTarget> {
    let name = match action {
        ControlAction::FollowLink(link) if link.policy == LinkPolicy::Unrestricted => {
            link.target.as_deref()?
        }
        ControlAction::Navigate { target, .. } => target.as_deref()?,
        _ => return None,
    };
    if !is_other_context_name(name, navigation.context_name(document, source))
        || containing_name == Some(name)
    {
        return None;
    }
    let source_child = children.slots.get(&source)?;
    if source_child.scripts.link_policy != LinkPolicy::Unrestricted
        || matches!(action, ControlAction::Navigate { .. }) && !source_child.scripts.forms_allowed
    {
        return None;
    }

    // Pick the first eligible committed sibling in the containing DOM's order.
    // Context names are retained for the life of each navigable.
    let node = document
        .get_elements_by_tag_name("*")
        .into_iter()
        .find(|&node| {
            node != source
                && navigation.context_name(document, node) == Some(name)
                && navigation.current(document, node)
                && children.slots.contains_key(&node)
        })?;
    let target = &children.slots[&node];
    let route = SiblingTarget {
        node,
        name: name.to_owned(),
        token: target.token.clone(),
        source_security: source_child.security_url.clone(),
        target_security: target.security_url.clone(),
    };
    let url = match action {
        ControlAction::FollowLink(link) => &link.url,
        ControlAction::Navigate {
            request: Submission::Get { url, .. } | Submission::Post { url, .. },
            ..
        } => url,
        _ => return None,
    };
    (route.allows(url) && crate::embedded::allowed_from(containing_security, url)).then_some(route)
}
