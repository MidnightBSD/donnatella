//! Shared hyperlink properties of HTML anchors and image-map areas.

use super::{
    Context, ElCap, FunctionObjectBuilder, JsObject, JsResult2, JsString, JsValue, NativeFunction,
    PropertyDescriptor, base_uri, define_accessor, js_string, metadata,
};
use metadata::{Interface, receiver};

pub(super) fn install(
    prototype: &JsObject,
    interface: Interface,
    ctx: &mut Context,
) -> JsResult2<()> {
    for property in [
        "href", "origin", "protocol", "username", "password", "host", "hostname", "port",
        "pathname", "search", "hash",
    ] {
        let getter = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = receiver(this, interface, ctx)?;
            get(&ElCap::new(host, node), property, ctx)
        });
        let getter = FunctionObjectBuilder::new(ctx.realm(), getter)
            .name(js_string!(format!("get {property}")))
            .build();
        let setter = (property != "origin").then(|| {
            let setter = NativeFunction::from_copy_closure(move |this, args, ctx| {
                receiver(this, interface, ctx)?;
                let string = args
                    .first()
                    .unwrap_or(&JsValue::undefined())
                    .to_string(ctx)?;
                let value = JsString::from(string.to_std_string_lossy());
                let (host, node) = receiver(this, interface, ctx)?;
                let cap = ElCap::new(host, node);
                if property == "href" {
                    write_href(&cap, &value);
                } else if let Some((href, base)) = href_and_base(&cap) {
                    if let Some(href) =
                        crate::url::hyperlink(&href, &base, property, Some(value), encoding(&cap), ctx)?.as_string()
                    {
                        write_href(&cap, &href);
                    }
                }
                Ok(JsValue::undefined())
            });
            FunctionObjectBuilder::new(ctx.realm(), setter)
                .name(js_string!(format!("set {property}")))
                .length(1)
                .build()
                .into()
        });
        define_accessor(prototype, property, getter.into(), setter, ctx)?;
    }

    let stringify = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let (host, node) = receiver(this, interface, ctx)?;
        get(&ElCap::new(host, node), "href", ctx)
    });
    let stringify = FunctionObjectBuilder::new(ctx.realm(), stringify)
        .name(js_string!("toString"))
        .build();
    prototype.define_property_or_throw(
        js_string!("toString"),
        PropertyDescriptor::builder()
            .value(stringify)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    if interface == Interface::Anchor {
        let get = |_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context| {
            Ok(js_string!(cap.host.doc.borrow().text_content(cap.node)).into())
        };
        let set = |_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context| {
            let text = args
                .first()
                .unwrap_or(&JsValue::undefined())
                .to_string(ctx)?
                .to_std_string_escaped();
            let cap = cap.current();
            cap.host.doc.borrow_mut().set_text_content(cap.node, &text);
            cap.host.mark_dirty();
            Ok(JsValue::undefined())
        };
        metadata::install_accessors(prototype, interface, &[("text", get, Some(set))], ctx)?;
    }
    Ok(())
}

fn encoding(cap: &ElCap) -> &'static str {
    cap.host.doc.borrow().character_encoding
}

fn href_and_base(cap: &ElCap) -> Option<(String, String)> {
    let doc = cap.host.doc.borrow();
    let href = doc.content_attribute(cap.node, "href")?.to_owned();
    Some((href, base_uri(&doc)))
}

fn get(cap: &ElCap, property: &str, ctx: &mut Context) -> JsResult2<JsValue> {
    if super::node_owner_document_depth(&cap.host, cap.node) != 0 {
        let href = cap.host.doc.borrow().content_attribute(cap.node, "href").map(str::to_owned);
        if property == "href" {
            return Ok(js_string!(href.unwrap_or_default()).into());
        }
        return Ok(js_string!(if property == "protocol" { ":" } else { "" }).into());
    }
    if let Some((href, base)) = href_and_base(cap) {
        let value = crate::url::hyperlink(&href, &base, property, None, encoding(cap), ctx)?;
        if !value.is_null() {
            return Ok(value);
        }
        if property == "href" {
            return Ok(js_string!(href).into());
        }
    }
    Ok(js_string!(if property == "protocol" { ":" } else { "" }).into())
}

fn write_href(cap: &ElCap, href: &JsString) {
    let cap = cap.current();
    cap.host.doc.borrow_mut().set_attribute_ns(
        cap.node,
        donnatella_dom::Attribute {
            name: "href".to_owned(),
            value: href.to_std_string_lossy(),
            prefix: None,
            namespace: None,
        },
    );
    cap.host.mark_dirty();
}
