//! Live child documents committed for HTML embedding elements.

use std::rc::Weak;

use boa_engine::{
    Context, JsObject, JsValue, js_string, object::FunctionObjectBuilder,
    property::PropertyDescriptor,
};
use donnatella_dom::{Document, NodeId};

use super::{ElCap, JsResult2, metadata};
use crate::{DomHost, Origin, origin::caller_origin};

#[derive(Clone, Copy)]
pub(crate) enum Container {
    Object(u64),
    Embed(u64),
    Frame(u64),
}

impl Container {
    pub(crate) fn is_current(self, doc: &Document, node: NodeId) -> bool {
        if !doc.is_live_node(node) || !doc.is_connected(node) {
            return false;
        }
        match self {
            Self::Object(revision) => {
                doc.is_html_element(node, "object")
                    && doc.object_resource_revision(node) == revision
            }
            Self::Embed(revision) => {
                doc.is_html_element(node, "embed") && doc.embed_resource_revision(node) == revision
            }
            Self::Frame(epoch) => {
                doc.is_frame_element(node) && doc.frame_connection_epoch(node) == epoch
            }
        }
    }
}

pub(crate) struct ChildDocument {
    pub(crate) container: Container,
    pub(crate) lifetime: Weak<()>,
    pub(crate) owner_origin: Origin,
    pub(crate) origin: Origin,
    pub(crate) is_svg: bool,
    pub(crate) window: Option<JsObject>,
    pub(crate) host: Weak<DomHost>,
}

impl ChildDocument {
    fn is_current(&self, cap: &ElCap) -> bool {
        self.lifetime.upgrade().is_some()
            && self.container.is_current(&cap.host.doc.borrow(), cap.node)
    }
}

pub(super) fn install(
    prototype: &JsObject,
    interface: metadata::Interface,
    ctx: &mut Context,
) -> JsResult2<()> {
    if interface != metadata::Interface::Embed {
        metadata::install_accessors(
            prototype,
            interface,
            &[
                ("contentDocument", content_document, None),
                ("contentWindow", content_window, None),
            ],
            ctx,
        )?;
    }
    if interface == metadata::Interface::Frame {
        return Ok(());
    }
    let method =
        FunctionObjectBuilder::new(ctx.realm(), metadata::bound_method(interface, svg_document))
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

fn content_window(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    crate::document_realm::ensure_initial_frame(&cap.host, cap.node, ctx)?;
    let documents = cap.host.child_documents.borrow();
    let window = documents
        .get(&cap.node)
        .filter(|child| child.is_current(cap))
        .and_then(|child| child.window.clone());
    Ok(window.map_or_else(JsValue::null, Into::into))
}

fn content_document(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    crate::document_realm::ensure_initial_frame(&cap.host, cap.node, ctx)?;
    Ok(committed_document(cap, ctx, |_| true).map_or_else(JsValue::null, Into::into))
}

fn svg_document(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(committed_document(cap, ctx, |child| child.is_svg).map_or_else(JsValue::null, Into::into))
}

fn committed_document(
    cap: &ElCap,
    ctx: &Context,
    matches_type: impl FnOnce(&ChildDocument) -> bool,
) -> Option<JsObject> {
    let origin = caller_origin(ctx)?;
    let documents = cap.host.child_documents.borrow();
    let child = documents
        .get(&cap.node)
        .filter(|child| {
            child.is_current(cap)
                && child.owner_origin.same_origin(&child.origin)
                && origin.same_origin(&child.origin)
                && matches_type(child)
        })
        .and_then(|child| child.host.upgrade())?;
    let document = child.document_obj.borrow().clone();
    document
}
