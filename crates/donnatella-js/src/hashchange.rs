//! Window events for committed same-document fragment changes.

use std::cell::Cell;
use std::rc::Rc;

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{
    Context, JsData, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string,
};

use donnatella_dom::NodeId;

use crate::host::DomHost;

/// The window's slot in the shared listener registry. Other window event
/// bindings keep their existing document-level routing.
pub(crate) const WINDOW_TARGET: NodeId = NodeId::MAX;

#[derive(Clone, Trace, Finalize, JsData)]
struct HashChangeEvent {
    kind: JsString,
    old_url: JsString,
    new_url: JsString,
    target: JsValue,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    trusted: bool,
    #[unsafe_ignore_trace]
    dispatching: Cell<bool>,
    #[unsafe_ignore_trace]
    canceled: Cell<bool>,
}

impl Class for HashChangeEvent {
    const NAME: &'static str = "HashChangeEvent";
    const LENGTH: usize = 1;

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        type Getter = fn(&HashChangeEvent) -> JsValue;
        let properties: [(&str, Getter); 7] = [
            ("oldURL", |data| data.old_url.clone().into()),
            ("newURL", |data| data.new_url.clone().into()),
            ("target", |data| data.target.clone()),
            ("currentTarget", |data| {
                if data.dispatching.get() {
                    data.target.clone()
                } else {
                    JsValue::null()
                }
            }),
            ("eventPhase", |data| {
                if data.dispatching.get() {
                    2.into()
                } else {
                    0.into()
                }
            }),
            ("defaultPrevented", |data| data.canceled.get().into()),
            ("isTrusted", |data| data.trusted.into()),
        ];
        for (name, get) in properties {
            let getter = NativeFunction::from_copy_closure(move |this, _, _| {
                let object = this.as_object().ok_or_else(invalid_receiver)?;
                let event = object.downcast_ref::<Self>().ok_or_else(invalid_receiver)?;
                Ok(get(&event))
            });
            let getter = FunctionObjectBuilder::new(class.context().realm(), getter).build();
            class.accessor(
                js_string!(name),
                Some(getter),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            );
        }
        class.method(
            js_string!("preventDefault"),
            0,
            NativeFunction::from_fn_ptr(|this, _, _| {
                let object = this.as_object().ok_or_else(invalid_receiver)?;
                let event = object.downcast_ref::<Self>().ok_or_else(invalid_receiver)?;
                event.canceled.set(event.cancelable);
                Ok(JsValue::undefined())
            }),
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("HashChangeEvent"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let kind = args
            .first()
            .ok_or_else(|| JsNativeError::typ().with_message("HashChangeEvent requires a type"))?
            .to_string(ctx)?;
        let options = args
            .get(1)
            .filter(|value| !value.is_null_or_undefined())
            .map(|value| {
                value.as_object().ok_or_else(|| {
                    JsNativeError::typ().with_message("HashChangeEvent options must be an object")
                })
            })
            .transpose()?;
        let get = |name: &str, ctx: &mut Context| match &options {
            Some(object) => object.get(js_string!(name), ctx),
            None => Ok(JsValue::undefined()),
        };
        let text = |value: JsValue, ctx: &mut Context| {
            if value.is_undefined() {
                Ok(JsString::default())
            } else {
                value.to_string(ctx)
            }
        };
        let old_url = text(get("oldURL", ctx)?, ctx)?;
        let new_url = text(get("newURL", ctx)?, ctx)?;
        Ok(Self {
            kind,
            old_url,
            new_url,
            target: JsValue::null(),
            bubbles: get("bubbles", ctx)?.to_boolean(),
            cancelable: get("cancelable", ctx)?.to_boolean(),
            composed: get("composed", ctx)?.to_boolean(),
            trusted: false,
            dispatching: Cell::new(false),
            canceled: Cell::new(false),
        })
    }

    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        let properties = {
            let data = instance.borrow();
            let event = data.data();
            [
                ("type", JsValue::from(event.kind.clone())),
                ("bubbles", event.bubbles.into()),
                ("cancelable", event.cancelable.into()),
                ("composed", event.composed.into()),
            ]
        };
        for (name, value) in properties {
            instance.clone().upcast().define_property_or_throw(
                js_string!(name),
                PropertyDescriptor::builder().value(value).enumerable(true),
                ctx,
            )?;
        }
        Ok(())
    }
}

fn invalid_receiver() -> JsNativeError {
    JsNativeError::typ().with_message("Invalid HashChangeEvent receiver")
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<HashChangeEvent>()?;
    let event = ctx
        .global_object()
        .get(js_string!("Event"), ctx)?
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Event constructor missing"))?;
    let prototype = event.get(js_string!("prototype"), ctx)?.as_object();
    let class = ctx
        .get_global_class::<HashChangeEvent>()
        .expect("registered HashChangeEvent");
    class.prototype().set_prototype(prototype);
    class.constructor().set_prototype(Some(event));
    Ok(())
}

pub(crate) fn dispatch(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    old_url: &str,
    new_url: &str,
) -> JsResult<()> {
    let window: JsValue = crate::window_proxy::global_this(ctx).into();
    let event = HashChangeEvent::from_data(
        HashChangeEvent {
            kind: js_string!("hashchange"),
            old_url: old_url.into(),
            new_url: new_url.into(),
            target: window.clone(),
            bubbles: false,
            cancelable: false,
            composed: false,
            trusted: true,
            dispatching: Cell::new(true),
            canceled: Cell::new(false),
        },
        ctx,
    )?;
    dispatch_window(ctx, host, &window, &event.clone().into(), "hashchange");
    event
        .downcast_ref::<HashChangeEvent>()
        .expect("HashChangeEvent")
        .dispatching
        .set(false);
    ctx.run_jobs()
}

pub(crate) fn dispatch_window(
    ctx: &mut Context,
    host: &Rc<DomHost>,
    window: &JsValue,
    event: &JsValue,
    kind: &str,
) {
    let mut listeners = host.listeners_for(WINDOW_TARGET, kind);
    listeners.push(host.element_handler(WINDOW_TARGET, kind));
    for listener in listeners {
        if let Some(callback) = listener.as_callable() {
            if let Err(error) = callback.call(window, std::slice::from_ref(event), ctx) {
                host.push_console("error", format!("Uncaught {error}"));
            }
        }
    }
}
