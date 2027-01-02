//! ShadowRoot, shadow hosts, and slot APIs.

use std::rc::Rc;

use boa_engine::builtins::object::OrdinaryObject;
use boa_engine::job::PromiseJob;
use boa_engine::object::builtins::JsArray;
use boa_engine::symbol::JsSymbol;
use donnatella_dom::{DOCUMENT_NODE, ShadowMode, ShadowOptions};

use crate::host::DomHost;

use super::{
    Attribute, Cap, Context, ElCap, Finalize, FunctionObjectBuilder, JsData, JsNativeError,
    JsObject, JsResult2, JsValue, NativeFunction, PropertyDescriptor, Trace, define_accessor,
    element_cap, js_string, node_location, node_to_js, required_string,
};

#[derive(Trace, Finalize, JsData)]
struct Prototypes {
    fragment: JsObject,
    root: JsObject,
}

pub(super) fn prototype(ctx: &Context, is_shadow_root: bool) -> JsObject {
    let data = ctx.realm().host_defined();
    let prototypes = data.get::<Prototypes>().expect("fragment prototypes");
    if is_shadow_root {
        prototypes.root.clone()
    } else {
        prototypes.fragment.clone()
    }
}

type Method = fn(&JsValue, &[JsValue], &mut Context) -> JsResult2<JsValue>;

pub(super) fn install(cap: &Cap, document: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let (node, element) = {
        let data = ctx.realm().host_defined();
        let prototypes = data.get::<super::metadata::DomPrototypes>().expect("DOM prototypes");
        (prototypes.node.clone(), prototypes.element.clone())
    };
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
    for object in [&element, &root] {
        install_slotchange_handler(object, ctx)?;
    }
    super::install_parent_node_methods(&fragment, ctx)?;
    install_method(&fragment, "getElementById", 1, get_element_by_id, ctx)?;
    install_method(&node, "getRootNode", 0, get_root_node, ctx)?;
    let document_proto = document.prototype().expect("Document prototype");
    install_method(&document_proto, "getRootNode", 0, get_root_node, ctx)?;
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
    let active_element = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let (cap, _) = root_receiver(this, ctx)?;
        match crate::focus::active_element(&cap.host, cap.node) {
            Some(node) => node_to_js(&cap.host, node, ctx),
            None => Ok(JsValue::null()),
        }
    });
    install_getter(&root, "activeElement", active_element, ctx)?;
    install_method(&root, "elementFromPoint", 2, |this, args, ctx| from_point(this, args, false, ctx), ctx)?;
    install_method(&root, "elementsFromPoint", 2, |this, args, ctx| from_point(this, args, true, ctx), ctx)?;
    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = element_receiver(this, ctx)?;
        let root = cap.host.doc.borrow().shadow_root(cap.node)
            .filter(|root| root.options.mode == ShadowMode::Open);
        root.map_or(Ok(JsValue::null()), |root| node_to_js(&cap.host, root.node, ctx))
    });
    install_getter(&element, "shadowRoot", get, ctx)?;
    let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = element_receiver(this, ctx)?;
        let doc = cap.host.doc.borrow();
        Ok(js_string!(doc.get_attribute(cap.node, "slot").unwrap_or("")).into())
    })).name(js_string!("get slot")).build();
    let setter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = element_receiver(this, ctx)?;
        let value = super::arg_string(args, 0, ctx)?;
        cap.host.doc.borrow_mut().set_attribute(cap.node, "slot", &value);
        cap.host.mark_dirty();
        schedule_slot_changes(&cap.host, ctx);
        Ok(JsValue::undefined())
    })).name(js_string!("set slot")).length(1).build();
    define_accessor(&element, "slot", getter.into(), Some(setter.into()), ctx)?;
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
    ctx.realm().host_defined_mut().insert(Prototypes { fragment, root });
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

fn from_point(this: &JsValue, args: &[JsValue], all: bool, ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, _) = root_receiver(this, ctx)?;
    super::geometry::from_point(args, &super::Cap {
        host: cap.host.clone(), template_depth: 0, document_node: donnatella_dom::DOCUMENT_NODE,
    }, cap.node, all, ctx)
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
    schedule_slot_changes(&cap.host, ctx);
    node_to_js(&cap.host, root, ctx)
}

fn get_root_node(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let initial = node_location(this, ctx)
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid Node receiver"))?;
    let identity = initial.host.node_identity(initial.node);
    let composed = dictionary(args, 0)?.map(|init| init.get(js_string!("composed"), ctx)).transpose()?
        .is_some_and(|value| value.to_boolean());
    let location = identity.location();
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
    let html = crate::trusted_types::convert(&cap.host, args.first().unwrap_or(&JsValue::undefined()), "TrustedHTML", "Element setHTMLUnsafe", ctx)?;
    if let Some(options) = dictionary(args, 1)? {
        if !options.get(js_string!("sanitizer"), ctx)?.is_undefined() {
            return Err(JsNativeError::typ().with_message("HTML sanitizer options are unsupported").into());
        }
    }
    let cap = cap.current();
    super::replace_inner_html(&cap, &html, true);
    super::finish_dom_operation(&cap.host, ctx);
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
    schedule_slot_changes(&cap.host, ctx);
    Ok(JsValue::undefined())
}


fn install_slotchange_handler(object: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = element_cap(this, ctx).filter(|cap| cap.host.doc.borrow().is_element(cap.node))
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid onslotchange receiver"))?;
        Ok(cap.host.element_handler(cap.node, "slotchange"))
    });
    let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = element_cap(this, ctx).filter(|cap| cap.host.doc.borrow().is_element(cap.node))
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid onslotchange receiver"))?;
        let handler = args.first().cloned().unwrap_or_else(JsValue::null);
        cap.host.set_element_handler(cap.node, "slotchange", handler);
        Ok(JsValue::undefined())
    });
    let get = FunctionObjectBuilder::new(ctx.realm(), get).name(js_string!("get onslotchange")).build();
    let set = FunctionObjectBuilder::new(ctx.realm(), set).name(js_string!("set onslotchange")).length(1).build();
    define_accessor(object, "onslotchange", get.into(), Some(set.into()), ctx)
}

pub(super) fn schedule_slot_changes(host: &Rc<DomHost>, ctx: &mut Context) {
    if host.slot_change_job_pending.get()
        || !host.doc.try_borrow().is_ok_and(|doc| doc.has_pending_slot_changes())
    {
        return;
    }
    host.slot_change_job_pending.set(true);
    let host = host.clone();
    ctx.enqueue_job(PromiseJob::with_realm(move |ctx| {
        host.slot_change_job_pending.set(false);
        if host.retired.get() {
            return Ok(JsValue::undefined());
        }
        let slots = host.doc.borrow_mut().take_pending_slot_changes();
        let slots: Vec<_> = slots.into_iter().map(|slot| host.node_identity(slot)).collect();
        let proto = ctx.realm().host_defined().get::<super::EventPrototypes>()
            .expect("Event prototype").event.clone();
        for slot in slots {
            let target = slot.location();
            let event = JsObject::from_proto_and_data(proto.clone(), OrdinaryObject);
            let result = super::initialize_event(&event, ctx, &target.host, "slotchange", (true, false, false), true)
                .and_then(|_| crate::events::dispatch_object(ctx, &target.host, target.node, &event));
            if let Err(error) = result {
                crate::report_error(&target.host, ctx, &error);
            }
        }
        Ok(JsValue::undefined())
    }, ctx.realm().clone()).into());
}
