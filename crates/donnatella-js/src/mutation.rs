//! What `MutationObserver` in `web.js` needs from the engine: the document's
//! log of changes, and a microtask once there is something in it.

use std::rc::Rc;

use boa_engine::job::PromiseJob;
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{js_string, Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction};
use donnatella_dom::{MutationKind, Namespace, NodeId, DOCUMENT_NODE};

use crate::bindings::{element_obj, js_to_node_in, Cap};
use crate::host::DomHost;

/// `watch(callback)`: record changes and call back about them, or stop with
/// `null`.
fn watch(_: &JsValue, args: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult<JsValue> {
    let callback = args.first().filter(|callback| callback.as_callable().is_some()).cloned();
    let was_on = cap.host.mutation_callback.borrow().is_some();
    if callback.is_some() != was_on {
        cap.host.doc.borrow_mut().record_mutations(callback.is_some());
    }
    *cap.host.mutation_callback.borrow_mut() = callback;
    Ok(JsValue::undefined())
}

/// `sync(callback)`: call back before a changing operation returns, which
/// custom element reactions need.
fn sync(_: &JsValue, args: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult<JsValue> {
    *cap.host.reaction_callback.borrow_mut() = args.first().filter(|f| f.as_callable().is_some()).cloned();
    Ok(JsValue::undefined())
}

/// `defined(element)`: the element was upgraded, so `:defined` matches it.
fn defined(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(node) = args.first().and_then(|value| js_to_node_in(value, &cap.host, ctx)) {
        cap.host.doc.borrow_mut().set_custom_element_defined(node);
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

/// `states(element, names)`: the element's custom states, for `:state()`.
fn states(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    let node = args.first().and_then(|value| js_to_node_in(value, &cap.host, ctx));
    if let (Some(node), Some(names)) = (node, args.get(1).and_then(JsValue::as_object)) {
        let mut states = std::collections::BTreeSet::new();
        for index in 0..names.get(js_string!("length"), ctx)?.to_length(ctx)? {
            states.insert(names.get(index, ctx)?.to_string(ctx)?.to_std_string_lossy());
        }
        cap.host.doc.borrow_mut().set_custom_states(node, states);
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

pub(crate) fn react(host: &Rc<DomHost>, ctx: &mut Context) {
    let callback = host.reaction_callback.borrow().clone();
    let Some(callback) = callback.as_ref().and_then(JsValue::as_callable) else { return };
    if !host.doc.try_borrow_mut().is_ok_and(|doc| doc.has_mutations()) {
        return;
    }
    if let Err(error) = callback.call(&JsValue::undefined(), &[], ctx) {
        crate::report_error(host, ctx, &error);
    }
}

/// `take(nodes)`: the changes since the last call, as `[record, inside]`. The
/// second item lists which of the given nodes contained the change when it
/// was made, as indexes; negative ones (`-1 - index`) are the target itself.
fn take(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    let host = &cap.host;
    let changes = host.doc.try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("The document is busy"))?
        .take_mutations();
    let mut observed = Vec::new();
    if let Some(nodes) = args.first().and_then(JsValue::as_object) {
        for index in 0..nodes.get(js_string!("length"), ctx)?.to_length(ctx)? {
            let node = nodes.get(index, ctx)?;
            // the document has its own object, not an element wrapper
            let is_document = node.as_object().is_some_and(|object| {
                host.document_obj.borrow().as_ref().is_some_and(|document| JsObject::equals(document, &object))
            });
            observed.push(if is_document { Some(DOCUMENT_NODE) } else { js_to_node_in(&node, host, ctx) });
        }
    }
    let all = args.get(1).is_some_and(JsValue::to_boolean);
    let records = JsArray::new(ctx)?;
    for change in changes {
        // A node adopted by another document no longer has an object here.
        let live = |node: NodeId| host.doc.borrow().is_live_node(node);
        if !live(change.target) {
            continue;
        }
        let inside: Vec<JsValue> = observed.iter().enumerate().filter_map(|(index, node)| {
            let node = (*node)?;
            if node == change.target {
                Some(JsValue::from(-1 - index as i32))
            } else {
                change.ancestors.contains(&node).then(|| JsValue::from(index as i32))
            }
        }).collect();
        if inside.is_empty() && !all {
            continue;
        }
        let record = JsObject::with_object_proto(ctx.intrinsics());
        let mut set = |name: &str, value: JsValue, ctx: &mut Context| {
            record.create_data_property_or_throw(js_string!(name), value, ctx)
        };
        let text = |value: Option<String>| value.map_or_else(JsValue::null, |value| JsString::from(value.as_str()).into());
        let document = host.document_obj.borrow().clone();
        let target = match document.filter(|_| change.target == DOCUMENT_NODE) {
            Some(document) => document,
            None => element_obj(host, change.target, ctx)?,
        };
        set("target", target.into(), ctx)?;
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        let (mut siblings, mut attribute, mut old) = ([None; 2], [None, None], None);
        let kind = match change.kind {
            MutationKind::ChildList { child, added: is_added, previous, next } => {
                if !live(child) {
                    continue;
                }
                let child = JsValue::from(element_obj(host, child, ctx)?);
                if is_added { added.push(child) } else { removed.push(child) }
                siblings = [previous, next];
                "childList"
            }
            MutationKind::ChildrenRemoved { children } => {
                for child in children.into_iter().filter(|&child| live(child)) {
                    removed.push(element_obj(host, child, ctx)?.into());
                }
                if removed.is_empty() {
                    continue;
                }
                "childList"
            }
            MutationKind::Attribute { name, namespace, old: value } => {
                let uri = namespace.map(|namespace| match namespace {
                    Namespace::Html => "http://www.w3.org/1999/xhtml".into(),
                    Namespace::MathMl => "http://www.w3.org/1998/Math/MathML".into(),
                    Namespace::Svg => "http://www.w3.org/2000/svg".into(),
                    Namespace::Xml => "http://www.w3.org/XML/1998/namespace".into(),
                    Namespace::Xmlns => "http://www.w3.org/2000/xmlns/".into(),
                    Namespace::Xlink => "http://www.w3.org/1999/xlink".into(),
                    Namespace::Other(uri) => uri,
                });
                attribute = [Some(name), uri];
                old = value;
                "attributes"
            }
            MutationKind::CharacterData { old: value } => {
                old = Some(value);
                "characterData"
            }
        };
        set("type", js_string!(kind).into(), ctx)?;
        if all {
            // whether the change was in the document when it was made, which
            // later moves in the same operation do not alter
            let root = change.ancestors.last().copied().unwrap_or(change.target);
            set("connected", host.doc.borrow().is_connected(root).into(), ctx)?;
        }
        for (name, nodes) in [("addedNodes", added), ("removedNodes", removed)] {
            let nodes = JsArray::from_iter(nodes, ctx);
            set(name, nodes.into(), ctx)?;
        }
        for (name, node) in ["previousSibling", "nextSibling"].into_iter().zip(siblings) {
            let node = match node.filter(|&node| live(node)) {
                Some(node) => element_obj(host, node, ctx)?.into(),
                None => JsValue::null(),
            };
            set(name, node, ctx)?;
        }
        let [name, namespace] = attribute;
        set("attributeName", text(name), ctx)?;
        set("attributeNamespace", text(namespace), ctx)?;
        set("oldValue", text(old), ctx)?;
        let inside = JsArray::from_iter(inside, ctx);
        records.push(JsArray::from_iter([record.into(), inside.into()], ctx), ctx)?;
    }
    Ok(records.into())
}

/// `drain()` for `range.js`: the child changes since the last call as
/// `[parent, child, index, added]`, or `null` when there are none. The first
/// call starts the log.
fn child_changes(_: &JsValue, _: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    let host = &cap.host;
    let Ok(changes) = host.doc.try_borrow_mut().map(|mut doc| doc.take_child_changes()) else {
        return Ok(JsValue::null());
    };
    if changes.is_empty() {
        return Ok(JsValue::null());
    }
    let records = JsArray::new(ctx)?;
    for change in changes {
        // A node adopted by another document no longer has an object here.
        let live = |node: NodeId| host.doc.borrow().is_live_node(node);
        if !live(change.parent) || !live(change.child) {
            continue;
        }
        let document = host.document_obj.borrow().clone();
        let parent = match document.filter(|_| change.parent == DOCUMENT_NODE) {
            Some(document) => document,
            None => element_obj(host, change.parent, ctx)?,
        };
        let child = element_obj(host, change.child, ctx)?;
        let record = [parent.into(), child.into(), (change.index as u32).into(), change.added.into()];
        let record = JsArray::from_iter(record, ctx);
        records.push(record, ctx)?;
    }
    Ok(records.into())
}

/// `within(ancestors, nodes)` for `range.js`: for each ancestor, the nodes
/// that are it or lie under it.
fn within(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    let host = &cap.host;
    let mut list = |value: Option<&JsValue>, ctx: &mut Context| -> JsResult<Vec<(Option<NodeId>, JsValue)>> {
        let Some(array) = value.and_then(JsValue::as_object) else { return Ok(Vec::new()) };
        (0..array.get(js_string!("length"), ctx)?.to_length(ctx)?)
            .map(|index| {
                let value = array.get(index, ctx)?;
                Ok((js_to_node_in(&value, host, ctx), value))
            })
            .collect()
    };
    let ancestors = list(args.first(), ctx)?;
    let nodes = list(args.get(1), ctx)?;
    // each node's chain is walked once, however many ancestors are asked about
    let mut under: std::collections::HashMap<NodeId, Vec<JsValue>> = ancestors
        .iter()
        .filter_map(|(id, _)| Some(((*id)?, Vec::new())))
        .collect();
    {
        let doc = host.doc.borrow();
        for (id, value) in &nodes {
            for ancestor in std::iter::successors(*id, |&node| doc.parent(node)) {
                if let Some(found) = under.get_mut(&ancestor) {
                    found.push(value.clone());
                }
            }
        }
    }
    let result = JsArray::new(ctx)?;
    for (id, _) in ancestors {
        let found = id.and_then(|id| under.get(&id).cloned()).unwrap_or_default();
        let found = JsArray::from_iter(found, ctx);
        result.push(found, ctx)?;
    }
    Ok(result.into())
}

/// The two functions handed to `range.js`.
pub(crate) fn range_sources(host: &Rc<DomHost>, ctx: &mut Context) -> [JsValue; 2] {
    let cap = Cap { host: host.clone(), template_depth: 0, document_node: donnatella_dom::DOCUMENT_NODE };
    [child_changes as fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult<JsValue>, within].map(|method| {
        let native = NativeFunction::from_copy_closure_with_captures(method, cap.clone());
        FunctionObjectBuilder::new(ctx.realm(), native).build().into()
    })
}

/// The object handed to `web.js`.
pub(crate) fn source(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<JsObject> {
    let object = JsObject::with_null_proto();
    let cap = Cap { host: host.clone(), template_depth: 0, document_node: donnatella_dom::DOCUMENT_NODE };
    for (name, method) in [("watch", watch as fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult<JsValue>), ("take", take), ("sync", sync), ("defined", defined), ("states", states)] {
        let native = NativeFunction::from_copy_closure_with_captures(method, cap.clone());
        let function = FunctionObjectBuilder::new(ctx.realm(), native).name(js_string!(name)).build();
        object.create_data_property_or_throw(js_string!(name), function, ctx)?;
    }
    Ok(object)
}

/// Queue the delivery of logged changes, unless it is queued already.
pub(crate) fn schedule(host: &Rc<DomHost>, ctx: &mut Context) {
    if host.mutation_job_pending.get()
        || !host.doc.try_borrow().is_ok_and(|doc| doc.has_mutations())
    {
        return;
    }
    host.mutation_job_pending.set(true);
    let host = host.clone();
    ctx.enqueue_job(PromiseJob::with_realm(move |ctx| {
        host.mutation_job_pending.set(false);
        let callback = host.mutation_callback.borrow().clone();
        if let Some(callback) = callback.as_ref().and_then(JsValue::as_callable) {
            if !host.retired.get() {
                if let Err(error) = callback.call(&JsValue::undefined(), &[], ctx) {
                    crate::report_error(&host, ctx, &error);
                }
            }
        }
        Ok(JsValue::undefined())
    }, ctx.realm().clone()).into());
}
