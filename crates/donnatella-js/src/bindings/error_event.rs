//! Window runtime errors and the ErrorEvent interface.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{js_string, Context, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction};

use super::{Cap, EventPrototypes, event_new_target, event_options, initialize_event};
use crate::DomHost;

#[derive(Trace, Finalize, JsData)]
struct ErrorPrototype(JsObject);

#[derive(Trace, Finalize, JsData)]
pub(crate) struct ErrorFields {
    pub(crate) message: JsString,
    pub(crate) filename: JsString,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) value: JsValue,
}

impl ErrorFields {
    pub(crate) fn arguments(&self) -> [JsValue; 5] {
        [
            self.message.clone().into(),
            self.filename.clone().into(),
            self.line.into(),
            self.column.into(),
            self.value.clone(),
        ]
    }
}

pub(crate) fn install(ctx: &mut Context, cap: &Cap) -> JsResult<()> {
    let event = ctx.realm().host_defined().get::<EventPrototypes>()
        .expect("installed Event prototypes").event.clone();
    let prototype = JsObject::from_proto_and_data(event, boa_engine::builtins::object::OrdinaryObject);
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(), NativeFunction::from_copy_closure_with_captures(error_event_ctor, cap.clone()),
    ).name(js_string!("ErrorEvent")).length(1).constructor(true).build();
    super::install_event_constructor("ErrorEvent", &prototype, &constructor, ctx)?;
    ctx.realm().host_defined_mut().insert(ErrorPrototype(prototype));
    Ok(())
}

pub(crate) fn trusted(host: &DomHost, fields: ErrorFields, ctx: &mut Context) -> JsResult<JsObject> {
    error_event(host, "error", (false, true, false), fields, true, ctx)
}

fn error_event(
    host: &DomHost, kind: &str, options: (bool, bool, bool), fields: ErrorFields,
    trusted: bool, ctx: &mut Context,
) -> JsResult<JsObject> {
    let prototype = ctx.realm().host_defined().get::<ErrorPrototype>()
        .expect("installed ErrorEvent prototype").0.clone();
    let arguments = fields.arguments();
    let event = JsObject::from_proto_and_data(prototype, fields);
    initialize_event(&event, ctx, host, kind, options, trusted)?;
    for (key, value) in ["message", "filename", "lineno", "colno", "error"].into_iter().zip(arguments) {
        event.define_property_or_throw(JsString::from(key),
            boa_engine::property::PropertyDescriptor::builder().value(value).enumerable(true),
            ctx,
        )?;
    }
    Ok(event)
}

fn error_event_ctor(new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    let prototype = event_new_target(new_target, args, ctx)?;
    let kind = super::arg_string(args, 0, ctx)?;
    let init = args.get(1);
    let options = event_options(init, ctx)?;
    let object = init.and_then(JsValue::as_object);
    let get = |key: &str, ctx: &mut Context| {
        object.as_ref().map_or_else(|| Ok(JsValue::undefined()), |object| object.get(JsString::from(key), ctx))
    };
    let string = |key: &str, ctx: &mut Context| {
        let value = get(key, ctx)?;
        if value.is_undefined() { Ok(JsString::default()) } else { value.to_string(ctx) }
    };
    let column = get("colno", ctx)?.to_u32(ctx)?;
    let value = get("error", ctx)?;
    let filename = string("filename", ctx)?;
    let line = get("lineno", ctx)?.to_u32(ctx)?;
    let message = string("message", ctx)?;
    let value = if value.is_undefined() { JsValue::null() } else { value };
    let fields = ErrorFields { message, filename, line, column, value };
    let event = error_event(&cap.host, &kind, options, fields, false, ctx)?;
    Ok(super::with_prototype(event.into(), prototype))
}
