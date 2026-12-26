use boa_engine::symbol::JsSymbol;

use super::{
    Attribute, Context, Document, ElementData, Finalize, FunctionObjectBuilder, JsData,
    JsNativeError, JsObject, JsResult2, JsString, JsValue, Namespace, NativeFunction, NodeId,
    PropertyDescriptor, Trace, js_string, reflect_url,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Interface {
    Base,
    Time,
    Data,
    Mod,
    Quote,
}

impl Interface {
    pub(super) fn for_element(doc: &Document, node: NodeId) -> Option<Self> {
        if doc.element_namespace(node) != Some(&Namespace::Html) {
            return None;
        }
        match doc.element_name(node)? {
            "base" => Some(Self::Base),
            "time" => Some(Self::Time),
            "data" => Some(Self::Data),
            "ins" | "del" => Some(Self::Mod),
            "blockquote" | "q" => Some(Self::Quote),
            _ => None,
        }
    }

    pub(super) fn prototype(self, ctx: &Context) -> Option<JsObject> {
        ctx.get_data::<Prototypes>()
            .map(|prototypes| prototypes.0[self as usize].clone())
    }
}

#[derive(Trace, Finalize, JsData)]
struct Prototypes([JsObject; 5]);

pub(super) fn install(ctx: &mut Context) -> JsResult2<()> {
    let prototypes = std::array::from_fn(|_| JsObject::with_object_proto(ctx.intrinsics()));
    let date_time = ("dateTime", "datetime", false);
    let cite = ("cite", "cite", true);
    for (interface, name, attributes) in [
        (
            Interface::Base,
            "HTMLBaseElement",
            &[("href", "href", true), ("target", "target", false)][..],
        ),
        (Interface::Time, "HTMLTimeElement", &[date_time][..]),
        (
            Interface::Data,
            "HTMLDataElement",
            &[("value", "value", false)][..],
        ),
        (Interface::Mod, "HTMLModElement", &[cite, date_time][..]),
        (Interface::Quote, "HTMLQuoteElement", &[cite][..]),
    ] {
        let prototype = &prototypes[interface as usize];
        let name = js_string!(name);
        let constructor = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_fn_ptr(|_, _, _| {
                Err(JsNativeError::typ()
                    .with_message("Illegal constructor")
                    .into())
            }),
        )
        .name(name.clone())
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
                .value(name.clone())
                .configurable(true)
                .build(),
            ctx,
        )?;
        for &(property, attribute, url) in attributes {
            let getter = NativeFunction::from_copy_closure(move |this, _, _| {
                let (host, node) = receiver(this, interface)?;
                let doc = host.doc.borrow();
                if url {
                    reflect_url(&doc, node, attribute)
                } else {
                    Ok(JsString::from(doc.get_attribute(node, attribute).unwrap_or("")).into())
                }
            });
            let setter = NativeFunction::from_copy_closure(move |this, args, ctx| {
                let (host, node) = receiver(this, interface)?;
                let value = args
                    .first()
                    .unwrap_or(&JsValue::undefined())
                    .to_string(ctx)?;
                let value = if url {
                    value.to_std_string_lossy()
                } else {
                    value.to_std_string_escaped()
                };
                host.doc.borrow_mut().set_attribute(node, attribute, &value);
                host.mark_dirty();
                Ok(JsValue::undefined())
            });
            let getter = FunctionObjectBuilder::new(ctx.realm(), getter)
                .name(js_string!(format!("get {property}")))
                .build();
            let setter = FunctionObjectBuilder::new(ctx.realm(), setter)
                .name(js_string!(format!("set {property}")))
                .length(1)
                .build();
            prototype.define_property_or_throw(
                js_string!(property),
                PropertyDescriptor::builder()
                    .get(getter)
                    .set(setter)
                    .enumerable(true)
                    .configurable(true)
                    .build(),
                ctx,
            )?;
        }
        ctx.register_global_property(
            name,
            constructor,
            Attribute::WRITABLE | Attribute::CONFIGURABLE,
        )?;
    }
    ctx.insert_data(Prototypes(prototypes));
    Ok(())
}

fn receiver(
    this: &JsValue,
    interface: Interface,
) -> JsResult2<(std::rc::Rc<crate::DomHost>, NodeId)> {
    if let Some(object) = this.as_object() {
        if let Some(data) = object.downcast_ref::<ElementData>() {
            if Interface::for_element(&data.host.doc.borrow(), data.node) == Some(interface) {
                return Ok((data.host.clone(), data.node));
            }
        }
    }
    Err(JsNativeError::typ()
        .with_message("Invalid HTML element receiver")
        .into())
}
