//! HTML output values, label/owner associations, and form reset activation.

use super::{ElCap, JsResult2, element_obj, metadata::{self, Interface}, required_string, table};
use boa_engine::object::JsObject;
use boa_engine::{Context, JsString, JsValue, js_string};

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    metadata::install_accessors(prototype, Interface::Output, &[
        ("value", value, Some(set_value)),
        ("defaultValue", default_value, Some(set_default_value)),
        ("form", form, None),
        ("type", |_, _, _, _| Ok(js_string!("output").into()), None),
        ("labels", table::labels, None),
    ], ctx)
}

fn value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().text_content(cap.node)).into())
}

fn default_value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().output_default_value(cap.node)).into())
}

fn set_value(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let value = required_string(args, ctx)?;
    let cap = cap.current();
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
    let cap = cap.current();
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

pub(super) fn reset(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    reset_form(cap, ctx)?;
    Ok(JsValue::undefined())
}

/// Fire the form's reset event. Returns whether the reset may proceed.
pub(crate) fn dispatch_reset_event(
    host: &std::rc::Rc<crate::DomHost>, form: donnatella_dom::NodeId, ctx: &mut Context,
) -> JsResult2<bool> {
    if !host.resetting_forms.borrow_mut().insert(form) {
        return Ok(false);
    }
    let reset = super::simple_event_with_options(ctx, host, "reset", (true, true, false), true)
        .and_then(|event| crate::events::dispatch_object(ctx, host, form, &event));
    host.resetting_forms.borrow_mut().remove(&form);
    reset
}

pub(super) fn reset_form(cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    if dispatch_reset_event(&cap.host, cap.node, ctx)? {
        let mut doc = cap.host.doc.borrow_mut();
        doc.reset_form_outputs(cap.node);
        doc.reset_form_textareas(cap.node);
        doc.reset_form_live_inputs(cap.node);
        doc.reset_form_checked(cap.node);
        doc.reset_form_selects(cap.node);
        doc.reset_form_files(cap.node);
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
