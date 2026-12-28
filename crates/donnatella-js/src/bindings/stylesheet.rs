//! CSSOM objects for stylesheets associated with document elements.

use std::collections::BTreeMap;
use std::rc::Rc;

use boa_engine::gc::GcRefCell;
use boa_engine::object::builtins::JsArray;
use donnatella_css::{Rule, parse_stylesheet, tokens_to_string, values};
use donnatella_dom::NodeId;
use donnatella_render::AuthorSheet;

use super::{
    Context, DocumentData, ElCap, Finalize, FunctionObjectBuilder, JsData, JsNativeError, JsObject,
    JsResult2, JsString, JsValue, NativeFunction, PropertyDescriptor, Trace, indexed_list,
    js_string, metadata, table,
};
use crate::DomHost;

#[derive(Default, Trace, Finalize)]
pub(super) struct DocumentSheets {
    list: Option<JsObject>,
    sheets: BTreeMap<NodeId, JsObject>,
}

#[derive(Trace, Finalize, JsData)]
struct Interfaces {
    sheet: JsObject,
    sheets: JsObject,
    rule: JsObject,
    style_rule: JsObject,
    media_rule: JsObject,
    rules: JsObject,
}

#[derive(Trace, Finalize, JsData)]
struct Sheet {
    document: JsObject,
    node: NodeId,
    revision: u64,
    #[unsafe_ignore_trace]
    source: AuthorSheet,
    href: Option<String>,
    css: String,
    origin_clean: bool,
    title: Option<String>,
    rules: GcRefCell<Option<JsObject>>,
}

#[derive(Trace, Finalize, JsData)]
struct RuleData {
    sheet: JsObject,
    css: String,
    kind: u32,
    selector: Option<String>,
}

#[derive(Trace, Finalize, JsData)]
enum List {
    Sheets {
        document: JsObject,
        entries: GcRefCell<Vec<JsObject>>,
    },
    Rules(usize),
}

fn getter(
    prototype: &JsObject,
    name: &str,
    get: boa_engine::native_function::NativeFunctionPointer,
    ctx: &mut Context,
) -> JsResult2<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(get))
        .name(js_string!(format!("get {name}")))
        .build();
    super::define_accessor(prototype, name, get.into(), None, ctx)
}

fn interface(name: &str, parent: Option<JsObject>, ctx: &mut Context) -> JsResult2<JsObject> {
    let prototype = if let Some(parent) = parent {
        JsObject::from_proto_and_data(parent, boa_engine::builtins::object::OrdinaryObject)
    } else {
        JsObject::with_object_proto(ctx.intrinsics())
    };
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, _, _| {
            Err(JsNativeError::typ()
                .with_message("Illegal constructor")
                .into())
        }),
    )
    .name(js_string!(name))
    .constructor(true)
    .build();
    if let Some(parent) = prototype
        .prototype()
        .filter(|parent| *parent != ctx.intrinsics().constructors().object().prototype())
    {
        let parent_constructor = parent.get(js_string!("constructor"), ctx)?.as_object();
        constructor.set_prototype(parent_constructor);
    }
    super::install_event_constructor(name, &prototype, &constructor, ctx)?;
    Ok(prototype)
}

pub(super) fn install(ctx: &mut Context) -> JsResult2<()> {
    let base = interface("StyleSheet", None, ctx)?;
    let sheet = interface("CSSStyleSheet", Some(base.clone()), ctx)?;
    let sheets = interface("StyleSheetList", None, ctx)?;
    let rule = interface("CSSRule", None, ctx)?;
    let style_rule = interface("CSSStyleRule", Some(rule.clone()), ctx)?;
    let media_rule = interface("CSSMediaRule", Some(rule.clone()), ctx)?;
    let rules = interface("CSSRuleList", None, ctx)?;

    getter(
        &base,
        "type",
        |this, _, _| {
            sheet_object(this)?;
            Ok(js_string!("text/css").into())
        },
        ctx,
    )?;
    getter(
        &base,
        "href",
        |this, _, _| {
            Ok(nullable_string(
                sheet_object(this)?.borrow().data().href.as_deref(),
            ))
        },
        ctx,
    )?;
    getter(&base, "title", sheet_title, ctx)?;
    getter(&base, "ownerNode", sheet_owner, ctx)?;
    getter(
        &base,
        "parentStyleSheet",
        |this, _, _| {
            sheet_object(this)?;
            Ok(JsValue::null())
        },
        ctx,
    )?;
    getter(
        &sheet,
        "ownerRule",
        |this, _, _| {
            sheet_object(this)?;
            Ok(JsValue::null())
        },
        ctx,
    )?;
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(sheet_disabled))
        .name(js_string!("get disabled"))
        .build();
    let set =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(set_sheet_disabled))
            .name(js_string!("set disabled"))
            .length(1)
            .build();
    super::define_accessor(&base, "disabled", get.into(), Some(set.into()), ctx)?;
    for name in ["cssRules", "rules"] {
        getter(&sheet, name, sheet_rules, ctx)?;
    }
    getter(
        &rule,
        "cssText",
        |this, _, _| Ok(JsString::from(rule_object(this)?.borrow().data().css.as_str()).into()),
        ctx,
    )?;
    getter(
        &rule,
        "type",
        |this, _, _| Ok(rule_object(this)?.borrow().data().kind.into()),
        ctx,
    )?;
    getter(
        &rule,
        "parentRule",
        |this, _, _| {
            rule_object(this)?;
            Ok(JsValue::null())
        },
        ctx,
    )?;
    getter(
        &rule,
        "parentStyleSheet",
        |this, _, _| Ok(rule_object(this)?.borrow().data().sheet.clone().into()),
        ctx,
    )?;
    getter(
        &style_rule,
        "selectorText",
        |this, _, _| {
            Ok(nullable_string(
                rule_object(this)?.borrow().data().selector.as_deref(),
            ))
        },
        ctx,
    )?;

    for prototype in [&sheets, &rules] {
        getter(prototype, "length", list_length, ctx)?;
        let item = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(list_item))
            .name(js_string!("item"))
            .length(1)
            .build();
        prototype.define_property_or_throw(
            js_string!("item"),
            PropertyDescriptor::builder()
                .value(item)
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    let document = super::parser::document_prototype(ctx).expect("Document prototype");
    getter(&document, "styleSheets", document_style_sheets, ctx)?;
    for element in [metadata::Interface::Style, metadata::Interface::Link] {
        let prototype = element.prototype(ctx).expect("stylesheet owner prototype");
        metadata::install_accessors(&prototype, element, &[("sheet", element_sheet, None)], ctx)?;
    }
    ctx.realm().host_defined_mut().insert(Interfaces {
        sheet,
        sheets,
        rule,
        style_rule,
        media_rule,
        rules,
    });
    Ok(())
}

fn nullable_string(value: Option<&str>) -> JsValue {
    value.map_or_else(JsValue::null, |value| JsString::from(value).into())
}

fn sheet_object(this: &JsValue) -> JsResult2<JsObject<Sheet>> {
    this.as_object()
        .and_then(|object| object.downcast::<Sheet>().ok())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Invalid CSSStyleSheet receiver")
                .into()
        })
}

fn rule_object(this: &JsValue) -> JsResult2<JsObject<RuleData>> {
    this.as_object()
        .and_then(|object| object.downcast::<RuleData>().ok())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Invalid CSSRule receiver")
                .into()
        })
}

fn document_host(document: &JsObject) -> Rc<DomHost> {
    document
        .downcast_ref::<DocumentData>()
        .expect("sheet document")
        .cap
        .host
        .clone()
}

impl Sheet {
    fn current(&self, host: &DomHost) -> bool {
        let doc = host.doc.borrow();
        doc.stylesheet_revision(self.node) == self.revision
            && donnatella_render::stylesheet_candidate(&doc, self.node).as_ref()
                == Some(&self.source)
    }
}

fn sheet_owner(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let object = sheet_object(this)?;
    let borrowed = object.borrow();
    let sheet = borrowed.data();
    let host = document_host(&sheet.document);
    if !sheet.current(&host) {
        return Ok(JsValue::null());
    }
    let node = sheet.node;
    drop(borrowed);
    super::node_to_js(&host, node, ctx)
}

fn sheet_title(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    let object = sheet_object(this)?;
    let borrowed = object.borrow();
    let sheet = borrowed.data();
    let host = document_host(&sheet.document);
    if !sheet.current(&host) {
        return Ok(nullable_string(sheet.title.as_deref()));
    }
    let doc = host.doc.borrow();
    Ok(nullable_string(
        doc.content_attribute(sheet.node, "title")
            .filter(|title| !title.is_empty()),
    ))
}

fn sheet_disabled(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    let object = sheet_object(this)?;
    let borrowed = object.borrow();
    let sheet = borrowed.data();
    let host = document_host(&sheet.document);
    let disabled = sheet.current(&host) && {
        let doc = host.doc.borrow();
        doc.style_element_disabled(sheet.node)
            || doc.has_attribute(sheet.node, "disabled")
                && matches!(sheet.source, AuthorSheet::Linked { .. })
    };
    Ok(disabled.into())
}

fn set_sheet_disabled(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    let object = sheet_object(this)?;
    let borrowed = object.borrow();
    let sheet = borrowed.data();
    let host = document_host(&sheet.document);
    if sheet.current(&host) {
        let disabled = args.first().is_some_and(JsValue::to_boolean);
        let mut doc = host.doc.borrow_mut();
        doc.set_associated_sheet_disabled(sheet.node, disabled);
        drop(doc);
        host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn element_sheet(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    super::in_document_realm(&cap.host, ctx, |ctx| {
        let document = super::document_object(&cap.host, ctx)?;
        let source = donnatella_render::stylesheet_candidate(&cap.host.doc.borrow(), cap.node);
        let Some(source) = source else {
            return Ok(JsValue::null());
        };
        Ok(
            associated_sheet(&document, &cap.host, cap.node, source, ctx)?
                .map_or_else(JsValue::null, Into::into),
        )
    })
}

fn associated_sheet(
    document: &JsObject,
    host: &DomHost,
    node: NodeId,
    source: AuthorSheet,
    ctx: &mut Context,
) -> JsResult2<Option<JsObject>> {
    let (revision, title, disabled) = {
        let doc = host.doc.borrow();
        let title = doc
            .content_attribute(node, "title")
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        (
            doc.stylesheet_revision(node),
            title,
            doc.has_attribute(node, "disabled"),
        )
    };
    let data = document
        .downcast_ref::<DocumentData>()
        .expect("sheet document");
    if let Some(sheet) = data.sheets.borrow().sheets.get(&node).filter(|sheet| {
        let sheet = sheet.downcast_ref::<Sheet>().expect("associated sheet");
        sheet.source == source && sheet.revision == revision
    }) {
        return Ok(Some(sheet.clone()));
    }
    let (css, href, origin_clean) = match &source {
        AuthorSheet::Inline { text, .. } => (text.clone(), None, true),
        AuthorSheet::Linked { url } => {
            if disabled {
                return Ok(None);
            }
            let Some(resource) = host.cached_stylesheet_resource(url) else {
                return Ok(None);
            };
            (
                resource.text,
                Some(url.clone()),
                resource.origin_clean && !host.opaque_origin.get(),
            )
        }
    };
    let prototype = ctx
        .realm()
        .host_defined()
        .get::<Interfaces>()
        .expect("stylesheet interface")
        .sheet
        .clone();
    let sheet = JsObject::from_proto_and_data(
        prototype,
        Sheet {
            document: document.clone(),
            node,
            revision,
            source,
            href,
            css,
            origin_clean,
            title,
            rules: GcRefCell::default(),
        },
    );
    data.sheets.borrow_mut().sheets.insert(node, sheet.clone());
    Ok(Some(sheet))
}

fn document_style_sheets(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let document = this
        .as_object()
        .filter(|document| document.is::<DocumentData>())
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid Document receiver"))?;
    let host = document_host(&document);
    super::in_document_realm(&host, ctx, |ctx| {
        let data = document
            .downcast_ref::<DocumentData>()
            .expect("stylesheet document");
        if let Some(list) = &data.sheets.borrow().list {
            return Ok(list.clone().into());
        }
        let prototype = ctx
            .realm()
            .host_defined()
            .get::<Interfaces>()
            .expect("stylesheet interface")
            .sheets
            .clone();
        let target = JsObject::from_proto_and_data(
            prototype,
            List::Sheets {
                document: document.clone(),
                entries: GcRefCell::default(),
            },
        );
        let list = indexed_list::wrap_with(
            &target,
            |builder| {
                builder
                    .get(list_get)
                    .has(list_has)
                    .own_keys(list_keys)
                    .get_own_property_descriptor(list_descriptor)
            },
            ctx,
        )?;
        data.sheets.borrow_mut().list = Some(list.clone());
        Ok(list.into())
    })
}

fn refresh_list(target: &JsObject, ctx: &mut Context) -> JsResult2<usize> {
    let (document, previous) = {
        let data = target
            .downcast_ref::<List>()
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid stylesheet list receiver"))?;
        match &*data {
            List::Sheets { document, entries } => (document.clone(), entries.borrow().clone()),
            List::Rules(length) => return Ok(*length),
        }
    };
    let host = document_host(&document);
    let candidates = donnatella_render::stylesheet_candidates(&host.doc.borrow());
    super::in_document_realm(&host, ctx, |ctx| {
        let mut sheets = Vec::new();
        let mut current_nodes = Vec::new();
        for (node, source) in candidates {
            if let Some(sheet) = associated_sheet(&document, &host, node, source, ctx)? {
                sheets.push(sheet);
                current_nodes.push(node);
            }
        }
        let length = sheets.len();
        if sheets != previous {
            indexed_list::set_indices(target, &sheets, previous.len(), ctx)?;
            let data = target.downcast_ref::<List>().expect("stylesheet list");
            if let List::Sheets { entries, .. } = &*data {
                *entries.borrow_mut() = sheets;
            }
        }
        let data = document
            .downcast_ref::<DocumentData>()
            .expect("stylesheet document");
        current_nodes.sort_unstable();
        data.sheets
            .borrow_mut()
            .sheets
            .retain(|node, _| current_nodes.binary_search(node).is_ok());
        Ok(length)
    })
}

fn list_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("stylesheet list");
    if matches!(
        args[1].to_property_key(ctx)?,
        boa_engine::property::PropertyKey::Index(_)
    ) {
        refresh_list(&target, ctx)?;
    }
    table::reflect_call("get", args, ctx)
}

fn list_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("stylesheet list");
    let key = args[1].to_property_key(ctx)?;
    if matches!(key, boa_engine::property::PropertyKey::Index(_)) {
        refresh_list(&target, ctx)?;
    }
    Ok(target.has_property(key, ctx)?.into())
}

fn list_keys(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("stylesheet list");
    refresh_list(&target, ctx)?;
    let keys = target.own_property_keys(ctx)?;
    Ok(JsArray::from_iter(keys.into_iter().map(JsValue::from), ctx).into())
}

fn list_descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("stylesheet list");
    if matches!(
        args[1].to_property_key(ctx)?,
        boa_engine::property::PropertyKey::Index(_)
    ) {
        refresh_list(&target, ctx)?;
    }
    table::reflect_call("getOwnPropertyDescriptor", args, ctx)
}

fn list_length(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = indexed_list::target(this, ctx)?
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid stylesheet list receiver"))?;
    Ok((refresh_list(&target, ctx)? as u32).into())
}

fn list_item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = indexed_list::target(this, ctx)?
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid stylesheet list receiver"))?;
    let index = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("Missing index"))?
        .to_u32(ctx)?;
    if (index as usize) < refresh_list(&target, ctx)? {
        return target.get(index, ctx);
    }
    Ok(JsValue::null())
}

fn sheet_rules(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let object = sheet_object(this)?;
    let borrowed = object.borrow();
    let sheet = borrowed.data();
    if !sheet.origin_clean {
        return Err(crate::dom_exception::new_error(
            "SecurityError",
            "Stylesheet response is not origin-clean",
            ctx,
        ));
    }
    if let Some(rules) = &*sheet.rules.borrow() {
        return Ok(rules.clone().into());
    }
    let host = document_host(&sheet.document);
    super::in_document_realm(&host, ctx, |ctx| {
        let parent = this.as_object().expect("stylesheet");
        let (rule, style_rule, media_rule, rules) = {
            let realm = ctx.realm().host_defined();
            let prototypes = realm.get::<Interfaces>().expect("stylesheet interface");
            (
                prototypes.rule.clone(),
                prototypes.style_rule.clone(),
                prototypes.media_rule.clone(),
                prototypes.rules.clone(),
            )
        };
        let values: Vec<_> = parse_stylesheet(&sheet.css)
            .rules
            .iter()
            .map(|item| {
                let (prototype, kind, selector) = match item {
                    Rule::Qualified(qualified) => (
                        &style_rule,
                        1,
                        Some(tokens_to_string(&qualified.prelude).trim().to_owned()),
                    ),
                    Rule::At(at) if at.name == "media" => (&media_rule, 4, None),
                    Rule::At(at) if at.name == "import" => (&rule, 3, None),
                    Rule::At(at) if at.name == "font-face" => (&rule, 5, None),
                    Rule::At(at) if at.name == "keyframes" => (&rule, 7, None),
                    Rule::At(at) if at.name == "namespace" => (&rule, 10, None),
                    Rule::At(at) if at.name == "supports" => (&rule, 12, None),
                    Rule::At(_) => (&rule, 0, None),
                };
                let css = if let (Rule::Qualified(qualified), Some(selector)) = (item, &selector) {
                    let mut css = format!("{selector} {{ ");
                    for declaration in &qualified.block {
                        values::serialize_declaration(declaration, &mut css);
                    }
                    css.push('}');
                    css
                } else {
                    let mut css = String::new();
                    values::serialize_rule(item, &mut css);
                    css.trim().to_owned()
                };
                JsObject::from_proto_and_data(
                    prototype.clone(),
                    RuleData {
                        sheet: parent.clone(),
                        css,
                        kind,
                        selector,
                    },
                )
            })
            .collect();
        let target = JsObject::from_proto_and_data(rules, List::Rules(values.len()));
        indexed_list::set_indices(&target, &values, 0, ctx)?;
        let list = indexed_list::wrap(&target, ctx)?;
        *sheet.rules.borrow_mut() = Some(list.clone());
        Ok(list.into())
    })
}
