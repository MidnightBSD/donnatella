//! Live child documents committed for HTML object elements.

use std::rc::Weak;

use boa_engine::{Context, JsObject, JsValue};
use donnatella_dom::NodeId;

use super::{metadata, ElCap, JsResult2};
use crate::{origin::caller_origin, DomHost, Origin};

pub(crate) struct ObjectDocument {
    pub(crate) revision: u64,
    pub(crate) lifetime: Weak<()>,
    pub(crate) owner_origin: Origin,
    pub(crate) origin: Origin,
    pub(crate) host: Weak<DomHost>,
}

impl ObjectDocument {
    pub(crate) fn is_current(parent: &DomHost, node: NodeId, revision: u64) -> bool {
        let doc = parent.doc.borrow();
        doc.is_html_element(node, "object")
            && doc.is_connected(node)
            && doc.object_resource_revision(node) == revision
    }
}

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    metadata::install_accessors(
        prototype,
        metadata::Interface::Object,
        &[("contentDocument", content_document, None)],
        ctx,
    )
}

fn content_document(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let Some(origin) = caller_origin(ctx) else {
        return Ok(JsValue::null());
    };
    let documents = cap.host.object_documents.borrow();
    let Some(child) = documents
        .get(&cap.node)
        .filter(|child| {
            child.lifetime.upgrade().is_some()
                && ObjectDocument::is_current(&cap.host, cap.node, child.revision)
                && child.owner_origin.same_origin(&child.origin)
                && origin.same_origin(&child.origin)
        })
        .and_then(|child| child.host.upgrade())
    else {
        return Ok(JsValue::null());
    };
    let document = child.document_obj.borrow().clone();
    Ok(document.map_or_else(JsValue::null, Into::into))
}
