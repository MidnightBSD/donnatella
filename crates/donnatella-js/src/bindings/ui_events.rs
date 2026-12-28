//! Script-created UI, focus, mouse, and wheel events.

use boa_engine::gc::GcRefCell;
use donnatella_dom::NodeId;
use std::rc::Rc;

use crate::{events, host::DomHost};

use super::{
    Cap, Context, Finalize, FunctionObjectBuilder, JsData, JsNativeError, JsObject, JsResult2,
    JsValue, NativeFunction, PropertyDescriptor, Trace, event_options, initialize_event,
    install_event_constructor, js_string, node_location, required_string,
};

#[derive(Trace, Finalize, JsData)]
pub(crate) struct RelatedEvent {
    pub(crate) related: GcRefCell<JsValue>,
    modifiers: u16,
    pub(crate) mouse: bool,
}

#[derive(Trace, Finalize, JsData)]
struct FocusPrototype(JsObject);

pub(crate) fn fire_focus_event(
    host: &Rc<DomHost>, node: NodeId, related: Option<NodeId>, kind: &str, ctx: &mut Context,
) -> JsResult2<()> {
    let proto = ctx.realm().host_defined().get::<FocusPrototype>().expect("FocusEvent prototype").0.clone();
    let related = related.filter(|&node| host.doc.borrow().is_live_node(node))
        .map(|node| events::target_object(ctx, host, node)).transpose()?.unwrap_or_else(JsValue::null);
    let event = JsObject::from_proto_and_data(proto, RelatedEvent { related: GcRefCell::new(related), modifiers: 0, mouse: false });
    let bubbles = matches!(kind, "focusin" | "focusout");
    initialize_event(&event, ctx, host, kind, (bubbles, false, true), true)?;
    event.define_property_or_throw(js_string!("detail"),
        PropertyDescriptor::builder().value(0).enumerable(true).configurable(true).build(), ctx)?;
    event.define_property_or_throw(js_string!("view"),
        PropertyDescriptor::builder().value(crate::window_proxy::global_this(ctx)).enumerable(true).configurable(true).build(), ctx)?;
    events::dispatch_object(ctx, host, node, &event)?;
    Ok(())
}

const MODIFIERS: [(&str, &str); 14] = [
    ("Alt", "altKey"), ("AltGraph", "modifierAltGraph"), ("CapsLock", "modifierCapsLock"),
    ("Control", "ctrlKey"), ("Fn", "modifierFn"), ("FnLock", "modifierFnLock"),
    ("Hyper", "modifierHyper"), ("Meta", "metaKey"), ("NumLock", "modifierNumLock"),
    ("ScrollLock", "modifierScrollLock"), ("Shift", "shiftKey"), ("Super", "modifierSuper"),
    ("Symbol", "modifierSymbol"), ("SymbolLock", "modifierSymbolLock"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Interface {
    Ui,
    Mouse,
    Focus,
    Wheel,
}

pub(super) fn install(ctx: &mut Context, cap: &Cap, parent: &JsObject) -> JsResult2<()> {
    use boa_engine::builtins::object::OrdinaryObject;

    let ui = JsObject::from_proto_and_data(parent.clone(), OrdinaryObject);
    let mouse = JsObject::from_proto_and_data(ui.clone(), OrdinaryObject);
    let focus = JsObject::from_proto_and_data(ui.clone(), OrdinaryObject);
    let wheel = JsObject::from_proto_and_data(mouse.clone(), OrdinaryObject);
    for (name, interface, proto) in [
        ("UIEvent", Interface::Ui, &ui),
        ("MouseEvent", Interface::Mouse, &mouse),
        ("FocusEvent", Interface::Focus, &focus),
        ("WheelEvent", Interface::Wheel, &wheel),
    ] {
        let constructor = FunctionObjectBuilder::new(ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(
                move |this, args, (cap, proto), ctx| construct(this, args, cap, proto, interface, ctx),
                (cap.clone(), proto.clone()),
            ),
        ).name(js_string!(name)).length(1).constructor(true).build();
        let superclass = proto.prototype().expect("UI event prototype chain");
        constructor.set_prototype(superclass.get(js_string!("constructor"), ctx)?.as_object());
        install_event_constructor(name, proto, &constructor, ctx)?;
        if interface == Interface::Wheel {
            for (name, value) in [("DOM_DELTA_PIXEL", 0), ("DOM_DELTA_LINE", 1), ("DOM_DELTA_PAGE", 2)] {
                let key = js_string!(name);
                let descriptor = PropertyDescriptor::builder().value(value).enumerable(true).build();
                constructor.define_property_or_throw(key.clone(), descriptor.clone(), ctx)?;
                proto.define_property_or_throw(key, descriptor, ctx)?;
            }
        }
    }
    let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |this, _, _| {
            let object = this.as_object().ok_or_else(invalid_receiver)?;
            let data = object.downcast_ref::<RelatedEvent>().ok_or_else(invalid_receiver)?;
            let related = data.related.borrow().clone();
            Ok(related)
        },
    )).name(js_string!("get relatedTarget")).build();
    for proto in [&mouse, &focus] {
        proto.define_property_or_throw(js_string!("relatedTarget"),
            PropertyDescriptor::builder().get(getter.clone()).enumerable(true).configurable(true).build(), ctx)?;
    }
    let modifier = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |this, args, ctx| {
            let object = this.as_object().ok_or_else(invalid_receiver)?;
            let data = object.downcast_ref::<RelatedEvent>().ok_or_else(invalid_receiver)?;
            let key = required_string(args, ctx)?;
            let mask = MODIFIERS.iter().position(|(name, _)| *name == key).map_or(0, |index| 1 << index);
            Ok((data.modifiers & mask != 0).into())
        },
    )).name(js_string!("getModifierState")).length(1).build();
    mouse.define_property_or_throw(js_string!("getModifierState"),
        PropertyDescriptor::builder().value(modifier).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    ctx.realm().host_defined_mut().insert(FocusPrototype(focus));
    Ok(())
}

fn invalid_receiver() -> JsNativeError {
    JsNativeError::typ().with_message("Invalid UI event receiver")
}

fn construct(
    new_target: &JsValue, args: &[JsValue], cap: &Cap, default_proto: &JsObject,
    interface: Interface, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let constructor = new_target.as_object().ok_or_else(|| {
        JsNativeError::typ().with_message("UI events must be constructed with new")
    })?;
    let ty = required_string(args, ctx)?;
    let options = args.get(1);
    let base = event_options(options, ctx)?;
    let options = options.and_then(JsValue::as_object);
    let read = |key: &str, ctx: &mut Context| {
        options.as_ref().map_or(Ok(JsValue::undefined()), |object| object.get(js_string!(key), ctx))
    };
    let detail = read("detail", ctx)?.to_i32(ctx)?;
    let view = read("view", ctx)?;
    let view = if view.is_null_or_undefined() {
        JsValue::null()
    } else if view.as_object().is_some_and(|window| window == crate::window_proxy::global_this(ctx)) {
        view
    } else {
        return Err(JsNativeError::typ().with_message("UIEvent view must be a Window").into());
    };
    let mouse = matches!(interface, Interface::Mouse | Interface::Wheel);
    let mut fields = Vec::new();
    let mut modifiers = 0;
    if mouse {
        for (index, (_, key)) in MODIFIERS.iter().enumerate() {
            let enabled = read(key, ctx)?.to_boolean();
            modifiers |= u16::from(enabled) << index;
            if matches!(*key, "altKey" | "ctrlKey" | "metaKey" | "shiftKey") {
                fields.push((*key, enabled.into()));
            }
        }
        let button = read("button", ctx)?.to_i32(ctx)? as i16;
        let buttons = read("buttons", ctx)?.to_u32(ctx)? as u16;
        fields.extend([("button", button.into()), ("buttons", buttons.into())]);
        for key in ["clientX", "clientY", "screenX", "screenY"] {
            fields.push((key, read(key, ctx)?.to_i32(ctx)?.into()));
        }
    }
    let related = if interface != Interface::Ui {
        let value = read("relatedTarget", ctx)?;
        if value.is_null_or_undefined() {
            JsValue::null()
        } else if node_location(&value, ctx).is_some()
            || value.as_object().is_some_and(|window| window == crate::window_proxy::global_this(ctx))
        {
            value
        } else {
            return Err(JsNativeError::typ().with_message("relatedTarget must be an EventTarget").into());
        }
    } else {
        JsValue::null()
    };
    if interface == Interface::Wheel {
        fields.push(("deltaMode", read("deltaMode", ctx)?.to_u32(ctx)?.into()));
        for key in ["deltaX", "deltaY", "deltaZ"] {
            let value = read(key, ctx)?;
            let number = if value.is_undefined() { 0.0 } else { value.to_number(ctx)? };
            if !number.is_finite() {
                return Err(JsNativeError::typ().with_message("WheelEvent delta must be finite").into());
            }
            fields.push((key, number.into()));
        }
    }
    let proto = constructor.get(js_string!("prototype"), ctx)?.as_object().unwrap_or_else(|| default_proto.clone());
    let event = JsObject::from_proto_and_data(proto, RelatedEvent { related: GcRefCell::new(related), modifiers, mouse: matches!(interface, Interface::Mouse | Interface::Wheel) });
    initialize_event(&event, ctx, &cap.host, &ty, base, false)?;
    for (key, value) in fields.into_iter().chain([("detail", detail.into()), ("view", view)]) {
        event.define_property_or_throw(js_string!(key),
            PropertyDescriptor::builder().value(value).enumerable(true).configurable(true).build(), ctx)?;
    }
    Ok(event.into())
}
