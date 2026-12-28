//! The tree walk behind `setHTML` and the sanitized insertion methods. It
//! reads the document itself, not the script wrappers, which the markup being
//! checked could shadow with named properties, and it sees closed shadow roots.

use super::{JsResult2, element_cap};
use boa_engine::{Context, JsNativeError, JsValue};
use donnatella_dom::{Document, Namespace, NodeId};
use std::collections::HashSet;

struct Rules {
    safe: bool,
    elements: Option<HashSet<String>>,
    remove_elements: Option<HashSet<String>>,
    unwrap: Option<HashSet<String>>,
    attributes: Option<HashSet<String>>,
    remove_attributes: Option<HashSet<String>>,
}

fn names(value: Option<&JsValue>, ctx: &mut Context) -> JsResult2<Option<HashSet<String>>> {
    let Some(list) = value.and_then(JsValue::as_object) else { return Ok(None) };
    let length = list.get(boa_engine::js_string!("length"), ctx)?.to_length(ctx)?;
    let mut names = HashSet::new();
    for index in 0..length {
        names.insert(list.get(index, ctx)?.to_string(ctx)?.to_std_string_escaped());
    }
    Ok(Some(names))
}

/// `(container, safe, elements, removeElements, unwrap, attributes, removeAttributes)`
pub(crate) fn sanitize(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = args.first().and_then(|node| element_cap(node, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a node"))?
        .current();
    let rules = Rules {
        safe: args.get(1).is_some_and(JsValue::to_boolean),
        elements: names(args.get(2), ctx)?,
        remove_elements: names(args.get(3), ctx)?,
        unwrap: names(args.get(4), ctx)?,
        attributes: names(args.get(5), ctx)?,
        remove_attributes: names(args.get(6), ctx)?,
    };
    walk(&mut cap.host.doc.borrow_mut(), cap.node, &rules);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn has(set: &Option<HashSet<String>>, name: &str) -> bool {
    set.as_ref().is_some_and(|set| set.contains(name))
}

fn runs_script(value: &str) -> bool {
    let compact: String = value.chars().filter(|&c| c > ' ').take(11).collect();
    compact.eq_ignore_ascii_case("javascript:")
}

fn walk(doc: &mut Document, root: NodeId, rules: &Rules) {
    // a list rather than recursion: markup decides how deep the tree goes
    let mut pending = vec![root];
    let mut unwrapped = Vec::new();
    while let Some(parent) = pending.pop() {
        let mut children = doc.children(parent).to_vec();
        if let Some(content) = doc.template_content(parent) {
            children.extend_from_slice(doc.children(content));
        }
        if let Some(shadow) = doc.shadow_root(parent) {
            children.push(shadow.node);
        }
        for child in children {
            let Some(tag) = doc.element_name(child).map(str::to_owned) else {
                // a shadow root is walked like any container
                if doc.is_document_fragment(child) {
                    pending.push(child);
                }
                continue;
            };
            let svg = doc.element_namespace(child) == Some(&Namespace::Svg);
            let animates_link = svg && matches!(tag.as_str(), "animate" | "set")
                && doc.attributes(child).unwrap_or_default().iter()
                    .any(|a| a.name.eq_ignore_ascii_case("attributeName") && a.value.trim().ends_with("href"));
            let unsafe_element = matches!(tag.as_str(), "script" | "frame" | "iframe" | "object" | "embed")
                || (svg && tag == "use") || animates_link;
            let listed_out = rules.elements.as_ref().is_some_and(|list| !list.contains(&tag));
            if (rules.safe && unsafe_element) || has(&rules.remove_elements, &tag)
                || (listed_out && !has(&rules.unwrap, &tag))
            {
                doc.detach(child);
                continue;
            }
            let dropped: Vec<(Option<String>, String)> = doc.attributes(child).unwrap_or_default().iter()
                .filter(|attribute| {
                    let name = attribute.name.to_ascii_lowercase();
                    let full = attribute.prefix.as_ref()
                        .map_or_else(|| attribute.name.clone(), |prefix| format!("{prefix}:{}", attribute.name));
                    (rules.safe && (name.starts_with("on")
                        || (matches!(name.as_str(), "href" | "src" | "action" | "formaction" | "xlink:href")
                            && runs_script(&attribute.value))))
                        || has(&rules.remove_attributes, &full)
                        || rules.attributes.as_ref().is_some_and(|list| !list.contains(&full))
                })
                .map(|attribute| (attribute.namespace.as_ref().map(|ns| ns.as_str().to_owned()), attribute.name.clone()))
                .collect();
            for (namespace, name) in dropped {
                doc.remove_attribute_ns(child, namespace.as_deref(), &name);
            }
            if has(&rules.unwrap, &tag) {
                unwrapped.push(child);
            }
            pending.push(child);
        }
    }
    // innermost first, so that each moves what is left of its own children
    for node in unwrapped.into_iter().rev() {
        let Some(parent) = doc.parent(node) else { continue };
        for child in doc.children(node).to_vec() {
            doc.insert_before(parent, child, Some(node));
        }
        doc.detach(node);
    }
}
