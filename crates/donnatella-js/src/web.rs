//! Web platform objects written in script (`web.js`) over the DOM bindings.

use boa_engine::object::builtins::JsUint8Array;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, NativeFunction, Source};
use std::io::Read;

fn random(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let length = args.first().unwrap_or(&JsValue::undefined()).to_length(ctx)?.min(65_536);
    let mut bytes = vec![0; usize::try_from(length).unwrap_or(0)];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|_| JsNativeError::error().with_message("No random source"))?;
    Ok(JsUint8Array::from_iter(bytes, ctx)?.into())
}

/// Runs after every binding the script builds on, events and XHR included.
pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let random = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(random)).build();
    let define = ctx.eval(Source::from_bytes(include_str!("web.js")))?;
    if let Some(define) = define.as_callable() {
        define.call(&JsValue::undefined(), &[random.into()], ctx)?;
    }
    Ok(())
}
