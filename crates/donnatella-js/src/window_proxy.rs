//! A browsing-context reference that can follow successive document realms.

mod location;
mod messaging;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use boa_engine::context::{HostHooks, intrinsics::Intrinsics};
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::{JsArray, JsProxy};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::realm::Realm;
use boa_engine::symbol::JsSymbol;
use boa_engine::{
    Context, JsData, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};
use donnatella_dom::NodeId;

use crate::{
    DomHost, Origin,
    bindings::child_document::{self, Container},
    dom_exception,
    origin::{caller_origin, caller_realm},
};

const CROSS_ORIGIN_KEYS: &[&str] = &[
    "window", "self", "frames", "length", "closed", "location", "parent", "top", "postMessage",
];
const DETACHED_TIMER_KEYS: [&str; 4] = ["setTimeout", "setInterval", "clearTimeout", "clearInterval"];

#[derive(Default)]
pub(crate) struct WindowHooks {
    next_global: RefCell<Option<JsObject>>,
}

impl HostHooks for WindowHooks {
    fn ensure_can_compile_strings(
        &self, realm: Realm, _: &[JsString], _: &JsString, _: bool, _: &mut Context,
    ) -> JsResult<()> {
        let host = realm.host_defined().get::<crate::NavigationHost>().and_then(|host| host.0.upgrade());
        if let Some(host) = host.as_ref() {
            if host.doc.try_borrow().is_ok_and(|doc| doc.policy.requires_trusted_types()) {
                host.doc.borrow().policy.report_violation("require-trusted-types-for", "trusted-types-sink");
                return Err(JsNativeError::typ().with_message("Trusted Types required for string compilation").into());
            }
        }
        if host.is_some_and(|host| !host.doc.try_borrow().is_ok_and(|doc| doc.policy.allows_eval())) {
            return Err(JsNativeError::eval().with_message("Content Security Policy blocks string compilation").into());
        }
        Ok(())
    }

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
    last_origin: GcRefCell<Option<Origin>>,
    local_name: GcRefCell<JsString>,
    proxy: GcRefCell<Option<JsObject>>,
    reflect: Reflection,
    #[unsafe_ignore_trace]
    owner: Option<WindowOwner>,
    #[unsafe_ignore_trace]
    container: Cell<Option<(NodeId, Container)>>,
    cross_origin_getters: GcRefCell<Option<CrossOriginGetters>>,
    detached_timers: GcRefCell<Option<[JsObject; 4]>>,
}

struct WindowOwner {
    host: Weak<DomHost>,
    origin: Origin,
}

#[derive(Trace, Finalize)]
struct CrossOriginGetters {
    parent: JsObject,
    top: JsObject,
    length: JsObject,
}

#[derive(Clone, Trace, Finalize)]
struct Window {
    global: JsObject,
    origin: Origin,
    location: Option<location::Location>,
    #[unsafe_ignore_trace]
    host: Weak<DomHost>,
}

impl WindowTarget {
    fn connected(&self) -> bool {
        let Some(owner) = &self.owner else {
            return true;
        };
        let Some(host) = owner.host.upgrade() else {
            return false;
        };
        if !host.has_browsing_context.get() {
            return false;
        }
        let valid = self.container.get().is_none_or(|(node, container)| {
            host.doc.try_borrow().is_ok_and(|doc| match container {
                Container::Frame(_) | Container::Embed(_) => container.is_current(&doc, node),
                Container::Object(_) => {
                    doc.is_live_node(node)
                        && doc.is_connected(node)
                        && doc.is_html_element(node, "object")
                }
            })
        });
        valid
            && crate::bindings::document_realm(&host)
                .and_then(|realm| WindowProxy::in_realm(&realm))
                .zip(crate::bindings::stored_document_global(&host))
                .is_some_and(|(parent, global)| parent.is_current_global(&global))
    }

    fn parent_proxy(&self) -> Option<WindowProxy> {
        let owner = self.owner.as_ref()?.host.upgrade()?;
        let realm = crate::bindings::document_realm(&owner)?;
        WindowProxy::in_realm(&realm)
    }

    fn ancestor(&self, top: bool) -> JsValue {
        if self.current_window().is_none() {
            return JsValue::null();
        }
        let Some(mut parent) = self.parent_proxy() else {
            return self
                .proxy
                .borrow()
                .as_ref()
                .map_or_else(JsValue::null, |proxy| proxy.clone().into());
        };
        if top {
            loop {
                let next = parent.target.borrow().data().parent_proxy();
                let Some(next) = next else { break };
                parent = next;
            }
        }
        parent.object().into()
    }

    fn current_window(&self) -> Option<Window> {
        self.connected()
            .then(|| self.window.borrow().clone())
            .flatten()
    }

    fn child_window_count(&self) -> usize {
        self.current_window()
            .and_then(|window| window.host.upgrade())
            .map_or(0, |host| child_document::window_count(&host))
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
    pub(crate) fn new_root(reflect: Reflection, ctx: &mut Context) -> JsResult<Self> {
        Self::new(reflect, None, ctx)
    }

    pub(crate) fn new_child(
        reflect: Reflection,
        owner: &Rc<DomHost>,
        owner_origin: Origin,
        ctx: &mut Context,
    ) -> JsResult<Self> {
        Self::new(
            reflect,
            Some(WindowOwner {
                host: Rc::downgrade(owner),
                origin: owner_origin,
            }),
            ctx,
        )
    }

    fn new(reflect: Reflection, owner: Option<WindowOwner>, ctx: &mut Context) -> JsResult<Self> {
        // Leave the ECMAScript proxy target empty and extensible. Its native
        // data owns the current Window without publishing it as a property.
        let target = JsObject::from_proto_and_data(
            None,
            WindowTarget {
                window: GcRefCell::new(None),
                last_origin: GcRefCell::new(None),
                local_name: GcRefCell::new(js_string!()),
                proxy: GcRefCell::new(None),
                reflect,
                owner,
                container: Cell::new(None),
                cross_origin_getters: GcRefCell::new(None),
                detached_timers: GcRefCell::new(None),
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
        let ancestor_getter = |name, top| {
            FunctionObjectBuilder::new(
                ctx.realm(),
                NativeFunction::from_copy_closure_with_captures(
                    |_, _, (target, top): &(JsObject<WindowTarget>, bool), _| {
                        Ok(target.borrow().data().ancestor(*top))
                    },
                    (target.clone(), top),
                ),
            )
            .name(js_string!(name))
            .build()
            .into()
        };
        let length = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(
                |_, _, target: &JsObject<WindowTarget>, _| {
                    Ok((target.borrow().data().child_window_count() as u32).into())
                },
                target.clone(),
            ),
        )
        .name(js_string!("get length"))
        .build();
        let getters = CrossOriginGetters {
            parent: ancestor_getter("get parent", false),
            top: ancestor_getter("get top", true),
            length: length.into(),
        };
        *target.borrow().data().proxy.borrow_mut() = Some(object.clone());
        *target.borrow().data().cross_origin_getters.borrow_mut() = Some(getters);
        Ok(Self { target, object })
    }

    pub(crate) fn object(&self) -> JsObject {
        self.object.clone()
    }

    pub(crate) fn install_messaging(&self, host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
        messaging::install(&self.target, host, ctx)
    }

    pub(crate) fn in_realm(realm: &Realm) -> Option<Self> {
        realm.host_defined().get::<Self>().cloned()
    }

    pub(crate) fn host_for_realm(realm: &Realm) -> Option<Rc<DomHost>> {
        let proxy = Self::in_realm(realm)?;
        let window = proxy.target.borrow().data().current_window()?;
        let host = window.host.upgrade()?;
        // A navigated WindowProxy may now represent another document.
        (crate::bindings::document_realm(&host).as_ref() == Some(realm)).then_some(host)
    }

    pub(crate) fn belongs_to(&self, host: &Rc<DomHost>) -> bool {
        let target = self.target.borrow();
        let state = target.data();
        state
            .owner
            .as_ref()
            .is_some_and(|owner| owner.host.as_ptr() == Rc::as_ptr(host))
            && state.connected()
    }

    pub(crate) fn bind_container(
        &self, node: NodeId, container: Container, initial_name: Option<&str>,
    ) -> bool {
        let target = self.target.borrow();
        let link = &target.data().container;
        match (link.get(), container) {
            (Some((existing, Container::Frame(a))), Container::Frame(b)) => {
                existing == node && a == b
            }
            (Some((existing, Container::Embed(a))), Container::Embed(b)) => {
                existing == node && a == b
            }
            (Some((existing, Container::Object(_))), Container::Object(_)) if existing == node => {
                link.set(Some((node, container)));
                true
            }
            (None, _) => {
                if let Some(name) = initial_name {
                    *target.data().local_name.borrow_mut() = js_string!(name);
                }
                link.set(Some((node, container)));
                true
            }
            _ => false,
        }
    }

    pub(crate) fn is_current_global(&self, global: &JsObject) -> bool {
        self.target
            .borrow()
            .data()
            .current_window()
            .is_some_and(|window| &window.global == global)
    }

    pub(crate) fn ancestor(&self, top: bool) -> JsValue {
        self.target.borrow().data().ancestor(top)
    }

    pub(crate) fn embedding_element(&self, ctx: &Context) -> Option<(Rc<DomHost>, NodeId)> {
        let target = self.target.borrow();
        let target = target.data();
        let owner = target.owner.as_ref()?;
        if !caller_origin(ctx).is_some_and(|origin| origin.same_origin(&owner.origin))
            || target.current_window().is_none()
        {
            return None;
        }
        Some((owner.host.upgrade()?, target.container.get()?.0))
    }

    /// The element that embeds this browsing context, for internal layout queries.
    pub(crate) fn container_element(&self) -> Option<(Rc<DomHost>, NodeId)> {
        let target = self.target.borrow();
        let target = target.data();
        Some((target.owner.as_ref()?.host.upgrade()?, target.container.get()?.0))
    }

    pub(crate) fn current_layout_owner(&self, child: &DomHost) -> Option<(Rc<DomHost>, NodeId)> {
        let target = self.target.borrow();
        let target = target.data();
        if !std::ptr::eq(target.current_window()?.host.as_ptr(), child) {
            return None;
        }
        let owner = target.owner.as_ref()?.host.upgrade()?;
        let (node, container) = target.container.get()?;
        let current = owner.doc.try_borrow().is_ok_and(|doc| container.is_current(&doc, node));
        current.then_some((owner, node))
    }

    pub(crate) fn is_top_level(&self) -> bool {
        self.target.borrow().data().owner.is_none()
    }

    pub(crate) fn owner_host(&self) -> Option<Rc<DomHost>> {
        self.target.borrow().data().owner.as_ref()?.host.upgrade()
    }

    fn name_frame(&self) -> Option<(Rc<DomHost>, NodeId)> {
        let target = self.target.borrow();
        let state = target.data();
        let (node, Container::Frame(_)) = state.container.get()? else {
            return None;
        };
        Some((state.owner.as_ref()?.host.upgrade()?, node))
    }

    pub(crate) fn connected_frame_owner(&self) -> Option<(Rc<DomHost>, NodeId)> {
        self.target.borrow().data().connected().then(|| self.name_frame()).flatten()
    }

    pub(crate) fn name(&self) -> JsString {
        if let Some(name) = self.frame_target_name() {
            return js_string!(name);
        }
        self.target.borrow().data().local_name.borrow().clone()
    }

    pub(crate) fn frame_target_name(&self) -> Option<String> {
        let (owner, node) = self.name_frame()?;
        let name = owner.doc.borrow().frame_target_name(node)?.to_owned();
        Some(name)
    }

    pub(crate) fn set_name(&self, name: JsString) {
        if let Some((owner, node)) = self.name_frame() {
            if owner.doc.borrow_mut().set_frame_target_name(node, name.to_std_string_lossy()) {
                let mut next = Some(owner);
                while let Some(host) = next {
                    host.mark_dirty();
                    next = crate::bindings::document_realm(&host)
                        .and_then(|realm| Self::in_realm(&realm))
                        .and_then(|proxy| proxy.owner_host());
                }
            }
        } else {
            *self.target.borrow().data().local_name.borrow_mut() = name;
        }
    }

    pub(crate) fn has_ancestor(&self, ancestor: &DomHost) -> bool {
        let mut next = self.owner_host();
        while let Some(host) = next {
            if std::ptr::eq(host.as_ref(), ancestor) {
                return true;
            }
            next = crate::bindings::document_realm(&host)
                .and_then(|realm| Self::in_realm(&realm))
                .and_then(|proxy| proxy.owner_host());
        }
        false
    }

    pub(crate) fn attach(&self, global: JsObject, origin: Origin) {
        let target = self.target.borrow();
        let state = target.data();
        *state.last_origin.borrow_mut() = Some(origin.clone());
        *state.window.borrow_mut() = Some(Window {
            global,
            origin,
            location: None,
            host: Weak::new(),
        });
    }

    pub(crate) fn install_location(&self, host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
        let (owner, origin) = {
            let target = self.target.borrow();
            target.data().owner.as_ref().map_or_else(
                || {
                    (
                        Weak::new(),
                        crate::origin::caller_origin(ctx).unwrap_or_else(Origin::opaque),
                    )
                },
                |owner| (owner.host.clone(), owner.origin.clone()),
            )
        };
        let location = location::Location::new(owner, origin, host, ctx)?;
        if let Some(window) = self.target.borrow().data().window.borrow_mut().as_mut() {
            window.location = Some(location);
            window.host = Rc::downgrade(host);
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
    WindowProxy::in_realm(ctx.realm())
        .map(|window| window.object())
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

pub(crate) fn security_error(ctx: &mut Context) -> JsError {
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

fn cross_origin_value(target: &JsObject<WindowTarget>, key: &JsValue, ctx: &mut Context) -> Option<JsValue> {
    if *key == js_string!("postMessage").into() {
        return Some(messaging::cross_origin_method(target, ctx).into());
    }
    let target = target.borrow();
    let state = target.data();
    if fallback_keys().contains(key) {
        return Some(JsValue::undefined());
    }
    match key.as_string()?.to_std_string_escaped().as_str() {
        "window" | "self" | "frames" => state.proxy.borrow().clone().map(Into::into),
        "closed" => Some(state.current_window().is_none().into()),
        "length" => Some((state.child_window_count() as u32).into()),
        "parent" => Some(state.ancestor(false)),
        "top" => Some(state.ancestor(true)),
        "location" => state
            .current_window()
            .and_then(|window| window.location.clone())
            .map(|location| location.object.clone().into()),
        _ => None,
    }
}

fn array_index(key: &JsValue) -> Option<u32> {
    let key = key.as_string()?;
    if key.len() > 10 {
        return None;
    }
    let text = key.to_std_string().ok()?;
    if (text.len() > 1 && text.starts_with('0')) || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&index| index != u32::MAX)
}

fn indexed_window(
    target: &JsObject<WindowTarget>,
    index: u32,
    ctx: &mut Context,
) -> JsResult<Option<JsObject>> {
    let host = target.borrow().data().current_window().and_then(|window| window.host.upgrade());
    match host {
        Some(host) => child_document::window_at(&host, index, ctx),
        None => Ok(None),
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
    if let Some(index) = array_index(&args[1]) {
        if let Some(window) = indexed_window(&target, index, ctx)? {
            return Ok(window.into());
        }
        if let Some(mut window) = same_origin_window(&target, ctx) {
            // An absent index has no own property, but normal lookup can
            // still find it on the Window's prototype chain.
            let Some(prototype) = window.global.prototype() else {
                return Ok(JsValue::undefined());
            };
            window.global = prototype;
            return reflect(&target, window, |reflect| &reflect.get, &args[1..], ctx);
        }
        return Err(security_error(ctx));
    }
    if let Some(window) = same_origin_window(&target, ctx) {
        reflect(&target, window, |reflect| &reflect.get, &args[1..], ctx)
    } else if args[1] == js_string!("name").into() && detached_same_origin(&target, ctx) {
        Ok(js_string!().into())
    } else if let Some(timer) = detached_timer(&target, &args[1], ctx) {
        Ok(timer.into())
    } else {
        cross_origin_value(&target, &args[1], ctx).ok_or_else(|| security_error(ctx))
    }
}

fn detached_same_origin(target: &JsObject<WindowTarget>, ctx: &Context) -> bool {
    let target = target.borrow();
    let state = target.data();
    state.current_window().is_none()
        && caller_origin(ctx).is_some_and(|origin| {
            state.last_origin.borrow().as_ref().is_some_and(|last| origin.same_origin(last))
        })
}

fn detached_timer_index(target: &JsObject<WindowTarget>, key: &JsValue, ctx: &Context) -> Option<usize> {
    let index = DETACHED_TIMER_KEYS.iter().position(|name| *key == js_string!(*name).into())?;
    detached_same_origin(target, ctx).then_some(index)
}

fn detached_timer(target: &JsObject<WindowTarget>, key: &JsValue, ctx: &Context) -> Option<JsObject> {
    let index = detached_timer_index(target, key, ctx)?;
    let state = target.borrow();
    let mut functions = state.data().detached_timers.borrow_mut();
    let functions = functions.get_or_insert_with(|| {
        std::array::from_fn(|index| {
            let function = if index < 2 {
                NativeFunction::from_fn_ptr(crate::bindings::detached_set_timer)
            } else {
                NativeFunction::from_fn_ptr(crate::bindings::detached_clear_timer)
            };
            FunctionObjectBuilder::new(ctx.realm(), function)
                .name(js_string!(DETACHED_TIMER_KEYS[index]))
                .length(usize::from(index < 2))
                .build().into()
        })
    });
    Some(functions[index].clone())
}

fn set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    if let Some(window) = same_origin_window(&target, ctx) {
        if array_index(&args[1]).is_some() {
            return Ok(false.into());
        }
        return reflect(&target, window, |reflect| &reflect.set, &args[1..], ctx);
    }
    if args[1] == js_string!("name").into() && detached_same_origin(&target, ctx) {
        return Ok(true.into());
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
    if let Some(index) = array_index(&args[1]) {
        if (index as usize) < target.borrow().data().child_window_count() {
            return Ok(true.into());
        }
        let Some(mut window) = same_origin_window(&target, ctx) else {
            return Err(security_error(ctx));
        };
        let Some(prototype) = window.global.prototype() else {
            return Ok(false.into());
        };
        window.global = prototype;
        return reflect(&target, window, |reflect| &reflect.has, &args[1..], ctx);
    }
    if let Some(window) = same_origin_window(&target, ctx) {
        reflect(&target, window, |reflect| &reflect.has, &args[1..], ctx)
    } else if detached_timer_index(&target, &args[1], ctx).is_some() {
        Ok(true.into())
    } else {
        cross_origin_value(&target, &args[1], ctx)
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
    if let Some(index) = array_index(&args[1]) {
        if let Some(window) = indexed_window(&target, index, ctx)? {
            let descriptor = JsObject::with_null_proto();
            descriptor.create_data_property_or_throw(js_string!("value"), window, ctx)?;
            descriptor.create_data_property_or_throw(js_string!("writable"), false, ctx)?;
            descriptor.create_data_property_or_throw(js_string!("enumerable"), true, ctx)?;
            descriptor.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
            return Ok(descriptor.into());
        }
        return if same_origin_window(&target, ctx).is_some() {
            Ok(JsValue::undefined())
        } else {
            Err(security_error(ctx))
        };
    }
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
    } else if ["parent", "top", "length"].iter().any(|name| args[1] == js_string!(*name).into()) {
        let getter = {
            let target = target.borrow();
            let getters = target.data().cross_origin_getters.borrow();
            let getters = getters.as_ref().expect("cross-origin getters installed");
            if args[1] == js_string!("parent").into() {
                getters.parent.clone()
            } else if args[1] == js_string!("top").into() {
                getters.top.clone()
            } else {
                getters.length.clone()
            }
        };
        descriptor.create_data_property_or_throw(js_string!("get"), getter, ctx)?;
    } else if let Some(timer) = detached_timer(&target, &args[1], ctx) {
        descriptor.create_data_property_or_throw(js_string!("value"), timer, ctx)?;
        descriptor.create_data_property_or_throw(js_string!("writable"), true, ctx)?;
        descriptor.create_data_property_or_throw(js_string!("enumerable"), true, ctx)?;
    } else {
        let value = cross_origin_value(&target, &args[1], ctx).ok_or_else(|| security_error(ctx))?;
        descriptor.create_data_property_or_throw(js_string!("value"), value, ctx)?;
    }
    descriptor.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
    Ok(descriptor.into())
}

fn define_property(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = target(args);
    let window = same_origin_window(&target, ctx).ok_or_else(|| security_error(ctx))?;
    if array_index(&args[1]).is_some() {
        return Ok(false.into());
    }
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
    if let Some(index) = array_index(&args[1]) {
        return Ok((index as usize >= target.borrow().data().child_window_count()).into());
    }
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
    let mut keys: Vec<JsValue> = (0..target.borrow().data().child_window_count())
        .map(|index| js_string!(index.to_string()).into())
        .collect();
    if let Some(window) = same_origin_window(&target, ctx) {
        let result = reflect(&target, window, |reflect| &reflect.own_keys, &[], ctx)?;
        let ordinary_keys = JsArray::from_object(result.as_object().expect("Reflect.ownKeys array"))?;
        for index in 0..ordinary_keys.length(ctx)? {
            let key = ordinary_keys.at(index as i64, ctx)?;
            if array_index(&key).is_none() {
                keys.push(key);
            }
        }
    } else {
        keys.extend(CROSS_ORIGIN_KEYS.iter().map(|name| JsValue::from(js_string!(*name))));
        if detached_same_origin(&target, ctx) {
            keys.extend(DETACHED_TIMER_KEYS.iter().map(|name| JsValue::from(js_string!(*name))));
        }
        keys.extend(fallback_keys());
    }
    Ok(JsArray::from_iter(keys, ctx).into())
}
