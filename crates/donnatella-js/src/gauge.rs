//! DOM properties of the HTML progress and meter elements.

use boa_engine::{Context, JsNativeError, JsObject, JsResult, JsValue};

use crate::bindings::{
    ElCap,
    metadata::{self, Interface},
    table,
};

fn set_number(
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
    attribute: &str,
) -> JsResult<JsValue> {
    let value = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_number(ctx)?;
    if !value.is_finite() {
        return Err(JsNativeError::typ()
            .with_message("Expected a finite number")
            .into());
    }
    let cap = cap.current();
    let mut doc = cap.host.doc.borrow_mut();
    if attribute == "max" && value <= 0.0 && doc.is_html_element(cap.node, "progress") {
        return Ok(JsValue::undefined());
    }
    doc.set_attribute(cap.node, attribute, &value.to_string());
    drop(doc);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

pub(crate) fn install(
    prototype: &JsObject,
    interface: Interface,
    ctx: &mut Context,
) -> JsResult<()> {
    metadata::install_accessors(
        prototype,
        interface,
        &[
            ("value", value, Some(set_value)),
            ("max", max, Some(set_max)),
            ("labels", table::labels, None),
        ],
        ctx,
    )?;
    if interface == Interface::Progress {
        metadata::install_accessors(prototype, interface, &[("position", position, None)], ctx)
    } else {
        metadata::install_accessors(
            prototype,
            interface,
            &[
                ("min", min, Some(set_min)),
                ("low", low, Some(set_low)),
                ("high", high, Some(set_high)),
                ("optimum", optimum, Some(set_optimum)),
            ],
            ctx,
        )
    }
}

fn value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    let doc = cap.host.doc.borrow();
    let value = doc
        .progress(cap.node)
        .map(|progress| progress.value.unwrap_or(0.0))
        .or_else(|| doc.meter(cap.node).map(|meter| meter.value));
    Ok(value.map_or_else(JsValue::undefined, JsValue::from))
}

fn set_value(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    set_number(args, cap, ctx, "value")
}

pub(crate) fn max(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    let doc = cap.host.doc.borrow();
    let value = doc
        .progress(cap.node)
        .map(|progress| progress.max)
        .or_else(|| doc.meter(cap.node).map(|meter| meter.max));
    Ok(value.map_or_else(JsValue::undefined, JsValue::from))
}

pub(crate) fn set_max(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    set_number(args, cap, ctx, "max")
}

pub(crate) fn position(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    let doc = cap.host.doc.borrow();
    let position = doc
        .progress(cap.node)
        .and_then(|progress| progress.position());
    Ok(position.unwrap_or(-1.0).into())
}

macro_rules! meter_property {
    ($get:ident, $set:ident) => {
        pub(crate) fn $get(
            _: &JsValue,
            _: &[JsValue],
            cap: &ElCap,
            _: &mut Context,
        ) -> JsResult<JsValue> {
            let doc = cap.host.doc.borrow();
            Ok(doc
                .meter(cap.node)
                .map_or_else(JsValue::undefined, |meter| meter.$get.into()))
        }

        pub(crate) fn $set(
            _: &JsValue,
            args: &[JsValue],
            cap: &ElCap,
            ctx: &mut Context,
        ) -> JsResult<JsValue> {
            set_number(args, cap, ctx, stringify!($get))
        }
    };
}

meter_property!(min, set_min);
meter_property!(low, set_low);
meter_property!(high, set_high);
meter_property!(optimum, set_optimum);
