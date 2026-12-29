//! The live read-only CSSOM view of an element or its pseudo-element.

use std::collections::BTreeSet;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsProxyBuilder;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsArgs, JsData, JsNativeError, JsResult, JsString, JsValue};
use donnatella_css::selector::{PseudoElement, parse_pseudo_element_selector};
use donnatella_dom::DOCUMENT_NODE;
use donnatella_layout::box_tree::Display;

use crate::bindings::{ElCap, ElementCapture};
use crate::geometry::ElementBox;

use super::{computed_value, css_name, resolved_color, text};

#[derive(Clone)]
enum Query {
    Element,
    Pseudo(PseudoElement),
    Invalid,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct View {
    element: ElementCapture,
    #[unsafe_ignore_trace]
    query: Query,
}

pub(crate) fn computed(element: ElCap, pseudo: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    let query = if pseudo.is_null_or_undefined() {
        Query::Element
    } else {
        let text = text(pseudo, ctx)?;
        if text.starts_with(':') {
            parse_pseudo_element_selector(&text).map_or(Query::Invalid, Query::Pseudo)
        } else {
            Query::Element
        }
    };
    let view = View {
        element: element.capture(),
        query,
    };
    let target = JsObject::from_proto_and_data(Some(super::declaration_prototype(ctx)?), view.clone());
    let get = NativeFunction::from_copy_closure_with_captures(
        |_, args, view: &View, ctx| {
            let name = text(args.get_or_undefined(0), ctx)?;
            let normalized = if name.starts_with("--") {
                name
            } else {
                name.to_ascii_lowercase()
            };
            Ok(JsString::from(view.value(&normalized)).into())
        },
        view.clone(),
    );
    let item = NativeFunction::from_copy_closure_with_captures(
        |_, args, view: &View, ctx| {
            let index = args.get_or_undefined(0).to_u32(ctx)? as usize;
            let names = view.names();
            Ok(JsString::from(names.get(index).map_or("", String::as_str)).into())
        },
        view,
    );
    for (name, method) in [
        ("getPropertyValue", get),
        ("item", item),
        (
            "getPropertyPriority",
            NativeFunction::from_fn_ptr(empty_string),
        ),
        ("setProperty", NativeFunction::from_fn_ptr(read_only)),
        ("removeProperty", NativeFunction::from_fn_ptr(read_only)),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), method).build();
        target.create_data_property_or_throw(JsString::from(name), function, ctx)?;
    }
    let proxy = JsProxyBuilder::new(target)
        .get(get_trap)
        .has(has_trap)
        .set(read_only)
        .build(ctx)?;
    Ok(JsObject::from(proxy).into())
}

fn empty_string(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::default().into())
}

fn read_only(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Err(crate::dom_exception::new_error(
        "NoModificationAllowedError",
        "Computed styles are read-only",
        ctx,
    ))
}

fn get_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Missing computed style target"))?;
    let key = args.get_or_undefined(1);
    let property = key.to_property_key(ctx)?;
    if key.is_symbol() || target.has_property(property.clone(), ctx)? {
        return target.get(property, ctx);
    }
    let view = target
        .downcast_ref::<View>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid computed style target"))?
        .clone();
    let name = text(key, ctx)?;
    if name == "length" {
        return Ok((view.names().len() as u32).into());
    }
    if name == "cssText" {
        return Ok(JsString::default().into());
    }
    if let Ok(index) = name.parse::<usize>() {
        let names = view.names();
        return Ok(names.get(index).map_or_else(JsValue::undefined, |name| {
            JsString::from(name.as_str()).into()
        }));
    }
    Ok(JsString::from(view.value(&css_name(&name))).into())
}

fn has_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Missing computed style target"))?;
    let key = args.get_or_undefined(1);
    if target.has_own_property(key.to_property_key(ctx)?, ctx)? {
        return Ok(true.into());
    }
    if key.is_symbol() {
        return Ok(false.into());
    }
    let view = target
        .downcast_ref::<View>()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid computed style target"))?
        .clone();
    let name = text(key, ctx)?;
    if matches!(name.as_str(), "length" | "cssText")
        || (matches!(name.as_str(), "overscroll-behavior" | "overscrollBehavior")
            || donnatella_css::inset::properties(&css_name(&name)).is_some())
            && !matches!(view.query, Query::Invalid)
    {
        return Ok(true.into());
    }
    if target.has_property(key.to_property_key(ctx)?, ctx)?
        || donnatella_css::properties::is_property(&css_name(&name))
    {
        return Ok(true.into());
    }
    let names = view.names();
    let supported = match name.parse::<usize>() {
        Ok(index) => index < names.len(),
        Err(_) => names.binary_search(&css_name(&name)).is_ok(),
    };
    Ok(supported.into())
}

const INITIAL: &[(&str, &str)] = &[
    ("background-color", "transparent"),
    ("background-image", "none"),
    ("border-top-color", "currentcolor"),
    ("border-right-color", "currentcolor"),
    ("border-bottom-color", "currentcolor"),
    ("border-left-color", "currentcolor"),
    ("border-top-style", "none"),
    ("border-right-style", "none"),
    ("border-bottom-style", "none"),
    ("border-left-style", "none"),
    ("box-sizing", "content-box"),
    ("color", "black"),
    ("content", "normal"),
    ("content-visibility", "visible"),
    ("cursor", "auto"),
    ("counter-increment", "none"),
    ("counter-reset", "none"),
    ("counter-set", "none"),
    ("display", "inline"),
    ("float", "none"),
    ("font-family", "sans-serif"),
    ("font-size", "16px"),
    ("height", "auto"),
    ("line-height", "normal"),
    ("list-style-position", "outside"),
    ("list-style-type", "disc"),
    ("max-height", "none"),
    ("max-width", "none"),
    ("min-height", "auto"),
    ("min-width", "auto"),
    ("opacity", "1"),
    ("overscroll-behavior-x", "auto"),
    ("overscroll-behavior-y", "auto"),
    ("overscroll-behavior-inline", "auto"),
    ("overscroll-behavior-block", "auto"),
    ("position", "static"),
    ("top", "auto"),
    ("right", "auto"),
    ("bottom", "auto"),
    ("left", "auto"),
    ("inset-block-start", "auto"),
    ("inset-block-end", "auto"),
    ("inset-inline-start", "auto"),
    ("inset-inline-end", "auto"),
    ("text-align", "start"),
    ("transform", "none"),
    ("visibility", "visible"),
    ("white-space", "normal"),
    ("width", "auto"),
    ("writing-mode", "horizontal-tb"),
];

impl View {
    fn accessible_element(&self) -> Option<ElCap> {
        if matches!(self.query, Query::Invalid) {
            return None;
        }
        let element = self.element.resolved();
        let doc = element.host.doc.borrow();
        if !element.host.has_browsing_context.get()
            || !doc.is_live_node(element.node)
            || !std::iter::successors(Some(element.node), |&node| doc.flat_parent(node))
                .any(|node| node == DOCUMENT_NODE)
            || matches!(&self.query, Query::Pseudo(pseudo) if pseudo.is_details_content()
                && !doc.is_html_element(element.node, "details"))
        {
            return None;
        }
        drop(doc);

        let mut realm = crate::bindings::document_realm(&element.host);
        while let Some(window) = realm
            .as_ref()
            .and_then(crate::window_proxy::WindowProxy::in_realm)
        {
            if window.is_top_level() {
                break;
            }
            let (owner, container) = window.container_element()?;
            if !owner.element_boxes().contains_key(&container) {
                return None;
            }
            realm = crate::bindings::document_realm(&owner);
        }
        Some(element)
    }

    fn names(&self) -> Vec<String> {
        let Some(element) = self.accessible_element() else {
            return Vec::new();
        };
        element.host.element_boxes();
        let geometry = element.host.geometry.borrow();
        let style = match &self.query {
            Query::Pseudo(pseudo) => geometry.pseudo_styles.get(&(element.node, pseudo.clone())),
            _ => geometry.styles.get(&element.node),
        };
        let mut names: BTreeSet<_> = INITIAL.iter().chain(&donnatella_css::table_values::INITIAL)
            .map(|(name, _)| *name).collect();
        if let Some(style) = style {
            names.extend(
                style
                    .props
                    .keys()
                    .chain(style.custom.keys())
                    .map(String::as_str),
            );
        }
        names.into_iter().map(str::to_owned).collect()
    }

    fn value(&self, name: &str) -> String {
        let Some(element) = self.accessible_element() else {
            return String::new();
        };
        match &self.query {
            Query::Pseudo(pseudo) => pseudo_value(&element, pseudo, name),
            Query::Element => computed_value(&element, name),
            Query::Invalid => String::new(),
        }
    }
}

fn pseudo_value(element: &ElCap, pseudo: &PseudoElement, name: &str) -> String {
    element.host.element_boxes();
    let geometry = element.host.geometry.borrow();
    let key = (element.node, pseudo.clone());
    let style = geometry.pseudo_styles.get(&key);
    if name == "background-image" {
        return donnatella_render::computed_background_image(&element.host.doc.borrow(), style);
    }
    let origin = geometry.styles.get(&element.node);
    let parent = match pseudo {
        PseudoElement::Backdrop => None,
        PseudoElement::DetailsContentBefore | PseudoElement::DetailsContentAfter => geometry
            .pseudo_styles
            .get(&(element.node, PseudoElement::DetailsContent))
            .or(origin),
        _ => origin,
    };
    if name.starts_with("--") {
        return style
            .or(parent)
            .and_then(|style| style.custom.get(name))
            .cloned()
            .unwrap_or_default();
    }
    let name = style
        .or(parent)
        .and_then(|style| style.physical_box_property(name))
        .unwrap_or(name);
    let declared = style.and_then(|style| style.get(name)).or_else(|| {
        donnatella_css::cascade::is_inherited_property(name)
            .then(|| parent?.get(name))
            .flatten()
    });
    let initial = INITIAL
        .iter()
        .chain(&donnatella_css::table_values::INITIAL)
        .find(|(property, _)| *property == name)
        .map_or("", |(_, value)| *value);
    let file_button = *pseudo == PseudoElement::FileSelectorButton
        && element.host.doc.borrow().is_input_type(element.node, "file");
    let display = style
        .and_then(|style| style.get("display"))
        .unwrap_or(if file_button { "inline-block" } else { "inline" });
    if name == "display" {
        let parent_display = parent.and_then(|style| style.get("display"));
        if display == "inline"
            && (matches!(
                parent_display,
                Some("flex" | "inline-flex" | "grid" | "inline-grid")
            ) || style.is_some_and(|style| {
                matches!(style.get("position"), Some("absolute" | "fixed"))
                    || matches!(style.get("float"), Some("left" | "right"))
            }))
        {
            return "block".into();
        }
        return display.into();
    }
    if name == "color" || name.ends_with("-color") {
        let fallback = match name {
            "color" => initial,
            "background-color" => "transparent",
            _ => "currentcolor",
        };
        let value = declared.unwrap_or(fallback);
        let current = style
            .and_then(|style| style.get("color"))
            .filter(|color| !color.eq_ignore_ascii_case("currentcolor"))
            .or_else(|| parent.and_then(|style| style.get("color")))
            .unwrap_or("black");
        return resolved_color(if value.eq_ignore_ascii_case("currentcolor") {
            current
        } else {
            value
        })
        .unwrap_or_else(|| value.to_owned());
    }
    if !matches!(display, "contents" | "none") {
        if let Some(rect) = geometry.pseudo_boxes.get(&key) {
            if let Some(used) = used_value(rect, name) {
                return used;
            }
        }
    }
    if name == "content"
        && declared.is_none()
        && matches!(
            pseudo,
            PseudoElement::Before
                | PseudoElement::After
                | PseudoElement::DetailsContentBefore
                | PseudoElement::DetailsContentAfter
        )
    {
        return "none".into();
    }
    if declared.is_none()
        && (name.starts_with("margin-")
            || name.starts_with("padding-")
            || name.starts_with("border-") && name.ends_with("-width"))
    {
        return "0px".into();
    }
    let value = declared.unwrap_or(initial);
    if name == "writing-mode" {
        value.to_ascii_lowercase()
    } else {
        value.to_owned()
    }
}

fn used_value(rect: &ElementBox, name: &str) -> Option<String> {
    let side = |value| {
        ["top", "right", "bottom", "left"]
            .iter()
            .position(|&side| side == value)
    };
    let value = match name {
        "width" | "height" if matches!(rect.display, None | Some(Display::Inline)) => return None,
        "width" => {
            if rect.border_box {
                rect.unzoomed(rect.width)
            } else {
                rect.content_width()
            }
        }
        "height" => {
            if rect.border_box {
                rect.unzoomed(rect.height)
            } else {
                rect.content_height()
            }
        }
        name if name.starts_with("padding-") => rect.padding[side(name.strip_prefix("padding-")?)?],
        name if name.starts_with("margin-") => rect.margin[side(name.strip_prefix("margin-")?)?],
        name => {
            let border = name.strip_prefix("border-")?;
            if let Some(edge) = border.strip_suffix("-style") {
                return Some(rect.css_border_style[side(edge)?].to_css().into());
            }
            rect.css_border_width[side(border.strip_suffix("-width")?)?]
        }
    };
    Some(format!("{}px", (value * 100.0).round() / 100.0))
}
