//! Web platform objects written in script (`web.js`) over the DOM bindings.

use boa_engine::object::builtins::{JsArray, JsUint8Array};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Source};
use std::io::Read;

mod clone;
pub(crate) use clone::PortHooks;

fn random(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let length = args.first().unwrap_or(&JsValue::undefined()).to_length(ctx)?.min(65_536);
    let mut bytes = vec![0; usize::try_from(length).unwrap_or(0)];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|_| JsNativeError::error().with_message("No random source"))?;
    Ok(JsUint8Array::from_iter(bytes, ctx)?.into())
}

fn supports(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut text = args.first().cloned().unwrap_or_default().to_string(ctx)?.to_std_string_lossy();
    if let Some(value) = args.get(1) {
        text = format!("{text}: {}", value.to_string(ctx)?.to_std_string_lossy());
    }
    Ok(donnatella_css::supports_condition(&text).into())
}

fn parse_pi_attributes(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = args.first().unwrap_or(&JsValue::undefined()).to_string(ctx)?;
    let pairs = input.to_std_string().ok()
        .and_then(|text| donnatella_xml::parse_pseudo_attributes(&text).map(|attributes| {
            attributes.into_iter().map(|(name, value)| {
                JsArray::from_iter([JsString::from(name), JsString::from(value)].map(JsValue::from), ctx).into()
            }).collect::<Vec<_>>()
        }))
        .unwrap_or_default();
    Ok(JsArray::from_iter(pairs, ctx).into())
}

/// Runs after every binding the script builds on, events and XHR included.
pub(crate) fn install(host: &std::rc::Rc<crate::host::DomHost>, ctx: &mut Context) -> JsResult<()> {
    crate::trusted_types::install(host, ctx)?;
    crate::history_state::install_clone_intrinsics(ctx)?;
    let random = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(random)).build();
    let supports = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(supports))
        .name(boa_engine::js_string!("supports")).length(1).build();
    let decoder = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(crate::text_decoder::decoder)).build();
    let mutations: JsValue = crate::mutation::source(host, ctx)?.into();
    let define = ctx.eval(Source::from_bytes(include_str!("web.js")))?;
    if let Some(define) = define.as_callable() {
        let pi_attributes = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(parse_pi_attributes)).build();
        let copy_platform = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(clone::copy_platform)).build();
        let stage_transfer = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(clone::stage)).build();
        let commit_transfers = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(clone::commit)).build();
        let port_hooks = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(clone::port_hooks)).build();
        define.call(
            &JsValue::undefined(),
            &[
                random.into(), supports.into(), mutations.clone(), decoder.into(), pi_attributes.into(),
                copy_platform.into(), stage_transfer.into(), commit_transfers.into(), port_hooks.into(),
            ],
            ctx,
        )?;
    }
    let attributes = ctx.eval(Source::from_bytes(include_str!("attributes.js")))?;
    if let Some(attributes) = attributes.as_callable() {
        let raw = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(crate::bindings::raw_attributes)).build();
        let remove = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(crate::bindings::remove_attribute_ns)).build();
        attributes.call(&JsValue::undefined(), &[raw.into(), remove.into()], ctx)?;
    }
    ctx.eval(Source::from_bytes(include_str!("window.js")))?;
    if let Some(window) = crate::WindowProxy::in_realm(ctx.realm()) {
        window.install_messaging(host, ctx)?;
    }
    let ranges = ctx.eval(Source::from_bytes(include_str!("range.js")))?;
    if let Some(ranges) = ranges.as_callable() {
        let sources = crate::mutation::range_sources(host, ctx);
        if let Some(hook) = ranges.call(&JsValue::undefined(), &sources, ctx)?.as_object() {
            ctx.realm().host_defined_mut().insert(crate::bindings::DataReplacedHook(hook));
        }
    }
    crate::array_buffer::install(ctx)?;
    ctx.eval(Source::from_bytes(include_str!("streams.js")))?;
    let insertion = ctx.eval(Source::from_bytes(include_str!("html_insertion.js")))?;
    if let Some(insertion) = insertion.as_callable() {
        let host = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(crate::bindings::template_host)).build();
        let sanitize = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(crate::bindings::sanitizer::sanitize)).build();
        insertion.call(&JsValue::undefined(), &[host.into(), sanitize.into()], ctx)?;
    }
    let registry = ctx.eval(Source::from_bytes(include_str!("custom_elements.js")))?;
    if let Some(registry) = registry.as_callable() {
        registry.call(&JsValue::undefined(), &[mutations], ctx)?;
    }
    // last: the scripts above give the document a member only when it has
    // none by that name, and the document inherits from `Node.prototype`
    crate::bindings::install_prototype_members(ctx)?;
    Ok(())
}
