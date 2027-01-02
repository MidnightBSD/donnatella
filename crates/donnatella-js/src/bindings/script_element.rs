//! HTMLScriptElement accessors that need script-specific behavior.

use super::metadata::{Interface, receiver};
use super::{
    Context, FunctionObjectBuilder, JsNativeError, JsObject, JsResult2, JsValue, NativeFunction,
    PropertyDescriptor, define_accessor, js_string,
};

pub(super) fn install(
    prototype: &JsObject,
    constructor: &JsObject,
    ctx: &mut Context,
) -> JsResult2<()> {
    let supports = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let value = args
                .first()
                .ok_or_else(|| JsNativeError::typ().with_message("Expected a script type"))?
                .to_string(ctx)?;
            let value = value.to_std_string_escaped();
            Ok(matches!(value.as_str(), "classic" | "module" | "importmap").into())
        }),
    )
    .name(js_string!("supports"))
    .length(1)
    .build();
    constructor.define_property_or_throw(
        js_string!("supports"),
        PropertyDescriptor::builder()
            .value(supports)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;

    let get_text = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (host, node) = receiver(this, Interface::Script, ctx)?;
        let text = host.doc.borrow().child_text_content(node);
        Ok(js_string!(text).into())
    });
    let set_text = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let (host, node) = receiver(this, Interface::Script, ctx)?;
        let cap = super::ElCap::new(host.clone(), node);
        let input = args.first().cloned().unwrap_or_else(JsValue::undefined);
        let value = crate::trusted_types::convert(&host, &input, "TrustedScript", "HTMLScriptElement text", ctx)?;
        let current = super::after_conversion(&cap)?;
        let (host, node) = (current.host.clone(), current.node);
        host.doc.borrow_mut().set_text_content(node, &value);
        if host.doc.borrow().policy.requires_trusted_types() {
            host.trusted_script_text.borrow_mut().insert(node, value);
        }
        host.mark_dirty();
        crate::script::changed(&host, node, ctx)?;
        Ok(JsValue::undefined())
    });
    install_accessor(prototype, "text", get_text, set_text, ctx)?;

    let get_async = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (host, node) = receiver(this, Interface::Script, ctx)?;
        let doc = host.doc.borrow();
        Ok((doc.script_force_async(node) || doc.has_attribute(node, "async")).into())
    });
    let set_async = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let (host, node) = receiver(this, Interface::Script, ctx)?;
        let mut doc = host.doc.borrow_mut();
        doc.clear_script_force_async(node);
        if args.first().is_some_and(JsValue::to_boolean) {
            doc.set_attribute(node, "async", "");
        } else {
            doc.remove_attribute(node, "async");
        }
        Ok(JsValue::undefined())
    });
    install_accessor(prototype, "async", get_async, set_async, ctx)?;

    for (attribute, event) in [("onload", "load"), ("onerror", "error")] {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = receiver(this, Interface::Script, ctx)?;
            Ok(host
                .element_handler_override(node, event)
                .unwrap_or_else(|| crate::events::attribute_handler(ctx, &host, node, event)))
        });
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let (host, node) = receiver(this, Interface::Script, ctx)?;
            host.set_element_handler(
                node,
                event,
                args.first().cloned().unwrap_or_else(JsValue::null),
            );
            Ok(JsValue::undefined())
        });
        install_accessor(prototype, attribute, get, set, ctx)?;
    }
    Ok(())
}

fn install_accessor(
    prototype: &JsObject,
    name: &str,
    get: NativeFunction,
    set: NativeFunction,
    ctx: &mut Context,
) -> JsResult2<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), get)
        .name(js_string!(format!("get {name}")))
        .build();
    let set = FunctionObjectBuilder::new(ctx.realm(), set)
        .name(js_string!(format!("set {name}")))
        .length(1)
        .build();
    define_accessor(prototype, name, get.into(), Some(set.into()), ctx)
}
