//! The window notification for an accepted session history traversal.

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

use crate::host::DomHost;

#[derive(Clone, Trace, Finalize, JsData)]
struct PopStateEvent {
    state: JsValue,
    target: JsValue,
    #[unsafe_ignore_trace]
    dispatching: Cell<bool>,
    kind: JsString,
    trusted: bool,
    bubbles: bool,
    cancelable: bool,
}

impl Class for PopStateEvent {
    const NAME: &'static str = "PopStateEvent";
    const LENGTH: usize = 1;

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        type Getter = fn(&PopStateEvent) -> JsValue;
        let properties: [(&str, Getter); 6] = [
            ("state", |event| event.state.clone()),
            ("target", |event| event.target.clone()),
            ("currentTarget", |event| {
                if event.dispatching.get() {
                    event.target.clone()
                } else {
                    JsValue::null()
                }
            }),
            ("eventPhase", |event| {
                if event.dispatching.get() {
                    2.into()
                } else {
                    0.into()
                }
            }),
            ("isTrusted", |event| event.trusted.into()),
            ("defaultPrevented", |_| false.into()),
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
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("PopStateEvent"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let kind = args
            .first()
            .ok_or_else(|| JsNativeError::typ().with_message("PopStateEvent requires a type"))?
            .to_string(ctx)?;
        let options = args
            .get(1)
            .filter(|value| !value.is_null_or_undefined())
            .map(|value| {
                value.as_object().ok_or_else(|| {
                    JsNativeError::typ().with_message("PopStateEvent options must be an object")
                })
            })
            .transpose()?;
        let get = |name: &str, ctx: &mut Context| match &options {
            Some(object) => object.get(js_string!(name), ctx),
            None => Ok(JsValue::undefined()),
        };
        let state = get("state", ctx)?;
        Ok(Self {
            kind,
            state: if state.is_undefined() {
                JsValue::null()
            } else {
                state
            },
            target: JsValue::null(),
            dispatching: Cell::new(false),
            trusted: false,
            bubbles: get("bubbles", ctx)?.to_boolean(),
            cancelable: get("cancelable", ctx)?.to_boolean(),
        })
    }

    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        let props = {
            let data = instance.borrow();
            let event = data.data();
            [
                ("type", JsValue::from(event.kind.clone())),
                ("bubbles", event.bubbles.into()),
                ("cancelable", event.cancelable.into()),
            ]
        };
        for (name, value) in props {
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
    JsNativeError::typ().with_message("Invalid PopStateEvent receiver")
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<PopStateEvent>()?;
    let event = ctx
        .global_object()
        .get(js_string!("Event"), ctx)?
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Event constructor missing"))?;
    let prototype = event.get(js_string!("prototype"), ctx)?.as_object();
    let class = ctx
        .get_global_class::<PopStateEvent>()
        .expect("registered PopStateEvent");
    class.prototype().set_prototype(prototype);
    class.constructor().set_prototype(Some(event));
    Ok(())
}

pub(crate) fn dispatch(ctx: &mut Context, host: &Rc<DomHost>) -> JsResult<()> {
    let window: JsValue = crate::window_proxy::global_this(ctx).into();
    let event = PopStateEvent::from_data(
        PopStateEvent {
            kind: js_string!("popstate"),
            state: host.child_history_state.borrow().clone(),
            target: window.clone(),
            bubbles: false,
            cancelable: false,
            trusted: true,
            dispatching: Cell::new(true),
        },
        ctx,
    )?;
    crate::hashchange::dispatch_window(ctx, host, &window, &event.clone().into(), "popstate");
    event
        .downcast_ref::<PopStateEvent>()
        .expect("PopStateEvent")
        .dispatching
        .set(false);
    ctx.run_jobs()
}
