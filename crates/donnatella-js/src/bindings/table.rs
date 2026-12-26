//! HTML table collections and index-based edits.

use super::{arg_string, nf, node_to_js, ElCap, JsResult2};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{builtins::JsProxy, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{js_string, Context, JsData, JsError, JsNativeError, JsValue};
use donnatella_dom::{Document, Namespace, NodeId};

#[derive(Clone, Copy)]
pub(super) enum TablePart {
    Table,
    Section,
    Row,
    Cell,
}

pub(super) fn part(doc: &Document, node: NodeId) -> Option<TablePart> {
    match html_name(doc, node)? {
        "table" => Some(TablePart::Table),
        "thead" | "tbody" | "tfoot" => Some(TablePart::Section),
        "tr" => Some(TablePart::Row),
        "td" | "th" => Some(TablePart::Cell),
        _ => None,
    }
}

fn html_name(doc: &Document, node: NodeId) -> Option<&str> {
    if doc.element_namespace(node) == Some(&Namespace::Html) {
        doc.element_name(node)
    } else {
        None
    }
}

type Binding = fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>;

pub(super) fn install(
    object: &JsObject,
    cap: &ElCap,
    part: TablePart,
    ctx: &mut Context,
) -> JsResult2<()> {
    let function = |binding: Binding, ctx: &mut Context| {
        nf(
            boa_engine::NativeFunction::from_copy_closure_with_captures(binding, cap.clone()),
            ctx,
        )
    };
    let accessor = |name, binding, ctx: &mut Context| {
        let descriptor = PropertyDescriptor::builder()
            .get(function(binding, ctx))
            .configurable(true)
            .build();
        object.define_property_or_throw(js_string!(name), descriptor, ctx)
    };
    let method = |name, binding, ctx: &mut Context| {
        object.create_data_property_or_throw(js_string!(name), function(binding, ctx), ctx)
    };
    let collection = |name, kind, ctx: &mut Context| {
        let descriptor = PropertyDescriptor::builder()
            .value(new_collection(cap, kind, ctx)?)
            .configurable(true)
            .build();
        object.define_property_or_throw(js_string!(name), descriptor, ctx)
    };

    match part {
        TablePart::Table | TablePart::Section => {
            let kind = if matches!(part, TablePart::Table) {
                collection("tBodies", Collection::Bodies, ctx)?;
                Collection::TableRows
            } else {
                Collection::SectionRows
            };
            collection("rows", kind, ctx)?;
            method("insertRow", insert_row, ctx)?;
            method("deleteRow", delete_row, ctx)?;
        }
        TablePart::Row => {
            collection("cells", Collection::Cells, ctx)?;
            accessor("rowIndex", row_index, ctx)?;
            accessor("sectionRowIndex", section_row_index, ctx)?;
            method("insertCell", insert_cell, ctx)?;
            method("deleteCell", delete_cell, ctx)?;
        }
        TablePart::Cell => {
            accessor("cellIndex", cell_index, ctx)?;
        }
    }
    Ok(())
}

/// Install the stable live option collection exposed by HTMLDataListElement.
pub(super) fn install_datalist_options(
    object: &JsObject,
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<()> {
    let descriptor = PropertyDescriptor::builder()
        .value(new_collection(cap, Collection::DatalistOptions, ctx)?)
        .configurable(true)
        .build();
    object
        .define_property_or_throw(js_string!("options"), descriptor, ctx)
        .map(|_| ())
}

#[derive(Clone)]
enum Collection {
    TableRows,
    SectionRows,
    Cells,
    Bodies,
    DatalistOptions,
    Classes(Vec<String>),
}

fn descendant_elements(doc: &Document, root: NodeId) -> Vec<NodeId> {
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
    fn members(&self, doc: &Document, root: NodeId) -> Vec<NodeId> {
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
        if matches!(self, Self::DatalistOptions) {
            return descendant_elements(doc, root)
                .into_iter()
                .filter(|&node| html_name(doc, node) == Some("option"))
                .collect();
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

#[derive(Clone, Trace, Finalize, JsData)]
struct CollectionBinding {
    cap: ElCap,
    #[unsafe_ignore_trace]
    kind: Collection,
}

impl CollectionBinding {
    fn members(&self) -> Vec<NodeId> {
        self.kind
            .members(&self.cap.host.doc.borrow(), self.cap.node)
    }

    fn named(&self, name: &str) -> Option<NodeId> {
        if name.is_empty() {
            return None;
        }
        let doc = self.cap.host.doc.borrow();
        self.kind
            .members(&doc, self.cap.node)
            .into_iter()
            .find(|&node| {
                doc.get_attribute(node, "id") == Some(name)
                    || doc.get_attribute(node, "name") == Some(name)
            })
    }

    fn value(
        &self,
        node: Option<NodeId>,
        missing: JsValue,
        ctx: &mut Context,
    ) -> JsResult2<JsValue> {
        match node {
            Some(node) => node_to_js(&self.cap.host, node, ctx),
            None => Ok(missing),
        }
    }
}

fn is_html_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

pub(super) fn class_collection(cap: &ElCap, name: &str, ctx: &mut Context) -> JsResult2<JsValue> {
    let classes = name.split(is_html_space).filter(|class| !class.is_empty()).map(str::to_owned).collect();
    new_collection(cap, Collection::Classes(classes), ctx)
}

fn new_collection(cap: &ElCap, kind: Collection, ctx: &mut Context) -> JsResult2<JsValue> {
    let data = CollectionBinding {
        cap: cap.clone(),
        kind,
    };
    let target = JsObject::from_proto_and_data(
        ctx.intrinsics().constructors().object().prototype(),
        data.clone(),
    );
    let function =
        |f: fn(&JsValue, &[JsValue], &CollectionBinding, &mut Context) -> JsResult2<JsValue>,
         ctx: &mut Context| {
            nf(
                boa_engine::NativeFunction::from_copy_closure_with_captures(f, data.clone()),
                ctx,
            )
        };
    let length = PropertyDescriptor::builder()
        .get(function(collection_length, ctx))
        .configurable(true)
        .build();
    target.define_property_or_throw(js_string!("length"), length, ctx)?;
    target.create_data_property_or_throw(
        js_string!("item"),
        function(collection_item, ctx),
        ctx,
    )?;
    target.create_data_property_or_throw(
        js_string!("namedItem"),
        function(collection_named_item, ctx),
        ctx,
    )?;
    Ok(JsProxy::builder(target)
        .get(collection_get)
        .has(collection_has)
        .build(ctx)?
        .into())
}

fn collection_length(
    _: &JsValue,
    _: &[JsValue],
    data: &CollectionBinding,
    _: &mut Context,
) -> JsResult2<JsValue> {
    Ok(JsValue::from(data.members().len() as u32))
}

fn collection_item(
    _: &JsValue,
    args: &[JsValue],
    data: &CollectionBinding,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let index = required_argument(args)?.to_u32(ctx)? as usize;
    data.value(data.members().get(index).copied(), JsValue::null(), ctx)
}

fn collection_named_item(
    _: &JsValue,
    args: &[JsValue],
    data: &CollectionBinding,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    required_argument(args)?;
    let name = arg_string(args, 0, ctx)?;
    data.value(data.named(&name), JsValue::null(), ctx)
}

fn collection_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if target.has_property(key.clone(), ctx)? {
        return target.get(key, ctx);
    }
    let data = target
        .downcast_ref::<CollectionBinding>()
        .expect("collection proxy data");
    let node = match key {
        PropertyKey::Index(index) => data.members().get(index.get() as usize).copied(),
        PropertyKey::String(name) => data.named(&name.to_std_string_escaped()),
        PropertyKey::Symbol(_) => None,
    };
    data.value(node, JsValue::undefined(), ctx)
}

fn collection_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("collection proxy target");
    let key = args[1].to_property_key(ctx)?;
    if target.has_property(key.clone(), ctx)? {
        return Ok(true.into());
    }
    let data = target
        .downcast_ref::<CollectionBinding>()
        .expect("collection proxy data");
    let present = match key {
        PropertyKey::Index(index) => (index.get() as usize) < data.members().len(),
        PropertyKey::String(name) => data.named(&name.to_std_string_escaped()).is_some(),
        PropertyKey::Symbol(_) => false,
    };
    Ok(present.into())
}

fn index_in(doc: &Document, parent: NodeId, child: NodeId, kind: Collection) -> JsValue {
    kind.members(doc, parent)
        .iter()
        .position(|&node| node == child)
        .map_or(-1, |index| index as i32)
        .into()
}

fn row_index(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let table = doc
        .parent(cap.node)
        .and_then(|parent| match part(&doc, parent) {
            Some(TablePart::Table) => Some(parent),
            Some(TablePart::Section) => doc
                .parent(parent)
                .filter(|&grandparent| html_name(&doc, grandparent) == Some("table")),
            _ => None,
        });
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
        |parent| match part(&doc, parent) {
            Some(TablePart::Table) => index_in(&doc, parent, cap.node, Collection::TableRows),
            Some(TablePart::Section) => index_in(&doc, parent, cap.node, Collection::SectionRows),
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

fn required_argument(args: &[JsValue]) -> JsResult2<&JsValue> {
    args.first()
        .ok_or_else(|| JsNativeError::typ().with_message("missing argument").into())
}

fn index_error(ctx: &mut Context) -> JsResult2<JsValue> {
    let error = JsNativeError::range()
        .with_message("table index is out of bounds")
        .into_opaque(ctx);
    error.set(js_string!("name"), js_string!("IndexSizeError"), true, ctx)?;
    error.set(js_string!("code"), 1, true, ctx)?;
    Err(JsError::from_opaque(error.into()))
}

fn insert_row(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let kind = if html_name(&cap.host.doc.borrow(), cap.node) == Some("table") {
        Collection::TableRows
    } else {
        Collection::SectionRows
    };
    insert_item(args, cap, ctx, kind, "tr")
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
    let kind = if html_name(&cap.host.doc.borrow(), cap.node) == Some("table") {
        Collection::TableRows
    } else {
        Collection::SectionRows
    };
    delete_item(args, cap, ctx, kind)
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
