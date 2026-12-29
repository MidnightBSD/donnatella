//! Bindings for the measurements in `crate::geometry`.

use super::{Cap, ElCap, element_cap, node_to_js};
use crate::geometry::{Boxes, ElementBox};
use crate::{
    host::DomHost,
    scroll::{Alignment, scrolling_element},
};
use boa_engine::object::JsObject;
use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsArgs, JsNativeError, JsResult, JsValue, js_string};
use donnatella_dom::{DOCUMENT_NODE, NodeId};
use donnatella_layout::box_tree::Position;

pub(super) fn check_visibility(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let element = element_cap(this, ctx)
        .filter(|element| element.host.doc.borrow().is_element(element.node))
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid Element receiver"))?;
    let options = args.get_or_undefined(0);
    let (check_opacity, check_visibility) = if options.is_null_or_undefined() {
        (false, false)
    } else {
        let options = options.as_object().ok_or_else(|| {
            JsNativeError::typ().with_message("checkVisibility options must be an object")
        })?;
        let legacy_opacity = options.get(js_string!("checkOpacity"), ctx)?.to_boolean();
        let legacy_visibility = options.get(js_string!("checkVisibilityCSS"), ctx)?.to_boolean();
        // The layout engine currently never skips content-visibility:auto.
        options.get(js_string!("contentVisibilityAuto"), ctx)?;
        let opacity = options.get(js_string!("opacityProperty"), ctx)?.to_boolean();
        let visibility = options.get(js_string!("visibilityProperty"), ctx)?.to_boolean();
        (opacity || legacy_opacity, visibility || legacy_visibility)
    };
    let location = element.identity.location();
    Ok(location.host.check_element_visibility(location.node, check_opacity, check_visibility).into())
}

fn measured(cap: &ElCap) -> Option<ElementBox> {
    cap.host.element_box_for_query(cap.node)
}

fn is_named(cap: &ElCap, name: &str) -> bool {
    cap.host.doc.borrow().element_name(cap.node) == Some(name)
}

fn whole(value: f64) -> JsResult<JsValue> {
    Ok(JsValue::from(value.round()))
}

pub(super) fn offset_width(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    whole(measured(cap).map_or(0.0, |b| b.unzoomed(b.width)))
}

pub(super) fn offset_height(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    whole(measured(cap).map_or(0.0, |b| b.unzoomed(b.height)))
}

pub(super) fn client_width(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    if is_named(cap, "html") {
        return whole(cap.host.viewport().0);
    }
    whole(
        measured(cap)
            .filter(|b| b.display.is_some())
            .map_or(0.0, |b| b.unzoomed(b.width - b.border[1] - b.border[3])),
    )
}

pub(super) fn client_height(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    if is_named(cap, "html") {
        return whole(cap.host.viewport().1);
    }
    whole(
        measured(cap)
            .filter(|b| b.display.is_some())
            .map_or(0.0, |b| b.unzoomed(b.height - b.border[0] - b.border[2])),
    )
}

pub(super) fn client_left(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    whole(measured(cap).filter(|b| b.display.is_some()).map_or(0.0, |b| b.unzoomed(b.border[3])))
}

pub(super) fn client_top(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    whole(measured(cap).filter(|b| b.display.is_some()).map_or(0.0, |b| b.unzoomed(b.border[0])))
}

/// The nearest eligible offset parent, including table ancestors of static elements.
fn containing_element(cap: &ElCap, boxes: &Boxes) -> Option<NodeId> {
    let own = boxes.get(&cap.node)?;
    let doc = cap.host.doc.borrow();
    let is_fixed = own.position == Some(Position::Fixed);
    if doc.document_element() == Some(cap.node) || doc.is_html_element(cap.node, "body") {
        return None;
    }
    let mut parent = doc.parent(cap.node);
    while let Some(node) = parent {
        let eligible = boxes.get(&node).is_some_and(|ancestor| {
            if is_fixed {
                ancestor.layout_containment
            } else {
                ancestor.is_positioned()
                    || ancestor.layout_containment
                    || !own.is_positioned() && ancestor.display.is_some()
                        && ["td", "th", "table"].iter().any(|tag| doc.is_html_element(node, tag))
            }
        });
        if eligible || !is_fixed && doc.is_html_element(node, "body") {
            return Some(node);
        }
        parent = doc.parent(node);
    }
    None
}

pub(super) fn offset_parent(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    match containing_element(cap, &cap.host.element_boxes_for_query(cap.node)) {
        Some(node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}

/// Position relative to the offset parent's padding edge. A static body uses
/// the document origin in the existing body fallback.
fn offset(cap: &ElCap) -> (f64, f64) {
    let Some(own) = measured(cap) else {
        return (0.0, 0.0);
    };
    let boxes = cap.host.element_boxes_for_query(cap.node);
    let parent = containing_element(cap, &boxes)
        .and_then(|node| boxes.get(&node).filter(|parent| {
            parent.is_positioned() || !cap.host.doc.borrow().is_html_element(node, "body")
        }));
    match parent {
        Some(p) => (
            own.unscrolled[0] - p.unscrolled[0] - p.border[3],
            own.unscrolled[1] - p.unscrolled[1] - p.border[0],
        ),
        None => (own.unscrolled[0], own.unscrolled[1]),
    }
}

pub(super) fn offset_left(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    whole(offset(cap).0)
}

pub(super) fn offset_top(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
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

pub(super) fn bounding_client_rect(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::from(rect_object(
        client_box(cap).unwrap_or_default(),
        ctx,
    )?))
}

fn client_box(cap: &ElCap) -> Option<ElementBox> {
    let mut rect = measured(cap)?;
    let [x, y] = cap.host.scroll_position(DOCUMENT_NODE);
    let [dx, dy] = cap.host.marquee_content_offset(cap.node);
    rect.x += dx - x;
    rect.y += dy - y;
    Some(rect)
}

/// One rectangle for a rendered element, none otherwise.
pub(super) fn client_rects(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let rects = match client_box(cap) {
        Some(rect) => vec![JsValue::from(rect_object(rect, ctx)?)],
        None => Vec::new(),
    };
    Ok(JsValue::from(JsArray::from_iter(rects, ctx)))
}

fn scrolling_box(cap: &ElCap) -> NodeId {
    if scrolling_element(&cap.host.doc.borrow()) == Some(cap.node) {
        DOCUMENT_NODE
    } else {
        cap.node
    }
}

fn number(value: &JsValue, ctx: &mut Context) -> JsResult<f64> {
    let value = value.to_number(ctx)?;
    Ok(if value.is_finite() { value } else { 0.0 })
}

fn set_axis(
    cap: &ElCap,
    value: Option<&JsValue>,
    axis: usize,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let value = number(value.unwrap_or(&JsValue::undefined()), ctx)?;
    let node = scrolling_box(cap);
    let mut position = cap.host.scroll_position(node);
    position[axis] = value;
    cap.host.scroll_to(node, position);
    Ok(JsValue::undefined())
}

pub(super) fn scroll_left(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    Ok(cap.host.scroll_position(scrolling_box(cap))[0].into())
}

pub(super) fn scroll_top(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult<JsValue> {
    Ok(cap.host.scroll_position(scrolling_box(cap))[1].into())
}

pub(super) fn set_scroll_left(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    set_axis(cap, args.first(), 0, ctx)
}

pub(super) fn set_scroll_top(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    set_axis(cap, args.first(), 1, ctx)
}

pub(super) fn scroll_width(
    t: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let limit = cap.host.scroll_limit(scrolling_box(cap))[0];
    if let Some(bounds) = measured(cap) {
        if let Some([_, _, width, _]) = bounds.fieldset_content_viewport {
            return whole(bounds.unzoomed(width + limit));
        }
    }
    whole(client_width(t, args, cap, ctx)?.as_number().unwrap_or(0.0) + limit)
}

pub(super) fn scroll_height(
    t: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let limit = cap.host.scroll_limit(scrolling_box(cap))[1];
    if let Some(bounds) = measured(cap) {
        if let Some([_, _, _, height]) = bounds.fieldset_content_viewport {
            return whole(bounds.unzoomed(height + limit));
        }
    }
    whole(client_height(t, args, cap, ctx)?.as_number().unwrap_or(0.0) + limit)
}

fn scroll(
    host: &DomHost,
    node: NodeId,
    args: &[JsValue],
    relative: bool,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let values = match args {
        [x, y, ..] => [Some(number(x, ctx)?), Some(number(y, ctx)?)],
        [value] if value.is_object() => {
            let object = value.as_object().expect("checked object");
            let mut values = [None; 2];
            for (axis, name) in ["left", "top"].into_iter().enumerate() {
                let value = object.get(js_string!(name), ctx)?;
                if !value.is_undefined() {
                    values[axis] = Some(number(&value, ctx)?);
                }
            }
            values
        }
        _ => [None; 2],
    };
    let position = host.scroll_position(node);
    let offset = std::array::from_fn(|axis| {
        values[axis].map_or(position[axis], |value| {
            if relative {
                position[axis] + value
            } else {
                value
            }
        })
    });
    host.scroll_to(node, offset);
    Ok(JsValue::undefined())
}

pub(super) fn element_scroll_to(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    scroll(&cap.host, scrolling_box(cap), args, false, ctx)
}

pub(super) fn element_scroll_by(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    scroll(&cap.host, scrolling_box(cap), args, true, ctx)
}

pub(super) fn window_scroll_to(
    _: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    scroll(&cap.host, DOCUMENT_NODE, args, false, ctx)
}

pub(super) fn window_scroll_by(
    _: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    scroll(&cap.host, DOCUMENT_NODE, args, true, ctx)
}

pub(super) fn scroll_into_view(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let mut alignment = [Alignment::Nearest, Alignment::Start];
    let mut nearest = false;
    if let Some(value) = args.first() {
        if let Some(options) = value.as_object() {
            for (axis, name) in ["inline", "block"].into_iter().enumerate() {
                let value = options.get(js_string!(name), ctx)?;
                alignment[axis] = match value
                    .as_string()
                    .map(|s| s.to_std_string_escaped())
                    .as_deref()
                {
                    Some("start") => Alignment::Start,
                    Some("center") => Alignment::Center,
                    Some("end") => Alignment::End,
                    Some("nearest") => Alignment::Nearest,
                    _ => alignment[axis],
                };
            }
            nearest = options
                .get(js_string!("container"), ctx)?
                .as_string()
                .is_some_and(|value| value == js_string!("nearest"));
        } else if value.as_boolean() == Some(false) {
            alignment[1] = Alignment::End;
        }
    }
    cap.host.scroll_into_view(cap.node, alignment, nearest);
    Ok(JsValue::undefined())
}

/// `elementFromPoint` and, with `all`, `elementsFromPoint`: the hit element
/// and its ancestors, ignoring what else lies underneath.
/// The elements at a point as `scope`, the document or a shadow root, sees
/// them: one inside another shadow tree appears as that tree's host.
pub(super) fn from_point(
    args: &[JsValue], cap: &Cap, scope: NodeId, all: bool, ctx: &mut Context,
) -> JsResult<JsValue> {
    if args.len() < 2 {
        return Err(boa_engine::JsNativeError::typ().with_message("A point is required").into());
    }
    let x = args[0].to_number(ctx)?;
    let y = args[1].to_number(ctx)?;
    if !x.is_finite() || !y.is_finite() {
        return Err(boa_engine::JsNativeError::typ().with_message("The point must be finite").into());
    }
    let hit = cap.host.element_at(x, y, !all);
    let elements = {
        let doc = cap.host.doc.borrow();
        let root = doc.document_element();
        let inside = |node| std::iter::successors(Some(node), |&at| doc.parent(at))
            .filter(|&at| doc.is_element(at))
            .collect::<Vec<_>>();
        let viewport = cap.host.viewport_contains(x, y);
        // a point in the viewport that no box covers still hits the root
        match hit.map(inside).filter(|path| root.is_some_and(|root| path.last() == Some(&root))) {
            Some(path) => path,
            None => root.filter(|_| viewport).into_iter().collect(),
        }
    };
    let elements = {
        let doc = cap.host.doc.borrow();
        let mut seen: Vec<NodeId> = elements.into_iter().map(|mut node: NodeId| {
            loop {
                let tree = doc.tree_root(node);
                match doc.shadow_host(tree) {
                    Some(host) if !doc.is_shadow_including_descendant(scope, tree) => node = host,
                    _ => return node,
                }
            }
        }).collect();
        seen.dedup();
        seen
    };
    if all {
        let array = boa_engine::object::builtins::JsArray::new(ctx)?;
        for node in elements {
            let element = node_to_js(&cap.host, node, ctx)?;
            array.push(element, ctx)?;
        }
        return Ok(array.into());
    }
    match elements.first() {
        Some(&node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}

pub(super) fn element_from_point(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    from_point(args, cap, DOCUMENT_NODE, false, ctx)
}

pub(super) fn elements_from_point(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    from_point(args, cap, DOCUMENT_NODE, true, ctx)
}

pub(super) fn document_scrolling_element(
    _: &JsValue,
    _: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let node = crate::scroll::scrolling_element_in(&cap.host.doc.borrow(), cap.document_node);
    match node {
        Some(node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}
