//! Read-only indexed properties on live Web IDL collections.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{
    builtins::{JsProxy, JsProxyBuilder, JsWeakMap},
    JsObject,
};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsData, JsResult, JsValue};

#[derive(Trace, Finalize, JsData)]
struct Targets(JsWeakMap);

pub(super) fn wrap(target: &JsObject, ctx: &mut Context) -> JsResult<JsObject> {
    wrap_with(target, |builder| builder, ctx)
}

pub(super) fn wrap_with(
    target: &JsObject,
    configure: impl FnOnce(JsProxyBuilder) -> JsProxyBuilder,
    ctx: &mut Context,
) -> JsResult<JsObject> {
    let proxy: JsObject = configure(JsProxy::builder(target.clone()))
        .set(set)
        .define_property(define)
        .delete_property(delete)
        .prevent_extensions(prevent_extensions)
        .build(ctx)?
        .into();
    if !ctx.has_data::<Targets>() {
        let map = JsWeakMap::new(ctx);
        ctx.insert_data(Targets(map));
    }
    let map = ctx
        .get_data::<Targets>()
        .expect("indexed collections")
        .0
        .clone();
    map.set(&proxy, target.clone().into(), ctx)?;
    Ok(proxy)
}

pub(super) fn target(value: &JsValue, ctx: &mut Context) -> JsResult<Option<JsObject>> {
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    if let Some(map) = ctx.get_data::<Targets>().map(|data| data.0.clone()) {
        if let Some(target) = map.get(&object, ctx)?.as_object() {
            return Ok(Some(target));
        }
    }
    Ok(Some(object))
}

pub(super) fn set_indices(
    target: &JsObject,
    values: &[impl Clone + Into<JsValue>],
    old_len: usize,
    ctx: &mut Context,
) -> JsResult<()> {
    for (index, value) in values.iter().enumerate() {
        target.define_property_or_throw(
            index as u32,
            PropertyDescriptor::builder()
                .value(value.clone())
                .writable(false)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    for index in values.len()..old_len {
        target.delete_property_or_throw(index as u32, ctx)?;
    }
    Ok(())
}

fn forward(args: &[JsValue], method: &str, ctx: &mut Context) -> JsResult<JsValue> {
    if matches!(args[1].to_property_key(ctx)?, PropertyKey::Index(_)) {
        return Ok(false.into());
    }
    super::table::reflect_call(method, args, ctx)
}

fn set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    forward(args, "set", ctx)
}

fn define(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    forward(args, "defineProperty", ctx)
}

fn delete(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    forward(args, "deleteProperty", ctx)
}

fn prevent_extensions(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(false.into())
}
