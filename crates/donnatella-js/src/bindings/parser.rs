//! DOMParser and XMLSerializer bindings for detached documents and subtrees.

use boa_engine::builtins::object::OrdinaryObject;
use donnatella_dom::{Document, Namespace, DOCUMENT_NODE};

use super::{
    Attribute, Cap, Context, DocumentData, Finalize, FunctionObjectBuilder, JsData, JsNativeError, JsObject,
    JsResult2, JsValue, NativeFunction, PropertyDescriptor, Trace, document_object,
    install_event_constructor, js_string,
};
use crate::host::DomHost;

#[derive(Trace, Finalize, JsData)]
struct DocumentPrototype(JsObject);

#[derive(Trace, Finalize, JsData)]
struct XmlDocumentPrototype(JsObject);

pub(super) fn document_prototype(ctx: &Context) -> Option<JsObject> {
    ctx.realm().host_defined().get::<DocumentPrototype>().map(|data| data.0.clone())
}

pub(super) fn xml_document_prototype(ctx: &Context) -> Option<JsObject> {
    ctx.realm().host_defined().get::<XmlDocumentPrototype>().map(|data| data.0.clone())
}

#[derive(Trace, Finalize, JsData)]
struct ParserData(Cap);

#[derive(Trace, Finalize, JsData)]
struct SerializerData;

pub(super) fn install(cap: &Cap, document: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let node = ctx.realm().host_defined().get::<super::metadata::DomPrototypes>()
        .expect("Node prototype").node.clone();
    let prototype = JsObject::from_proto_and_data(node, OrdinaryObject);
    let constructor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |new_target, _, ctx| {
            if new_target.is_undefined() {
                return Err(JsNativeError::typ().with_message("Document must be constructed with new").into());
            }
            let mut doc = Document::new();
            doc.is_xml = true;
            doc.scripting_enabled = false;
            doc.url = Some("about:blank".into());
            Ok(document_object(&DomHost::new(doc), ctx)?.into())
        },
    )).name(js_string!("Document")).constructor(true).build();
    install_event_constructor("Document", &prototype, &constructor, ctx)?;
    let applets = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |this, _, ctx| {
            let invalid = || JsNativeError::typ().with_message("Invalid Document receiver");
            let document = this.as_object().ok_or_else(invalid)?;
            let data = document.downcast_ref::<DocumentData>().ok_or_else(invalid)?;
            super::table::document_applets(&document, &data.cap.host, ctx)
        },
    )).name(js_string!("get applets")).build();
    super::define_accessor(&prototype, "applets", applets.into(), None, ctx)?;
    ctx.register_global_property(js_string!("HTMLDocument"), constructor.clone(),
        Attribute::WRITABLE | Attribute::CONFIGURABLE)?;
    let xml_proto = JsObject::from_proto_and_data(prototype.clone(), OrdinaryObject);
    let xml_constructor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |_, _, _| Err(JsNativeError::typ().with_message("Illegal constructor").into()),
    )).name(js_string!("XMLDocument")).constructor(true).build();
    xml_constructor.set_prototype(Some(constructor.into()));
    install_event_constructor("XMLDocument", &xml_proto, &xml_constructor, ctx)?;
    ctx.realm().host_defined_mut().insert(XmlDocumentPrototype(xml_proto));
    document.set_prototype(Some(prototype.clone()));
    ctx.realm().host_defined_mut().insert(DocumentPrototype(prototype));

    let parser_proto = JsObject::with_object_proto(ctx.intrinsics());
    let parser = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure_with_captures(
        |new_target, _, (cap, parser_proto), ctx| {
            let constructor = new_target.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("DOMParser must be constructed with new")
            })?;
            let prototype = constructor.get(js_string!("prototype"), ctx)?.as_object()
                .unwrap_or_else(|| parser_proto.clone());
            Ok(JsObject::from_proto_and_data(prototype, ParserData(cap.clone())).into())
        },
        (cap.clone(), parser_proto.clone()),
    )).name(js_string!("DOMParser")).constructor(true).build();
    install_event_constructor("DOMParser", &parser_proto, &parser, ctx)?;
    let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(parse_from_string))
        .name(js_string!("parseFromString")).length(2).build();
    parser_proto.define_property_or_throw(js_string!("parseFromString"),
        PropertyDescriptor::builder().value(method).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    install_serializer(ctx)
}

fn install_serializer(ctx: &mut Context) -> JsResult2<()> {
    let prototype = JsObject::with_object_proto(ctx.intrinsics());
    let constructor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure_with_captures(
        |new_target, _, prototype, ctx| {
            let constructor = new_target.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message("XMLSerializer must be constructed with new")
            })?;
            let prototype = constructor.get(js_string!("prototype"), ctx)?.as_object()
                .unwrap_or_else(|| prototype.clone());
            Ok(JsObject::from_proto_and_data(prototype, SerializerData).into())
        },
        prototype.clone(),
    )).name(js_string!("XMLSerializer")).constructor(true).build();
    install_event_constructor("XMLSerializer", &prototype, &constructor, ctx)?;
    let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(serialize_to_string))
        .name(js_string!("serializeToString")).length(1).build();
    prototype.define_property_or_throw(js_string!("serializeToString"),
        PropertyDescriptor::builder().value(method).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    Ok(())
}

fn serialize_to_string(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if !this.as_object().is_some_and(|object| object.is::<SerializerData>()) {
        return Err(JsNativeError::typ().with_message("Invalid XMLSerializer receiver").into());
    }
    let root = args.first().and_then(|value| super::node_location(value, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("serializeToString requires a Node"))?;
    let xml = donnatella_xml::serialize(&root.host.doc.borrow(), root.node);
    Ok(boa_engine::JsString::from(xml).into())
}

fn parse_from_string(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let object = this.as_object().ok_or_else(|| JsNativeError::typ().with_message("Invalid DOMParser receiver"))?;
    let host = object.downcast_ref::<ParserData>()
        .map(|data| data.0.host.clone())
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid DOMParser receiver"))?;
    let [source, mime, ..] = args else {
        return Err(JsNativeError::typ().with_message("parseFromString requires markup and a MIME type").into());
    };
    let source = source.to_string(ctx)?.to_std_string_lossy();
    let mime = match mime.to_string(ctx)?.to_std_string_lossy().as_str() {
        "text/html" => "text/html",
        "text/xml" => "text/xml",
        "application/xml" => "application/xml",
        "application/xhtml+xml" => "application/xhtml+xml",
        "image/svg+xml" => "image/svg+xml",
        _ => return Err(JsNativeError::typ().with_message("Unsupported DOMParser MIME type").into()),
    };
    let mut doc = if mime == "text/html" {
        donnatella_html::parse_inert_document(&source)
    } else {
        donnatella_xml::parse(&source).unwrap_or_else(|error| {
            let mut doc = Document::new();
            doc.is_xml = true;
            let root = doc.create_element("parsererror",
                Namespace::Other("http://www.mozilla.org/newlayout/xml/parsererror.xml".into()));
            let text = doc.create_text(&error.to_string());
            doc.append_child(root, text);
            doc.append_child(DOCUMENT_NODE, root);
            doc
        })
    };
    let owner = host.doc.borrow();
    doc.url = Some(owner.url.as_deref().unwrap_or("about:blank").to_owned());
    doc.content_type = Some(mime);
    doc.scripting_enabled = false;
    if mime != "text/html" {
        // Neither adoption nor cloning makes a script parsed in an inert XML document runnable.
        for id in 0..doc.node_count() as donnatella_dom::NodeId {
            if crate::script::is_script(&doc, id) {
                doc.mark_script_started(id);
                doc.clear_script_force_async(id);
            }
        }
    }
    doc.character_encoding = "UTF-8";
    drop(owner);
    let parsed = DomHost::new(doc);
    host.register_detached_document(&parsed);
    Ok(document_object(&parsed, ctx)?.into())
}
