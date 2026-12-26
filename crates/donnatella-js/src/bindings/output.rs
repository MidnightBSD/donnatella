//! HTML output values, label/owner associations, and form reset activation.

use super::{ElCap, JsResult2, arg_string, element_obj, nf};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{JsObject, builtins::JsProxy};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsError, JsNativeError, JsString, JsValue, js_string};

type Method = fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>;

fn function(cap: &ElCap, method: Method, ctx: &mut Context) -> JsValue {
    nf(
        NativeFunction::from_copy_closure_with_captures(method, cap.clone()),
        ctx,
    )
}

fn accessor(
    object: &JsObject,
    name: &str,
    get: JsValue,
    set: Option<JsValue>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let mut descriptor = PropertyDescriptor::builder()
        .get(get)
        .enumerable(true)
        .configurable(true);
    if let Some(setter) = set {
        descriptor = descriptor.set(setter);
    }
    object
        .define_property_or_throw(js_string!(name), descriptor.build(), ctx)
        .map(|_| ())
}

fn readonly(
    object: &JsObject,
    name: &str,
    value: impl Into<JsValue>,
    ctx: &mut Context,
) -> JsResult2<()> {
    object
        .define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .value(value)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )
        .map(|_| ())
}

pub(super) fn install(object: &JsObject, cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    for (name, get, set) in [
        ("value", value as Method, Some(set_value as Method)),
        (
            "defaultValue",
            default_value as Method,
            Some(set_default_value as Method),
        ),
        ("form", form as Method, None),
        ("labels", crate::gauge::labels as Method, None),
    ] {
        let get = function(cap, get, ctx);
        let set = set.map(|set| function(cap, set, ctx));
        accessor(object, name, get, set, ctx)?;
    }
    readonly(object, "type", js_string!("output"), ctx)?;
    install_barred_validation(object, cap, ctx)?;

    let tokens = for_tokens(cap, ctx)?;
    let getter = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_, _, tokens: &JsObject, _| Ok(tokens.clone().into()),
            tokens,
        ),
        ctx,
    );
    let setter = function(cap, set_for_value, ctx);
    accessor(object, "htmlFor", getter, Some(setter), ctx)
}

/// Validation state for elements that never block form submission.
pub(super) fn install_barred_validation(
    object: &JsObject,
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<()> {
    readonly(object, "willValidate", false, ctx)?;
    readonly(object, "validationMessage", js_string!(""), ctx)?;
    for name in ["checkValidity", "reportValidity"] {
        let check = nf(
            NativeFunction::from_copy_closure(|_, _, _| Ok(true.into())),
            ctx,
        );
        object.create_data_property_or_throw(js_string!(name), check, ctx)?;
    }
    let setter = function(cap, set_custom_validity, ctx);
    object.create_data_property_or_throw(js_string!("setCustomValidity"), setter, ctx)?;

    let state = JsObject::with_object_proto(ctx.intrinsics());
    state.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!("ValidityState"))
            .configurable(true)
            .build(),
        ctx,
    )?;
    for flag in [
        "valueMissing",
        "typeMismatch",
        "patternMismatch",
        "tooLong",
        "tooShort",
        "rangeUnderflow",
        "rangeOverflow",
        "stepMismatch",
        "badInput",
    ] {
        readonly(&state, flag, false, ctx)?;
    }
    for (name, get) in [
        ("customError", custom_error as Method),
        ("valid", valid as Method),
    ] {
        let get = function(cap, get, ctx);
        accessor(&state, name, get, None, ctx)?;
    }
    readonly(object, "validity", state, ctx)
}

fn value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().text_content(cap.node)).into())
}

fn default_value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().output_default_value(cap.node)).into())
}

fn set_value(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let value = required_string(args, ctx)?;
    cap.host.doc.borrow_mut().set_output_value(cap.node, &value);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn set_default_value(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let value = required_string(args, ctx)?;
    cap.host
        .doc
        .borrow_mut()
        .set_output_default_value(cap.node, &value);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

pub(super) fn form(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let owner = cap.host.doc.borrow().form_owner(cap.node);
    owner.map_or(Ok(JsValue::null()), |node| {
        element_obj(&cap.host, node, ctx).map(Into::into)
    })
}

fn set_custom_validity(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let message = required_string(args, ctx)?;
    cap.host
        .doc
        .borrow_mut()
        .set_custom_form_error(cap.node, !message.is_empty());
    Ok(JsValue::undefined())
}

fn custom_error(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().custom_form_error(cap.node).into())
}

fn valid(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok((!cap.host.doc.borrow().custom_form_error(cap.node)).into())
}

pub(super) fn reset(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    reset_form(cap, ctx)?;
    Ok(JsValue::undefined())
}

pub(super) fn reset_form(cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    if !cap.host.resetting_forms.borrow_mut().insert(cap.node) {
        return Ok(());
    }
    let canceled = crate::dispatch_cancelable_event(ctx, &cap.host, cap.node, "reset");
    cap.host.resetting_forms.borrow_mut().remove(&cap.node);
    if !canceled? {
        cap.host.doc.borrow_mut().reset_form_outputs(cap.node);
        cap.host.mark_dirty();
    }
    Ok(())
}

pub(super) fn get_reset_handler(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "reset"))
}

pub(super) fn set_reset_handler(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult2<JsValue> {
    cap.host
        .set_element_handler(cap.node, "reset", args.first().cloned().unwrap_or_default());
    Ok(JsValue::undefined())
}

fn for_tokens(cap: &ElCap, ctx: &mut Context) -> JsResult2<JsObject> {
    let target = JsObject::from_proto_and_data(
        ctx.intrinsics().constructors().object().prototype(),
        cap.clone(),
    );
    target.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!("DOMTokenList"))
            .configurable(true)
            .build(),
        ctx,
    )?;
    for (name, get, set) in [
        ("value", for_value as Method, Some(set_for_value as Method)),
        ("length", for_length as Method, None),
    ] {
        let get = function(cap, get, ctx);
        let set = set.map(|set| function(cap, set, ctx));
        accessor(&target, name, get, set, ctx)?;
    }
    for (name, method) in [
        ("item", for_item as Method),
        ("contains", for_contains as Method),
        ("add", for_add as Method),
        ("remove", for_remove as Method),
        ("toggle", for_toggle as Method),
        ("replace", for_replace as Method),
        ("toString", for_value as Method),
    ] {
        let method = function(cap, method, ctx);
        target.create_data_property_or_throw(js_string!(name), method, ctx)?;
    }
    let iterate = function(cap, for_iter, ctx);
    target.create_data_property_or_throw(JsSymbol::iterator(), iterate, ctx)?;
    Ok(JsProxy::builder(target)
        .get(for_get)
        .has(for_has)
        .build(ctx)?
        .into())
}

fn for_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("DOMTokenList proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let PropertyKey::Index(index) = key {
        let cap = target
            .downcast_ref::<ElCap>()
            .expect("DOMTokenList proxy data");
        return Ok(for_entries(&cap)
            .get(index.get() as usize)
            .map_or_else(JsValue::undefined, |entry| {
                JsString::from(entry.as_str()).into()
            }));
    }
    target.get(key, ctx)
}

fn for_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("DOMTokenList proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let PropertyKey::Index(index) = key {
        let cap = target
            .downcast_ref::<ElCap>()
            .expect("DOMTokenList proxy data");
        return Ok(((index.get() as usize) < for_entries(&cap).len()).into());
    }
    Ok(target.has_property(key, ctx)?.into())
}

fn for_entries(cap: &ElCap) -> Vec<String> {
    let doc = cap.host.doc.borrow();
    let mut entries = Vec::new();
    for token in doc
        .get_attribute(cap.node, "for")
        .unwrap_or("")
        .split(html_space)
        .filter(|s| !s.is_empty())
    {
        if !entries.iter().any(|entry| entry == token) {
            entries.push(token.to_owned());
        }
    }
    entries
}

fn for_iter(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let array = boa_engine::object::builtins::JsArray::from_iter(
        for_entries(cap)
            .into_iter()
            .map(JsString::from)
            .map(JsValue::from),
        ctx,
    );
    let iterator = array
        .get(JsSymbol::iterator(), ctx)?
        .as_callable()
        .expect("Array iterator");
    iterator.call(&array.into(), &[], ctx)
}

fn for_value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsString::from(doc.get_attribute(cap.node, "for").unwrap_or("")).into())
}

fn set_for_value(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let value = required_string(args, ctx)?;
    update_for(cap, &value);
    Ok(JsValue::undefined())
}

fn for_length(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok((for_entries(cap).len() as u32).into())
}

fn for_item(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let index = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("Missing item index"))?
        .to_u32(ctx)?;
    Ok(for_entries(cap)
        .get(index as usize)
        .map_or_else(JsValue::null, |entry| JsString::from(entry.as_str()).into()))
}

fn required_string(args: &[JsValue], ctx: &mut Context) -> JsResult2<String> {
    if args.is_empty() {
        return Err(JsNativeError::typ().with_message("Missing argument").into());
    }
    arg_string(args, 0, ctx)
}

fn for_contains(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    Ok(for_entries(cap)
        .contains(&required_string(args, ctx)?)
        .into())
}

fn for_add(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let values = token_args(args, ctx)?;
    let mut entries = for_entries(cap);
    for value in values {
        if !entries.contains(&value) {
            entries.push(value);
        }
    }
    update_entries(cap, &entries);
    Ok(JsValue::undefined())
}

fn for_remove(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let values = token_args(args, ctx)?;
    let mut entries = for_entries(cap);
    entries.retain(|entry| !values.contains(entry));
    update_entries(cap, &entries);
    Ok(JsValue::undefined())
}

fn for_toggle(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let token = required_string(args, ctx)?;
    validate_token(&token, ctx)?;
    let mut entries = for_entries(cap);
    let position = entries.iter().position(|entry| entry == &token);
    let include = args.get(1).map_or(position.is_none(), JsValue::to_boolean);
    if include {
        if position.is_none() {
            entries.push(token);
            update_entries(cap, &entries);
        }
    } else if let Some(position) = position {
        entries.remove(position);
        update_entries(cap, &entries);
    }
    Ok(include.into())
}

fn for_replace(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    if args.len() < 2 {
        return Err(JsNativeError::typ()
            .with_message("Missing replacement token")
            .into());
    }
    let values = token_args(&args[..2], ctx)?;
    let mut entries = for_entries(cap);
    let Some(old) = entries.iter().position(|entry| entry == &values[0]) else {
        return Ok(false.into());
    };
    if let Some(new) = entries.iter().position(|entry| entry == &values[1]) {
        if old != new {
            entries.remove(old.max(new));
            entries[old.min(new)] = values[1].clone();
        }
    } else {
        entries[old] = values[1].clone();
    }
    update_entries(cap, &entries);
    Ok(true.into())
}

fn token_args(args: &[JsValue], ctx: &mut Context) -> JsResult2<Vec<String>> {
    let tokens = args
        .iter()
        .enumerate()
        .map(|(index, _)| arg_string(args, index, ctx))
        .collect::<JsResult2<Vec<_>>>()?;
    for token in &tokens {
        validate_token(token, ctx)?;
    }
    Ok(tokens)
}

fn html_space(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

fn validate_token(token: &str, ctx: &mut Context) -> JsResult2<()> {
    let name = if token.is_empty() {
        "SyntaxError"
    } else if token.contains(html_space) {
        "InvalidCharacterError"
    } else {
        return Ok(());
    };
    let error = JsNativeError::error()
        .with_message("Invalid DOMTokenList token")
        .into_opaque(ctx);
    error.set(js_string!("name"), js_string!(name), true, ctx)?;
    Err(JsError::from_opaque(error.into()))
}

fn update_entries(cap: &ElCap, entries: &[String]) {
    if entries.is_empty() && !cap.host.doc.borrow().has_attribute(cap.node, "for") {
        return;
    }
    update_for(cap, &entries.join(" "));
}

fn update_for(cap: &ElCap, value: &str) {
    cap.host
        .doc
        .borrow_mut()
        .set_attribute(cap.node, "for", value);
    cap.host.mark_dirty();
}
