//! The SubmitEvent interface and the event fired by form submission.

use std::cell::Cell;

use boa_engine::builtins::object::OrdinaryObject;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    js_string, Context, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
};
use donnatella_dom::{Namespace, NodeId};

use super::{
    element_cap, event_new_target, event_options, in_document_realm, initialize_event,
    install_event_constructor, required_string, Cap, ElCap,
};
use crate::{events, host::DomHost};

#[derive(Trace, Finalize, JsData)]
pub(crate) struct SubmitEventData {
    submitter: JsValue,
    #[unsafe_ignore_trace]
    pub(crate) trusted: Cell<bool>,
}

#[derive(Trace, Finalize, JsData)]
struct SubmitEventPrototype(JsObject);

pub(super) fn install(ctx: &mut Context, cap: &Cap, event_prototype: &JsObject) -> JsResult<()> {
    let prototype = JsObject::from_proto_and_data(event_prototype.clone(), OrdinaryObject);
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(construct, cap.clone()),
    )
    .name(js_string!("SubmitEvent"))
    .length(1)
    .constructor(true)
    .build();
    constructor.set_prototype(
        event_prototype
            .get(js_string!("constructor"), ctx)?
            .as_object(),
    );
    install_event_constructor("SubmitEvent", &prototype, &constructor, ctx)?;
    let getter =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(get_submitter))
            .name(js_string!("get submitter"))
            .build();
    prototype.define_property_or_throw(
        js_string!("submitter"),
        PropertyDescriptor::builder()
            .get(getter)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    ctx.realm()
        .host_defined_mut()
        .insert(SubmitEventPrototype(prototype));
    Ok(())
}

fn construct(
    new_target: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let prototype = event_new_target(new_target, args, ctx)?;
    let kind = required_string(args, ctx)?;
    let dictionary = args.get(1).filter(|value| !value.is_null_or_undefined());
    let init = dictionary
        .map(|value| {
            value.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("SubmitEvent options must be an object")
            })
        })
        .transpose()?;
    let options = event_options(dictionary, ctx)?;
    let submitter = init
        .map(|init| init.get(js_string!("submitter"), ctx))
        .transpose()?
        .filter(|value| !value.is_null_or_undefined())
        .unwrap_or_else(JsValue::null);
    if !submitter.is_null()
        && !element_cap(&submitter, ctx).is_some_and(|element| {
            element.host.doc.borrow().element_namespace(element.node) == Some(&Namespace::Html)
        })
    {
        return Err(JsNativeError::typ()
            .with_message("SubmitEvent submitter must be an HTMLElement or null")
            .into());
    }
    Ok(make_event(&cap.host, &kind, options, submitter, false, prototype, ctx)?.into())
}

fn make_event(
    host: &DomHost,
    kind: &str,
    options: (bool, bool, bool),
    submitter: JsValue,
    trusted: bool,
    prototype: Option<JsObject>,
    ctx: &mut Context,
) -> JsResult<JsObject> {
    let prototype = prototype.unwrap_or_else(|| {
        ctx.realm()
            .host_defined()
            .get::<SubmitEventPrototype>()
            .expect("installed SubmitEvent")
            .0
            .clone()
    });
    let event = JsObject::from_proto_and_data(
        prototype,
        SubmitEventData {
            submitter,
            trusted: Cell::new(trusted),
        },
    )
    .upcast();
    initialize_event(&event, ctx, host, kind, options, trusted)?;
    Ok(event)
}

pub(super) fn fire(form: &ElCap, submitter: Option<NodeId>, ctx: &mut Context) -> JsResult<bool> {
    in_document_realm(&form.host, ctx, |ctx| {
        let submitter = submitter
            .map(|node| events::target_object(ctx, &form.host, node))
            .transpose()?
            .unwrap_or_else(JsValue::null);
        let event = make_event(
            &form.host,
            "submit",
            (true, true, false),
            submitter,
            true,
            None,
            ctx,
        )?;
        events::dispatch_object(ctx, &form.host, form.node, &event)
    })
}

fn get_submitter(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    this.as_object()
        .and_then(|object| {
            object
                .downcast_ref::<SubmitEventData>()
                .map(|data| data.submitter.clone())
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected SubmitEvent")
                .into()
        })
}

pub(super) fn get_is_trusted(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    this.as_object()
        .and_then(|object| {
            object
                .downcast_ref::<SubmitEventData>()
                .map(|data| data.trusted.get().into())
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected SubmitEvent")
                .into()
        })
}
