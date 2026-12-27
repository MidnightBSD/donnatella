//! Live child documents committed for HTML object elements.

use std::rc::Weak;

use boa_engine::{
    js_string, object::FunctionObjectBuilder, property::PropertyDescriptor, Context, JsObject,
    JsValue,
};
use donnatella_dom::NodeId;

use super::{metadata, ElCap, JsResult2};
use crate::{origin::caller_origin, DomHost, Origin};

pub(crate) struct ObjectDocument {
    pub(crate) revision: u64,
    pub(crate) lifetime: Weak<()>,
    pub(crate) owner_origin: Origin,
    pub(crate) origin: Origin,
    pub(crate) is_svg: bool,
    pub(crate) window: Option<JsObject>,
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
        &[
            ("contentDocument", content_document, None),
            ("contentWindow", content_window, None),
        ],
        ctx,
    )?;
    let method = FunctionObjectBuilder::new(
        ctx.realm(),
        metadata::bound_method(metadata::Interface::Object, svg_document),
    )
    .name(js_string!("getSVGDocument"))
    .build();
    prototype.define_property_or_throw(
        js_string!("getSVGDocument"),
        PropertyDescriptor::builder()
            .value(method)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    Ok(())
}

fn content_window(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let documents = cap.host.object_documents.borrow();
    let window = documents
        .get(&cap.node)
        .filter(|child| {
            child.lifetime.upgrade().is_some()
                && ObjectDocument::is_current(&cap.host, cap.node, child.revision)
        })
        .and_then(|child| child.window.clone());
    Ok(window.map_or_else(JsValue::null, Into::into))
}

fn content_document(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    Ok(committed_document(cap, ctx, |_| true).map_or_else(JsValue::null, Into::into))
}

fn svg_document(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(committed_document(cap, ctx, |child| child.is_svg).map_or_else(JsValue::null, Into::into))
}

fn committed_document(
    cap: &ElCap,
    ctx: &Context,
    matches_type: impl FnOnce(&ObjectDocument) -> bool,
) -> Option<JsObject> {
    let origin = caller_origin(ctx)?;
    let documents = cap.host.object_documents.borrow();
    let child = documents
        .get(&cap.node)
        .filter(|child| {
            child.lifetime.upgrade().is_some()
                && ObjectDocument::is_current(&cap.host, cap.node, child.revision)
                && child.owner_origin.same_origin(&child.origin)
                && origin.same_origin(&child.origin)
                && matches_type(child)
        })
        .and_then(|child| child.host.upgrade())?;
    let document = child.document_obj.borrow().clone();
    document
}
