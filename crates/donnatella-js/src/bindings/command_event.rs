//! The CommandEvent interface and the event fired by invoker buttons.

use std::cell::Cell;

use boa_engine::builtins::object::OrdinaryObject;
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    js_string, Context, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction,
};

use super::{
    element_cap, event_options, initialize_event, install_event_constructor, required_string, Cap,
};
use crate::events;

#[derive(Trace, Finalize, JsData)]
pub(crate) struct CommandEventData {
    command: JsString,
    pub(crate) source: JsValue,
    pub(crate) dispatched_source: GcRefCell<Option<JsValue>>,
    #[unsafe_ignore_trace]
    pub(crate) trusted: Cell<bool>,
}

#[derive(Trace, Finalize, JsData)]
struct CommandEventPrototype(JsObject);

pub(super) fn install(ctx: &mut Context, cap: &Cap, event_prototype: &JsObject) -> JsResult<()> {
    let prototype = JsObject::from_proto_and_data(event_prototype.clone(), OrdinaryObject);
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(
            construct,
            (cap.clone(), prototype.clone()),
        ),
    )
    .name(js_string!("CommandEvent"))
    .length(1)
    .constructor(true)
    .build();
    constructor.set_prototype(
        event_prototype
            .get(js_string!("constructor"), ctx)?
            .as_object(),
    );
    install_event_constructor("CommandEvent", &prototype, &constructor, ctx)?;
    for (name, getter) in [
        (
            "command",
            get_command as boa_engine::native_function::NativeFunctionPointer,
        ),
        ("source", get_source),
    ] {
        let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(getter))
            .name(js_string!(format!("get {name}")))
            .build();
        prototype.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .get(getter)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    ctx.realm()
        .host_defined_mut()
        .insert(CommandEventPrototype(prototype));
    Ok(())
}

fn construct(
    new_target: &JsValue,
    args: &[JsValue],
    (cap, default_prototype): &(Cap, JsObject),
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let constructor = new_target.as_object().ok_or_else(|| {
        JsNativeError::typ().with_message("CommandEvent must be constructed with new")
    })?;
    let kind = required_string(args, ctx)?;
    let dictionary = args.get(1).filter(|value| !value.is_null_or_undefined());
    let options = dictionary
        .map(|value| {
            value.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("CommandEvent options must be an object")
            })
        })
        .transpose()?;
    let base = event_options(dictionary, ctx)?;
    let mut command = JsString::default();
    let mut source = JsValue::null();
    if let Some(options) = options {
        let value = options.get(js_string!("command"), ctx)?;
        if !value.is_undefined() {
            command = value.to_string(ctx)?;
        }
        let value = options.get(js_string!("source"), ctx)?;
        if !value.is_null_or_undefined() {
            if !element_cap(&value, ctx).is_some_and(|element| {
                let doc = element.host.doc.borrow();
                doc.is_element(element.node) && !doc.is_document_fragment(element.node)
            }) {
                return Err(JsNativeError::typ()
                    .with_message("CommandEvent source must be an Element or null")
                    .into());
            }
            source = value;
        }
    }
    let prototype = constructor
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .unwrap_or_else(|| default_prototype.clone());
    let object = JsObject::from_proto_and_data(
        prototype,
        CommandEventData {
            command,
            source,
            dispatched_source: GcRefCell::new(None),
            trusted: Cell::new(false),
        },
    )
    .upcast();
    initialize_event(&object, ctx, &cap.host, &kind, base, false)?;
    Ok(object.into())
}

pub(super) fn fire(
    cap: &super::ElCap,
    target: donnatella_dom::NodeId,
    command: &str,
    ctx: &mut Context,
) -> JsResult<bool> {
    super::in_document_realm(&cap.host, ctx, |ctx| {
        let prototype = ctx
            .realm()
            .host_defined()
            .get::<CommandEventPrototype>()
            .expect("installed CommandEvent")
            .0
            .clone();
        let source = super::element_obj(&cap.host, cap.node, ctx)?.into();
        let event = JsObject::from_proto_and_data(
            prototype,
            CommandEventData {
                command: JsString::from(command),
                source,
                dispatched_source: GcRefCell::new(None),
                trusted: Cell::new(true),
            },
        )
        .upcast();
        initialize_event(
            &event,
            ctx,
            &cap.host,
            "command",
            (false, true, true),
            true,
        )?;
        events::dispatch_object(ctx, &cap.host, target, &event)
    })
}

fn invalid_receiver() -> JsNativeError {
    JsNativeError::typ().with_message("Invalid CommandEvent receiver")
}

fn get_command(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this.as_object().ok_or_else(invalid_receiver)?;
    let event = object
        .downcast_ref::<CommandEventData>()
        .ok_or_else(invalid_receiver)?;
    Ok(event.command.clone().into())
}

fn get_source(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let object = this.as_object().ok_or_else(invalid_receiver)?;
    let data = object
        .downcast_ref::<CommandEventData>()
        .ok_or_else(invalid_receiver)?;
    if let Some(source) = data.dispatched_source.borrow().clone() {
        return Ok(source);
    }
    let source = data.source.clone();
    drop(data);
    events::retarget_event_value(source, &JsValue::null(), ctx)
}

pub(super) fn get_is_trusted(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this.as_object().ok_or_else(invalid_receiver)?;
    let event = object
        .downcast_ref::<CommandEventData>()
        .ok_or_else(invalid_receiver)?;
    Ok(event.trusted.get().into())
}

pub(super) fn get_handler(
    _: &JsValue,
    _: &[JsValue],
    cap: &super::ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    Ok(super::resource_handler(cap, "command", ctx))
}

pub(super) fn set_handler(
    _: &JsValue,
    args: &[JsValue],
    cap: &super::ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    let callback = args
        .first()
        .filter(|value| value.is_callable())
        .cloned()
        .unwrap_or_else(JsValue::null);
    cap.host.set_element_handler(cap.node, "command", callback);
    Ok(JsValue::undefined())
}
