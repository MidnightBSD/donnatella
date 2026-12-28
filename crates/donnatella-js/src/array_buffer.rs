//! `ArrayBuffer.prototype.transfer`, `transferToFixedLength` and `detached`,
//! which boa only offers behind its experimental features.

use boa_engine::object::builtins::{AlignedVec, JsArrayBuffer};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{js_string, Context, JsNativeError, JsResult, JsValue, NativeFunction, Source};

/// Scripts cannot make buffers larger than this one.
const LIMIT: usize = 1 << 30;

fn buffer(this: &JsValue) -> JsResult<JsArrayBuffer> {
    this.as_object()
        .and_then(|object| JsArrayBuffer::from_object(object.clone()).ok())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected an ArrayBuffer").into())
}

fn transfer(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let source = buffer(this)?;
    let length = match args.first() {
        Some(value) if !value.is_undefined() => usize::try_from(value.to_index(ctx)?).unwrap_or(usize::MAX),
        _ => source.byte_length(),
    };
    if length > LIMIT {
        return Err(JsNativeError::range().with_message("ArrayBuffer is too large").into());
    }
    let bytes = source.detach(&JsValue::undefined())?;
    let mut moved = AlignedVec::<u8>::from_iter(64, std::iter::repeat_n(0, length));
    let kept = length.min(bytes.len());
    moved[..kept].copy_from_slice(&bytes[..kept]);
    Ok(JsArrayBuffer::from_byte_block(moved, ctx)?.into())
}

fn detached(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(buffer(this)?.data().is_none().into())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let prototype = ctx.eval(Source::from_bytes("ArrayBuffer.prototype"))?;
    let Some(prototype) = prototype.as_object() else { return Ok(()) };
    for name in ["transfer", "transferToFixedLength"] {
        let function = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(transfer))
            .name(js_string!(name))
            .build();
        let descriptor = PropertyDescriptor::builder().value(function).writable(true).configurable(true);
        prototype.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
    }
    let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(detached)).build();
    let descriptor = PropertyDescriptor::builder().get(getter).configurable(true);
    prototype.define_property_or_throw(js_string!("detached"), descriptor.build(), ctx)?;
    Ok(())
}
