//! The live constraint validation properties on form controls.

use boa_engine::object::JsObject;
use boa_engine::property::PropertyDescriptor;
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsString, JsValue, js_string};

use super::{ElCap, ElementGetter, JsResult2, define_accessor, element_native, nf, required_string};

pub(super) fn install(object: &JsObject, cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    let live = |object: &JsObject, name, getter, ctx: &mut Context| {
        let getter = nf(element_native(getter, cap), ctx);
        define_accessor(object, name, getter, None, ctx)
    };
    live(object, "willValidate", will_validate, ctx)?;
    live(object, "validationMessage", validation_message, ctx)?;
    for (name, method) in [
        ("checkValidity", check_control as ElementGetter),
        ("reportValidity", check_control),
        ("setCustomValidity", set_custom_validity),
    ] {
        let method = nf(element_native(method, cap), ctx);
        object.create_data_property_or_throw(js_string!(name), method, ctx)?;
    }
    let state = JsObject::with_object_proto(ctx.intrinsics());
    state.define_property_or_throw(JsSymbol::to_string_tag(), PropertyDescriptor::builder()
        .value(js_string!("ValidityState")).configurable(true).build(), ctx)?;
    for flag in ["typeMismatch", "patternMismatch", "tooLong", "tooShort", "rangeUnderflow",
        "rangeOverflow", "stepMismatch", "badInput"] {
        state.define_property_or_throw(js_string!(flag), PropertyDescriptor::builder()
            .value(false).enumerable(true).configurable(true).build(), ctx)?;
    }
    live(&state, "customError", custom_error, ctx)?;
    live(&state, "valueMissing", value_missing, ctx)?;
    live(&state, "valid", valid, ctx)?;
    object.define_property_or_throw(js_string!("validity"), PropertyDescriptor::builder()
        .value(state).enumerable(true).configurable(true).build(), ctx)?;
    Ok(())
}

fn will_validate(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().will_validate(cap.node).into())
}

fn custom_error(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().custom_form_error(cap.node).is_some().into())
}

fn value_missing(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().required_value_missing(cap.node).into())
}

fn valid(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok((doc.custom_form_error(cap.node).is_none() && !doc.required_value_missing(cap.node)).into())
}

fn validation_message(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    if !doc.will_validate(cap.node) {
        return Ok(js_string!("").into());
    }
    if let Some(message) = doc.custom_form_error(cap.node) {
        return Ok(JsString::from(message).into());
    }
    let message = if doc.required_value_missing(cap.node) { "Please fill out this field." } else { "" };
    Ok(JsString::from(message).into())
}

fn set_custom_validity(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let message = required_string(args, ctx)?;
    let location = cap.identity.location();
    location.host.doc.borrow_mut().set_custom_form_error(location.node, message);
    Ok(JsValue::undefined())
}

fn invalid(doc: &donnatella_dom::Document, node: donnatella_dom::NodeId) -> bool {
    doc.will_validate(node) && (doc.custom_form_error(node).is_some() || doc.required_value_missing(node))
}

fn notify_invalid(cap: &ElCap, node: donnatella_dom::NodeId, ctx: &mut Context) -> JsResult2<()> {
    let event = crate::UiEvent { kind: "invalid", bubbles: false, cancelable: true };
    crate::events::dispatch(ctx, &cap.host, node, event, crate::events::EventDetail::None)?;
    Ok(())
}

fn check_control(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let invalid = invalid(&cap.host.doc.borrow(), cap.node);
    if invalid {
        notify_invalid(cap, cap.node, ctx)?;
    }
    Ok((!invalid).into())
}

pub(super) fn check_form(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let invalid = {
        let doc = cap.host.doc.borrow();
        doc.form_controls(cap.node).filter(|&node| invalid(&doc, node)).collect::<Vec<_>>()
    };
    for &node in &invalid {
        notify_invalid(cap, node, ctx)?;
    }
    Ok(invalid.is_empty().into())
}
