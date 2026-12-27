//! ShadowRoot, shadow hosts, and slot APIs.

use boa_engine::object::builtins::JsArray;
use boa_engine::symbol::JsSymbol;
use donnatella_dom::{DOCUMENT_NODE, ShadowMode, ShadowOptions};

use super::{
    Attribute, Cap, Context, ElCap, Finalize, FunctionObjectBuilder, JsData, JsNativeError,
    JsObject, JsResult2, JsValue, NativeFunction, PropertyDescriptor, Trace, define_accessor,
    element_cap, js_string, node_location, node_to_js, required_string,
};

#[derive(Trace, Finalize, JsData)]
pub(super) struct Prototypes {
    pub fragment: JsObject,
    pub root: JsObject,
}

type Method = fn(&JsValue, &[JsValue], &mut Context) -> JsResult2<JsValue>;

pub(super) fn install(cap: &Cap, document: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let dom = ctx.get_data::<super::metadata::DomPrototypes>().expect("DOM prototypes");
    let (node, element) = (dom.node.clone(), dom.element.clone());
    let fragment = JsObject::with_object_proto(ctx.intrinsics());
    fragment.set_prototype(Some(node.clone()));
    let root = JsObject::with_object_proto(ctx.intrinsics());
    root.set_prototype(Some(fragment.clone()));
    install_interface("DocumentFragment", &fragment, NativeFunction::from_copy_closure_with_captures(
        |new_target, _, cap: &Cap, ctx| {
            if new_target.is_undefined() {
                return Err(JsNativeError::typ().with_message("DocumentFragment must be constructed with new").into());
            }
            let node = cap.host.doc.borrow_mut().create_document_fragment();
            node_to_js(&cap.host, node, ctx)
        }, cap.clone(),
    ), ctx)?;
    install_interface("ShadowRoot", &root, NativeFunction::from_fn_ptr(|_, _, _| {
        Err(JsNativeError::typ().with_message("Illegal constructor").into())
    }), ctx)?;
    super::install_move_before(&fragment, ctx)?;
    install_method(&fragment, "getElementById", 1, get_element_by_id, ctx)?;
    for object in [&node, document] {
        install_method(object, "getRootNode", 0, get_root_node, ctx)?;
    }
    install_method(&element, "attachShadow", 1, attach_shadow, ctx)?;
    let array = ctx.intrinsics().constructors().array().constructor();
    let array_from = array.get(js_string!("from"), ctx)?.as_callable().expect("Array.from");
    for object in [&element, &root] {
        install_method(object, "setHTMLUnsafe", 1, set_html_unsafe, ctx)?;
        let get_html = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure_with_captures(
            |this, args, array_from, ctx| get_html(this, args, array_from, ctx), array_from.clone(),
        )).name(js_string!("getHTML")).build();
        object.define_property_or_throw(js_string!("getHTML"),
            PropertyDescriptor::builder().value(get_html).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    }
    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = element_receiver(this, ctx)?;
        let root = cap.host.doc.borrow().shadow_root(cap.node)
            .filter(|root| root.options.mode == ShadowMode::Open);
        root.map_or(Ok(JsValue::null()), |root| node_to_js(&cap.host, root.node, ctx))
    });
    install_getter(&element, "shadowRoot", get, ctx)?;
    let assigned = NativeFunction::from_fn_ptr(assigned_slot);
    install_getter(&element, "assignedSlot", assigned, ctx)?;
    for name in ["host", "mode", "delegatesFocus", "clonable", "serializable", "slotAssignment"] {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (cap, host) = root_receiver(this, ctx)?;
            if name == "host" {
                return node_to_js(&cap.host, host, ctx);
            }
            let options = cap.host.doc.borrow().shadow_root(host).expect("registered root").options;
            Ok(match name {
                "mode" => if options.mode == ShadowMode::Open { js_string!("open") } else { js_string!("closed") }.into(),
                "delegatesFocus" => options.delegates_focus.into(),
                "clonable" => options.clonable.into(),
                "serializable" => options.serializable.into(),
                "slotAssignment" => if options.manual_slot_assignment { js_string!("manual") } else { js_string!("named") }.into(),
                _ => unreachable!("known ShadowRoot property"),
            })
        });
        install_getter(&root, name, get, ctx)?;
    }
    let slot = super::metadata::Interface::Slot.prototype(ctx).expect("slot interface");
    install_method(&slot, "assignedNodes", 0, |this, args, ctx| assigned_nodes(this, args, false, ctx), ctx)?;
    install_method(&slot, "assignedElements", 0, |this, args, ctx| assigned_nodes(this, args, true, ctx), ctx)?;
    install_method(&slot, "assign", 0, assign, ctx)?;
    ctx.insert_data(Prototypes { fragment, root });
    Ok(())
}

fn install_interface(name: &str, prototype: &JsObject, native: NativeFunction, ctx: &mut Context) -> JsResult2<()> {
    let constructor = FunctionObjectBuilder::new(ctx.realm(), native).name(js_string!(name)).constructor(true).build();
    constructor.define_property_or_throw(js_string!("prototype"),
        PropertyDescriptor::builder().value(prototype.clone()).build(), ctx)?;
    prototype.define_property_or_throw(js_string!("constructor"),
        PropertyDescriptor::builder().value(constructor.clone()).writable(true).configurable(true).build(), ctx)?;
    prototype.define_property_or_throw(JsSymbol::to_string_tag(),
        PropertyDescriptor::builder().value(js_string!(name)).configurable(true).build(), ctx)?;
    ctx.register_global_property(js_string!(name), constructor, Attribute::WRITABLE | Attribute::CONFIGURABLE)
}

fn install_method(object: &JsObject, name: &str, length: usize, method: Method, ctx: &mut Context) -> JsResult2<()> {
    let function = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(method))
        .name(js_string!(name)).length(length).build();
    object.define_property_or_throw(js_string!(name),
        PropertyDescriptor::builder().value(function).writable(true).enumerable(true).configurable(true).build(), ctx)
        .map(|_| ())
}

fn install_getter(object: &JsObject, name: &str, native: NativeFunction, ctx: &mut Context) -> JsResult2<()> {
    let function = FunctionObjectBuilder::new(ctx.realm(), native).name(js_string!(format!("get {name}"))).build();
    define_accessor(object, name, function.into(), None, ctx)
}

fn element_receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<ElCap> {
    element_cap(this, ctx).filter(|cap| !cap.host.doc.borrow().is_document_fragment(cap.node)
        && cap.host.doc.borrow().is_element(cap.node))
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid Element receiver").into())
}

fn root_receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<(ElCap, donnatella_dom::NodeId)> {
    element_cap(this, ctx).and_then(|cap| {
        let host = cap.host.doc.borrow().shadow_host(cap.node)?;
        Some((cap, host))
    }).ok_or_else(|| JsNativeError::typ().with_message("Invalid ShadowRoot receiver").into())
}

fn dictionary(args: &[JsValue], index: usize) -> JsResult2<Option<JsObject>> {
    args.get(index).filter(|value| !value.is_null_or_undefined()).map(|value| {
        value.as_object().ok_or_else(|| JsNativeError::typ().with_message("Expected a dictionary").into())
    }).transpose()
}

fn attach_shadow(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = element_receiver(this, ctx)?;
    let init = dictionary(args, 0)?
        .ok_or_else(|| JsNativeError::typ().with_message("attachShadow requires a mode"))?;
    let clonable = init.get(js_string!("clonable"), ctx)?.to_boolean();
    let delegates_focus = init.get(js_string!("delegatesFocus"), ctx)?.to_boolean();
    let mode = init.get(js_string!("mode"), ctx)?.to_string(ctx)?;
    let mode = match mode.to_std_string_escaped().as_str() {
        "open" => ShadowMode::Open,
        "closed" => ShadowMode::Closed,
        _ => return Err(JsNativeError::typ().with_message("Invalid shadow root mode").into()),
    };
    let serializable = init.get(js_string!("serializable"), ctx)?.to_boolean();
    let assignment = init.get(js_string!("slotAssignment"), ctx)?;
    let manual_slot_assignment = if assignment.is_undefined() {
        false
    } else {
        match assignment.to_string(ctx)?.to_std_string_escaped().as_str() {
            "manual" => true,
            "named" => false,
            _ => return Err(JsNativeError::typ().with_message("Invalid slot assignment mode").into()),
        }
    };
    let options = ShadowOptions { mode, delegates_focus, clonable, serializable, manual_slot_assignment };
    let root = cap.host.doc.borrow_mut().attach_shadow(cap.node, options, false)
        .ok_or_else(|| crate::dom_exception::new_error("NotSupportedError", "Cannot attach a shadow root to this element", ctx))?;
    cap.host.mark_dirty();
    node_to_js(&cap.host, root, ctx)
}

fn get_root_node(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let location = node_location(this, ctx)
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid Node receiver"))?;
    let composed = dictionary(args, 0)?.map(|init| init.get(js_string!("composed"), ctx)).transpose()?
        .is_some_and(|value| value.to_boolean());
    let doc = location.host.doc.borrow();
    let node = if composed { doc.shadow_including_root(location.node) } else { doc.tree_root(location.node) };
    drop(doc);
    if node == DOCUMENT_NODE {
        return Ok(location.host.document_obj.borrow().clone().map_or(JsValue::null(), Into::into));
    }
    node_to_js(&location.host, node, ctx)
}

fn get_element_by_id(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = element_cap(this, ctx).filter(|cap| cap.host.doc.borrow().is_document_fragment(cap.node))
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid DocumentFragment receiver"))?;
    let id = required_string(args, ctx)?;
    let node = cap.host.doc.borrow().get_element_by_id_in_tree(cap.node, &id);
    node.map_or(Ok(JsValue::null()), |node| node_to_js(&cap.host, node, ctx))
}

fn set_html_unsafe(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = element_receiver(this, ctx).or_else(|_| root_receiver(this, ctx).map(|(cap, _)| cap))?;
    let html = required_string(args, ctx)?;
    if let Some(options) = dictionary(args, 1)? {
        if !options.get(js_string!("sanitizer"), ctx)?.is_undefined() {
            return Err(JsNativeError::typ().with_message("HTML sanitizer options are unsupported").into());
        }
    }
    super::replace_inner_html(&cap, &html, true);
    super::schedule_selectedcontent_update(&cap.host, ctx);
    Ok(JsValue::undefined())
}

fn get_html(this: &JsValue, args: &[JsValue], array_from: &JsObject, ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = element_receiver(this, ctx).or_else(|_| root_receiver(this, ctx).map(|(cap, _)| cap))?;
    let mut serializable = false;
    let mut roots = Vec::new();
    if let Some(options) = dictionary(args, 0)? {
        serializable = options.get(js_string!("serializableShadowRoots"), ctx)?.to_boolean();
        let items = options.get(js_string!("shadowRoots"), ctx)?;
        if !items.is_undefined() {
            let iterable_error = || JsNativeError::typ().with_message("shadowRoots must be iterable");
            let object = items.as_object().ok_or_else(iterable_error)?;
            let iterator = object.get(JsSymbol::iterator(), ctx)?.as_callable().ok_or_else(iterable_error)?;
            let iterable = JsObject::with_null_proto();
            let method = super::nf(NativeFunction::from_copy_closure_with_captures(
                |_, _, (iterator, items): &(JsObject, JsValue), ctx| iterator.call(items, &[], ctx),
                (iterator, items),
            ), ctx);
            iterable.create_data_property_or_throw(JsSymbol::iterator(), method, ctx)?;
            let validate = super::nf(NativeFunction::from_fn_ptr(|_, args, ctx| {
                let value = args.first().expect("Array.from provides the item");
                root_receiver(value, ctx)?;
                Ok(value.clone())
            }), ctx);
            let array = array_from.call(&JsValue::undefined(), &[iterable.into(), validate], ctx)?;
            let array = JsArray::from_object(array.as_object().expect("Array.from result"))?;
            for index in 0..array.length(ctx)? {
                let (root, _) = root_receiver(&array.at(index as i64, ctx)?, ctx)?;
                if std::rc::Rc::ptr_eq(&cap.host, &root.host) {
                    roots.push(root.node);
                }
            }
        }
    }
    let html = donnatella_dom::serialize_fragment(&cap.host.doc.borrow(), cap.node, serializable, &roots);
    Ok(js_string!(html).into())
}

pub(super) fn install_text_slot_getter(object: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    install_getter(object, "assignedSlot", NativeFunction::from_fn_ptr(assigned_slot), ctx)
}

fn assigned_slot(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = element_cap(this, ctx).ok_or_else(|| JsNativeError::typ().with_message("Invalid slotable receiver"))?;
    let doc = cap.host.doc.borrow();
    let slot = doc.assigned_slot(cap.node).filter(|&slot| {
        doc.shadow_host(doc.tree_root(slot)).and_then(|host| doc.shadow_root(host))
            .is_some_and(|root| root.options.mode == ShadowMode::Open)
    });
    drop(doc);
    slot.map_or(Ok(JsValue::null()), |slot| node_to_js(&cap.host, slot, ctx))
}

fn slot_receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<ElCap> {
    let (host, node) = super::metadata::receiver(this, super::metadata::Interface::Slot, ctx)?;
    Ok(ElCap::new(host, node))
}

fn assigned_nodes(this: &JsValue, args: &[JsValue], elements_only: bool, ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = slot_receiver(this, ctx)?;
    let flatten = dictionary(args, 0)?.map(|init| init.get(js_string!("flatten"), ctx)).transpose()?
        .is_some_and(|value| value.to_boolean());
    let doc = cap.host.doc.borrow();
    let nodes: Vec<_> = doc.assigned_nodes(cap.node, flatten).into_iter()
        .filter(|&node| !elements_only || doc.is_element(node)).collect();
    drop(doc);
    let objects = nodes.into_iter().map(|node| node_to_js(&cap.host, node, ctx)).collect::<Result<Vec<_>, _>>()?;
    Ok(JsArray::from_iter(objects, ctx).into())
}

fn assign(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = slot_receiver(this, ctx)?;
    let mut nodes = Vec::new();
    for value in args {
        let node = element_cap(value, ctx).filter(|node| node.host.doc.borrow().is_slottable(node.node))
            .ok_or_else(|| JsNativeError::typ().with_message("A slot accepts Element or Text nodes"))?;
        if std::rc::Rc::ptr_eq(&cap.host, &node.host) {
            nodes.push(node.node);
        }
    }
    cap.host.doc.borrow_mut().assign_slot(cap.node, nodes);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}
