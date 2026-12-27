//! HTMLInputElement numeric values and programmatic stepping.

use boa_engine::object::builtins::JsDate;

use super::metadata::{Interface, receiver};
use super::{
    Context, FunctionObjectBuilder, JsNativeError, JsObject, JsResult2, JsValue, NativeFunction,
    PropertyDescriptor, js_string,
};

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    for (name, down) in [("stepUp", false), ("stepDown", true)] {
        let method = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let (host, node) = receiver(this, Interface::Input, ctx)?;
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

    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (host, node) = receiver(this, Interface::Input, ctx)?;
        let value = host.doc.borrow().numeric_input_as_number(node);
        Ok(value.unwrap_or(f64::NAN).into())
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let (host, node) = receiver(this, Interface::Input, ctx)?;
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
    install_accessor(prototype, "valueAsNumber", get, set, ctx)?;

    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (host, node) = receiver(this, Interface::Input, ctx)?;
        let millis = host.doc.borrow().input_date_millis(node);
        let Some(millis) = millis else {
            return Ok(JsValue::null());
        };
        let date = ctx.intrinsics().constructors().date().constructor();
        Ok(date.construct(&[(millis as f64).into()], None, ctx)?.into())
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let (host, node) = receiver(this, Interface::Input, ctx)?;
        if !host.doc.borrow().has_date_input_value(node) {
            return Err(crate::dom_exception::new_error(
                "InvalidStateError",
                "This input has no Date value",
                ctx,
            ));
        }
        let value = args.first().cloned().unwrap_or_default();
        let millis = if value.is_null() {
            None
        } else {
            let object = value.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("valueAsDate must be a Date or null")
            })?;
            let time = JsDate::from_object(object)?.get_time(ctx)?;
            time.as_number()
                .filter(|millis| millis.is_finite())
                .map(|millis| millis as i64)
        };
        host.doc.borrow_mut().set_input_date_millis(node, millis);
        host.mark_dirty();
        Ok(JsValue::undefined())
    });
    install_accessor(prototype, "valueAsDate", get, set, ctx)
}

fn install_accessor(
    prototype: &JsObject,
    name: &str,
    get: NativeFunction,
    set: NativeFunction,
    ctx: &mut Context,
) -> JsResult2<()> {
    let getter = FunctionObjectBuilder::new(ctx.realm(), get)
        .name(js_string!(format!("get {name}")))
        .build();
    let setter = FunctionObjectBuilder::new(ctx.realm(), set)
        .name(js_string!(format!("set {name}")))
        .length(1)
        .build();
    prototype.define_property_or_throw(
        js_string!(name),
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
