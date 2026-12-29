//! `window.matchMedia`, `IntersectionObserver` and `ResizeObserver`.
//!
//! All three are driven by the engine's pump loop rather than a real rendering
//! vsync: `JsEngine::pump_media_queries` re-evaluates registered query lists
//! (firing `change` listeners when a viewport resize flips the result),
//! `JsEngine::pump_intersection_observers` measures observed elements with
//! the same on-demand layout `getBoundingClientRect` uses, delivering
//! notifications when a target's intersection state or threshold bucket
//! changes, and `JsEngine::pump_resize_observers` delivers a notification
//! whenever an observed element's box size changes (plus the initial
//! notification right after `observe`). Viewport root bounds are document
//! coordinates at scroll 0.

use std::rc::Rc;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsValue};
use donnatella_dom::NodeId;

use crate::bindings::{arg_string, define_accessor, js_to_node_in, nf, Cap, JsResult2};
use crate::host::{
    DomHost, IntersectionObserverEntry, MediaQueryListEntry, ResizeObserverEntry,
};

/// Evaluate a media query string against a viewport.
pub(crate) fn media_matches(query: &str, width: f64, height: f64) -> bool {
    let tokens = donnatella_css::Tokenizer::tokenize(query);
    donnatella_css::matches_screen_media(&tokens, width, Some(height))
}

/// Observer prototypes, stored in the context so constructor instances can be
/// rooted at them (`instanceof IntersectionObserver` / `ResizeObserver`).
/// boa's `FunctionObjectBuilder` does not create a `prototype` property, so
/// without this `x instanceof IntersectionObserver` would throw.
#[derive(Trace, Finalize, JsData)]
struct ObserverPrototypes {
    intersection: JsObject,
    resize: JsObject,
    intersection_entry: JsObject,
    resize_entry: JsObject,
}

fn illegal_constructor(_: &JsValue, _: &[JsValue], _: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Err(JsNativeError::typ().with_message("Illegal constructor").into())
}

/// The interface of an observer's entries. Scripts look for `members` on its
/// prototype and replace the whole observer when they are not there; the
/// values themselves are own properties of each entry.
fn entry_interface(ctx: &mut Context, name: &str, members: &[&str], cap: &Cap) -> JsResult2<JsObject> {
    let proto = observer_constructor(ctx, name, 0, illegal_constructor, cap)?;
    for &member in members {
        proto.define_property_or_throw(
            js_string!(member),
            PropertyDescriptor::builder()
                .get(JsValue::undefined())
                .set(JsValue::undefined())
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    Ok(proto)
}

fn entry_object(ctx: &Context, pick: fn(&ObserverPrototypes) -> &JsObject) -> JsObject {
    let proto = ctx.realm().host_defined().get::<ObserverPrototypes>().map(|all| pick(all).clone());
    JsObject::from_proto_and_data(proto, boa_engine::builtins::object::OrdinaryObject)
}

type ObserverCtor = fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>;

/// Build an observer constructor with a real `prototype` property and
/// register it as a global. Returns the prototype.
fn observer_constructor(
    ctx: &mut Context,
    name: &str,
    length: usize,
    ctor: ObserverCtor,
    cap: &Cap,
) -> JsResult2<JsObject> {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    let function = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(ctor, cap.clone()),
    )
    .name(js_string!(name))
    .length(length)
    .constructor(true)
    .build();
    function.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder().value(proto.clone()).build(),
        ctx,
    )?;
    proto.define_property_or_throw(
        js_string!("constructor"),
        PropertyDescriptor::builder()
            .value(function.clone())
            .writable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    proto.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!(name))
            .configurable(true)
            .build(),
        ctx,
    )?;
    ctx.register_global_property(
        js_string!(name),
        JsValue::from(function),
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )?;
    Ok(proto)
}

/// Root a new observer instance at its constructor's prototype.
fn observer_object(ctx: &mut Context, which: &str) -> JsObject {
    let proto = ctx.realm().host_defined().get::<ObserverPrototypes>().map(|p| {
        if which == "resize" {
            p.resize.clone()
        } else {
            p.intersection.clone()
        }
    });
    match proto {
        Some(proto) => JsObject::from_proto_and_data(
            proto,
            boa_engine::builtins::object::OrdinaryObject,
        ),
        None => JsObject::with_object_proto(ctx.intrinsics()),
    }
}

pub fn install(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<()> {
    let cap = Cap { host: host.clone(), template_depth: 0, document_node: donnatella_dom::DOCUMENT_NODE };
    ctx.register_global_callable(
        js_string!("matchMedia"),
        1,
        NativeFunction::from_copy_closure_with_captures(match_media, cap.clone()),
    )?;
    let intersection = observer_constructor(ctx, "IntersectionObserver", 2, intersection_observer_ctor, &cap)?;
    let resize = observer_constructor(ctx, "ResizeObserver", 1, resize_observer_ctor, &cap)?;
    let intersection_entry = entry_interface(ctx, "IntersectionObserverEntry", &[
        "time", "rootBounds", "boundingClientRect", "intersectionRect", "isIntersecting", "intersectionRatio", "target",
    ], &cap)?;
    let resize_entry = entry_interface(ctx, "ResizeObserverEntry", &[
        "target", "contentRect", "borderBoxSize", "contentBoxSize",
    ], &cap)?;
    ctx.realm().host_defined_mut().insert(ObserverPrototypes {
        intersection, resize, intersection_entry, resize_entry,
    });
    Ok(())
}

// ---- matchMedia ---------------------------------------------------------------

fn find_mql(host: &DomHost, list: &JsObject) -> Option<usize> {
    host.media_query_lists
        .borrow()
        .iter()
        .position(|e| JsObject::equals(&e.list, list))
}

fn match_media(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let query = arg_string(args, 0, ctx)?;
    let (w, h) = cap.host.viewport();
    let list = JsObject::with_null_proto();
    list.create_data_property_or_throw(js_string!("media"), js_string!(query.as_str()), ctx)?;
    list.create_data_property_or_throw(js_string!("onchange"), JsValue::null(), ctx)?;
    // `matches` is evaluated live so it is always current, even between pumps
    let getter = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_t, _args, (list, cap): &(JsObject, Cap), _ctx: &mut Context| {
                let query = find_mql(&cap.host, list)
                    .map(|i| cap.host.media_query_lists.borrow()[i].query.clone())
                    .unwrap_or_default();
                let (w, h) = cap.host.viewport();
                Ok(JsValue::from(media_matches(&query, w, h)))
            },
            (list.clone(), cap.clone()),
        ),
        ctx,
    );
    define_accessor(&list, "matches", getter, None, ctx)?;
    for (name, remove) in [
        ("addEventListener", false),
        ("addListener", false),
        ("removeEventListener", true),
        ("removeListener", true),
    ] {
        let f = nf(
            NativeFunction::from_copy_closure_with_captures(
                mql_listener,
                (list.clone(), cap.clone(), remove),
            ),
            ctx,
        );
        list.create_data_property_or_throw(js_string!(name), f, ctx)?;
    }
    cap.host.media_query_lists.borrow_mut().push(MediaQueryListEntry {
        list: list.clone(),
        last_matches: media_matches(&query, w, h),
        query,
        listeners: Vec::new(),
    });
    Ok(JsValue::from(list))
}

/// `addEventListener`/`addListener` (remove = false) and the remove variants.
/// The event-type argument is accepted and ignored (only `change` exists).
fn mql_listener(
    _t: &JsValue,
    args: &[JsValue],
    (list, cap, remove): &(JsObject, Cap, bool),
    _ctx: &mut Context,
) -> JsResult2<JsValue> {
    let Some(index) = find_mql(&cap.host, list) else {
        return Ok(JsValue::undefined());
    };
    let callback = args
        .get(1)
        .or_else(|| args.first())
        .cloned()
        .unwrap_or(JsValue::undefined());
    if callback.as_callable().is_none() {
        return Ok(JsValue::undefined());
    }
    let mut lists = cap.host.media_query_lists.borrow_mut();
    let entry = &mut lists[index];
    if *remove {
        entry.listeners.retain(|f| !same_callable(f, &callback));
    } else if !entry.listeners.iter().any(|f| same_callable(f, &callback)) {
        entry.listeners.push(callback);
    }
    Ok(JsValue::undefined())
}

fn same_callable(a: &JsValue, b: &JsValue) -> bool {
    match (a.as_object(), b.as_object()) {
        (Some(x), Some(y)) => JsObject::equals(&x, &y),
        _ => a == b,
    }
}

// ---- IntersectionObserver ------------------------------------------------------

fn find_observer(host: &DomHost, observer: &JsObject) -> Option<usize> {
    host.intersection_observers
        .borrow()
        .iter()
        .position(|e| JsObject::equals(&e.observer, observer))
}

/// Parse a `rootMargin` string ("10px", "10px 20px", ...) into
/// [top, right, bottom, left] pixels. Percentages are treated as 0.
fn parse_root_margin(s: &str) -> [f64; 4] {
    let parts: Vec<f64> = s
        .split_whitespace()
        .map(|p| p.trim_end_matches("px").parse::<f64>().unwrap_or(0.0))
        .take(4)
        .collect();
    match parts.len() {
        1 => [parts[0]; 4],
        2 => [parts[0], parts[1], parts[0], parts[1]],
        3 => [parts[0], parts[1], parts[2], parts[1]],
        4.. => [parts[0], parts[1], parts[2], parts[3]],
        _ => [0.0; 4],
    }
}

fn intersection_observer_ctor(
    _t: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let callback = args
        .first()
        .filter(|c| c.as_callable().is_some())
        .cloned()
        .ok_or_else(|| JsNativeError::typ().with_message("IntersectionObserver needs a callback"))?;
    let mut root = None;
    let mut root_margin = [0.0; 4];
    let mut thresholds = vec![0.0];
    if let Some(options) = args.get(1).and_then(|o| o.as_object()) {
        let root_value = options.get(js_string!("root"), ctx)?;
        if !root_value.is_null_or_undefined() {
            root = js_to_node_in(&root_value, &cap.host, ctx).map(|node| cap.host.node_identity(node));
        }
        let margin = options.get(js_string!("rootMargin"), ctx)?;
        if let Some(s) = margin.as_string() {
            root_margin = parse_root_margin(&s.to_std_string_escaped());
        }
        let threshold = options.get(js_string!("threshold"), ctx)?;
        if let Some(n) = threshold.as_number() {
            thresholds = vec![n];
        } else if let Some(obj) = threshold.as_object() {
            let len = obj
                .get(js_string!("length"), ctx)?
                .to_length(ctx)
                .unwrap_or(0);
            let mut list = Vec::new();
            for i in 0..len {
                if let Some(n) = obj.get(i, ctx)?.as_number() {
                    list.push(n);
                }
            }
            if !list.is_empty() {
                thresholds = list;
            }
        }
    }
    let observer = observer_object(ctx, "intersection");
    let root_value = match &root {
        Some(identity) => {
            let location = identity.location();
            crate::bindings::element_obj(&location.host, location.node, ctx)?.into()
        }
        None => JsValue::null(),
    };
    observer.create_data_property_or_throw(js_string!("root"), root_value, ctx)?;
    observer.create_data_property_or_throw(
        js_string!("rootMargin"),
        js_string!(
            format!(
                "{}px {}px {}px {}px",
                root_margin[0], root_margin[1], root_margin[2], root_margin[3]
            )
            .as_str()
        ),
        ctx,
    )?;
    let thresholds_array =
        JsArray::from_iter(thresholds.iter().map(|t| JsValue::from(*t)), ctx);
    observer.create_data_property_or_throw(
        js_string!("thresholds"),
        JsValue::from(thresholds_array),
        ctx,
    )?;
    for name in ["observe", "unobserve", "disconnect", "takeRecords"] {
        let f = nf(
            NativeFunction::from_copy_closure_with_captures(
                io_method,
                (observer.clone(), cap.clone(), name),
            ),
            ctx,
        );
        observer.create_data_property_or_throw(js_string!(name), f, ctx)?;
    }
    cap.host
        .intersection_observers
        .borrow_mut()
        .push(IntersectionObserverEntry {
            observer: observer.clone(),
            callback,
            root,
            root_margin,
            thresholds,
            targets: Vec::new(),
            last: std::collections::HashMap::new(),
        });
    Ok(JsValue::from(observer))
}

fn io_method(
    _t: &JsValue,
    args: &[JsValue],
    (observer, cap, name): &(JsObject, Cap, &'static str),
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let Some(index) = find_observer(&cap.host, observer) else {
        return Ok(JsValue::undefined());
    };
    let mut observers = cap.host.intersection_observers.borrow_mut();
    let entry = &mut observers[index];
    match *name {
        "observe" => {
            if let Some(target) = args.first().and_then(|v| v.as_object()) {
                if js_to_node_in(&JsValue::from(target.clone()), &cap.host, ctx).is_some()
                    && !entry.targets.iter().any(|t| JsObject::equals(t, &target))
                {
                    entry.targets.push(target);
                }
            }
            Ok(JsValue::undefined())
        }
        "unobserve" => {
            if let Some(target) = args.first().and_then(|v| v.as_object()) {
                entry.targets.retain(|t| !JsObject::equals(t, &target));
            }
            Ok(JsValue::undefined())
        }
        "disconnect" => {
            entry.targets.clear();
            entry.last.clear();
            Ok(JsValue::undefined())
        }
        // Records are delivered synchronously at pump time; none pending here.
        _ => Ok(JsValue::from(JsArray::new(ctx)?)),
    }
}

// ---- ResizeObserver ------------------------------------------------------------

fn find_resize_observer(host: &DomHost, observer: &JsObject) -> Option<usize> {
    host.resize_observers
        .borrow()
        .iter()
        .position(|e| JsObject::equals(&e.observer, observer))
}

fn resize_observer_ctor(
    _t: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let callback = args
        .first()
        .filter(|c| c.as_callable().is_some())
        .cloned()
        .ok_or_else(|| JsNativeError::typ().with_message("ResizeObserver needs a callback"))?;
    let observer = observer_object(ctx, "resize");
    for name in ["observe", "unobserve", "disconnect", "takeRecords"] {
        let f = nf(
            NativeFunction::from_copy_closure_with_captures(
                ro_method,
                (observer.clone(), cap.clone(), name),
            ),
            ctx,
        );
        observer.create_data_property_or_throw(js_string!(name), f, ctx)?;
    }
    cap.host.resize_observers.borrow_mut().push(ResizeObserverEntry {
        observer: observer.clone(),
        callback,
        targets: Vec::new(),
        last: std::collections::HashMap::new(),
    });
    Ok(JsValue::from(observer))
}

fn ro_method(
    _t: &JsValue,
    args: &[JsValue],
    (observer, cap, name): &(JsObject, Cap, &'static str),
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let Some(index) = find_resize_observer(&cap.host, observer) else {
        return Ok(JsValue::undefined());
    };
    let mut observers = cap.host.resize_observers.borrow_mut();
    let entry = &mut observers[index];
    match *name {
        "observe" => {
            if let Some(target) = args.first().and_then(|v| v.as_object()) {
                if js_to_node_in(&JsValue::from(target.clone()), &cap.host, ctx).is_some()
                    && !entry.targets.iter().any(|t| JsObject::equals(t, &target))
                {
                    entry.targets.push(target);
                }
            }
            Ok(JsValue::undefined())
        }
        "unobserve" => {
            if let Some(target) = args.first().and_then(|v| v.as_object()) {
                entry.targets.retain(|t| !JsObject::equals(t, &target));
            }
            Ok(JsValue::undefined())
        }
        "disconnect" => {
            entry.targets.clear();
            entry.last.clear();
            Ok(JsValue::undefined())
        }
        // Records are delivered synchronously at pump time; none pending here.
        _ => Ok(JsValue::from(JsArray::new(ctx)?)),
    }
}

/// Build one ResizeObserverEntry object. `contentRect` and the box-size
/// arrays all report the layout border box: the engine does not track
/// content/padding boxes separately for this measurement (deviation).
pub(crate) fn resize_entry_object(
    target: &JsObject,
    width: f64,
    height: f64,
    ctx: &mut Context,
) -> JsResult2<JsObject> {
    let e = entry_object(ctx, |all| &all.resize_entry);
    e.create_data_property_or_throw(js_string!("target"), JsValue::from(target.clone()), ctx)?;
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: width,
        h: height,
    };
    e.create_data_property_or_throw(
        js_string!("contentRect"),
        JsValue::from(rect_object(&rect, ctx)?),
        ctx,
    )?;
    for name in ["borderBoxSize", "contentBoxSize"] {
        let size = JsObject::with_null_proto();
        size.create_data_property_or_throw(js_string!("inlineSize"), JsValue::from(width), ctx)?;
        size.create_data_property_or_throw(js_string!("blockSize"), JsValue::from(height), ctx)?;
        let arr = JsArray::from_iter([JsValue::from(size)], ctx);
        e.create_data_property_or_throw(js_string!(name), JsValue::from(arr), ctx)?;
    }
    Ok(e)
}

// ---- shared rect/entry construction (used by the pump in lib.rs) ---------------

pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn expanded(&self, margin: [f64; 4]) -> Rect {
        Rect {
            x: self.x - margin[3],
            y: self.y - margin[0],
            w: self.w + margin[1] + margin[3],
            h: self.h + margin[0] + margin[2],
        }
    }

    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.w).min(other.x + other.w);
        let bottom = (self.y + self.h).min(other.y + other.h);
        // Touching edges count, so an empty marker element can be seen.
        (right >= x && bottom >= y).then_some(Rect {
            x,
            y,
            w: right - x,
            h: bottom - y,
        })
    }
}

pub(crate) fn rect_object(rect: &Rect, ctx: &mut Context) -> JsResult2<JsObject> {
    let o = JsObject::with_null_proto();
    for (name, value) in [
        ("x", rect.x),
        ("y", rect.y),
        ("width", rect.w),
        ("height", rect.h),
        ("top", rect.y),
        ("left", rect.x),
        ("right", rect.x + rect.w),
        ("bottom", rect.y + rect.h),
    ] {
        o.create_data_property_or_throw(js_string!(name), JsValue::from(value), ctx)?;
    }
    Ok(o)
}

/// Build one IntersectionObserverEntry object.
pub(crate) fn intersection_entry_object(
    time_ms: f64,
    target: &JsObject,
    is_intersecting: bool,
    ratio: f64,
    bounding: &Rect,
    intersection: Option<&Rect>,
    root_bounds: Option<&Rect>,
    ctx: &mut Context,
) -> JsResult2<JsObject> {
    let e = entry_object(ctx, |all| &all.intersection_entry);
    e.create_data_property_or_throw(js_string!("time"), JsValue::from(time_ms), ctx)?;
    e.create_data_property_or_throw(js_string!("target"), JsValue::from(target.clone()), ctx)?;
    e.create_data_property_or_throw(
        js_string!("isIntersecting"),
        JsValue::from(is_intersecting),
        ctx,
    )?;
    e.create_data_property_or_throw(js_string!("intersectionRatio"), JsValue::from(ratio), ctx)?;
    e.create_data_property_or_throw(
        js_string!("boundingClientRect"),
        JsValue::from(rect_object(bounding, ctx)?),
        ctx,
    )?;
    let zero = Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };
    e.create_data_property_or_throw(
        js_string!("intersectionRect"),
        JsValue::from(rect_object(intersection.unwrap_or(&zero), ctx)?),
        ctx,
    )?;
    e.create_data_property_or_throw(
        js_string!("rootBounds"),
        match root_bounds {
            Some(r) => JsValue::from(rect_object(r, ctx)?),
            None => JsValue::null(),
        },
        ctx,
    )?;
    Ok(e)
}

/// Look up an observed target's NodeId.
pub(crate) fn target_node(host: &Rc<DomHost>, target: &JsObject, ctx: &mut Context) -> Option<NodeId> {
    js_to_node_in(&JsValue::from(target.clone()), host, ctx)
}
