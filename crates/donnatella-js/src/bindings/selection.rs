//! Select and option properties backed by live selectedness.

use super::metadata::{Interface, receiver};
use super::{
    Attribute, Cap, Context, FunctionObjectBuilder, JsObject, JsResult2, JsValue, NativeFunction,
    PropertyDescriptor, js_string, node_to_js,
};

#[derive(Clone, Copy)]
enum Property {
    SelectedIndex,
    Selected,
    Index,
}

pub(super) fn install_option_constructor(cap: &Cap, ctx: &mut Context) -> JsResult2<()> {
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(|_, args, cap: &Cap, ctx| {
            let text = args.first().filter(|arg| !arg.is_undefined())
                .map(|arg| arg.to_string(ctx)).transpose()?;
            let value = args.get(1).filter(|arg| !arg.is_undefined())
                .map(|arg| arg.to_string(ctx)).transpose()?;
            let default_selected = args.get(2).is_some_and(JsValue::to_boolean);
            let selected = args.get(3).is_some_and(JsValue::to_boolean);
            let node = {
                let mut doc = cap.host.doc.borrow_mut();
                let node = doc.create_element("option", donnatella_dom::Namespace::Html);
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    let child = doc.create_text(&text.to_std_string_escaped());
                    doc.append_child(node, child);
                }
                if let Some(value) = value {
                    doc.set_attribute(node, "value", &value.to_std_string_escaped());
                }
                if default_selected {
                    doc.set_attribute(node, "selected", "");
                }
                doc.initialize_option_selectedness(node, selected);
                node
            };
            node_to_js(&cap.host, node, ctx)
        }, cap.clone()),
    ).name(js_string!("Option")).constructor(true).build();
    if let Some(prototype) = Interface::Option.prototype(ctx) {
        constructor.define_property_or_throw(
            js_string!("prototype"), PropertyDescriptor::builder().value(prototype).build(), ctx,
        )?;
    }
    ctx.register_global_property(js_string!("Option"), constructor, Attribute::WRITABLE | Attribute::CONFIGURABLE)?;
    Ok(())
}

pub(super) fn install(prototype: &JsObject, interface: Interface, ctx: &mut Context) -> JsResult2<()> {
    let properties: &[(&str, Property)] = if interface == Interface::Select {
        &[("selectedIndex", Property::SelectedIndex)]
    } else {
        &[("selected", Property::Selected), ("index", Property::Index)]
    };
    for &(name, property) in properties {
        let get = NativeFunction::from_copy_closure(move |this, _, _| {
            let (host, node) = receiver(this, interface)?;
            let doc = host.doc.borrow();
            Ok(match property {
                Property::SelectedIndex => doc.select_index(node).into(),
                Property::Selected => doc.option_selected(node).into(),
                Property::Index => (doc.option_index(node) as f64).into(),
            })
        });
        let getter = FunctionObjectBuilder::new(ctx.realm(), get)
            .name(js_string!(format!("get {name}"))).build();
        let mut descriptor = PropertyDescriptor::builder()
            .get(getter).enumerable(true).configurable(true);
        if !matches!(property, Property::Index) {
            let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
                let (host, node) = receiver(this, interface)?;
                let value = args.first().cloned().unwrap_or_default();
                match property {
                    Property::SelectedIndex => {
                        let index = value.to_i32(ctx)?;
                        host.doc.borrow_mut().set_select_index(node, index);
                    }
                    Property::Selected => host.doc.borrow_mut().set_option_selected(node, value.to_boolean()),
                    Property::Index => unreachable!("option index is readonly"),
                }
                host.mark_dirty();
                Ok(JsValue::undefined())
            });
            let setter = FunctionObjectBuilder::new(ctx.realm(), set)
                .name(js_string!(format!("set {name}"))).length(1).build();
            descriptor = descriptor.set(setter);
        }
        prototype.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
    }
    Ok(())
}
