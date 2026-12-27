//! A browsing-context reference that can follow successive document realms.

mod location;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use boa_engine::context::{intrinsics::Intrinsics, HostHooks};
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::object::builtins::{JsArray, JsProxy};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{
    js_string, Context, JsData, JsError, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
};
use donnatella_dom::NodeId;

use crate::{
    bindings::child_document::Container,
    dom_exception,
    origin::{caller_origin, caller_realm},
    DomHost, Origin,
};

const CROSS_ORIGIN_KEYS: &[&str] = &["window", "self", "frames", "closed", "location"];

#[derive(Default)]
pub(crate) struct WindowHooks {
    next_global: RefCell<Option<JsObject>>,
}

impl HostHooks for WindowHooks {
    fn create_global_this(&self, _: &Intrinsics) -> Option<JsObject> {
        self.next_global.borrow_mut().take()
    }
}

impl WindowHooks {
    pub(crate) fn prepare(&self, window: &WindowProxy) {
        *self.next_global.borrow_mut() = Some(window.object.clone());
    }

    pub(crate) fn clear(&self) {
        self.next_global.borrow_mut().take();
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
pub struct WindowProxy {
    target: JsObject<WindowTarget>,
    object: JsObject,
}

#[derive(Trace, Finalize, JsData)]
struct WindowTarget {
    window: GcRefCell<Option<Window>>,
    proxy: GcRefCell<Option<JsObject>>,
    reflect: Reflection,
    owner_origin: Origin,
    #[unsafe_ignore_trace]
    owner: Weak<DomHost>,
    #[unsafe_ignore_trace]
    iframe_connection: Cell<Option<(NodeId, u64)>>,
}

#[derive(Clone, Trace, Finalize)]
struct Window {
    global: JsObject,
    origin: Origin,
    location: Option<location::Location>,
}

impl WindowTarget {
    fn connected(&self) -> bool {
        self.iframe_connection.get().is_none_or(|(node, epoch)| {
            self.owner.upgrade().is_some_and(|owner| {
                owner
                    .doc
                    .try_borrow()
                    .is_ok_and(|doc| Container::IFrame(epoch).is_current(&doc, node))
            })
        })
    }

    fn current_window(&self) -> Option<Window> {
        self.connected()
            .then(|| self.window.borrow().clone())
            .flatten()
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct Reflection {
    get: JsObject,
    set: JsObject,
    has: JsObject,
    descriptor: JsObject,
    define_property: JsObject,
    delete_property: JsObject,
    own_keys: JsObject,
}

impl Reflection {
    // Capture the native operations before any web code can overwrite Reflect.
    pub(crate) fn new(ctx: &mut Context) -> JsResult<Self> {
        let reflect = ctx
            .global_object()
            .get(js_string!("Reflect"), ctx)?
            .as_object()
            .expect("Reflect intrinsic");
        let mut read = |name: &str| -> JsResult<JsObject> {
            Ok(reflect
                .get(js_string!(name), ctx)?
                .as_callable()
                .expect("Reflect function"))
        };
        Ok(Self {
            get: read("get")?,
            set: read("set")?,
            has: read("has")?,
            descriptor: read("getOwnPropertyDescriptor")?,
            define_property: read("defineProperty")?,
            delete_property: read("deleteProperty")?,
            own_keys: read("ownKeys")?,
        })
    }
}

impl WindowProxy {
    pub(crate) fn new(
        reflect: Reflection,
        owner: &Rc<DomHost>,
        owner_origin: Origin,
        ctx: &mut Context,
    ) -> JsResult<Self> {
        // Leave the ECMAScript proxy target empty and extensible. Its native
        // data owns the current Window without publishing it as a property.
        let target = JsObject::from_proto_and_data(
            None,
            WindowTarget {
                window: GcRefCell::new(None),
                proxy: GcRefCell::new(None),
                reflect,
                owner_origin,
                owner: Rc::downgrade(owner),
                iframe_connection: Cell::new(None),
            },
        )
        .downcast::<WindowTarget>()
        .expect("native window target");
        let object: JsObject = JsProxy::builder(target.clone().upcast())
            .get(get)
            .set(set)
            .has(has)
            .get_prototype_of(get_prototype)
            .set_prototype_of(set_prototype)
            .get_own_property_descriptor(descriptor)
            .define_property(define_property)
            .delete_property(delete_property)
            .own_keys(own_keys)
            .prevent_extensions(|_, _, _| Ok(false.into()))
            .build(ctx)?
            .into();
        *target.borrow().data().proxy.borrow_mut() = Some(object.clone());
        Ok(Self { target, object })
    }

    pub(crate) fn object(&self) -> JsObject {
        self.object.clone()
    }

    pub(crate) fn belongs_to(&self, host: &Rc<DomHost>) -> bool {
        let target = self.target.borrow();
        let state = target.data();
        state.owner.as_ptr() == Rc::as_ptr(host) && state.connected()
    }

    pub(crate) fn bind_iframe(&self, node: NodeId, epoch: u64) -> bool {
        let target = self.target.borrow();
        let connection = &target.data().iframe_connection;
        match connection.get() {
            Some(existing) => existing == (node, epoch),
            None => {
                connection.set(Some((node, epoch)));
                true
            }
        }
    }

    pub(crate) fn attach(&self, global: JsObject, origin: Origin) {
        *self.target.borrow().data().window.borrow_mut() = Some(Window {
            global,
            origin,
            location: None,
        });
    }

    pub(crate) fn install_location(&self, host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
        let (owner, origin) = {
            let target = self.target.borrow();
            (
                target.data().owner.clone(),
                target.data().owner_origin.clone(),
            )
        };
        let location = location::Location::new(owner, origin, host, ctx)?;
        if let Some(window) = self.target.borrow().data().window.borrow_mut().as_mut() {
            window.location = Some(location);
        }
        Ok(())
    }

    pub(crate) fn detach(&self, global: &JsObject) {
        let target = self.target.borrow();
        let mut window = target.data().window.borrow_mut();
        if window.as_ref().is_some_and(|entry| &entry.global == global) {
            window.take();
        }
    }
}

pub(crate) fn global_this(ctx: &Context) -> JsObject {
    ctx.realm()
        .host_defined()
        .get::<WindowProxy>()
        .map(WindowProxy::object)
        .unwrap_or_else(|| ctx.global_object())
}

pub(crate) fn install_interface(ctx: &mut Context) -> JsResult<()> {
    let global = ctx.global_object();
    let prototype = JsObject::with_object_proto(ctx.intrinsics());
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, _, _| {
            Err(JsNativeError::typ()
                .with_message("Illegal constructor")
                .into())
        }),
    )
    .name(js_string!("Window"))
    .constructor(true)
    .build();
    constructor.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder()
            .value(prototype.clone())
            .build(),
        ctx,
    )?;
    prototype.define_property_or_throw(
        js_string!("constructor"),
        PropertyDescriptor::builder()
            .value(constructor.clone())
            .writable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    prototype.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!("Window"))
            .configurable(true)
            .build(),
        ctx,
    )?;
    global.set_prototype(Some(prototype));
    ctx.register_global_property(
        js_string!("Window"),
        constructor,
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )?;
    ctx.register_global_property(
        js_string!("closed"),
        false,
        Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
    )?;
    Ok(())
}

fn target(args: &[JsValue]) -> JsObject<WindowTarget> {
    args[0]
        .as_object()
        .expect("window proxy target")
        .downcast::<WindowTarget>()
        .expect("native window proxy target")
}

fn same_origin_window(target: &JsObject<WindowTarget>, ctx: &Context) -> Option<Window> {
    let origin = caller_origin(ctx)?;
    target
        .borrow()
        .data()
        .current_window()
        .filter(|window| origin.same_origin(&window.origin))
}

fn security_error(ctx: &mut Context) -> JsError {
    let realm = caller_realm(ctx);
    let previous = if &realm != ctx.realm() {
        Some(ctx.enter_realm(realm))
    } else {
        None
    };
    let error =
        dom_exception::new_error("SecurityError", "Access to this window is restricted", ctx);
    if let Some(previous) = previous {
        ctx.enter_realm(previous);
    }
    error
}

fn fallback_keys() -> [JsValue; 4] {
    [
        js_string!("then").into(),
        JsSymbol::to_string_tag().into(),
        JsSymbol::has_instance().into(),
        JsSymbol::is_concat_spreadable().into(),
    ]
}

fn cross_origin_value(target: &JsObject<WindowTarget>, key: &JsValue) -> Option<JsValue> {
    let target = target.borrow();
    let state = target.data();
    if fallback_keys().contains(key) {
        return Some(JsValue::undefined());
    }
    match key.as_string()?.to_std_string_escaped().as_str() {
        "window" | "self" | "frames" => state.proxy.borrow().clone().map(Into::into),
        "closed" => Some(state.current_window().is_none().into()),
        "location" => state
            .current_window()
            .and_then(|window| window.location.clone())
            .map(|location| location.object.clone().into()),
        _ => None,
    }
}

fn reflect(
    target: &JsObject<WindowTarget>,
    window: Window,
    select: impl FnOnce(&Reflection) -> &JsObject,
    arguments: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let operation = select(&target.borrow().data().reflect).clone();
    let mut arguments_with_window = Vec::with_capacity(arguments.len() + 1);
    arguments_with_window.push(window.global.clone().into());
    arguments_with_window.extend_from_slice(arguments);
    operation.call(&JsValue::undefined(), &arguments_with_window, ctx)
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    if let Some(window) = same_origin_window(&target, ctx) {
        reflect(&target, window, |reflect| &reflect.get, &args[1..], ctx)
    } else {
        cross_origin_value(&target, &args[1]).ok_or_else(|| security_error(ctx))
    }
}

fn set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    if let Some(window) = same_origin_window(&target, ctx) {
        return reflect(&target, window, |reflect| &reflect.set, &args[1..], ctx);
    }
    if args[1] == JsValue::from(js_string!("location")) {
        let write = target
            .borrow()
            .data()
            .current_window()
            .and_then(|window| window.location.clone())
            .map(|location| location.write.clone());
        if let Some(write) = write {
            write.call(&JsValue::undefined(), &args[2..3], ctx)?;
            return Ok(true.into());
        }
    }
    Err(security_error(ctx))
}

fn has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    if let Some(window) = same_origin_window(&target, ctx) {
        reflect(&target, window, |reflect| &reflect.has, &args[1..], ctx)
    } else {
        cross_origin_value(&target, &args[1])
            .map(|_| true.into())
            .ok_or_else(|| security_error(ctx))
    }
}

fn get_prototype(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(same_origin_window(&target(args), ctx)
        .and_then(|window| window.global.prototype())
        .map_or_else(JsValue::null, Into::into))
}

fn set_prototype(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok((get_prototype(&JsValue::undefined(), args, ctx)? == args[1]).into())
}

fn descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    if let Some(window) = same_origin_window(&target, ctx) {
        let result = reflect(
            &target,
            window,
            |reflect| &reflect.descriptor,
            &args[1..],
            ctx,
        )?;
        if let Some(descriptor) = result.as_object() {
            // Ordinary ECMAScript proxies cannot report a non-configurable
            // property absent from the proxy target. The Window can change
            // on navigation, so keep such descriptors virtual.
            descriptor.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
        }
        return Ok(result);
    }
    let descriptor = JsObject::with_null_proto();
    if args[1] == JsValue::from(js_string!("location")) {
        let location = target
            .borrow()
            .data()
            .current_window()
            .and_then(|window| window.location.clone())
            .ok_or_else(|| security_error(ctx))?;
        descriptor.create_data_property_or_throw(js_string!("get"), location.read.clone(), ctx)?;
        descriptor.create_data_property_or_throw(js_string!("set"), location.write.clone(), ctx)?;
    } else {
        let value = cross_origin_value(&target, &args[1]).ok_or_else(|| security_error(ctx))?;
        descriptor.create_data_property_or_throw(js_string!("value"), value, ctx)?;
    }
    descriptor.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
    Ok(descriptor.into())
}

fn define_property(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    let window = same_origin_window(&target, ctx).ok_or_else(|| security_error(ctx))?;
    let descriptor = args[2].as_object().expect("proxy descriptor");
    if descriptor
        .get(js_string!("configurable"), ctx)?
        .as_boolean()
        == Some(false)
    {
        return Ok(false.into());
    }
    reflect(
        &target,
        window,
        |reflect| &reflect.define_property,
        &args[1..],
        ctx,
    )
}

fn delete_property(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    let window = same_origin_window(&target, ctx).ok_or_else(|| security_error(ctx))?;
    reflect(
        &target,
        window,
        |reflect| &reflect.delete_property,
        &args[1..],
        ctx,
    )
}

fn own_keys(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    if let Some(window) = same_origin_window(&target, ctx) {
        reflect(&target, window, |reflect| &reflect.own_keys, &[], ctx)
    } else {
        let keys = CROSS_ORIGIN_KEYS
            .iter()
            .map(|name| JsValue::from(js_string!(*name)))
            .chain(fallback_keys());
        Ok(JsArray::from_iter(keys, ctx).into())
    }
}
