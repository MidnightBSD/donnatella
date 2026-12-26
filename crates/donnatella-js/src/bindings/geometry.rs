//! Bindings for the measurements in `crate::geometry`.

use super::{node_to_js, ElCap};
use crate::geometry::ElementBox;
use boa_engine::object::builtins::JsArray;
use boa_engine::object::JsObject;
use boa_engine::{js_string, Context, JsResult, JsValue};

fn measured(cap: &ElCap) -> Option<ElementBox> {
    cap.host.element_boxes().get(&cap.node).copied()
}

fn is_named(cap: &ElCap, name: &str) -> bool {
    cap.host.doc.borrow().element_name(cap.node) == Some(name)
}

fn whole(value: f64) -> JsResult<JsValue> {
    Ok(JsValue::from(value.round()))
}

pub(super) fn offset_width(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    whole(measured(cap).map_or(0.0, |b| b.width))
}

pub(super) fn offset_height(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    whole(measured(cap).map_or(0.0, |b| b.height))
}

pub(super) fn client_width(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    if is_named(cap, "html") {
        return whole(cap.host.viewport().0);
    }
    whole(measured(cap).filter(|b| b.display.is_some()).map_or(0.0, |b| b.width - b.border[1] - b.border[3]))
}

pub(super) fn client_height(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    if is_named(cap, "html") {
        return whole(cap.host.viewport().1);
    }
    whole(measured(cap).filter(|b| b.display.is_some()).map_or(0.0, |b| b.height - b.border[0] - b.border[2]))
}

/// The nearest positioned ancestor, else the body.
fn containing_element(cap: &ElCap) -> Option<donnatella_dom::NodeId> {
    let boxes = cap.host.element_boxes();
    if !boxes.contains_key(&cap.node) || is_named(cap, "body") || is_named(cap, "html") {
        return None;
    }
    let doc = cap.host.doc.borrow();
    let mut parent = doc.parent(cap.node);
    while let Some(node) = parent {
        if doc.element_name(node) == Some("body") || boxes.get(&node).is_some_and(|b| b.positioned) {
            return Some(node);
        }
        parent = doc.parent(node);
    }
    None
}

pub(super) fn offset_parent(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    match containing_element(cap) {
        Some(node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}

/// Position relative to the padding edge of a positioned offset parent,
/// otherwise to the document.
fn offset(cap: &ElCap) -> (f64, f64) {
    let Some(own) = measured(cap) else {
        return (0.0, 0.0);
    };
    let parent = containing_element(cap)
        .and_then(|node| cap.host.element_boxes().get(&node).copied())
        .filter(|b| b.positioned);
    match parent {
        Some(p) => (own.x - p.x - p.border[3], own.y - p.y - p.border[0]),
        None => (own.x, own.y),
    }
}

pub(super) fn offset_left(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    whole(offset(cap).0)
}

pub(super) fn offset_top(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult<JsValue> {
    whole(offset(cap).1)
}

fn rect_object(rect: ElementBox, ctx: &mut Context) -> JsResult<JsObject> {
    let object = JsObject::with_null_proto();
    for (key, value) in [
        (js_string!("x"), rect.x),
        (js_string!("y"), rect.y),
        (js_string!("left"), rect.x),
        (js_string!("top"), rect.y),
        (js_string!("right"), rect.x + rect.width),
        (js_string!("bottom"), rect.y + rect.height),
        (js_string!("width"), rect.width),
        (js_string!("height"), rect.height),
    ] {
        object.create_data_property_or_throw(key, JsValue::from(value), ctx)?;
    }
    Ok(object)
}

pub(super) fn bounding_client_rect(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(rect_object(measured(cap).unwrap_or_default(), ctx)?))
}

/// One rectangle for a rendered element, none otherwise.
pub(super) fn client_rects(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let rects = match measured(cap) {
        Some(rect) => vec![JsValue::from(rect_object(rect, ctx)?)],
        None => Vec::new(),
    };
    Ok(JsValue::from(JsArray::from_iter(rects, ctx)))
}
