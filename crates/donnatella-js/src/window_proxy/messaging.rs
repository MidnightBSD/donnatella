//! Window messaging over retained browsing contexts.
use std::rc::{Rc, Weak};

use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, IntegrityLevel};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::realm::Realm;
use boa_engine::symbol::JsSymbol;
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, js_string,
};

use super::{Window, WindowProxy, WindowTarget};
use crate::dom_exception::new_error;
use crate::history_state::SerializedMessage;
use crate::origin::{Origin, OriginSource, caller_realm};
use crate::{DomHost, bindings, events, hashchange::WINDOW_TARGET};

#[derive(Clone, Trace, Finalize, JsData)]
struct Intrinsics {
    event_prototype: JsObject,
    structured_clone: JsObject,
    array_from: JsObject,
}

#[derive(Default, Trace, Finalize, JsData)]
struct CrossOriginMethods(GcRefCell<Vec<(JsObject<WindowTarget>, JsObject)>>);

#[derive(Trace, Finalize)]
struct Handler {
    #[unsafe_ignore_trace]
    host: Weak<DomHost>,
    kind: &'static str,
}

fn get_handler(
    _: &JsValue,
    _: &[JsValue],
    handler: &Handler,
    _: &mut Context,
) -> JsResult<JsValue> {
    Ok(handler
        .host
        .upgrade()
        .and_then(|host| host.element_handler_override(WINDOW_TARGET, handler.kind))
        .unwrap_or_else(JsValue::null))
}

fn set_handler(
    _: &JsValue,
    args: &[JsValue],
    handler: &Handler,
    _: &mut Context,
) -> JsResult<JsValue> {
    if let Some(host) = handler.host.upgrade() {
        host.set_element_handler(
            WINDOW_TARGET,
            handler.kind,
            args.get_or_undefined(0).clone(),
        );
    }
    Ok(JsValue::undefined())
}

fn method(target: &JsObject<WindowTarget>, realm: &Realm) -> JsObject {
    FunctionObjectBuilder::new(
        realm,
        NativeFunction::from_copy_closure_with_captures(post_message, target.clone()),
    )
    .name(js_string!("postMessage"))
    .length(1)
    .build()
    .into()
}

pub(super) fn cross_origin_method(target: &JsObject<WindowTarget>, ctx: &Context) -> JsObject {
    let realm = caller_realm(ctx);
    if realm.host_defined().get::<CrossOriginMethods>().is_none() {
        realm
            .host_defined_mut()
            .insert(CrossOriginMethods::default());
    }
    let state = realm.host_defined();
    let mut methods = state
        .get::<CrossOriginMethods>()
        .expect("cross-origin method cache")
        .0
        .borrow_mut();
    if let Some((_, function)) = methods.iter().find(|(existing, _)| existing == target) {
        return function.clone();
    }
    let function = method(target, &realm);
    methods.push((target.clone(), function.clone()));
    function
}

pub(super) fn install(
    target: &JsObject<WindowTarget>,
    host: &Rc<DomHost>,
    ctx: &mut Context,
) -> JsResult<()> {
    let global = ctx.global_object();
    let message_event = global
        .get(js_string!("MessageEvent"), ctx)?
        .as_object()
        .expect("installed MessageEvent");
    let event_prototype = message_event
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .expect("installed MessageEvent prototype");
    let structured_clone = global
        .get(js_string!("structuredClone"), ctx)?
        .as_callable()
        .expect("installed structuredClone");
    let array = global
        .get(js_string!("Array"), ctx)?
        .as_object()
        .expect("Array intrinsic");
    let array_from = array
        .get(js_string!("from"), ctx)?
        .as_callable()
        .expect("Array.from intrinsic");
    ctx.realm().host_defined_mut().insert(Intrinsics {
        event_prototype,
        structured_clone,
        array_from,
    });
    let post = method(target, ctx.realm());
    ctx.register_global_property(js_string!("postMessage"), post, Attribute::all())?;
    for kind in ["message", "messageerror"] {
        let handler = || Handler {
            host: Rc::downgrade(host),
            kind,
        };
        let get = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(get_handler, handler()),
        )
        .build();
        let set = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(set_handler, handler()),
        )
        .length(1)
        .build();
        global.define_property_or_throw(
            js_string!(format!("on{kind}")),
            PropertyDescriptor::builder()
                .get(get)
                .set(set)
                .enumerable(true)
                .configurable(true),
            ctx,
        )?;
    }
    Ok(())
}

#[derive(Trace, Finalize)]
enum Payload {
    Local(JsValue),
    Serialized(#[unsafe_ignore_trace] SerializedMessage),
}

#[derive(Trace, Finalize)]
struct PostedMessage {
    target: JsObject<WindowTarget>,
    global: JsObject,
    source: JsValue,
    origin: Origin,
    wanted: Option<Origin>,
    payload: Payload,
    /// The channel ends of the transferred message ports.
    ports: Vec<JsValue>,
}

fn post_message(
    _: &JsValue,
    args: &[JsValue],
    target: &JsObject<WindowTarget>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    if args.is_empty() {
        return Err(JsNativeError::typ()
            .with_message("postMessage requires a message")
            .into());
    }
    let Some(window) = target.borrow().data().current_window() else {
        return Ok(JsValue::undefined());
    };
    let source_realm = caller_realm(ctx);
    let source_origin = source_realm
        .host_defined()
        .get::<Origin>()
        .cloned()
        .ok_or_else(|| super::security_error(ctx))?;
    let source = WindowProxy::in_realm(&source_realm);
    let target_realm = window
        .host
        .upgrade()
        .and_then(|host| bindings::document_realm(&host));
    let local = source
        .as_ref()
        .is_some_and(|source| &source.target == target)
        && target_realm.as_ref() == Some(&source_realm);
    // Same-origin calls may receive exceptions from the target interface's
    // realm. Cross-origin calls must never expose the target's prototypes.
    let error_realm = target_realm
        .filter(|_| source_origin.same_origin(&window.origin))
        .unwrap_or_else(|| source_realm.clone());

    // Convert options and read the payload in the sender's realm. In
    // particular, no receiver code gets a reference to an un-cloned value.
    let previous = ctx.enter_realm(source_realm);
    let message = prepare(
        args,
        target,
        window,
        source,
        source_origin,
        local,
        &error_realm,
        ctx,
    );
    ctx.enter_realm(previous);
    let message = message?;

    let current = target.borrow().data().current_window();
    let Some(host) = current
        .filter(|current| current.global == message.global)
        .and_then(|current| current.host.upgrade())
    else {
        return Ok(JsValue::undefined());
    };
    let realm = bindings::document_realm(&host).expect("active message target realm");
    let task = FunctionObjectBuilder::new(
        &realm,
        NativeFunction::from_copy_closure_with_captures(deliver, message),
    )
    .build();
    host.schedule_timer(0, task.into());
    Ok(JsValue::undefined())
}

fn prepare(
    args: &[JsValue],
    target: &JsObject<WindowTarget>,
    window: Window,
    source: Option<WindowProxy>,
    origin: Origin,
    local: bool,
    error_realm: &Realm,
    ctx: &mut Context,
) -> JsResult<PostedMessage> {
    let (target_origin, transfer) = match (args.get_or_undefined(1).as_object(), args.len()) {
        (Some(options), 0..=2) => (
            options.get(js_string!("targetOrigin"), ctx)?,
            options.get(js_string!("transfer"), ctx)?,
        ),
        (None, 0..=2) if args.get_or_undefined(1).is_null() => {
            (JsValue::undefined(), JsValue::undefined())
        }
        _ => (
            args.get_or_undefined(1).clone(),
            args.get_or_undefined(2).clone(),
        ),
    };
    let target_origin = if target_origin.is_undefined() {
        "/".into()
    } else {
        target_origin.to_string(ctx)?.to_std_string_lossy()
    };
    let wanted = match target_origin.as_str() {
        "*" => None,
        "/" => Some(origin.clone()),
        value => Some(Origin::for_document(
            OriginSource::Response(&donnatella_net::Url::parse(value).map_err(|_| {
                message_error(error_realm, "SyntaxError", "Invalid target origin", ctx)
            })?),
            false,
        )),
    };
    let intrinsics = ctx
        .realm()
        .host_defined()
        .get::<Intrinsics>()
        .cloned()
        .expect("installed message intrinsics");
    let transfer = if transfer.is_undefined() {
        JsArray::new(ctx)?
    } else {
        let object = transfer.as_object().ok_or_else(|| {
            JsNativeError::typ().with_message("The transfer list must be iterable")
        })?;
        if object
            .get(JsSymbol::iterator(), ctx)?
            .as_callable()
            .is_none()
        {
            return Err(JsNativeError::typ()
                .with_message("The transfer list must be iterable")
                .into());
        }
        let array = intrinsics
            .array_from
            .call(&JsValue::undefined(), &[transfer], ctx)?;
        JsArray::from_object(array.as_object().expect("Array.from result"))?
    };
    // Message ports are handed over as their channel ends, which the
    // receiving document wraps in ports of its own. Everything else is
    // transferred by the clone.
    let hooks = crate::web::PortHooks::of(ctx.realm());
    let mut ports: Vec<JsValue> = Vec::new();
    let transfer = match &hooks {
        Some(hooks) => {
            let rest = JsArray::new(ctx)?;
            for index in 0..transfer.length(ctx)? {
                let entry = transfer.get(index as u32, ctx)?;
                let is_port = hooks.is_port.call(&JsValue::undefined(), &[entry.clone()], ctx)?.to_boolean();
                if !is_port {
                    rest.push(entry, ctx)?;
                } else if ports.iter().any(|port| port.strict_equals(&entry)) {
                    return Err(message_error(error_realm, "DataCloneError", "The transfer list contains the same port twice", ctx));
                } else {
                    ports.push(entry);
                }
            }
            rest
        }
        None => transfer,
    };
    let payload = if local {
        let options = JsObject::with_null_proto();
        options.create_data_property_or_throw(js_string!("transfer"), transfer, ctx)?;
        Payload::Local(intrinsics.structured_clone.call(
            &JsValue::undefined(),
            &[args[0].clone(), options.into()],
            ctx,
        )?)
    } else {
        let mut entries = Vec::new();
        for index in 0..transfer.length(ctx)? {
            entries.push(transfer.get(index as u32, ctx)?);
        }
        Payload::Serialized(SerializedMessage::serialize(
            &args[0],
            &entries,
            error_realm,
            ctx,
        )?)
    };
    // nothing can fail after the first port has left its sender
    let mut ends = Vec::with_capacity(ports.len());
    if let Some(hooks) = &hooks {
        for port in ports {
            ends.push(hooks.detach.call(&JsValue::undefined(), &[port], ctx)?);
        }
    }
    Ok(PostedMessage {
        target: target.clone(),
        global: window.global.clone(),
        source: source.map_or_else(JsValue::null, |source| source.object().into()),
        origin,
        wanted,
        payload,
        ports: ends,
    })
}

fn message_error(
    realm: &Realm,
    name: &str,
    message: &str,
    ctx: &mut Context,
) -> boa_engine::JsError {
    let previous = ctx.enter_realm(realm.clone());
    let error = new_error(name, message, ctx);
    ctx.enter_realm(previous);
    error
}

fn deliver(
    _: &JsValue,
    _: &[JsValue],
    message: &PostedMessage,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let current = message.target.borrow().data().current_window();
    let Some(window) = current.filter(|window| {
        message.global == window.global
            && message
                .wanted
                .as_ref()
                .is_none_or(|wanted| wanted.same_origin(&window.origin))
    }) else {
        return Ok(JsValue::undefined());
    };
    let Some(host) = window.host.upgrade() else {
        return Ok(JsValue::undefined());
    };

    let payload = match &message.payload {
        Payload::Local(value) => Ok(value.clone()),
        Payload::Serialized(payload) => payload.deserialize(ctx),
    };
    let (kind, data) = match payload {
        Ok(data) => ("message", data),
        Err(_) => ("messageerror", JsValue::null()),
    };
    let event_prototype = ctx
        .realm()
        .host_defined()
        .get::<Intrinsics>()
        .expect("installed message intrinsics")
        .event_prototype
        .clone();
    let event = bindings::simple_event(ctx, &host, kind, false, true)?;
    event.set_prototype(Some(event_prototype));
    let ports = JsArray::new(ctx)?;
    if let Some(hooks) = crate::web::PortHooks::of(ctx.realm()) {
        for end in &message.ports {
            let port = hooks.adopt.call(&JsValue::undefined(), &[end.clone()], ctx)?;
            ports.push(port, ctx)?;
        }
    }
    let ports: JsObject = ports.into();
    ports.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    for (name, value) in [
        ("data", data),
        ("origin", js_string!(message.origin.serialize()).into()),
        ("source", message.source.clone()),
        ("ports", ports.into()),
        ("lastEventId", js_string!().into()),
    ] {
        event.create_data_property_or_throw(js_string!(name), value, ctx)?;
    }
    events::dispatch_object(ctx, &host, WINDOW_TARGET, &event)?;
    Ok(JsValue::undefined())
}
