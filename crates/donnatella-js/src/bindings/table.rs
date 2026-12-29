//! HTML table collections and index-based edits.

use std::rc::Rc;

use crate::DomHost;
use super::metadata::{self, Interface};
use super::{arg_string, element_obj, node_to_js, DocumentData, ElCap, ElementCapture, ElementData, ElementGetter, JsResult2};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{builtins::{JsArray, JsProxy, JsWeakMap}, FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsString, JsValue, NativeFunction};
use donnatella_dom::{Document, Namespace, NodeId, DOCUMENT_NODE};

fn html_name(doc: &Document, node: NodeId) -> Option<&str> {
    if doc.element_namespace(node) == Some(&Namespace::Html) {
        doc.element_name(node)
    } else {
        None
    }
}

pub(super) fn install_prototype(
    prototype: &JsObject,
    interface: Interface,
    ctx: &mut Context,
) -> JsResult2<()> {
    let methods: &[(&str, usize, ElementGetter)] = match interface {
        Interface::Table => {
            metadata::install_accessors(prototype, interface, &[
                ("caption", get_caption, Some(set_caption)),
                ("tHead", get_head, Some(set_head)),
                ("tFoot", get_foot, Some(set_foot)),
                ("tBodies", bodies, None),
                ("rows", rows, None),
            ], ctx)?;
            &[
                ("createCaption", 0, create_caption),
                ("deleteCaption", 0, delete_caption),
                ("createTHead", 0, create_head),
                ("deleteTHead", 0, delete_head),
                ("createTFoot", 0, create_foot),
                ("deleteTFoot", 0, delete_foot),
                ("createTBody", 0, create_body),
                ("insertRow", 0, insert_row),
                ("deleteRow", 1, delete_row),
            ]
        }
        Interface::TableSection => {
            metadata::install_accessors(prototype, interface, &[("rows", rows, None)], ctx)?;
            &[("insertRow", 0, insert_row), ("deleteRow", 1, delete_row)]
        }
        Interface::TableRow => {
            metadata::install_accessors(prototype, interface, &[
                ("cells", cells, None),
                ("rowIndex", row_index, None),
                ("sectionRowIndex", section_row_index, None),
            ], ctx)?;
            &[("insertCell", 0, insert_cell), ("deleteCell", 1, delete_cell)]
        }
        Interface::TableCell => {
            return metadata::install_accessors(prototype, interface, &[("cellIndex", cell_index, None)], ctx);
        }
        _ => unreachable!("table interface"),
    };
    for &(name, length, method) in methods {
        let function = FunctionObjectBuilder::new(ctx.realm(), metadata::bound_method(interface, method))
            .name(js_string!(name)).length(length).build();
        prototype.define_property_or_throw(js_string!(name), PropertyDescriptor::builder()
            .value(function).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    }
    Ok(())
}

fn row_collection(cap: &ElCap) -> Collection {
    if html_name(&cap.host.doc.borrow(), cap.node) == Some("table") {
        Collection::TableRows
    } else {
        Collection::SectionRows
    }
}

fn rows(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    element_collection(cap, "rows", row_collection(cap), ctx)
}

fn bodies(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    element_collection(cap, "tBodies", Collection::Bodies, ctx)
}

fn cells(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    element_collection(cap, "cells", Collection::Cells, ctx)
}

fn table_child(doc: &Document, table: NodeId, tag: &str) -> Option<NodeId> {
    doc.children(table).iter().copied().find(|&node| html_name(doc, node) == Some(tag))
}

fn hierarchy_error(ctx: &mut Context) -> JsResult2<JsValue> {
    Err(crate::dom_exception::new_error("HierarchyRequestError", "Invalid table child", ctx))
}

fn get_table_child(cap: &ElCap, ctx: &mut Context, tag: &str) -> JsResult2<JsValue> {
    let node = table_child(&cap.host.doc.borrow(), cap.node, tag);
    match node { Some(node) => node_to_js(&cap.host, node, ctx), None => Ok(JsValue::null()) }
}

fn insert_table_child(doc: &mut Document, table: NodeId, child: NodeId, tag: &str) {
    let before = match tag {
        "caption" => doc.children(table).first().copied(),
        "thead" => doc.children(table).iter().copied().find(|&node| {
            doc.is_element(node) && !matches!(html_name(doc, node), Some("caption" | "colgroup"))
        }),
        "tbody" => {
            let children = doc.children(table);
            children.iter().rposition(|&node| html_name(doc, node) == Some("tbody"))
                .and_then(|index| children.get(index + 1).copied())
        }
        _ => None,
    };
    // insertBefore(node, node) is a no-op; the arena insertion primitive
    // otherwise detaches the reference before locating it.
    if before != Some(child) { doc.insert_before(table, child, before); }
}

fn create_table_child(cap: &ElCap, ctx: &mut Context, tag: &str) -> JsResult2<JsValue> {
    let mut doc = cap.host.doc.borrow_mut();
    if tag != "tbody" {
        if let Some(node) = table_child(&doc, cap.node, tag) {
            drop(doc);
            return node_to_js(&cap.host, node, ctx);
        }
    }
    let child = doc.create_element(tag, Namespace::Html);
    insert_table_child(&mut doc, cap.node, child, tag);
    drop(doc);
    cap.host.mark_dirty();
    node_to_js(&cap.host, child, ctx)
}

fn delete_table_child(cap: &ElCap, tag: &str) -> JsResult2<JsValue> {
    let mut doc = cap.host.doc.borrow_mut();
    if let Some(node) = table_child(&doc, cap.node, tag) {
        doc.remove_child(cap.node, node);
        drop(doc);
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn set_table_child(args: &[JsValue], cap: &ElCap, ctx: &mut Context, tag: &str) -> JsResult2<JsValue> {
    let value = args.first().cloned().unwrap_or_else(JsValue::undefined);
    if value.is_null() || value.is_undefined() { return delete_table_child(cap, tag); }
    let object = value.as_object().ok_or_else(|| JsNativeError::typ().with_message("Expected a table element"))?;
    let data = object.downcast_ref::<ElementData>().ok_or_else(|| JsNativeError::typ().with_message("Expected a table element"))?;
    let location = data.identity.location();
    {
        let doc = location.host.doc.borrow();
        let name = html_name(&doc, location.node);
        let right_interface = if tag == "caption" { name == Some("caption") }
            else { matches!(name, Some("thead" | "tbody" | "tfoot")) };
        if !right_interface { return Err(JsNativeError::typ().with_message("Expected a table element").into()); }
        if name != Some(tag) { return hierarchy_error(ctx); }
        if std::rc::Rc::ptr_eq(&location.host, &cap.host) && doc.is_shadow_including_descendant(cap.node, location.node) {
            return hierarchy_error(ctx);
        }
    }
    let child = if std::rc::Rc::ptr_eq(&location.host, &cap.host) {
        location.node
    } else {
        super::adopt_subtree(&cap.host, location, ctx)?
    };
    let mut doc = cap.host.doc.borrow_mut();
    if let Some(old) = table_child(&doc, cap.node, tag) {
        if old != child { doc.remove_child(cap.node, old); }
    }
    insert_table_child(&mut doc, cap.node, child, tag);
    cap.host.observe_refresh_subtrees(&doc, &[child]);
    drop(doc);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

macro_rules! table_child_bindings {
    ($get:ident, $set:ident, $create:ident, $delete:ident, $tag:literal) => {
        fn $get(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> { get_table_child(cap, ctx, $tag) }
        fn $set(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> { set_table_child(args, cap, ctx, $tag) }
        fn $create(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> { create_table_child(cap, ctx, $tag) }
        fn $delete(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> { delete_table_child(cap, $tag) }
    };
}
table_child_bindings!(get_caption, set_caption, create_caption, delete_caption, "caption");
table_child_bindings!(get_head, set_head, create_head, delete_head, "thead");
table_child_bindings!(get_foot, set_foot, create_foot, delete_foot, "tfoot");
fn create_body(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    create_table_child(cap, ctx, "tbody")
}

pub(super) fn map_areas(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    element_collection(cap, "areas", Collection::MapAreas, ctx)
}

pub(super) fn datalist_options(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    element_collection(cap, "options", Collection::DatalistOptions, ctx)
}

pub(super) fn install_select_collections(object: &JsObject, cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    for (name, kind) in [("options", Collection::SelectOptions), ("selectedOptions", Collection::SelectedOptions)] {
        let descriptor = PropertyDescriptor::builder()
            .value(new_collection(cap, kind, ctx)?).configurable(true).build();
        object.define_property_or_throw(js_string!(name), descriptor, ctx)?;
    }
    Ok(())
}

#[derive(Clone)]
enum Collection {
    Document(DocumentCollection),
    TableRows,
    SectionRows,
    Cells,
    Bodies,
    DatalistOptions,
    MapAreas,
    SelectOptions,
    SelectElement,
    SelectedOptions,
    Labels,
    Forms,
    FormElement,
    FormControls,
    FieldsetControls,
    NamedFormControls(String),
    NamedFormImages(String),
    WindowNamed(String),
    Classes(Vec<String>),
    QualifiedTag { namespace: String, local: String },
    ChildNodes,
    Children,
    TagName(String),
}

enum CollectionProperty {
    Node(NodeId),
    FormName(String, NodeId),
    RadioList(Collection),
}

#[derive(Clone, Copy)]
enum DocumentCollection {
    Anchors,
    Applets,
    Embeds,
    Images,
    Links,
    Scripts,
}

pub(super) fn descendant_elements(doc: &Document, root: NodeId) -> Vec<NodeId> {
    let mut result = Vec::new();
    let mut pending: Vec<_> = doc.children(root).iter().rev().copied().collect();
    while let Some(node) = pending.pop() {
        if doc.is_element(node) {
            result.push(node);
        }
        pending.extend(doc.children(node).iter().rev().copied());
    }
    result
}

impl Collection {
    fn is_node_list(&self) -> bool {
        matches!(self, Self::Labels | Self::ChildNodes | Self::NamedFormControls(_) | Self::NamedFormImages(_))
    }

    /// Whether the members depend on nothing but the tree and its attributes,
    /// so they can be kept until the document's tree version moves.
    fn cacheable(&self) -> bool {
        matches!(self, Self::ChildNodes | Self::Children | Self::TagName(_) | Self::Classes(_)
            | Self::QualifiedTag { .. } | Self::Document(_))
    }

    fn writable_indices(&self) -> bool {
        matches!(self, Self::SelectOptions | Self::SelectElement)
    }

    fn members(&self, doc: &Document, root: NodeId) -> Vec<NodeId> {
        if let Self::Document(collection) = self {
            if matches!(collection, DocumentCollection::Applets) {
                return Vec::new();
            }
            return descendant_elements(doc, root).into_iter().filter(|&node| {
                match collection {
                    DocumentCollection::Anchors => doc.is_html_element(node, "a")
                        && doc.content_attribute(node, "name").is_some(),
                    DocumentCollection::Applets => false,
                    DocumentCollection::Embeds => doc.is_html_element(node, "embed"),
                    DocumentCollection::Images => doc.is_html_element(node, "img"),
                    DocumentCollection::Links => doc.content_attribute(node, "href").is_some()
                        && (doc.is_html_element(node, "a") || doc.is_html_element(node, "area")),
                    DocumentCollection::Scripts => doc.is_html_element(node, "script"),
                }
            }).collect();
        }
        if matches!(self, Self::ChildNodes) {
            return doc.children(root).to_vec();
        }
        if matches!(self, Self::Children) {
            return doc.children(root).iter().copied().filter(|&child| doc.is_element(child)).collect();
        }
        if let Self::TagName(name) = self {
            // HTML elements in an HTML document match without regard to case
            let lower = name.to_ascii_lowercase();
            return descendant_elements(doc, root).into_iter().filter(|&node| {
                let html = !doc.is_xml && doc.element_namespace(node) == Some(&Namespace::Html);
                name == "*" || doc.element_name(node) == Some(if html { &lower } else { name })
            }).collect();
        }
        if matches!(self, Self::Labels) {
            return doc.labels_for(root);
        }
        if let Self::NamedFormImages(name) = self {
            return doc.form_images(root).filter(|&node| collection_name_matches(doc, node, name)).collect();
        }
        if let Self::WindowNamed(name) = self {
            return window_named_members(doc, name);
        }
        if matches!(self, Self::FormElement | Self::FormControls | Self::NamedFormControls(_)) {
            return doc.form_controls(root).filter(|&node| {
                !doc.is_input_type(node, "image") && match self {
                    Self::NamedFormControls(name) => collection_name_matches(doc, node, name),
                    _ => true,
                }
            }).collect();
        }
        if matches!(self, Self::Forms | Self::FieldsetControls) {
            return descendant_elements(doc, root).into_iter().filter(|&node| match self {
                Self::Forms => doc.is_html_element(node, "form"),
                _ => doc.is_listed_form_control(node),
            }).collect();
        }
        if let Self::QualifiedTag { namespace, local } = self {
            return descendant_elements(doc, root).into_iter().filter(|&node| {
                (namespace == "*" || doc.element_namespace(node).is_some_and(|name| name.as_str() == namespace))
                    && (local == "*" || doc.element_name(node) == Some(local))
            }).collect();
        }
        if let Self::Classes(classes) = self {
            if classes.is_empty() {
                return Vec::new();
            }
            let quirks = doc.quirks_mode == donnatella_dom::QuirksMode::Quirks;
            return descendant_elements(doc, root)
                .into_iter()
                .filter(|&node| doc.get_attribute(node, "class").is_some_and(|value| {
                    classes.iter().all(|class| value.split(is_html_space).any(|token| {
                        token == class || (quirks && token.eq_ignore_ascii_case(class))
                    }))
                }))
                .collect();
        }
        if matches!(self, Self::MapAreas) {
            return descendant_elements(doc, root).into_iter()
                .filter(|&node| doc.is_html_element(node, "area")).collect();
        }
        if matches!(self, Self::DatalistOptions) {
            return doc.datalist_options(root);
        }
        if self.writable_indices() {
            return doc.select_option_nodes(root);
        }
        if matches!(self, Self::SelectedOptions) {
            return doc.select_options(root).into_iter()
                .filter(|option| option.selected).map(|option| option.node).collect();
        }
        if matches!(self, Self::TableRows) {
            let mut result = Vec::new();
            // Each group keeps tree order. Header rows precede body rows,
            // including direct child rows, and footer rows come last.
            for section in ["thead", "tbody", "tfoot"] {
                for &child in doc.children(root) {
                    match html_name(doc, child) {
                        Some(name) if name == section => {
                            result.extend(Self::SectionRows.members(doc, child));
                        }
                        Some("tr") if section == "tbody" => result.push(child),
                        _ => {}
                    }
                }
            }
            return result;
        }

        doc.children(root)
            .iter()
            .copied()
            .filter(|&child| match (self, html_name(doc, child)) {
                (Self::SectionRows, Some("tr"))
                | (Self::Cells, Some("td" | "th"))
                | (Self::Bodies, Some("tbody")) => true,
                _ => false,
            })
            .collect()
    }
}

pub(super) fn window_named_member(doc: &Document, node: NodeId, name: &str) -> bool {
    doc.content_attribute(node, "id") == Some(name)
        || matches!(html_name(doc, node), Some("embed" | "form" | "img" | "object"))
            && doc.content_attribute(node, "name") == Some(name)
}

fn window_named_members(doc: &Document, name: &str) -> Vec<NodeId> {
    descendant_elements(doc, DOCUMENT_NODE).into_iter()
        .filter(|&node| window_named_member(doc, node, name)).collect()
}

pub(super) fn window_named_collection(
    host: &Rc<DomHost>, name: String, ctx: &mut Context,
) -> JsResult2<JsValue> {
    super::in_document_realm(host, ctx, |ctx| {
        new_collection(&ElCap::new(host.clone(), DOCUMENT_NODE), Collection::WindowNamed(name), ctx)
    })
}

fn collection_names(doc: &Document, node: NodeId) -> [Option<&str>; 2] {
    let id = doc.content_attribute(node, "id");
    let name = if doc.element_namespace(node) == Some(&Namespace::Html) {
        doc.content_attribute(node, "name")
    } else {
        None
    };
    [id, name]
}

fn collection_name_matches(doc: &Document, node: NodeId, name: &str) -> bool {
    collection_names(doc, node).contains(&Some(name))
}

#[derive(Clone, Trace, Finalize, JsData)]
struct CollectionBinding {
    cap: ElementCapture,
    #[unsafe_ignore_trace]
    kind: Collection,
    #[unsafe_ignore_trace]
    cache: Rc<std::cell::RefCell<Option<MemberCache>>>,
}

struct MemberCache {
    document: usize,
    root: NodeId,
    version: u64,
    members: Rc<[NodeId]>,
}

impl CollectionBinding {
    fn for_target(target: &JsObject) -> Self {
        if let Some(collection) = target.downcast_ref::<Self>() {
            return collection.clone();
        }
        let data = target.downcast_ref::<ElementData>().expect("indexed element proxy data");
        let cap = ElCap::from_data(&data);
        let kind = if cap.host.doc.borrow().is_html_element(cap.node, "form") {
            Collection::FormElement
        } else {
            Collection::SelectElement
        };
        Self { cap: cap.capture(), kind, cache: Default::default() }
    }

    fn members(&self) -> Rc<[NodeId]> {
        let cap = self.cap.resolved();
        let doc = cap.host.doc.borrow();
        if !self.kind.cacheable() {
            return self.kind.members(&doc, cap.node).into();
        }
        let key = (Rc::as_ptr(&cap.host) as usize, cap.node, doc.tree_version());
        if let Some(cache) = self.cache.borrow().as_ref() {
            if (cache.document, cache.root, cache.version) == key {
                return cache.members.clone();
            }
        }
        let members: Rc<[NodeId]> = self.kind.members(&doc, cap.node).into();
        *self.cache.borrow_mut() =
            Some(MemberCache { document: key.0, root: key.1, version: key.2, members: members.clone() });
        members
    }

    fn named(&self, name: &str, allow_radio_list: bool) -> Option<CollectionProperty> {
        if name.is_empty() || self.kind.is_node_list() || (allow_radio_list && matches!(self.kind, Collection::SelectElement)) {
            return None;
        }
        let cap = self.cap.resolved();
        let doc = cap.host.doc.borrow();
        let mut matches = self.members().iter().copied().collect::<Vec<_>>().into_iter()
            .filter(|&node| collection_name_matches(&doc, node, name));
        if matches!(self.kind, Collection::FormElement) {
            if let Some(first) = matches.next() {
                return Some(if matches.next().is_some() {
                    CollectionProperty::RadioList(Collection::NamedFormControls(name.to_owned()))
                } else {
                    CollectionProperty::FormName(name.to_owned(), first)
                });
            }
            let mut images = doc.form_images(cap.node).filter(|&node| collection_name_matches(&doc, node, name));
            if let Some(first) = images.next() {
                return Some(if images.next().is_some() {
                    CollectionProperty::RadioList(Collection::NamedFormImages(name.to_owned()))
                } else {
                    CollectionProperty::FormName(name.to_owned(), first)
                });
            }
            return doc.past_form_names(cap.node).iter().find(|(past, _)| past == name)
                .map(|&(_, node)| CollectionProperty::Node(node));
        }
        let first = matches.next()?;
        if allow_radio_list && matches!(self.kind, Collection::FormControls) && matches.next().is_some() {
            return Some(CollectionProperty::RadioList(Collection::NamedFormControls(name.to_owned())));
        }
        Some(CollectionProperty::Node(first))
    }

    fn value(
        &self,
        property: Option<CollectionProperty>,
        missing: JsValue,
        ctx: &mut Context,
    ) -> JsResult2<JsValue> {
        match property {
            Some(CollectionProperty::Node(node)) => node_to_js(&self.cap.resolved().host, node, ctx),
            Some(CollectionProperty::FormName(name, node)) => {
                let cap = self.cap.resolved();
                cap.host.doc.borrow_mut().remember_form_name(cap.node, &name, node);
                node_to_js(&cap.host, node, ctx)
            }
            Some(CollectionProperty::RadioList(kind)) if matches!(self.kind, Collection::FormElement) =>
                cached_form_named_list(&self.cap.resolved(), kind, ctx),
            Some(CollectionProperty::RadioList(kind)) => new_collection(&self.cap.resolved(), kind, ctx),
            None => Ok(missing),
        }
    }
}

#[derive(Trace, Finalize, JsData)]
struct CollectionInterface {
    prototype: JsObject,
    options_prototype: JsObject,
    node_list_prototype: JsObject,
    form_collection_prototype: JsObject,
    radio_list_prototype: JsObject,
    form_named_lists: JsWeakMap,
    form_builtin_properties: JsWeakMap,
    reflect: JsObject,
}

/// Recognize engine-created proxies even when another realm supplies a form
/// or select as an argument to a DOM method in the current realm.
#[derive(Trace, Finalize, JsData)]
struct ProxyTargets(JsWeakMap);

pub(super) fn install_collection_interface(ctx: &mut Context) -> JsResult2<()> {
    let prototype = install_collection_prototype(ctx, "HTMLCollection", false)?;
    let node_list_prototype = install_collection_prototype(ctx, "NodeList", true)?;
    let form_collection_prototype = install_collection_subclass(ctx, "HTMLFormControlsCollection", "HTMLCollection", &prototype)?;
    let options_prototype = install_collection_subclass(ctx, "HTMLOptionsCollection", "HTMLCollection", &prototype)?;
    super::selection::install_collection_mutators(&options_prototype, true, ctx)?;
    let radio_list_prototype = install_collection_subclass(ctx, "RadioNodeList", "NodeList", &node_list_prototype)?;
    let named = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(form_collection_named_item))
        .name(js_string!("namedItem")).length(1).build();
    form_collection_prototype.define_property_or_throw(js_string!("namedItem"), PropertyDescriptor::builder().value(named)
        .writable(true).enumerable(true).configurable(true).build(), ctx)?;
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(radio_list_value)).name(js_string!("get value")).build();
    let set = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(set_radio_list_value)).name(js_string!("set value")).length(1).build();
    radio_list_prototype.define_property_or_throw(js_string!("value"), PropertyDescriptor::builder().get(get).set(set)
        .enumerable(true).configurable(true).build(), ctx)?;
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(options_selected_index))
        .name(js_string!("get selectedIndex")).build();
    let set = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(set_options_selected_index))
        .name(js_string!("set selectedIndex")).length(1).build();
    options_prototype.define_property_or_throw(js_string!("selectedIndex"),
        PropertyDescriptor::builder().get(get).set(set).enumerable(true).configurable(true).build(), ctx)?;
    if !ctx.has_data::<ProxyTargets>() {
        let targets = JsWeakMap::new(ctx);
        ctx.insert_data(ProxyTargets(targets));
    }
    let form_named_lists = JsWeakMap::new(ctx);
    let form_builtin_properties = JsWeakMap::new(ctx);
    let reflect = JsObject::with_null_proto();
    let built_in = ctx.global_object().get(js_string!("Reflect"), ctx)?.as_object().expect("Reflect");
    for name in ["get", "getOwnPropertyDescriptor", "set", "deleteProperty", "defineProperty"] {
        let key = JsString::from(name);
        let function = built_in.get(key.clone(), ctx)?;
        reflect.create_data_property_or_throw(key, function, ctx)?;
    }
    ctx.realm().host_defined_mut().insert(CollectionInterface { prototype, options_prototype, node_list_prototype, form_collection_prototype,
        radio_list_prototype, form_named_lists, form_builtin_properties, reflect });
    Ok(())
}

fn install_collection_subclass(ctx: &mut Context, name: &str, parent_name: &str, parent: &JsObject) -> JsResult2<JsObject> {
    let prototype = JsObject::with_object_proto(ctx.intrinsics());
    prototype.set_prototype(Some(parent.clone()));
    let constructor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|_, _, _| {
        Err(JsNativeError::typ().with_message("Illegal constructor").into())
    })).name(js_string!(name)).constructor(true).build();
    let base = ctx.global_object().get(js_string!(parent_name), ctx)?.as_object();
    constructor.set_prototype(base);
    constructor.define_property_or_throw(js_string!("prototype"), PropertyDescriptor::builder().value(prototype.clone()).build(), ctx)?;
    prototype.define_property_or_throw(js_string!("constructor"), PropertyDescriptor::builder().value(constructor.clone()).writable(true).configurable(true).build(), ctx)?;
    prototype.define_property_or_throw(JsSymbol::to_string_tag(), PropertyDescriptor::builder().value(js_string!(name)).configurable(true).build(), ctx)?;
    ctx.register_global_property(js_string!(name), constructor, boa_engine::property::Attribute::WRITABLE | boa_engine::property::Attribute::CONFIGURABLE)?;
    Ok(prototype)
}

fn install_collection_prototype(ctx: &mut Context, name: &'static str, node_list: bool) -> JsResult2<JsObject> {
    // NodeList.prototype chains from Array.prototype (a deliberate superset
    // of the spec): querySelectorAll/childNodes results are plain arrays
    // rooted below this prototype (see QueryListPrototype), and scripts
    // rely on forEach/map/spread working on them.
    let prototype = if node_list {
        let array_proto = ctx.intrinsics().constructors().array().prototype();
        JsObject::from_proto_and_data(array_proto, boa_engine::builtins::object::OrdinaryObject)
    } else {
        JsObject::with_object_proto(ctx.intrinsics())
    };
    let constructor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|_, _, _| {
        Err(JsNativeError::typ().with_message("Illegal constructor").into())
    })).name(js_string!(name)).constructor(true).build();
    constructor.define_property_or_throw(js_string!("prototype"), PropertyDescriptor::builder().value(prototype.clone()).build(), ctx)?;
    prototype.define_property_or_throw(js_string!("constructor"), PropertyDescriptor::builder().value(constructor.clone()).writable(true).configurable(true).build(), ctx)?;
    prototype.define_property_or_throw(JsSymbol::to_string_tag(), PropertyDescriptor::builder().value(js_string!(name)).configurable(true).build(), ctx)?;
    let length = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(move |this, _, ctx| {
        let slots = collection_receiver(this, node_list, ctx)?;
        Ok((slots.members().len() as u32).into())
    }))
        .name(js_string!("get length")).build();
    prototype.define_property_or_throw(js_string!("length"), PropertyDescriptor::builder().get(length).enumerable(true).configurable(true).build(), ctx)?;
    let item = NativeFunction::from_copy_closure(move |this, args, ctx| {
        collection_item(args, &collection_receiver(this, node_list, ctx)?, ctx)
    });
    let item = FunctionObjectBuilder::new(ctx.realm(), item).name(js_string!("item")).length(1).build();
    prototype.define_property_or_throw(js_string!("item"), PropertyDescriptor::builder().value(item).writable(true).configurable(true).build(), ctx)?;
    let array_prototype = ctx.intrinsics().constructors().array().prototype();
    if node_list {
        for method in ["entries", "keys", "values", "forEach"] {
            let value = array_prototype.get(js_string!(method), ctx)?;
            prototype.define_property_or_throw(js_string!(method), PropertyDescriptor::builder().value(value).writable(true).enumerable(true).configurable(true).build(), ctx)?;
        }
    } else {
        let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(collection_proto_named_item))
            .name(js_string!("namedItem")).length(1).build();
        prototype.define_property_or_throw(js_string!("namedItem"), PropertyDescriptor::builder().value(method).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    }
    let iterator = array_prototype.get(JsSymbol::iterator(), ctx)?;
    prototype.define_property_or_throw(JsSymbol::iterator(), PropertyDescriptor::builder().value(iterator).writable(true).configurable(true).build(), ctx)?;
    ctx.register_global_property(js_string!(name), constructor, boa_engine::property::Attribute::WRITABLE | boa_engine::property::Attribute::CONFIGURABLE)?;
    Ok(prototype)
}

/// Prototype for `querySelectorAll`/`childNodes` results: an intermediate
/// object between the result array and the collection system's
/// `NodeList.prototype`, so `instanceof NodeList` walks the chain. It
/// carries its own `item` because the collection prototype's `item` (like
/// its `length` getter) requires a proxy receiver, which a plain array is
/// not; the array's own `length` data property shadows that getter.
#[derive(Trace, Finalize, JsData)]
struct QueryListPrototype(JsObject);

pub(super) fn install_query_list_prototype(ctx: &mut Context) -> JsResult2<()> {
    let node_list_proto = ctx.realm().host_defined()
        .get::<CollectionInterface>()
        .expect("collection interface")
        .node_list_prototype
        .clone();
    let prototype = JsObject::from_proto_and_data(
        node_list_proto,
        boa_engine::builtins::object::OrdinaryObject,
    );
    let item = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(query_list_item))
        .name(js_string!("item")).length(1).build();
    prototype.define_property_or_throw(js_string!("item"), PropertyDescriptor::builder().value(item).writable(true).configurable(true).build(), ctx)?;
    ctx.realm().host_defined_mut().insert(QueryListPrototype(prototype));
    Ok(())
}

fn query_list_item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let object = this.as_object().ok_or_else(|| JsNativeError::typ().with_message("Invalid NodeList receiver"))?;
    let index = match args.first() {
        Some(v) => v.to_number(ctx)?,
        None => 0.0,
    };
    if !index.is_finite() || index < 0.0 {
        return Ok(JsValue::null());
    }
    let value = object.get(index as u32, ctx)?;
    Ok(if value.is_undefined() { JsValue::null() } else { value })
}

/// Build a `querySelectorAll`/`childNodes` result: an array rooted at the
/// query-list prototype so `instanceof NodeList` holds while array methods
/// (forEach/map/spread) keep working.
pub(super) fn node_list(items: Vec<JsValue>, ctx: &mut Context) -> JsResult2<JsValue> {
    let value = JsValue::from(JsArray::from_iter(items, ctx));
    let prototype = ctx.realm().host_defined().get::<QueryListPrototype>()
        .map(|prototype| prototype.0.clone());
    if let (Some(object), Some(prototype)) = (value.as_object(), prototype) {
        object.set_prototype(Some(prototype));
    }
    Ok(value)
}

fn collection_receiver(this: &JsValue, node_list: bool, ctx: &mut Context) -> JsResult2<CollectionBinding> {
    let error = || JsNativeError::typ().with_message("Invalid DOM collection receiver");
    let object = this.as_object().ok_or_else(error)?;
    let instances = ctx.get_data::<ProxyTargets>().expect("collection proxy targets").0.clone();
    let target = instances.get(&object, ctx)?.as_object().ok_or_else(error)?;
    let data = target.downcast_ref::<CollectionBinding>().ok_or_else(error)?.clone();
    if data.kind.is_node_list() != node_list {
        return Err(error().into());
    }
    Ok(data)
}

pub(super) fn options_receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<ElCap> {
    let data = collection_receiver(this, false, ctx)?;
    if !matches!(data.kind, Collection::SelectOptions) {
        return Err(JsNativeError::typ().with_message("Invalid HTMLOptionsCollection receiver").into());
    }
    Ok(data.cap.resolved())
}

fn options_selected_index(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = options_receiver(this, ctx)?;
    let index = cap.host.doc.borrow().select_index(cap.node);
    Ok(index.into())
}

fn set_options_selected_index(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = options_receiver(this, ctx)?;
    let index = args.first().cloned().unwrap_or_default().to_i32(ctx)?;
    cap.host.doc.borrow_mut().set_select_index(cap.node, index);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}
fn collection_proto_named_item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let data = collection_receiver(this, false, ctx)?;
    required_argument(args)?;
    let name = arg_string(args, 0, ctx)?;
    data.value(data.named(&name, false), JsValue::null(), ctx)
}

fn form_collection_named_item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let data = collection_receiver(this, false, ctx)?;
    if !matches!(data.kind, Collection::FormControls) {
        return Err(JsNativeError::typ().with_message("Invalid HTMLFormControlsCollection receiver").into());
    }
    required_argument(args)?;
    let name = arg_string(args, 0, ctx)?;
    data.value(data.named(&name, true), JsValue::null(), ctx)
}

fn radio_list_receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<CollectionBinding> {
    let data = collection_receiver(this, true, ctx)?;
    if !matches!(data.kind, Collection::NamedFormControls(_) | Collection::NamedFormImages(_)) {
        return Err(JsNativeError::typ().with_message("Invalid RadioNodeList receiver").into());
    }
    Ok(data)
}

fn radio_list_value(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let data = radio_list_receiver(this, ctx)?;
    let cap = data.cap.resolved();
    let doc = cap.host.doc.borrow();
    let value = data.kind.members(&doc, cap.node).into_iter()
        .find(|&node| doc.is_input_type(node, "radio") && doc.input_checked(node))
        .map(|node| doc.get_attribute(node, "value").unwrap_or("on"))
        .unwrap_or("");
    Ok(JsString::from(value).into())
}

fn set_radio_list_value(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let data = radio_list_receiver(this, ctx)?;
    let value = arg_string(args, 0, ctx)?;
    let cap = data.cap.resolved();
    let mut doc = cap.host.doc.borrow_mut();
    let matching = data.kind.members(&doc, cap.node).into_iter().find(|&node| {
        doc.is_input_type(node, "radio") && doc.get_attribute(node, "value").unwrap_or("on") == value
    });
    if let Some(node) = matching {
        doc.set_input_checked(node, true);
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn is_html_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

pub(super) fn tag_collection_ns(cap: &ElCap, namespace: String, local: String, ctx: &mut Context) -> JsResult2<JsValue> {
    new_collection(cap, Collection::QualifiedTag { namespace, local }, ctx)
}

/// The live `childNodes`, `children` and `getElementsByTagName` lists. The
/// first two are the same object every time.
pub(super) fn live_list(cap: &ElCap, list: LiveList, ctx: &mut Context) -> JsResult2<JsValue> {
    let (kind, key) = match list {
        LiveList::ChildNodes => (Collection::ChildNodes, "childNodes"),
        LiveList::Children => (Collection::Children, "children"),
        LiveList::TagName(name) => return new_collection(cap, Collection::TagName(name), ctx),
    };
    let owner = if cap.node == DOCUMENT_NODE {
        cap.host.document_obj.borrow().clone()
    } else {
        Some(element_obj(&cap.host, cap.node, ctx)?)
    };
    match owner {
        Some(owner) => cached_list(&owner, JsString::from(key), cap, kind, ctx),
        None => new_collection(cap, kind, ctx),
    }
}

pub(super) enum LiveList {
    ChildNodes,
    Children,
    TagName(String),
}

pub(super) fn class_collection(cap: &ElCap, name: &str, ctx: &mut Context) -> JsResult2<JsValue> {
    let classes = name.split(is_html_space).filter(|class| !class.is_empty()).map(str::to_owned).collect();
    new_collection(cap, Collection::Classes(classes), ctx)
}

pub(crate) fn labels(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if !cap.host.doc.borrow().is_labelable(cap.node) {
        return Ok(JsValue::null());
    }
    element_collection(cap, "labels", Collection::Labels, ctx)
}

pub(super) fn document_forms(host: &std::rc::Rc<crate::DomHost>, ctx: &mut Context) -> JsResult2<JsValue> {
    let Some(document) = host.document_obj.borrow().clone() else { return Ok(JsValue::null()) };
    let cap = ElCap::new(host.clone(), donnatella_dom::DOCUMENT_NODE);
    associated_collection(&document, &cap, "forms", Collection::Forms, ctx)
}

pub(super) fn install_document_collections(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    for (name, cache_key, collection) in [
        ("anchors", "anchors", DocumentCollection::Anchors),
        ("applets", "applets", DocumentCollection::Applets),
        ("embeds", "embeds", DocumentCollection::Embeds),
        ("plugins", "embeds", DocumentCollection::Embeds),
        ("images", "images", DocumentCollection::Images),
        ("links", "links", DocumentCollection::Links),
        ("scripts", "scripts", DocumentCollection::Scripts),
    ] {
        let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(
            move |this, _, ctx| {
                let invalid = || JsNativeError::typ().with_message("Invalid Document receiver");
                let document = this.as_object().ok_or_else(invalid)?;
                let data = document.downcast_ref::<DocumentData>().ok_or_else(invalid)?;
                let cap = ElCap::new(data.cap.host.clone(), data.cap.document_node);
                associated_collection(&document, &cap, cache_key, Collection::Document(collection), ctx)
            },
        )).name(js_string!(format!("get {name}"))).build();
        super::define_accessor(prototype, name, get.into(), None, ctx)?;
    }
    Ok(())
}

pub(super) fn form_elements(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let kind = if cap.host.doc.borrow().is_html_element(cap.node, "form") {
        Collection::FormControls
    } else {
        Collection::FieldsetControls
    };
    element_collection(cap, "elements", kind, ctx)
}

pub(super) fn form_length(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let length = Collection::FormControls.members(&cap.host.doc.borrow(), cap.node).len();
    Ok((length as u32).into())
}

/// Each member keeps its identity even if its element is adopted into another
/// document realm. One wrapper can expose multiple independent collections.
#[derive(Trace, Finalize, JsData)]
struct AssociatedCollections(JsWeakMap);

fn element_collection(cap: &ElCap, name: &str, kind: Collection, ctx: &mut Context) -> JsResult2<JsValue> {
    let element = element_obj(&cap.host, cap.node, ctx)?;
    associated_collection(&element, cap, name, kind, ctx)
}

fn associated_collection(
    element: &JsObject, cap: &ElCap, name: &str, kind: Collection, ctx: &mut Context,
) -> JsResult2<JsValue> {
    if !ctx.has_data::<AssociatedCollections>() {
        let collection_map = JsWeakMap::new(ctx);
        ctx.insert_data(AssociatedCollections(collection_map));
    }
    let collections = ctx.get_data::<AssociatedCollections>().expect("associated collection cache").0.clone();
    let entries = if let Some(entries) = collections.get(element, ctx)?.as_object() {
        entries
    } else {
        let entries = JsObject::with_null_proto();
        collections.set(element, entries.clone().into(), ctx)?;
        entries
    };
    let key = JsString::from(name);
    let cached = entries.get(key.clone(), ctx)?;
    if !cached.is_undefined() {
        return Ok(cached);
    }
    let list = super::in_document_realm(&cap.host, ctx, |ctx| new_collection(cap, kind, ctx))?;
    entries.create_data_property_or_throw(key, list.clone(), ctx)?;
    Ok(list)
}

fn cached_form_named_list(cap: &ElCap, kind: Collection, ctx: &mut Context) -> JsResult2<JsValue> {
    let key = match &kind {
        Collection::NamedFormControls(name) => JsString::from(format!("controls:{name}")),
        Collection::NamedFormImages(name) => JsString::from(format!("images:{name}")),
        _ => unreachable!("named form lists only"),
    };
    let form = element_obj(&cap.host, cap.node, ctx)?;
    cached_list(&form, key, cap, kind, ctx)
}

/// The list kept under `key` for `owner`, made on first use.
fn cached_list(owner: &JsObject, key: impl Into<boa_engine::property::PropertyKey>, cap: &ElCap, kind: Collection, ctx: &mut Context) -> JsResult2<JsValue> {
    let key = key.into();
    let form = owner.clone();
    let cache = ctx.realm().host_defined().get::<CollectionInterface>()
        .expect("collection interface").form_named_lists.clone();
    let lists = if let Some(lists) = cache.get(&form, ctx)?.as_object() {
        lists
    } else {
        let lists = JsObject::with_null_proto();
        cache.set(&form, lists.clone().into(), ctx)?;
        lists
    };
    let cached = lists.get(key.clone(), ctx)?;
    if !cached.is_undefined() {
        return Ok(cached);
    }
    let list = new_collection(cap, kind, ctx)?;
    lists.create_data_property_or_throw(key, list.clone(), ctx)?;
    Ok(list)
}

fn new_collection(cap: &ElCap, kind: Collection, ctx: &mut Context) -> JsResult2<JsValue> {
    let data = CollectionBinding {
        cap: cap.capture(),
        kind,
        cache: Default::default(),
    };
    let prototype = {
        let realm_data = ctx.realm().host_defined();
        let interface = realm_data.get::<CollectionInterface>().expect("collection interface");
        match data.kind {
            Collection::SelectOptions => &interface.options_prototype,
            Collection::Labels | Collection::ChildNodes => &interface.node_list_prototype,
            Collection::FormControls => &interface.form_collection_prototype,
            Collection::NamedFormControls(_) | Collection::NamedFormImages(_) => &interface.radio_list_prototype,
            _ => &interface.prototype,
        }.clone()
    };
    let target = JsObject::from_proto_and_data(prototype, data);
    Ok(indexed_proxy(target, ctx)?.into())
}

pub(super) fn indexed_proxy(target: JsObject, ctx: &mut Context) -> JsResult2<JsObject> {
    if target.is::<ElementData>() && matches!(CollectionBinding::for_target(&target).kind, Collection::FormElement) {
        // The shared element wrapper installs some built-ins directly on the
        // object. Form names must still take precedence over those properties.
        let properties = JsObject::with_null_proto();
        for key in target.own_property_keys(ctx)? {
            properties.create_data_property_or_throw(key, true, ctx)?;
        }
        let builtins = ctx.realm().host_defined().get::<CollectionInterface>()
            .expect("collection interface").form_builtin_properties.clone();
        builtins.set(&target, properties.into(), ctx)?;
    }
    let proxy: JsObject = JsProxy::builder(target.clone())
        .get(collection_get)
        .has(collection_has)
        .own_keys(collection_own_keys)
        .get_own_property_descriptor(collection_descriptor)
        .set(collection_set)
        .delete_property(collection_delete)
        .define_property(collection_define)
        .prevent_extensions(collection_prevent_extensions)
        .build(ctx)?.into();
    let instances = ctx.get_data::<ProxyTargets>().expect("collection proxy targets").0.clone();
    instances.set(&proxy, target.into(), ctx)?;
    Ok(proxy)
}

pub(super) fn indexed_proxy_target(proxy: &JsObject, ctx: &mut Context) -> Option<JsObject> {
    let instances = ctx.get_data::<ProxyTargets>()?.0.clone();
    instances.get(proxy, ctx).ok()?.as_object()
}

fn collection_prevent_extensions(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    Ok(false.into())
}

fn collection_item(
    args: &[JsValue],
    data: &CollectionBinding,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let index = required_argument(args)?.to_u32(ctx)? as usize;
    data.value(data.members().get(index).copied().map(CollectionProperty::Node), JsValue::null(), ctx)
}

fn collection_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let Some(property) = collection_virtual(&target, &key, ctx)? {
        let data = CollectionBinding::for_target(&target);
        return data.value(Some(property), JsValue::undefined(), ctx);
    }
    reflect_call("get", &args[..3], ctx)
}

fn collection_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if target.has_property(key.clone(), ctx)? {
        return Ok(true.into());
    }
    let data = CollectionBinding::for_target(&target);
    let present = match key {
        PropertyKey::Index(index) => (index.get() as usize) < data.members().len(),
        PropertyKey::String(name) => data.named(&name.to_std_string_escaped(), true).is_some(),
        PropertyKey::Symbol(_) => false,
    };
    Ok(present.into())
}

fn collection_virtual(target: &JsObject, key: &PropertyKey, ctx: &mut Context) -> JsResult2<Option<CollectionProperty>> {
    let data = CollectionBinding::for_target(target);
    Ok(match key {
        PropertyKey::Index(index) => data.members().get(index.get() as usize).copied().map(CollectionProperty::Node),
        PropertyKey::String(name) if !shadows_collection_name(target, &data.kind, key, ctx)? =>
            data.named(&name.to_std_string_escaped(), true),
        _ => None,
    })
}

fn shadows_collection_name(target: &JsObject, kind: &Collection, key: &PropertyKey, ctx: &mut Context) -> JsResult2<bool> {
    if !matches!(kind, Collection::FormElement) {
        return target.has_property(key.clone(), ctx);
    }
    let properties = form_builtin_properties(target, ctx)?.expect("form proxy metadata");
    Ok(target.has_own_property(key.clone(), ctx)? && !properties.has_own_property(key.clone(), ctx)?)
}

fn form_builtin_properties(target: &JsObject, ctx: &mut Context) -> JsResult2<Option<JsObject>> {
    let builtins = ctx.realm().host_defined().get::<CollectionInterface>()
        .expect("collection interface").form_builtin_properties.clone();
    Ok(builtins.get(target, ctx)?.as_object())
}

fn collection_own_keys(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let data = CollectionBinding::for_target(&target);
    let cap = data.cap.resolved();
    let doc = cap.host.doc.borrow();
    let members = data.members();
    let mut keys: Vec<JsValue> = (0..members.len()).map(|i| JsString::from(i.to_string()).into()).collect();
    let names = if matches!(data.kind, Collection::FormElement) {
        let past = doc.past_form_names(cap.node);
        doc.associated_form_elements(cap.node).filter(|&node| !doc.is_input_type(node, "image"))
            .flat_map(|node| collection_names(&doc, node).into_iter().flatten()
                .chain(past.iter().filter(move |(_, element)| *element == node).map(|(name, _)| name.as_str())))
            .map(str::to_owned).collect::<Vec<_>>()
    } else if data.kind.is_node_list() || matches!(data.kind, Collection::SelectElement) {
        Vec::new()
    } else {
        members.iter().flat_map(|&node| collection_names(&doc, node).into_iter().flatten())
            .map(str::to_owned).collect()
    };
    drop(doc);
    let mut seen = std::collections::HashSet::new();
    let mut visible_names = std::collections::HashSet::new();
    for name in names.into_iter().filter(|name| !name.is_empty() && seen.insert(name.clone())) {
        let key: PropertyKey = JsString::from(name).into();
        if matches!(key, PropertyKey::String(_)) && !shadows_collection_name(&target, &data.kind, &key, ctx)? {
            visible_names.insert(key.clone());
            keys.push(key.into());
        }
    }
    keys.extend(target.own_property_keys(ctx)?.into_iter()
        .filter(|key| !visible_names.contains(key)).map(JsValue::from));
    Ok(JsArray::from_iter(keys, ctx).into())
}

pub(super) fn reflect_call(name: &str, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let reflect = ctx.realm().host_defined().get::<CollectionInterface>()
        .expect("collection interface").reflect.clone();
    let function = reflect.get(JsString::from(name), ctx)?.as_callable().expect("Reflect method");
    function.call(&reflect.into(), args, ctx)
}

fn collection_descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let Some(property) = collection_virtual(&target, &key, ctx)? {
        let data = CollectionBinding::for_target(&target);
        let value = data.value(Some(property), JsValue::undefined(), ctx)?;
        let descriptor = JsObject::with_object_proto(ctx.intrinsics());
        descriptor.create_data_property_or_throw(js_string!("value"), value, ctx)?;
        let writable = data.kind.writable_indices() && matches!(key, PropertyKey::Index(_));
        descriptor.create_data_property_or_throw(js_string!("writable"), writable, ctx)?;
        descriptor.create_data_property_or_throw(js_string!("enumerable"), matches!(key, PropertyKey::Index(_)), ctx)?;
        descriptor.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
        return Ok(descriptor.into());
    }
    reflect_call("getOwnPropertyDescriptor", &args[..2], ctx)
}

fn collection_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let PropertyKey::Index(index) = key {
        let data = CollectionBinding::for_target(&target);
        if !data.kind.writable_indices() {
            return Ok(false.into());
        }
        let instances = ctx.get_data::<ProxyTargets>().expect("collection proxy targets").0.clone();
        let receiver = args[3].as_object().map(|receiver| instances.get(&receiver, ctx)).transpose()?;
        if receiver.and_then(|value| value.as_object()) != Some(target) {
            return reflect_call("set", &args[..4], ctx);
        }
        super::selection::set_indexed_option(&data.cap.resolved(), index.get() as usize, &args[2], ctx)?;
        return Ok(true.into());
    }
    if collection_virtual(&target, &key, ctx)?.is_some() { return Ok(false.into()); }
    reflect_call("set", &args[..4], ctx)
}

pub(super) fn select_lookup(
    this: &JsValue, args: &[JsValue], named: bool, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let (host, node) = super::metadata::receiver(this, super::metadata::Interface::Select, ctx)?;
    let data = CollectionBinding { cap: ElCap::new(host, node).capture(), kind: Collection::SelectElement, cache: Default::default() };
    if named {
        required_argument(args)?;
        let name = arg_string(args, 0, ctx)?;
        data.value(data.named(&name, false), JsValue::null(), ctx)
    } else {
        collection_item(args, &data, ctx)
    }
}
fn collection_delete(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if collection_virtual(&target, &key, ctx)?.is_some() { return Ok(false.into()); }
    reflect_call("deleteProperty", &args[..2], ctx)
}
fn collection_define(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if let PropertyKey::Index(index) = key {
        let data = CollectionBinding::for_target(&target);
        if !data.kind.writable_indices() {
            return Ok(false.into());
        }
        let descriptor = args[2].as_object().expect("proxy descriptor");
        if descriptor.has_own_property(js_string!("get"), ctx)?
            || descriptor.has_own_property(js_string!("set"), ctx)?
            || descriptor.get(js_string!("configurable"), ctx)?.as_boolean() == Some(false)
        {
            return Ok(false.into());
        }
        let value = descriptor.get(js_string!("value"), ctx)?;
        super::selection::set_indexed_option(&data.cap.resolved(), index.get() as usize, &value, ctx)?;
        return Ok(true.into());
    }
    if collection_virtual(&target, &key, ctx)?.is_some() { return Ok(false.into()); }
    let result = reflect_call("defineProperty", &args[..3], ctx)?;
    if result.as_boolean() == Some(true) {
        if let Some(properties) = form_builtin_properties(&target, ctx)? {
            properties.delete_property_or_throw(key, ctx)?;
        }
    }
    Ok(result)
}

fn index_in(doc: &Document, parent: NodeId, child: NodeId, kind: Collection) -> JsValue {
    kind.members(doc, parent)
        .iter()
        .position(|&node| node == child)
        .map_or(-1, |index| index as i32)
        .into()
}

/// The HTML table that structurally owns a row or cell.
pub(crate) fn table_of_row_or_cell(doc: &Document, node: NodeId) -> Option<NodeId> {
    let row = match html_name(doc, node)? {
        "tr" => node,
        "td" | "th" => doc.parent(node).filter(|&parent| html_name(doc, parent) == Some("tr"))?,
        _ => return None,
    };
    let parent = doc.parent(row)?;
    match html_name(doc, parent) {
        Some("table") => Some(parent),
        Some("thead" | "tbody" | "tfoot") => doc.parent(parent)
            .filter(|&grandparent| html_name(doc, grandparent) == Some("table")),
        _ => None,
    }
}

fn row_index(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let table = table_of_row_or_cell(&doc, cap.node);
    Ok(table.map_or_else(
        || (-1).into(),
        |table| index_in(&doc, table, cap.node, Collection::TableRows),
    ))
}

fn section_row_index(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(doc.parent(cap.node).map_or_else(
        || (-1).into(),
        |parent| match html_name(&doc, parent) {
            Some("table") => index_in(&doc, parent, cap.node, Collection::TableRows),
            Some("thead" | "tbody" | "tfoot") => index_in(&doc, parent, cap.node, Collection::SectionRows),
            _ => (-1).into(),
        },
    ))
}

fn cell_index(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let row = doc
        .parent(cap.node)
        .filter(|&parent| html_name(&doc, parent) == Some("tr"));
    Ok(row.map_or_else(
        || (-1).into(),
        |row| index_in(&doc, row, cap.node, Collection::Cells),
    ))
}

pub(super) fn required_argument(args: &[JsValue]) -> JsResult2<&JsValue> {
    args.first()
        .ok_or_else(|| JsNativeError::typ().with_message("missing argument").into())
}

fn index_error(ctx: &mut Context) -> JsResult2<JsValue> {
    Err(crate::dom_exception::new_error("IndexSizeError", "Table index is out of bounds", ctx))
}

fn insert_row(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    insert_item(args, cap, ctx, row_collection(cap), "tr")
}

fn insert_cell(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    insert_item(args, cap, ctx, Collection::Cells, "td")
}

fn insert_item(
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
    kind: Collection,
    tag: &str,
) -> JsResult2<JsValue> {
    let index = match args.first().filter(|value| !value.is_undefined()) {
        Some(value) => value.to_i32(ctx)?,
        None => -1,
    };
    let cap = &cap.current();
    let mut doc = cap.host.doc.borrow_mut();
    let members = kind.members(&doc, cap.node);
    if index < -1 || (index >= 0 && index as usize > members.len()) {
        drop(doc);
        return index_error(ctx);
    }
    let new = doc.create_element(tag, Namespace::Html);
    let before = usize::try_from(index)
        .ok()
        .and_then(|index| members.get(index).copied());
    let parent = if matches!(kind, Collection::TableRows) {
        if let Some(node) = before.or_else(|| members.last().copied()) {
            doc.parent(node).expect("table row is a child")
        } else if let Some(body) = Collection::Bodies.members(&doc, cap.node).last() {
            *body
        } else {
            let body = doc.create_element("tbody", Namespace::Html);
            doc.append_child(cap.node, body);
            body
        }
    } else {
        cap.node
    };
    doc.insert_before(parent, new, before);
    drop(doc);
    cap.host.mark_dirty();
    node_to_js(&cap.host, new, ctx)
}

fn delete_row(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    delete_item(args, cap, ctx, row_collection(cap))
}

fn delete_cell(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    delete_item(args, cap, ctx, Collection::Cells)
}

fn delete_item(
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
    kind: Collection,
) -> JsResult2<JsValue> {
    let index = required_argument(args)?.to_i32(ctx)?;
    let cap = &cap.current();
    let mut doc = cap.host.doc.borrow_mut();
    let members = kind.members(&doc, cap.node);
    let element = if index == -1 {
        members.last()
    } else {
        let Some(element) = usize::try_from(index)
            .ok()
            .and_then(|index| members.get(index))
        else {
            drop(doc);
            return index_error(ctx);
        };
        Some(element)
    };
    if let Some(&element) = element {
        doc.detach(element);
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DomHost;

    #[test]
    fn collection_prototypes_are_realm_local_and_proxy_identity_is_shared() {
        let mut ctx = Context::default();
        install_collection_interface(&mut ctx).unwrap();
        install_query_list_prototype(&mut ctx).unwrap();
        let parent_list = node_list(Vec::new(), &mut ctx).unwrap().as_object().unwrap();
        let parent_prototype = parent_list.prototype().unwrap();

        let child_realm = ctx.create_realm().unwrap();
        let parent_realm = ctx.enter_realm(child_realm);
        install_collection_interface(&mut ctx).unwrap();
        install_query_list_prototype(&mut ctx).unwrap();
        let child_list = node_list(Vec::new(), &mut ctx).unwrap().as_object().unwrap();
        assert_ne!(child_list.prototype(), Some(parent_prototype.clone()));

        let doc = donnatella_html::parse("<form id='form'><input></form>");
        let form = doc.get_element_by_id("form").unwrap();
        let host = DomHost::new(doc);
        let cap = ElCap::new(host, form);
        let child_proxy = new_collection(&cap, Collection::FormControls, &mut ctx)
            .unwrap().as_object().unwrap();
        let child_target = indexed_proxy_target(&child_proxy, &mut ctx).unwrap();

        ctx.enter_realm(parent_realm);
        assert_eq!(indexed_proxy_target(&child_proxy, &mut ctx), Some(child_target));
        let next = node_list(Vec::new(), &mut ctx).unwrap().as_object().unwrap();
        assert_eq!(next.prototype(), Some(parent_prototype));
    }
}
