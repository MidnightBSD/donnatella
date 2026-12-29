//! UI, focus, mouse, pointer, and wheel events.

use boa_engine::gc::GcRefCell;
use donnatella_dom::{DOCUMENT_NODE, NodeId};
use std::rc::{Rc, Weak};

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
    pub(crate) mouse_client: Option<[i32; 2]>,
    native_click: bool,
    #[unsafe_ignore_trace]
    mouse_document: Weak<DomHost>,
}

#[derive(Trace, Finalize, JsData)]
struct FocusPrototype(JsObject);

#[derive(Trace, Finalize, JsData)]
struct MousePrototype(JsObject);

#[derive(Trace, Finalize, JsData)]
struct PointerPrototype(JsObject);

/// Input data copied onto a click and any click it forwards to a labeled control.
#[derive(Clone, Copy, Debug)]
pub struct PointerClick {
    pub pointer_type: &'static str,
    pub pointer_id: i32,
    pub detail: i32,
    pub client: [i32; 2],
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Default for PointerClick {
    fn default() -> Self {
        Self { pointer_type: "", pointer_id: -1, detail: 0, client: [0; 2],
            shift: false, control: false, alt: false, meta: false }
    }
}

impl PointerClick {
    pub fn at(self, [x, y]: [f64; 2]) -> Self {
        Self { client: [x.floor() as i32, y.floor() as i32], ..self }
    }
}

pub(crate) fn fire_click(
    ctx: &mut Context, host: &Rc<DomHost>, node: NodeId, click: PointerClick, trusted: bool,
) -> JsResult2<bool> {
    let proto = ctx.realm().host_defined().get::<PointerPrototype>().expect("PointerEvent prototype").0.clone();
    let flags = [("shiftKey", click.shift), ("ctrlKey", click.control), ("altKey", click.alt), ("metaKey", click.meta)];
    let modifiers = MODIFIERS.iter().enumerate().fold(0, |bits, (i, (_, key))| {
        bits | (u16::from(flags.iter().any(|&(name, enabled)| name == *key && enabled)) << i)
    });
    let event = JsObject::from_proto_and_data(proto, RelatedEvent {
        related: GcRefCell::new(JsValue::null()), modifiers, mouse_client: Some(click.client), native_click: true,
        mouse_document: Rc::downgrade(host),
    });
    initialize_event(&event, ctx, host, "click", (true, true, true), trusted)?;
    let view = crate::window_proxy::global_this(ctx);
    let [x, y] = click.client;
    define_fields(&event, ctx, [
        ("pointerType", js_string!(click.pointer_type).into()), ("pointerId", click.pointer_id.into()),
        ("isPrimary", (click.pointer_id >= 0).into()), ("detail", click.detail.into()),
        ("clientX", x.into()), ("clientY", y.into()),
        ("view", view.into()), ("button", 0.into()), ("buttons", 0.into()),
        ("width", 1.into()), ("height", 1.into()), ("pressure", 0.into()),
        ("tangentialPressure", 0.into()), ("tiltX", 0.into()), ("tiltY", 0.into()), ("twist", 0.into()),
        ("altitudeAngle", std::f64::consts::FRAC_PI_2.into()), ("azimuthAngle", 0.into()),
        ("screenX", 0.into()), ("screenY", 0.into()),
    ].into_iter().chain(flags.map(|(name, value)| (name, value.into()))))?;
    events::dispatch_object(ctx, host, node, &event)
}


/// Mouse position and button state sampled from a native motion event.
#[derive(Clone, Copy, Default)]
pub struct MousePosition {
    pub client: [i32; 2],
    pub buttons: u16,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

pub(crate) fn fire_mouse_event(
    host: &Rc<DomHost>, node: NodeId, related: Option<NodeId>, kind: &str,
    input: MousePosition, detail: i32, ctx: &mut Context,
) -> JsResult2<bool> {
    let proto = ctx.realm().host_defined().get::<MousePrototype>()
        .expect("MouseEvent prototype").0.clone();
    let related = related.filter(|&node| host.doc.borrow().is_live_node(node))
        .map(|node| events::target_object(ctx, host, node))
        .transpose()?.unwrap_or_else(JsValue::null);
    let flags = [
        ("shiftKey", input.shift), ("ctrlKey", input.control),
        ("altKey", input.alt), ("metaKey", input.meta),
    ];
    let modifiers = MODIFIERS.iter().enumerate().fold(0, |bits, (index, (_, key))| {
        bits | (u16::from(flags.iter().any(|&(name, enabled)| name == *key && enabled)) << index)
    });
    let event = JsObject::from_proto_and_data(proto, RelatedEvent {
        related: GcRefCell::new(related), modifiers, mouse_client: Some(input.client), native_click: false,
        mouse_document: Rc::downgrade(host),
    });
    let bubbles = !matches!(kind, "mouseenter" | "mouseleave");
    initialize_event(&event, ctx, host, kind, (bubbles, bubbles, bubbles), true)?;
    let [x, y] = input.client;
    define_fields(&event, ctx, [
        ("clientX", x.into()), ("clientY", y.into()),
        ("screenX", 0.into()), ("screenY", 0.into()),
        ("button", 0.into()), ("buttons", input.buttons.into()),
        ("detail", detail.into()), ("view", crate::window_proxy::global_this(ctx).into()),
    ].into_iter().chain(flags.map(|(name, enabled)| (name, enabled.into()))))?;
    events::dispatch_object(ctx, host, node, &event)
}

pub(crate) fn fire_focus_event(
    host: &Rc<DomHost>, node: NodeId, related: Option<NodeId>, kind: &str, ctx: &mut Context,
) -> JsResult2<()> {
    let proto = ctx.realm().host_defined().get::<FocusPrototype>().expect("FocusEvent prototype").0.clone();
    let related = related.filter(|&node| host.doc.borrow().is_live_node(node))
        .map(|node| events::target_object(ctx, host, node)).transpose()?.unwrap_or_else(JsValue::null);
    let event = JsObject::from_proto_and_data(proto, RelatedEvent { related: GcRefCell::new(related), modifiers: 0, mouse_client: None, native_click: false, mouse_document: Weak::new() });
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
    Pointer,
}

pub(super) fn install(ctx: &mut Context, cap: &Cap, parent: &JsObject) -> JsResult2<()> {
    use boa_engine::builtins::object::OrdinaryObject;

    let ui = JsObject::from_proto_and_data(parent.clone(), OrdinaryObject);
    let mouse = JsObject::from_proto_and_data(ui.clone(), OrdinaryObject);
    let focus = JsObject::from_proto_and_data(ui.clone(), OrdinaryObject);
    let wheel = JsObject::from_proto_and_data(mouse.clone(), OrdinaryObject);
    let pointer = JsObject::from_proto_and_data(mouse.clone(), OrdinaryObject);
    for (name, interface, proto) in [
        ("UIEvent", Interface::Ui, &ui),
        ("MouseEvent", Interface::Mouse, &mouse),
        ("FocusEvent", Interface::Focus, &focus),
        ("WheelEvent", Interface::Wheel, &wheel),
        ("PointerEvent", Interface::Pointer, &pointer),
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
    for (name, axis, space) in [
        ("x", 0, CoordinateSpace::Client), ("y", 1, CoordinateSpace::Client),
        ("pageX", 0, CoordinateSpace::Page), ("pageY", 1, CoordinateSpace::Page),
        ("offsetX", 0, CoordinateSpace::Target), ("offsetY", 1, CoordinateSpace::Target),
    ] {
        let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(
            move |this, _, ctx| mouse_coordinate(this, axis, space, ctx),
        )).name(js_string!(format!("get {name}"))).build();
        mouse.define_property_or_throw(js_string!(name),
            PropertyDescriptor::builder().get(getter).enumerable(true).configurable(true).build(), ctx)?;
    }
    ctx.realm().host_defined_mut().insert(MousePrototype(mouse));
    ctx.realm().host_defined_mut().insert(FocusPrototype(focus));
    ctx.realm().host_defined_mut().insert(PointerPrototype(pointer));
    Ok(())
}

#[derive(Clone, Copy)]
enum CoordinateSpace {
    Client,
    Page,
    Target,
}

fn mouse_coordinate(this: &JsValue, axis: usize, space: CoordinateSpace, ctx: &mut Context) -> JsResult2<JsValue> {
    let event = this.as_object().ok_or_else(invalid_receiver)?;
    let (client, document, native_click) = {
        let data = event.downcast_ref::<RelatedEvent>().ok_or_else(invalid_receiver)?;
        let client = data.mouse_client.ok_or_else(invalid_receiver)?;
        (f64::from(client[axis]), data.mouse_document.upgrade(), data.native_click)
    };
    if matches!(space, CoordinateSpace::Client) {
        return Ok(client.into());
    }
    let page = client + document.as_ref().map_or(0.0, |host| host.scroll_position(DOCUMENT_NODE)[axis]);
    if matches!(space, CoordinateSpace::Target) && events::is_dispatching(ctx, &event) {
        let target = event.get(js_string!("target"), ctx)?;
        if let Some(target) = node_location(&target, ctx) {
            if let Some(rect) = target.host.element_box(target.node) {
                let border_box = [rect.x, rect.y];
                let border = [rect.border[3], rect.border[0]];
                let motion = target.host.marquee_content_offset(target.node);
                let scroll = target.host.scroll_position(DOCUMENT_NODE);
                let offset = client + scroll[axis] - border_box[axis] - border[axis] - motion[axis];
                // Native click coordinates retain their integer CSS pixel behavior.
                return Ok(if native_click { offset.round() } else { offset }.into());
            }
        }
    }
    Ok(page.into())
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
    let mouse = matches!(interface, Interface::Mouse | Interface::Wheel | Interface::Pointer);
    let mut fields = Vec::new();
    let mut modifiers = 0;
    let mut mouse_client = None;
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
        let client_x = read("clientX", ctx)?.to_i32(ctx)?;
        let client_y = read("clientY", ctx)?.to_i32(ctx)?;
        mouse_client = Some([client_x, client_y]);
        fields.extend([("clientX", client_x.into()), ("clientY", client_y.into())]);
        for key in ["screenX", "screenY"] {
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
    if interface == Interface::Pointer {
        let pointer_type = read("pointerType", ctx)?;
        let pointer_type = if pointer_type.is_undefined() { js_string!("") } else { pointer_type.to_string(ctx)? };
        fields.extend([
            ("pointerType", pointer_type.into()),
            ("pointerId", read("pointerId", ctx)?.to_i32(ctx)?.into()),
            ("isPrimary", read("isPrimary", ctx)?.to_boolean().into()),
        ]);
        for (key, default) in [
            ("width", 1.0), ("height", 1.0), ("pressure", 0.0), ("tangentialPressure", 0.0),
            ("altitudeAngle", std::f64::consts::FRAC_PI_2), ("azimuthAngle", 0.0),
        ] {
            let value = read(key, ctx)?;
            let number = if value.is_undefined() { default } else { value.to_number(ctx)? };
            if !number.is_finite() {
                return Err(JsNativeError::typ().with_message("PointerEvent measurements must be finite").into());
            }
            fields.push((key, number.into()));
        }
        for key in ["tiltX", "tiltY", "twist"] {
            fields.push((key, read(key, ctx)?.to_i32(ctx)?.into()));
        }
    }
    let proto = constructor.get(js_string!("prototype"), ctx)?.as_object().unwrap_or_else(|| default_proto.clone());
    let event = JsObject::from_proto_and_data(proto, RelatedEvent { related: GcRefCell::new(related), modifiers, mouse_client, native_click: false,
        mouse_document: Rc::downgrade(&cap.host),
    });
    initialize_event(&event, ctx, &cap.host, &ty, base, false)?;
    define_fields(&event, ctx, fields.into_iter().chain([("detail", detail.into()), ("view", view)]))?;
    Ok(event.into())
}

fn define_fields(
    event: &JsObject, ctx: &mut Context, fields: impl IntoIterator<Item = (&'static str, JsValue)>,
) -> JsResult2<()> {
    for (key, value) in fields {
        event.define_property_or_throw(js_string!(key),
            PropertyDescriptor::builder().value(value).enumerable(true).configurable(true).build(), ctx)?;
    }
    Ok(())
}
