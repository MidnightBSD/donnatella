//! HTMLInputElement numeric values and programmatic stepping.

use super::metadata::{Interface, receiver};
use super::{
    Context, FunctionObjectBuilder, JsNativeError, JsObject, JsResult2, JsValue, NativeFunction,
    PropertyDescriptor, js_string,
};

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    for (name, down) in [("stepUp", false), ("stepDown", true)] {
        let method = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let (host, node) = receiver(this, Interface::Input)?;
            let count = match args.first() {
                Some(arg) if !arg.is_undefined() => arg.to_i32(ctx)?,
                _ => 1,
            };
            let changed = host.doc.borrow_mut().step_numeric_input(node, down, count);
            match changed {
                Some(true) => host.mark_dirty(),
                Some(false) => {}
                None => {
                    return Err(crate::dom_exception::new_error(
                        "InvalidStateError",
                        "This input does not support stepping",
                        ctx,
                    ));
                }
            }
            Ok(JsValue::undefined())
        });
        let method = FunctionObjectBuilder::new(ctx.realm(), method)
            .name(js_string!(name))
            .build();
        prototype.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .value(method)
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }

    let get = NativeFunction::from_fn_ptr(|this, _, _| {
        let (host, node) = receiver(this, Interface::Input)?;
        let value = host.doc.borrow().numeric_input_as_number(node);
        Ok(value.unwrap_or(f64::NAN).into())
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let (host, node) = receiver(this, Interface::Input)?;
        let number = args.first().cloned().unwrap_or_default().to_number(ctx)?;
        if number.is_infinite() {
            return Err(JsNativeError::typ()
                .with_message("valueAsNumber cannot be infinite")
                .into());
        }
        if !host
            .doc
            .borrow_mut()
            .set_numeric_input_as_number(node, number)
        {
            return Err(crate::dom_exception::new_error(
                "InvalidStateError",
                "This input has no numeric value",
                ctx,
            ));
        }
        host.mark_dirty();
        Ok(JsValue::undefined())
    });
    let getter = FunctionObjectBuilder::new(ctx.realm(), get)
        .name(js_string!("get valueAsNumber"))
        .build();
    let setter = FunctionObjectBuilder::new(ctx.realm(), set)
        .name(js_string!("set valueAsNumber"))
        .length(1)
        .build();
    prototype.define_property_or_throw(
        js_string!("valueAsNumber"),
        PropertyDescriptor::builder()
            .get(getter)
            .set(setter)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    Ok(())
}
