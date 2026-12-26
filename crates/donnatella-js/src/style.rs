//! `element.style`: a proxy over the `style` attribute, so that reading or
//! assigning any CSS property (`style.width`, `style['margin-left']`) works.

use crate::bindings::{ElCap, ElementData};
use boa_engine::object::builtins::JsProxyBuilder;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsArgs, JsResult, JsString, JsValue, NativeFunction};

/// Build the style object for one element.
pub fn object(cap: ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let target = JsObject::from_proto_and_data(
        None,
        ElementData {
            host: cap.host.clone(),
            node: cap.node,
        },
    );
    for (name, method) in [
        ("setProperty", set_property as Method),
        ("getPropertyValue", get_property),
        ("removeProperty", remove_property),
    ] {
        let function = NativeFunction::from_copy_closure_with_captures(method, cap.clone());
        let function = FunctionObjectBuilder::new(ctx.realm(), function).build();
        target.create_data_property_or_throw(JsString::from(name), function, ctx)?;
    }
    let proxy = JsProxyBuilder::new(target).get(get_trap).set(set_trap).build(ctx)?;
    Ok(JsValue::from(JsObject::from(proxy)))
}

type Method = fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult<JsValue>;

/// `backgroundColor` and `cssFloat` to their CSS property names.
fn css_name(key: &str) -> String {
    if key.starts_with("--") {
        return key.to_string();
    }
    if key == "cssFloat" {
        return "float".to_string();
    }
    let mut name = String::with_capacity(key.len() + 4);
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// Split a declaration list on the `;` that are not inside quotes or brackets.
fn declarations(style: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut depth, mut quote, mut escaped) = (0, 0usize, None, false);
    for (i, c) in style.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (c, quote) {
            ('\\', _) => escaped = true,
            (c, Some(q)) if c == q => quote = None,
            (_, Some(_)) => {}
            ('"' | '\'', None) => quote = Some(c),
            ('(', None) => depth += 1,
            (')', None) => depth = depth.saturating_sub(1),
            (';', None) if depth == 0 => {
                parts.push(&style[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&style[start..]);
    parts.retain(|p| !p.trim().is_empty());
    parts
}

fn split(declaration: &str) -> Option<(&str, &str)> {
    let (name, value) = declaration.split_once(':')?;
    Some((name.trim(), value.trim()))
}

fn attribute(cap: &ElCap) -> String {
    cap.host.doc.borrow().get_attribute(cap.node, "style").unwrap_or("").to_string()
}

fn value_of(cap: &ElCap, name: &str) -> String {
    let style = attribute(cap);
    declarations(&style)
        .into_iter()
        .rev()
        .filter_map(split)
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.to_string())
        .unwrap_or_default()
}

/// Replace (or with an empty value, remove) one declaration. Invalid names,
/// and values that would add further declarations, are ignored.
fn write(cap: &ElCap, name: &str, value: &str) {
    let value = value.trim();
    let valid_name = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid_name || declarations(value).len() > 1 || value.ends_with(';') {
        return;
    }
    let style = attribute(cap);
    let mut kept: Vec<String> = declarations(&style)
        .into_iter()
        .filter(|d| !split(d).is_some_and(|(k, _)| k.eq_ignore_ascii_case(name)))
        .map(|d| d.trim().to_string())
        .collect();
    if !value.is_empty() {
        kept.push(format!("{name}: {value}"));
    }
    let merged = kept.join("; ");
    if merged != style {
        cap.host.doc.borrow_mut().set_attribute(cap.node, "style", &merged);
        cap.host.mark_dirty();
    }
}

fn text(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    if value.is_null_or_undefined() {
        return Ok(String::new());
    }
    Ok(value.to_string(ctx)?.to_std_string_escaped())
}

fn set_property(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    let value = text(args.get_or_undefined(1), ctx)?;
    write(cap, &name, &value);
    Ok(JsValue::undefined())
}

fn get_property(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    Ok(JsValue::from(JsString::from(value_of(cap, &name))))
}

fn remove_property(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    let old = value_of(cap, &name);
    write(cap, &name, "");
    Ok(JsValue::from(JsString::from(old)))
}

fn target_cap(target: &JsValue) -> Option<(JsObject, ElCap)> {
    let object = target.as_object()?;
    let cap = object.downcast_ref::<ElementData>().map(|d| ElCap {
        host: d.host.clone(),
        node: d.node,
    })?;
    Some((object.clone(), cap))
}

fn get_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((target, cap)) = target_cap(args.get_or_undefined(0)) else {
        return Ok(JsValue::undefined());
    };
    let key = args.get_or_undefined(1);
    let property = key.to_property_key(ctx)?;
    if key.is_symbol() || target.has_own_property(property.clone(), ctx)? {
        return target.get(property, ctx);
    }
    let key = text(key, ctx)?;
    let value = if key == "cssText" {
        attribute(&cap)
    } else {
        value_of(&cap, &css_name(&key))
    };
    Ok(JsValue::from(JsString::from(value)))
}

fn set_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((_, cap)) = target_cap(args.get_or_undefined(0)) else {
        return Ok(JsValue::from(false));
    };
    if args.get_or_undefined(1).is_symbol() {
        return Ok(JsValue::from(false));
    }
    let key = text(args.get_or_undefined(1), ctx)?;
    let value = text(args.get_or_undefined(2), ctx)?;
    if key == "cssText" {
        cap.host.doc.borrow_mut().set_attribute(cap.node, "style", &value);
        cap.host.mark_dirty();
    } else {
        write(&cap, &css_name(&key), &value);
    }
    Ok(JsValue::from(true))
}
