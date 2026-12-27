//! Events raised by the user: they bubble from the target to the document and
//! window, and handlers may cancel the default action.

use std::collections::HashSet;
use std::rc::Rc;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsResult, JsString, JsValue, NativeFunction, Source};
use donnatella_dom::{NodeId, DOCUMENT_NODE};

use crate::bindings::NodeIdentity;
use crate::host::DomHost;

/// A user action to report to the page.
#[derive(Clone, Copy, Debug)]
pub struct UiEvent {
    pub kind: &'static str,
    pub bubbles: bool,
    pub cancelable: bool,
}

impl UiEvent {
    /// An event that bubbles and can be canceled.
    pub const fn cancelable(kind: &'static str) -> Self {
        UiEvent { kind, bubbles: true, cancelable: true }
    }

    /// A notification of something that has already happened.
    pub const fn notification(kind: &'static str) -> Self {
        UiEvent { kind, bubbles: true, cancelable: false }
    }
}

pub(crate) enum EventDetail<'a> {
    None,
    Keyboard(&'a str),
    Submit(Option<NodeId>),
}

/// Capture the propagation path before invoking any handlers. Its nodes keep
/// their identity if a listener moves them while dispatch is in progress.
pub(crate) fn propagation_path(host: &Rc<DomHost>, node: NodeId, bubbles: bool) -> Vec<Rc<NodeIdentity>> {
    let doc = host.doc.borrow();
    let mut path = vec![host.node_identity(node)];
    if bubbles {
        let mut seen = HashSet::from([node]);
        let mut parent = doc.parent(node);
        while let Some(id) = parent {
            if !seen.insert(id) {
                break;
            }
            path.push(host.node_identity(id));
            parent = doc.parent(id);
        }
    }
    path
}

pub(crate) fn dispatch(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    node: NodeId,
    event: UiEvent,
    detail: EventDetail<'_>,
) -> JsResult<bool> {
    let path = propagation_path(host, node, event.bubbles);
    let target = target_object(ctx, host, node)?;
    let object = ObjectInitializer::new(ctx)
        .property(js_string!("type"), js_string!(event.kind), Attribute::all())
        .property(js_string!("target"), target, Attribute::all())
        .property(js_string!("currentTarget"), JsValue::null(), Attribute::all())
        .property(js_string!("bubbles"), event.bubbles, Attribute::all())
        .property(js_string!("cancelable"), event.cancelable, Attribute::all())
        .property(js_string!("defaultPrevented"), false, Attribute::all())
        .property(js_string!("isTrusted"), true, Attribute::READONLY | Attribute::ENUMERABLE)
        .property(js_string!("cancelBubble"), false, Attribute::all())
        .property(js_string!("button"), 0, Attribute::all())
        .build();
    match detail {
        EventDetail::None => {}
        EventDetail::Keyboard(key) => {
            object.create_data_property_or_throw(js_string!("key"), JsString::from(key), ctx)?;
        }
        EventDetail::Submit(submitter) => {
            let submitter = submitter.map(|node| target_object(ctx, host, node))
                .transpose()?.unwrap_or_else(JsValue::null);
            object.define_property_or_throw(
                js_string!("submitter"),
                boa_engine::property::PropertyDescriptor::builder()
                    .value(submitter).enumerable(true).build(),
                ctx,
            )?;
        }
    }
    for (name, method) in [
        ("preventDefault", NativeFunction::from_fn_ptr(|this, _, ctx| {
            if let Some(event) = this.as_object() {
                if event.get(js_string!("cancelable"), ctx)?.to_boolean() {
                    event.set(js_string!("defaultPrevented"), true, true, ctx)?;
                }
            }
            Ok(JsValue::undefined())
        })),
        ("stopPropagation", NativeFunction::from_fn_ptr(|this, _, ctx| {
            if let Some(event) = this.as_object() {
                event.set(js_string!("cancelBubble"), true, true, ctx)?;
            }
            Ok(JsValue::undefined())
        })),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), method).build();
        object.create_data_property_or_throw(JsString::from(name), function, ctx)?;
    }

    for identity in path {
        let location = identity.location();
        let (host, id) = (&location.host, location.node);
        let receiver = target_object(ctx, host, id)?;
        object.set(js_string!("currentTarget"), receiver.clone(), true, ctx)?;
        let mut listeners = host.listeners_for(id, event.kind);
        let registered = listeners.len();
        if id != DOCUMENT_NODE {
            listeners.push(host.element_handler(id, event.kind));
            listeners.push(attribute_handler(ctx, host, id, event.kind));
        }
        for (index, listener) in listeners.into_iter().enumerate() {
            let Some(callback) = listener.as_callable() else { continue };
            match callback.call(&receiver, &[JsValue::from(object.clone())], ctx) {
                // `return false` from an attribute or property handler cancels
                Ok(result) if index >= registered && result.as_boolean() == Some(false) && event.cancelable => {
                    object.set(js_string!("defaultPrevented"), true, true, ctx)?;
                }
                Ok(_) => {}
                Err(error) => host.push_console("error", format!("Uncaught {error}")),
            }
        }
        if object.get(js_string!("cancelBubble"), ctx)?.to_boolean() {
            break;
        }
    }
    object.set(js_string!("currentTarget"), JsValue::null(), true, ctx)?;
    Ok(object.get(js_string!("defaultPrevented"), ctx)?.to_boolean())
}

pub(crate) fn target_object(ctx: &mut Context, host: &Rc<DomHost>, node: NodeId) -> JsResult<JsValue> {
    if node == DOCUMENT_NODE {
        if let Some(document) = host.document_obj.borrow().clone() {
            return Ok(document.into());
        }
    }
    Ok(crate::bindings::element_obj(host, node, ctx)?.into())
}

/// Compile an `on…="…"` content attribute.
pub(crate) fn attribute_handler(ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, kind: &str) -> JsValue {
    let code = {
        let doc = host.doc.borrow();
        doc.scripting_enabled
            .then(|| doc.get_attribute(node, &format!("on{kind}")).map(str::to_owned))
            .flatten()
    };
    let Some(code) = code else { return JsValue::null() };
    ctx.eval(Source::from_bytes(&format!("(function (event) {{\n{code}\n}})")))
        .unwrap_or_else(|error| {
            host.push_console("error", format!("Uncaught {error}"));
            JsValue::null()
        })
}
