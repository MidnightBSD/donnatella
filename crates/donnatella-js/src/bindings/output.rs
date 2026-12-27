//! HTML output values, label/owner associations, and form reset activation.

use super::{ElCap, JsResult2, define_accessor as accessor, element_obj, nf, required_string, token_list};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::JsObject;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{Context, JsString, JsValue, js_string};

type Method = fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>;

fn function(cap: &ElCap, method: Method, ctx: &mut Context) -> JsValue {
    nf(
        super::element_native(method, cap),
        ctx,
    )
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
    ] {
        let get = function(cap, get, ctx);
        let set = set.map(|set| function(cap, set, ctx));
        accessor(object, name, get, set, ctx)?;
    }
    readonly(object, "type", js_string!("output"), ctx)?;

    let tokens = token_list::object(cap, token_list::OUTPUT_FOR, ctx)?;
    let getter = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_, _, tokens: &JsObject, _| Ok(tokens.clone().into()),
            tokens.clone(),
        ),
        ctx,
    );
    let setter = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_, args, tokens: &JsObject, ctx| token_list::forward_value(tokens, args, ctx),
            tokens,
        ),
        ctx,
    );
    accessor(object, "htmlFor", getter, Some(setter), ctx)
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
        let mut doc = cap.host.doc.borrow_mut();
        doc.reset_form_outputs(cap.node);
        doc.reset_form_textareas(cap.node);
        doc.reset_form_live_inputs(cap.node);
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
