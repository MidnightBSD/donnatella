//! HTMLTextAreaElement value and dimension properties.

use super::metadata::{Interface, receiver};
use super::{
    Context, FunctionObjectBuilder, JsObject, JsResult2, JsString, JsValue, NativeFunction,
    PropertyDescriptor, js_string,
};

#[derive(Clone, Copy)]
enum Property {
    Value,
    DefaultValue,
    Type,
    TextLength,
    LengthLimit(&'static str),
    Dimension(&'static str, u32),
}

pub(super) fn install(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    for (name, property) in [
        ("value", Property::Value),
        ("defaultValue", Property::DefaultValue),
        ("type", Property::Type),
        ("textLength", Property::TextLength),
        ("maxLength", Property::LengthLimit("maxlength")),
        ("minLength", Property::LengthLimit("minlength")),
        ("rows", Property::Dimension("rows", 2)),
        ("cols", Property::Dimension("cols", 20)),
    ] {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = receiver(this, Interface::Textarea, ctx)?;
            let doc = host.doc.borrow();
            Ok(match property {
                Property::Value => JsString::from(doc.textarea_value(node)).into(),
                Property::DefaultValue => JsString::from(doc.textarea_default_value(node)).into(),
                Property::Type => js_string!("textarea").into(),
                Property::TextLength => {
                    (doc.textarea_value(node).encode_utf16().count() as u32).into()
                }
                Property::LengthLimit(attribute) => doc.get_attribute(node, attribute)
                    .and_then(donnatella_dom::parse_html_integer)
                    .filter(|limit| *limit >= 0).unwrap_or(-1).into(),
                Property::Dimension(attribute, default) => {
                    doc.textarea_dimension(node, attribute, default).into()
                }
            })
        });
        let getter = FunctionObjectBuilder::new(ctx.realm(), get)
            .name(js_string!(format!("get {name}")))
            .build();
        let mut descriptor = PropertyDescriptor::builder()
            .get(getter)
            .enumerable(true)
            .configurable(true);
        if !matches!(property, Property::Type | Property::TextLength) {
            let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
                receiver(this, Interface::Textarea, ctx)?;
                let value = args.first().cloned().unwrap_or_default();
                match property {
                    Property::Value | Property::DefaultValue => {
                        let text = if matches!(property, Property::Value) && value.is_null() {
                            String::new()
                        } else {
                            value.to_string(ctx)?.to_std_string_escaped()
                        };
                        let (host, node) = receiver(this, Interface::Textarea, ctx)?;
                        let mut doc = host.doc.borrow_mut();
                        let previous = doc.text_selection(node);
                        if matches!(property, Property::Value) {
                            doc.set_textarea_value(node, &text);
                        } else {
                            doc.set_text_content(node, &text);
                        }
                        drop(doc);
                        super::text_selection::queue_if_changed(&super::ElCap::new(host, node), previous, false, ctx);
                    }
                    Property::Dimension(attribute, default) => {
                        let value = value.to_u32(ctx)?;
                        if value == 0 {
                            return Err(crate::dom_exception::new_error(
                                "IndexSizeError",
                                "Textarea dimensions must be positive",
                                ctx,
                            ));
                        }
                        let value = if value > i32::MAX as u32 {
                            default
                        } else {
                            value
                        };
                        let (host, node) = receiver(this, Interface::Textarea, ctx)?;
                        host.doc
                            .borrow_mut()
                            .set_attribute(node, attribute, &value.to_string());
                    }
                    Property::LengthLimit(attribute) => {
                        let value = value.to_i32(ctx)?;
                        if value < 0 {
                            return Err(crate::dom_exception::new_error(
                                "IndexSizeError",
                                "Textarea length limits must be non-negative",
                                ctx,
                            ));
                        }
                        let (host, node) = receiver(this, Interface::Textarea, ctx)?;
                        host.doc.borrow_mut().set_attribute(node, attribute, &value.to_string());
                    }
                    _ => unreachable!("read-only textarea property"),
                }
                let (host, _) = receiver(this, Interface::Textarea, ctx)?;
                host.mark_dirty();
                Ok(JsValue::undefined())
            });
            let setter = FunctionObjectBuilder::new(ctx.realm(), set)
                .name(js_string!(format!("set {name}")))
                .length(1)
                .build();
            descriptor = descriptor.set(setter);
        }
        prototype.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
    }
    Ok(())
}
