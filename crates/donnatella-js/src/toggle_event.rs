//! ToggleEvent objects for script-created and browser-created events.
use crate::host::DomHost;
use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsString, JsValue};
use donnatella_dom::NodeId;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct ToggleEvent {
    ty: String,
    old: String,
    new: String,
    source: JsValue,
    target: GcRefCell<JsValue>,
    current_target: GcRefCell<JsValue>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    #[unsafe_ignore_trace]
    trusted: Cell<bool>,
    #[unsafe_ignore_trace]
    phase: Cell<u8>,
    #[unsafe_ignore_trace]
    canceled: Cell<bool>,
}

impl ToggleEvent {
    fn trusted(ty: &str, old: bool, new: bool, cancelable: bool, source: JsValue) -> Self {
        Self {
            ty: ty.into(),
            old: state(old).into(),
            new: state(new).into(),
            source,
            target: GcRefCell::new(JsValue::null()),
            current_target: GcRefCell::new(JsValue::null()),
            bubbles: false,
            cancelable,
            composed: false,
            trusted: Cell::new(true),
            phase: Cell::new(0),
            canceled: Cell::new(false),
        }
    }
    pub(crate) fn mark_untrusted(&self) {
        self.trusted.set(false);
    }
    pub(crate) fn set_target(&self, target: JsValue) {
        *self.target.borrow_mut() = target;
    }

    pub(crate) fn set_invocation(&self, current_target: JsValue, phase: u8) {
        *self.current_target.borrow_mut() = current_target;
        self.phase.set(phase);
    }

    pub(crate) fn cancel(&self) {
        if self.cancelable {
            self.canceled.set(true);
        }
    }

}

pub(crate) fn fire(
    host: &Rc<DomHost>,
    node: NodeId,
    ty: &str,
    (old, new, cancelable): (bool, bool, bool),
    source: Option<&crate::bindings::ElCap>,
    ctx: &mut Context,
) -> JsResult<bool> {
    let source = source.map(|cap| {
        let cap = cap.current();
        crate::bindings::element_obj(&cap.host, cap.node, ctx).map(Into::into)
    }).transpose()?.unwrap_or_else(JsValue::null);
    let event = ToggleEvent::from_data(ToggleEvent::trusted(ty, old, new, cancelable, source), ctx)?;
    crate::events::dispatch_object(ctx, host, node, &event)
}
fn state(open: bool) -> &'static str {
    if open {
        "open"
    } else {
        "closed"
    }
}

impl Class for ToggleEvent {
    const NAME: &'static str = "ToggleEvent";
    const LENGTH: usize = 1;
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        for (name, getter) in [
            (
                "oldState",
                get_old as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
            ),
            ("newState", get_new),
            ("source", get_source),
            ("target", get_target),
            ("currentTarget", get_current_target),
            ("eventPhase", get_phase),
            ("defaultPrevented", get_canceled),
        ] {
            let getter = FunctionObjectBuilder::new(
                class.context().realm(),
                NativeFunction::from_fn_ptr(getter),
            )
            .build();
            class.accessor(
                js_string!(name),
                Some(getter),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            );
        }
        class
            .method(
                js_string!("preventDefault"),
                0,
                NativeFunction::from_fn_ptr(prevent_default),
            )
            .method(
                js_string!("stopPropagation"),
                0,
                NativeFunction::from_fn_ptr(crate::events::stop_propagation),
            )
            .property(
                JsSymbol::to_string_tag(),
                js_string!("ToggleEvent"),
                Attribute::CONFIGURABLE,
            );
        Ok(())
    }
    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let ty = args
            .first()
            .ok_or_else(|| JsNativeError::typ().with_message("ToggleEvent requires a type"))?
            .to_string(ctx)?
            .to_std_string_escaped();
        let options = match args.get(1) {
            None => None,
            Some(value) if value.is_null_or_undefined() => None,
            Some(value) => Some(value.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("ToggleEvent options must be an object")
            })?),
        };
        let get = |name: &str, ctx: &mut Context| -> JsResult<JsValue> {
            match &options {
                Some(object) => object.get(js_string!(name), ctx),
                None => Ok(JsValue::undefined()),
            }
        };
        let text = |value: JsValue, ctx: &mut Context| -> JsResult<String> {
            if value.is_undefined() {
                Ok(String::new())
            } else {
                Ok(value.to_string(ctx)?.to_std_string_escaped())
            }
        };
        let bubbles = get("bubbles", ctx)?.to_boolean();
        let cancelable = get("cancelable", ctx)?.to_boolean();
        let composed = get("composed", ctx)?.to_boolean();
        let new = text(get("newState", ctx)?, ctx)?;
        let old = text(get("oldState", ctx)?, ctx)?;
        let source = get("source", ctx)?;
        let source = if source.is_null_or_undefined() {
            JsValue::null()
        } else {
            let valid = crate::bindings::element_cap(&source, ctx).is_some_and(|element| {
                let doc = element.host.doc.borrow();
                doc.is_element(element.node) && !doc.is_document_fragment(element.node)
            });
            if !valid {
                return Err(JsNativeError::typ()
                    .with_message("ToggleEvent source must be an Element or null")
                    .into());
            }
            source
        };
        Ok(Self {
            ty,
            old,
            new,
            source,
            target: GcRefCell::new(JsValue::null()),
            current_target: GcRefCell::new(JsValue::null()),
            bubbles,
            cancelable,
            composed,
            trusted: Cell::new(false),
            phase: Cell::new(0),
            canceled: Cell::new(false),
        })
    }
    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        let data = instance.borrow().data().clone();
        let object = instance.clone().upcast();
        for (key, value) in [
            ("type", JsValue::from(JsString::from(data.ty.clone()))),
            ("bubbles", data.bubbles.into()),
            ("cancelable", data.cancelable.into()),
            ("composed", data.composed.into()),
        ] {
            object.define_property_or_throw(
                js_string!(key),
                PropertyDescriptor::builder()
                    .value(value)
                    .writable(false)
                    .enumerable(true)
                    .configurable(false),
                ctx,
            )?;
        }
        object.create_data_property_or_throw(js_string!("cancelBubble"), false, ctx)?;
        let getter =
            FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(is_trusted))
                .build();
        object.define_property_or_throw(
            js_string!("isTrusted"),
            PropertyDescriptor::builder()
                .get(getter)
                .enumerable(true)
                .configurable(false),
            ctx,
        )?;
        Ok(())
    }
}

fn get_old(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    Ok(JsString::from(event.old.clone()).into())
}
fn get_new(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    Ok(JsString::from(event.new.clone()).into())
}
fn get_source(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let source = event.source.clone();
    let current_target = event.current_target.borrow().clone();
    drop(event);
    crate::events::retarget_event_value(source, &current_target, ctx)
}

fn get_target(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let value = event.target.borrow().clone();
    Ok(value)
}
fn get_current_target(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let value = event.current_target.borrow().clone();
    Ok(value)
}
fn get_phase(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    Ok(event.phase.get().into())
}
fn get_canceled(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    Ok(event.canceled.get().into())
}

fn is_trusted(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    Ok(event.trusted.get().into())
}

fn prevent_default(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    let event = object
        .downcast_ref::<ToggleEvent>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid ToggleEvent"))?;
    event.cancel();
    Ok(JsValue::undefined())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<ToggleEvent>()?;
    let event = ctx.global_object().get(js_string!("Event"), ctx)?;
    let event_ctor = event
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Event constructor missing"))?;
    let mut event_proto = event_ctor.get(js_string!("prototype"), ctx)?.as_object();
    if event_proto.is_none() {
        let proto = JsObject::with_null_proto();
        event_ctor.define_property_or_throw(
            js_string!("prototype"),
            PropertyDescriptor::builder()
                .value(proto.clone())
                .writable(false)
                .configurable(false),
            ctx,
        )?;
        event_proto = Some(proto);
    }
    if let Some(proto) = event_proto {
        let class = ctx
            .get_global_class::<ToggleEvent>()
            .expect("registered ToggleEvent");
        class.prototype().set_prototype(Some(proto));
        class.constructor().set_prototype(Some(event_ctor));
    }
    Ok(())
}
