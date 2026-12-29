//! DOMTokenList views backed by reflected attributes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{JsObject, builtins::JsProxy};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsData, JsError, JsNativeError, JsString, JsValue, js_string};

use super::{ElCap, ElementCapture, JsResult2, arg_string, define_accessor as accessor, nf, required_string};

#[derive(Clone, Copy)]
pub(super) struct Metadata {
    name: &'static str,
    supported: Option<&'static [&'static str]>,
}

pub(super) const CLASS: Metadata = Metadata {
    name: "class",
    supported: None,
};

pub(super) const OUTPUT_FOR: Metadata = Metadata {
    name: "for",
    supported: None,
};

pub(super) const MEDIA_CONTROLS: Metadata = Metadata {
    name: "controlslist",
    supported: Some(&["nodownload", "nofullscreen", "noremoteplayback"]),
};

pub(super) const LINK_REL: Metadata = Metadata {
    name: "rel",
    supported: Some(&["alternate", "icon", "preload", "stylesheet"]),
};

pub(super) const HYPERLINK_REL: Metadata = Metadata {
    name: "rel",
    supported: Some(&["noopener", "noreferrer", "opener"]),
};

pub(super) const LINK_SIZES: Metadata = Metadata {
    name: "sizes",
    supported: None,
};

pub(super) const SCRIPT_BLOCKING: Metadata = Metadata {
    name: "blocking",
    supported: Some(&["render"]),
};

pub(super) const IFRAME_SANDBOX: Metadata = Metadata {
    name: "sandbox",
    supported: Some(&[
        "allow-downloads",
        "allow-forms",
        "allow-modals",
        "allow-orientation-lock",
        "allow-pointer-lock",
        "allow-popups",
        "allow-popups-to-escape-sandbox",
        "allow-presentation",
        "allow-same-origin",
        "allow-scripts",
        "allow-top-navigation",
        "allow-top-navigation-by-user-activation",
        "allow-top-navigation-to-custom-protocols",
    ]),
};

#[derive(Clone, Trace, Finalize, JsData)]
struct TokenData {
    cap: ElementCapture,
    #[unsafe_ignore_trace]
    attribute: Metadata,
}

type Method = fn(&JsValue, &[JsValue], &TokenData, &mut Context) -> JsResult2<JsValue>;

fn function(data: &TokenData, method: Method, ctx: &mut Context) -> JsValue {
    nf(
        NativeFunction::from_copy_closure_with_captures(
            move |this, args, data: &TokenData, ctx| {
                let result = method(this, args, data, ctx);
                crate::bindings::finish_dom_operation(&data.cap.resolved().host, ctx);
                result
            },
            data.clone(),
        ),
        ctx,
    )
}

type CacheKey = (usize, &'static str);

#[derive(Default)]
struct StableTokenLists(RefCell<BTreeMap<CacheKey, JsObject>>);

/// Keep a live list stable for the same element and reflected attribute.
pub(super) fn cached(cap: &ElCap, attribute: Metadata, ctx: &mut Context) -> JsResult2<JsObject> {
    let key = (Rc::as_ptr(&cap.identity) as usize, attribute.name);
    if let Some(list) = ctx
        .get_data::<StableTokenLists>()
        .and_then(|lists| lists.0.borrow().get(&key).cloned())
    {
        return Ok(list);
    }
    let list = object(cap, attribute, ctx)?;
    if !ctx.has_data::<StableTokenLists>() {
        ctx.insert_data(StableTokenLists::default());
    }
    ctx.get_data::<StableTokenLists>()
        .expect("stable token-list cache")
        .0
        .borrow_mut()
        .insert(key, list.clone());
    Ok(list)
}

pub(super) fn forward_value(
    tokens: &JsObject,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    tokens.set(
        js_string!("value"),
        args.first().cloned().unwrap_or_default(),
        true,
        ctx,
    )?;
    Ok(JsValue::undefined())
}

pub(super) fn object(cap: &ElCap, attribute: Metadata, ctx: &mut Context) -> JsResult2<JsObject> {
    let data = TokenData {
        cap: cap.capture(),
        attribute,
    };
    let target = JsObject::from_proto_and_data(
        ctx.intrinsics().constructors().object().prototype(),
        data.clone(),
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
        ("value", value as Method, Some(set_value as Method)),
        ("length", length as Method, None),
    ] {
        let get = function(&data, get, ctx);
        let set = set.map(|set| function(&data, set, ctx));
        accessor(&target, name, get, set, ctx)?;
    }
    for (name, method) in [
        ("item", item as Method),
        ("contains", contains as Method),
        ("supports", supports as Method),
        ("add", add as Method),
        ("remove", remove as Method),
        ("toggle", toggle as Method),
        ("replace", replace as Method),
        ("toString", value as Method),
        ("forEach", for_each as Method),
    ] {
        let method = function(&data, method, ctx);
        target.create_data_property_or_throw(js_string!(name), method, ctx)?;
    }
    let iterate = function(&data, iter, ctx);
    target.create_data_property_or_throw(JsSymbol::iterator(), iterate, ctx)?;
    // the array methods read the list through `length` and its indices
    let array = ctx.intrinsics().constructors().array().prototype();
    for name in ["keys", "values", "entries"] {
        let method = array.get(js_string!(name), ctx)?;
        target.create_data_property_or_throw(js_string!(name), method, ctx)?;
    }
    Ok(JsProxy::builder(target)
        .get(index_get)
        .has(index_has)
        .build(ctx)?
        .into())
}

fn for_each(this: &JsValue, args: &[JsValue], data: &TokenData, ctx: &mut Context) -> JsResult2<JsValue> {
    let callback = args.first().and_then(JsValue::as_callable)
        .ok_or_else(|| JsNativeError::typ().with_message("forEach requires a callback"))?;
    let this_arg = args.get(1).cloned().unwrap_or_default();
    for (index, entry) in entries(data).into_iter().enumerate() {
        let entry = JsValue::from(JsString::from(entry.as_str()));
        callback.call(&this_arg, &[entry, JsValue::from(index as u32), this.clone()], ctx)?;
    }
    Ok(JsValue::undefined())
}

fn index_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("DOMTokenList proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let PropertyKey::Index(index) = key {
        let data = target
            .downcast_ref::<TokenData>()
            .expect("DOMTokenList proxy data");
        return Ok(entries(&data)
            .get(index.get() as usize)
            .map_or_else(JsValue::undefined, |entry| {
                JsString::from(entry.as_str()).into()
            }));
    }
    target.get(key, ctx)
}

fn index_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("DOMTokenList proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let PropertyKey::Index(index) = key {
        let data = target
            .downcast_ref::<TokenData>()
            .expect("DOMTokenList proxy data");
        return Ok(((index.get() as usize) < entries(&data).len()).into());
    }
    Ok(target.has_property(key, ctx)?.into())
}

fn entries(data: &TokenData) -> Vec<String> {
    let cap = data.cap.resolved();
    let doc = cap.host.doc.borrow();
    let mut entries = Vec::new();
    for token in doc
        .get_attribute(cap.node, data.attribute.name)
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

fn iter(_: &JsValue, _: &[JsValue], data: &TokenData, ctx: &mut Context) -> JsResult2<JsValue> {
    let array = boa_engine::object::builtins::JsArray::from_iter(
        entries(data)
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

fn value(_: &JsValue, _: &[JsValue], data: &TokenData, _: &mut Context) -> JsResult2<JsValue> {
    let cap = data.cap.resolved();
    let doc = cap.host.doc.borrow();
    Ok(JsString::from(
        doc.get_attribute(cap.node, data.attribute.name)
            .unwrap_or(""),
    )
    .into())
}

fn set_value(
    _: &JsValue,
    args: &[JsValue],
    data: &TokenData,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let value = required_string(args, ctx)?;
    update_attribute(data, &value);
    Ok(JsValue::undefined())
}

fn length(_: &JsValue, _: &[JsValue], data: &TokenData, _: &mut Context) -> JsResult2<JsValue> {
    Ok((entries(data).len() as u32).into())
}

fn item(_: &JsValue, args: &[JsValue], data: &TokenData, ctx: &mut Context) -> JsResult2<JsValue> {
    let index = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("Missing item index"))?
        .to_u32(ctx)?;
    Ok(entries(data)
        .get(index as usize)
        .map_or_else(JsValue::null, |entry| JsString::from(entry.as_str()).into()))
}

fn contains(
    _: &JsValue,
    args: &[JsValue],
    data: &TokenData,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    Ok(entries(data).contains(&required_string(args, ctx)?).into())
}

fn supports(
    _: &JsValue,
    args: &[JsValue],
    data: &TokenData,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let token = required_string(args, ctx)?;
    let supported = data.attribute.supported.ok_or_else(|| {
        JsNativeError::typ().with_message("This DOMTokenList has no supported tokens")
    })?;
    Ok(supported
        .iter()
        .any(|keyword| keyword.eq_ignore_ascii_case(&token))
        .into())
}

fn add(_: &JsValue, args: &[JsValue], data: &TokenData, ctx: &mut Context) -> JsResult2<JsValue> {
    let values = token_args(args, ctx)?;
    let mut entries = entries(data);
    for value in values {
        if !entries.contains(&value) {
            entries.push(value);
        }
    }
    update_entries(data, &entries);
    Ok(JsValue::undefined())
}

fn remove(
    _: &JsValue,
    args: &[JsValue],
    data: &TokenData,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let values = token_args(args, ctx)?;
    let mut entries = entries(data);
    entries.retain(|entry| !values.contains(entry));
    update_entries(data, &entries);
    Ok(JsValue::undefined())
}

fn toggle(
    _: &JsValue,
    args: &[JsValue],
    data: &TokenData,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let token = required_string(args, ctx)?;
    validate_token(&token, ctx)?;
    let mut entries = entries(data);
    let position = entries.iter().position(|entry| entry == &token);
    let include = args.get(1).map_or(position.is_none(), JsValue::to_boolean);
    if include {
        if position.is_none() {
            entries.push(token);
            update_entries(data, &entries);
        }
    } else if let Some(position) = position {
        entries.remove(position);
        update_entries(data, &entries);
    }
    Ok(include.into())
}

fn replace(
    _: &JsValue,
    args: &[JsValue],
    data: &TokenData,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    if args.len() < 2 {
        return Err(JsNativeError::typ()
            .with_message("Missing replacement token")
            .into());
    }
    let values = token_args(&args[..2], ctx)?;
    let mut entries = entries(data);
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
    update_entries(data, &entries);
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
    Err(crate::dom_exception::new_error(name, "Invalid DOMTokenList token", ctx))
}

fn update_entries(data: &TokenData, entries: &[String]) {
    let cap = data.cap.resolved();
    if entries.is_empty()
        && !cap
            .host
            .doc
            .borrow()
            .has_attribute(cap.node, data.attribute.name)
    {
        return;
    }
    update_attribute(data, &entries.join(" "));
}

fn update_attribute(data: &TokenData, value: &str) {
    let cap = data.cap.resolved();
    cap
        .host
        .doc
        .borrow_mut()
        .set_attribute(cap.node, data.attribute.name, value);
    cap.host.mark_dirty();
}
