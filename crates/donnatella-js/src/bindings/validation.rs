//! The live constraint validation properties on form controls.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{JsObject, builtins::JsWeakMap};
use boa_engine::property::PropertyDescriptor;
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsData, JsString, JsValue, js_string};

use super::{ElCap, ElementGetter, JsResult2, define_accessor, element_native, metadata::{self, Interface}, nf, required_string, FunctionObjectBuilder};

#[derive(Trace, Finalize, JsData)]
struct ValidityStates(JsWeakMap);

pub(super) fn install_input_prototype(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    if !ctx.has_data::<ValidityStates>() {
        let states = JsWeakMap::new(ctx);
        ctx.insert_data(ValidityStates(states));
    }
    metadata::install_accessors(prototype, Interface::Input, &[("validity", cached_validity, None)], ctx)
}

pub(super) fn install_output_prototype(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    metadata::install_accessors(prototype, Interface::Output, &[
        ("validity", cached_validity, None),
        ("willValidate", will_validate, None),
        ("validationMessage", validation_message, None),
    ], ctx)?;
    for (name, length, method) in [
        ("checkValidity", 0, check_control as ElementGetter),
        ("reportValidity", 0, report_control),
        ("setCustomValidity", 1, set_custom_validity),
    ] {
        let method = FunctionObjectBuilder::new(ctx.realm(), metadata::bound_method(Interface::Output, method))
            .name(js_string!(name)).length(length).build();
        prototype.define_property_or_throw(
            js_string!(name), PropertyDescriptor::builder().value(method)
                .writable(true).enumerable(true).configurable(true).build(), ctx,
        )?;
    }
    Ok(())
}

fn cached_validity(this: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let element = this.as_object().expect("validated form control");
    let states = ctx.get_data::<ValidityStates>().expect("installed validity state cache").0.clone();
    let cached = states.get(&element, ctx)?;
    if !cached.is_undefined() {
        return Ok(cached);
    }
    let state: JsValue = state_for(cap, ctx)?.into();
    states.set(&element, state.clone(), ctx)?;
    Ok(state)
}

fn live(object: &JsObject, name: &str, getter: ElementGetter, cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    let getter = nf(element_native(getter, cap), ctx);
    define_accessor(object, name, getter, None, ctx)
}

pub(super) fn install(object: &JsObject, cap: &ElCap, is_input: bool, ctx: &mut Context) -> JsResult2<()> {
    live(object, "willValidate", will_validate, cap, ctx)?;
    live(object, "validationMessage", validation_message, cap, ctx)?;
    for (name, method) in [
        ("checkValidity", check_control as ElementGetter),
        ("reportValidity", report_control),
        ("setCustomValidity", set_custom_validity),
    ] {
        let method = nf(element_native(method, cap), ctx);
        object.create_data_property_or_throw(js_string!(name), method, ctx)?;
    }
    if !is_input {
        let state = state_for(cap, ctx)?;
        object.define_property_or_throw(js_string!("validity"), PropertyDescriptor::builder()
            .value(state).enumerable(true).configurable(true).build(), ctx)?;
    }
    Ok(())
}

fn state_for(cap: &ElCap, ctx: &mut Context) -> JsResult2<JsObject> {
    let state = JsObject::with_object_proto(ctx.intrinsics());
    state.define_property_or_throw(JsSymbol::to_string_tag(), PropertyDescriptor::builder()
        .value(js_string!("ValidityState")).configurable(true).build(), ctx)?;
    live(&state, "tooLong", too_long, cap, ctx)?;
    live(&state, "tooShort", too_short, cap, ctx)?;
    live(&state, "customError", custom_error, cap, ctx)?;
    live(&state, "valueMissing", value_missing, cap, ctx)?;
    live(&state, "typeMismatch", type_mismatch, cap, ctx)?;
    live(&state, "patternMismatch", pattern_mismatch, cap, ctx)?;
    live(&state, "stepMismatch", step_mismatch, cap, ctx)?;
    live(&state, "badInput", bad_input, cap, ctx)?;
    live(&state, "rangeUnderflow", range_underflow, cap, ctx)?;
    live(&state, "rangeOverflow", range_overflow, cap, ctx)?;
    live(&state, "valid", valid, cap, ctx)?;
    Ok(state)
}

fn too_long(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().text_length_too_long(cap.node).into())
}

fn too_short(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().text_length_too_short(cap.node).into())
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

fn type_mismatch(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_type_mismatch(cap.node).into())
}

fn pattern_mismatch(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_pattern_mismatch(cap.node).into())
}

fn step_mismatch(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_step_mismatch(cap.node).into())
}

fn bad_input(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_bad_numeric_value(cap.node).into())
}

fn range_underflow(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_range_validity(cap.node).is_some_and(|range| range.underflow).into())
}

fn range_overflow(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_range_validity(cap.node).is_some_and(|range| range.overflow).into())
}

fn valid(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().control_satisfies_constraints(cap.node).into())
}

fn validation_message(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().validation_message(cap.node)).into())
}

fn set_custom_validity(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let message = required_string(args, ctx)?;
    let location = cap.identity.location();
    location.host.doc.borrow_mut().set_custom_form_error(location.node, message);
    location.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn notify_invalid(cap: &ElCap, node: donnatella_dom::NodeId, ctx: &mut Context) -> JsResult2<bool> {
    let event = crate::UiEvent { kind: "invalid", bubbles: false, cancelable: true };
    crate::events::dispatch(ctx, &cap.host, node, event, crate::events::EventDetail::None)
}

fn show_feedback(cap: &ElCap, node: donnatella_dom::NodeId, ctx: &mut Context) -> JsResult2<()> {
    if !cap.host.doc.borrow().is_connected(node) || !cap.host.doc.borrow().control_validation_fails(node) {
        return Ok(());
    }
    crate::focus::focus_element(&cap.host, node, ctx)?;
    let current = {
        let doc = cap.host.doc.borrow();
        cap.host.focused.get() == Some(node) && doc.is_connected(node) && doc.control_validation_fails(node)
    };
    if current {
        cap.host.validation_feedback.set(Some(node));
        cap.host.mark_dirty();
    }
    Ok(())
}

fn check_control(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let invalid = cap.host.doc.borrow().control_validation_fails(cap.node);
    if invalid { notify_invalid(cap, cap.node, ctx)?; }
    Ok((!invalid).into())
}

fn report_control(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let invalid = cap.host.doc.borrow().control_validation_fails(cap.node);
    if invalid && !notify_invalid(cap, cap.node, ctx)? { show_feedback(cap, cap.node, ctx)?; }
    Ok((!invalid).into())
}

pub(super) fn check_form(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(validate_form(cap, ctx, false)?.into())
}

pub(super) fn report_form(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(validate_form(cap, ctx, true)?.into())
}

pub(super) fn validate_form(cap: &ElCap, ctx: &mut Context, interactive: bool) -> JsResult2<bool> {
    let invalid = {
        let doc = cap.host.doc.borrow();
        doc.form_controls(cap.node).filter(|&node| doc.control_validation_fails(node)).collect::<Vec<_>>()
    };
    let mut unhandled = Vec::new();
    for &node in &invalid {
        if !notify_invalid(cap, node, ctx)? { unhandled.push(node); }
    }
    if interactive {
        for node in unhandled {
            show_feedback(cap, node, ctx)?;
            if cap.host.validation_feedback.get() == Some(node) { break; }
        }
    }
    Ok(invalid.is_empty())
}
