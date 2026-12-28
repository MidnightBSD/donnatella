//! Select and option properties backed by live selectedness.

use super::metadata::{Interface, receiver};
use super::{
    Attribute, Cap, Context, ElCap, FunctionObjectBuilder, JsObject, JsResult2, JsValue,
    NativeFunction, PropertyDescriptor, element_cap, element_obj, is_descendant, js_string, node_to_js,
};
use boa_engine::JsNativeError;

#[derive(Clone, Copy)]
enum Property {
    SelectedIndex,
    Selected,
    Index,
}

pub(super) fn install_option_constructor(cap: &Cap, ctx: &mut Context) -> JsResult2<()> {
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(|_, args, cap: &Cap, ctx| {
            let text = args.first().filter(|arg| !arg.is_undefined())
                .map(|arg| arg.to_string(ctx)).transpose()?;
            let value = args.get(1).filter(|arg| !arg.is_undefined())
                .map(|arg| arg.to_string(ctx)).transpose()?;
            let default_selected = args.get(2).is_some_and(JsValue::to_boolean);
            let selected = args.get(3).is_some_and(JsValue::to_boolean);
            let node = {
                let mut doc = cap.host.doc.borrow_mut();
                let node = doc.create_element("option", donnatella_dom::Namespace::Html);
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    let child = doc.create_text(&text.to_std_string_escaped());
                    doc.append_child(node, child);
                }
                if let Some(value) = value {
                    doc.set_attribute(node, "value", &value.to_std_string_escaped());
                }
                if default_selected {
                    doc.set_attribute(node, "selected", "");
                }
                doc.initialize_option_selectedness(node, selected);
                node
            };
            node_to_js(&cap.host, node, ctx)
        }, cap.clone()),
    ).name(js_string!("Option")).constructor(true).build();
    if let Some(prototype) = Interface::Option.prototype(ctx) {
        constructor.define_property_or_throw(
            js_string!("prototype"), PropertyDescriptor::builder().value(prototype).build(), ctx,
        )?;
    }
    ctx.register_global_property(js_string!("Option"), constructor, Attribute::WRITABLE | Attribute::CONFIGURABLE)?;
    Ok(())
}

pub(super) fn install(prototype: &JsObject, interface: Interface, ctx: &mut Context) -> JsResult2<()> {
    let properties: &[(&str, Property)] = if interface == Interface::Select {
        &[("selectedIndex", Property::SelectedIndex)]
    } else {
        &[("selected", Property::Selected), ("index", Property::Index)]
    };
    for &(name, property) in properties {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let (host, node) = receiver(this, interface, ctx)?;
            let doc = host.doc.borrow();
            Ok(match property {
                Property::SelectedIndex => doc.select_index(node).into(),
                Property::Selected => doc.option_selected(node).into(),
                Property::Index => (doc.option_index(node) as f64).into(),
            })
        });
        let getter = FunctionObjectBuilder::new(ctx.realm(), get)
            .name(js_string!(format!("get {name}"))).build();
        let mut descriptor = PropertyDescriptor::builder()
            .get(getter).enumerable(true).configurable(true);
        if !matches!(property, Property::Index) {
            let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
                let (host, node) = receiver(this, interface, ctx)?;
                let value = args.first().cloned().unwrap_or_default();
                match property {
                    Property::SelectedIndex => {
                        let index = value.to_i32(ctx)?;
                        host.doc.borrow_mut().set_select_index(node, index);
                    }
                    Property::Selected => host.doc.borrow_mut().set_option_selected(node, value.to_boolean()),
                    Property::Index => unreachable!("option index is readonly"),
                }
                host.mark_dirty();
                Ok(JsValue::undefined())
            });
            let setter = FunctionObjectBuilder::new(ctx.realm(), set)
                .name(js_string!(format!("set {name}"))).length(1).build();
            descriptor = descriptor.set(setter);
        }
        prototype.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
    }
    if interface == Interface::Option {
        super::metadata::install_accessors(prototype, interface, &[
            ("text", option_text, Some(set_option_text)),
            ("value", option_value, Some(set_option_value)),
            ("label", option_label, Some(set_option_label)),
            ("form", option_form, None),
        ], ctx)?;
    }
    if interface == Interface::Select {
        install_collection_mutators(prototype, false, ctx)?;
        let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, _, ctx| {
            let (host, node) = receiver(this, Interface::Select, ctx)?;
            Ok(if host.doc.borrow().has_attribute(node, "multiple") {
                js_string!("select-multiple")
            } else {
                js_string!("select-one")
            }.into())
        })).name(js_string!("get type")).build();
        prototype.define_property_or_throw(js_string!("type"),
            PropertyDescriptor::builder().get(get).enumerable(true).configurable(true).build(), ctx)?;
        for (name, named) in [("item", false), ("namedItem", true)] {
            let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(move |this, args, ctx| {
                super::table::select_lookup(this, args, named, ctx)
            })).name(js_string!(name)).length(1).build();
            prototype.define_property_or_throw(js_string!(name),
                PropertyDescriptor::builder().value(method).writable(true).enumerable(true).configurable(true).build(), ctx)?;
        }
    }
    Ok(())
}

fn option_text(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(js_string!(cap.host.doc.borrow().option_text(cap.node)).into())
}

fn option_attribute(cap: &ElCap, name: &str) -> JsValue {
    let doc = cap.host.doc.borrow();
    js_string!(doc.content_attribute(cap.node, name).map(str::to_owned)
        .unwrap_or_else(|| doc.option_text(cap.node))).into()
}

fn option_value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(option_attribute(cap, "value"))
}

fn option_label(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(option_attribute(cap, "label"))
}

fn set_option_text(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let text = super::required_string(args, ctx)?;
    let cap = cap.current();
    cap.host.doc.borrow_mut().set_text_content(cap.node, &text);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn set_option_attribute(args: &[JsValue], cap: &ElCap, ctx: &mut Context, name: &str) -> JsResult2<JsValue> {
    let value = super::required_string(args, ctx)?;
    let cap = cap.current();
    cap.host.doc.borrow_mut().set_attribute_ns(cap.node, donnatella_dom::Attribute {
        name: name.to_owned(), value, prefix: None, namespace: None,
    });
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn set_option_value(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    set_option_attribute(args, cap, ctx, "value")
}

fn set_option_label(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    set_option_attribute(args, cap, ctx, "label")
}

fn option_form(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let form = cap.host.doc.borrow().option_form(cap.node);
    form.map_or(Ok(JsValue::null()), |node| element_obj(&cap.host, node, ctx).map(Into::into))
}

pub(super) fn install_collection_mutators(prototype: &JsObject, collection: bool, ctx: &mut Context) -> JsResult2<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(move |this, _, ctx| {
        let cap = select_receiver(this, collection, ctx)?;
        let length = cap.host.doc.borrow().select_option_nodes(cap.node).len();
        Ok((length as u32).into())
    })).name(js_string!("get length")).build();
    let set = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(move |this, args, ctx| {
        let cap = select_receiver(this, collection, ctx)?;
        let length = args.first().cloned().unwrap_or_default().to_u32(ctx)? as usize;
        cap.host.doc.borrow_mut().resize_select_options(cap.node, length);
        cap.host.mark_dirty();
        super::schedule_selectedcontent_update(&cap.host, ctx);
        Ok(JsValue::undefined())
    })).name(js_string!("set length")).length(1).build();
    prototype.define_property_or_throw(js_string!("length"),
        PropertyDescriptor::builder().get(get).set(set).enumerable(true).configurable(true).build(), ctx)?;
    let add = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(move |this, args, ctx| {
        let cap = select_receiver(this, collection, ctx)?;
        add_option(&cap, args, ctx)
    })).name(js_string!("add")).length(1).build();
    prototype.define_property_or_throw(js_string!("add"),
        PropertyDescriptor::builder().value(add).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    let remove = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(move |this, args, ctx| {
        let cap = select_receiver(this, collection, ctx)?;
        if !collection && args.is_empty() {
            return super::el_remove(this, args, &cap, ctx);
        } else {
            let index = super::table::required_argument(args)?.to_i32(ctx)?;
            if let Ok(index) = usize::try_from(index) {
                remove_option(&cap, index, ctx);
            }
        }
        Ok(JsValue::undefined())
    })).name(js_string!("remove")).length(usize::from(collection)).build();
    prototype.define_property_or_throw(js_string!("remove"),
        PropertyDescriptor::builder().value(remove).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    Ok(())
}

fn select_receiver(this: &JsValue, collection: bool, ctx: &mut Context) -> JsResult2<ElCap> {
    if collection {
        super::table::options_receiver(this, ctx)
    } else {
        let (host, node) = receiver(this, Interface::Select, ctx)?;
        Ok(ElCap::new(host, node))
    }
}

fn remove_option(cap: &ElCap, index: usize, ctx: &mut Context) {
    let mut doc = cap.host.doc.borrow_mut();
    if let Some(&option) = doc.select_option_nodes(cap.node).get(index) {
        doc.detach(option);
        drop(doc);
        cap.host.mark_dirty();
        super::schedule_selectedcontent_update(&cap.host, ctx);
    }
}

fn option_argument(value: &JsValue, allow_group: bool, ctx: &mut Context) -> JsResult2<ElCap> {
    Ok(element_cap(value, ctx)
        .filter(|location| {
            let doc = location.host.doc.borrow();
            doc.is_html_element(location.node, "option")
                || (allow_group && doc.is_html_element(location.node, "optgroup"))
        })
        .ok_or_else(|| JsNativeError::typ().with_message("Expected an HTML option or option group"))?)
}

fn add_option(cap: &ElCap, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let option_cap = option_argument(super::table::required_argument(args)?, true, ctx)?;
    let same_document = std::rc::Rc::ptr_eq(&option_cap.host, &cap.host);
    let before = args.get(1).filter(|value| !value.is_null_or_undefined());
    let reference = match before {
        Some(value) => {
            let element = element_cap(value, ctx)
                .filter(|location| location.host.doc.borrow().is_element(location.node));
            if let Some(location) = element {
                if !std::rc::Rc::ptr_eq(&location.host, &cap.host)
                    || !is_descendant(&cap.host.doc.borrow(), location.node, cap.node)
                {
                    return Err(crate::dom_exception::new_error("NotFoundError", "The reference is not inside the select", ctx));
                }
                Some(location.node)
            } else {
                let index = value.to_i32(ctx)?;
                usize::try_from(index).ok().and_then(|index| {
                    cap.host.doc.borrow().select_option_nodes(cap.node).get(index).copied()
                })
            }
        }
        None => None,
    };
    let doc = cap.host.doc.borrow_mut();
    let parent = reference.and_then(|reference| doc.parent(reference)).unwrap_or(cap.node);
    if same_document && (is_descendant(&doc, cap.node, option_cap.node)
        || (reference != Some(option_cap.node)
            && (parent == option_cap.node || is_descendant(&doc, parent, option_cap.node))))
    {
        return Err(crate::dom_exception::new_error("HierarchyRequestError", "The option cannot contain its parent", ctx));
    }
    drop(doc);
    let option = if same_document {
        option_cap.node
    } else {
        super::adopt_subtree(&cap.host, option_cap.identity.location(), ctx)?
    };
    let mut doc = cap.host.doc.borrow_mut();
    if reference != Some(option) {
        doc.insert_before(parent, option, reference);
        cap.host.mark_dirty();
    }
    drop(doc);
    super::schedule_selectedcontent_update(&cap.host, ctx);
    Ok(JsValue::undefined())
}

pub(super) fn set_indexed_option(cap: &ElCap, index: usize, value: &JsValue, ctx: &mut Context) -> JsResult2<()> {
    if value.is_null_or_undefined() {
        remove_option(cap, index, ctx);
        return Ok(());
    }
    let option_cap = option_argument(value, false, ctx)?;
    let same_document = std::rc::Rc::ptr_eq(&option_cap.host, &cap.host);
    let mut doc = cap.host.doc.borrow_mut();
    let options = doc.select_option_nodes(cap.node);
    if same_document {
        if let Some(&old) = options.get(index) {
            let parent = doc.parent(old).expect("a select option has a parent");
            if parent == option_cap.node || is_descendant(&doc, parent, option_cap.node) {
                return Err(crate::dom_exception::new_error("HierarchyRequestError", "The option cannot contain its parent", ctx));
            }
        } else if is_descendant(&doc, cap.node, option_cap.node) {
            return Err(crate::dom_exception::new_error("HierarchyRequestError", "The option cannot contain its select", ctx));
        }
    }
    if index > options.len() {
        doc.resize_select_options(cap.node, index);
        if doc.select_option_nodes(cap.node).len() < index {
            return Ok(());
        }
    }
    drop(doc);
    let option = if same_document { option_cap.node } else {
        super::adopt_subtree(&cap.host, option_cap.identity.location(), ctx)?
    };
    let mut doc = cap.host.doc.borrow_mut();
    if let Some(&old) = doc.select_option_nodes(cap.node).get(index) {
        doc.replace_select_option(cap.node, old, option);
    } else {
        doc.append_child(cap.node, option);
    }
    drop(doc);
    cap.host.mark_dirty();
    super::schedule_selectedcontent_update(&cap.host, ctx);
    Ok(())
}
