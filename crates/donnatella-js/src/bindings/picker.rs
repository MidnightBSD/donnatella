//! Script-facing access to native form pickers and user activation.

use super::metadata::{Interface, receiver};
use super::{
    Cap, Context, FunctionObjectBuilder, JsObject, JsResult2, JsValue, NativeFunction,
    PropertyDescriptor, js_string,
};
use std::rc::Rc;

pub(super) fn install(prototype: &JsObject, interface: Interface, ctx: &mut Context) -> JsResult2<()> {
    let method = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let (host, node) = receiver(this, interface, ctx)?;
        let select = interface == Interface::Select;
        let (mutable, exempt, supports_picker) = {
            let doc = host.doc.borrow();
            let kind = doc.get_attribute(node, "type").unwrap_or("").to_ascii_lowercase();
            let readonly_applies = !select && !matches!(kind.as_str(),
                "button" | "checkbox" | "color" | "file" | "hidden" | "image" | "radio" | "range" | "reset" | "submit");
            let mutable = !doc.form_control_disabled(node)
                && !(readonly_applies && doc.has_attribute(node, "readonly"));
            let exempt = !select && matches!(kind.as_str(), "file" | "color");
            let supported = select || matches!(kind.as_str(), "file" | "color") || doc.temporal_input_kind(node).is_some()
                || doc.has_attribute(node, "list");
            (mutable, exempt, supported && doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE))
        };
        let error = if !mutable {
            Some(("InvalidStateError", "The form control is not mutable"))
        } else if !host.picker_same_origin.get() && !exempt {
            Some(("SecurityError", "The picker requires a same-origin frame"))
        } else if !host.has_transient_activation() {
            Some(("NotAllowedError", "The picker requires user activation"))
        } else if select && !host.element_boxes().contains_key(&node) {
            Some(("NotSupportedError", "The select is not being rendered"))
        } else {
            None
        };
        if let Some((name, message)) = error {
            return Err(crate::dom_exception::new_error(name, message, ctx));
        }
        host.activation_time.set(None);
        if select && crate::select_picker::show(&host, node, ctx)? {
            return Ok(JsValue::undefined());
        }
        if supports_picker && !(select && host.element_box(node).is_some_and(|element| element.base_select_listbox)) {
            host.picker_request.set(Some(node));
        }
        Ok(JsValue::undefined())
    });
    let method = FunctionObjectBuilder::new(ctx.realm(), method)
        .name(js_string!("showPicker"))
        .build();
    prototype.define_property_or_throw(
        js_string!("showPicker"),
        PropertyDescriptor::builder().value(method).writable(true).enumerable(true).configurable(true).build(),
        ctx,
    )?;
    Ok(())
}

pub(super) fn install_user_activation(
    navigator: &JsObject,
    host: &Rc<crate::DomHost>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let object = JsObject::with_null_proto();
    for (name, active) in [("isActive", true), ("hasBeenActive", false)] {
        let get = NativeFunction::from_copy_closure_with_captures(
            move |_, _, cap: &Cap, _| Ok(if active {
                cap.host.has_transient_activation()
            } else {
                cap.host.sticky_activation.get()
            }.into()),
            Cap { host: host.clone(), template_depth: 0, document_node: donnatella_dom::DOCUMENT_NODE },
        );
        let get = FunctionObjectBuilder::new(ctx.realm(), get)
            .name(js_string!(format!("get {name}"))).build();
        object.define_property_or_throw(
            js_string!(name), PropertyDescriptor::builder().get(get).enumerable(true).build(), ctx,
        )?;
    }
    navigator.define_property_or_throw(
        js_string!("userActivation"), PropertyDescriptor::builder().value(object).enumerable(true).configurable(true).build(), ctx,
    )?;
    Ok(())
}
