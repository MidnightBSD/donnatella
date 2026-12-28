//! Live named properties inherited by Window objects.

use std::rc::{Rc, Weak};

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::builtins::JsProxy;
use boa_engine::property::PropertyDescriptor;
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsObject, JsValue};
use donnatella_dom::{NodeId, DOCUMENT_NODE};

use super::{node_to_js, table, JsResult2};
use crate::{origin::caller_origin, DomHost, Origin, WindowProxy};

#[derive(Trace, Finalize, JsData)]
struct NamedProperties {
    #[unsafe_ignore_trace]
    owner: Weak<DomHost>,
    origin: Origin,
    get: JsObject,
    descriptor: JsObject,
}

enum NamedValue {
    Child(JsObject),
    Element(NodeId),
    Collection,
}

pub(crate) fn install(host: &Rc<DomHost>, origin: &Origin, ctx: &mut Context) -> JsResult2<()> {
    if WindowProxy::in_realm(ctx.realm()).is_none() {
        return Ok(());
    }
    let global = ctx.global_object();
    let Some(window_prototype) = global.prototype() else {
        return Ok(());
    };
    let reflect = global
        .get(js_string!("Reflect"), ctx)?
        .as_object()
        .expect("Reflect intrinsic");
    let mut operation = |name: &str| -> JsResult2<JsObject> {
        Ok(reflect
            .get(js_string!(name), ctx)?
            .as_callable()
            .expect("Reflect operation"))
    };
    let data = NamedProperties {
        owner: Rc::downgrade(host),
        origin: origin.clone(),
        get: operation("get")?,
        descriptor: operation("getOwnPropertyDescriptor")?,
    };
    let target = JsObject::from_proto_and_data(window_prototype.prototype(), data);
    target.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!("WindowProperties"))
            .configurable(true)
            .build(),
        ctx,
    )?;
    let properties: JsObject = JsProxy::builder(target)
        .get(get)
        .has(has)
        .get_own_property_descriptor(descriptor)
        .define_property(reject)
        .delete_property(reject)
        .prevent_extensions(reject)
        .set_prototype_of(set_prototype)
        .build(ctx)?
        .into();
    window_prototype.set_prototype(Some(properties));
    Ok(())
}

fn data(target: &JsObject) -> boa_engine::object::Ref<'_, NamedProperties> {
    target
        .downcast_ref::<NamedProperties>()
        .expect("WindowProperties target")
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("WindowProperties target");
    if let Some(value) = named_value(&target, &args[1], ctx)? {
        return Ok(value);
    }
    let operation = data(&target).get.clone();
    operation.call(&JsValue::undefined(), args, ctx)
}

fn has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("WindowProperties target");
    if target.has_property(args[1].to_property_key(ctx)?, ctx)? {
        return Ok(true.into());
    }
    Ok(lookup(&target, &args[1], ctx)?.is_some().into())
}

fn descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("WindowProperties target");
    if let Some(value) = named_value(&target, &args[1], ctx)? {
        let result = JsObject::with_null_proto();
        result.create_data_property_or_throw(js_string!("value"), value, ctx)?;
        result.create_data_property_or_throw(js_string!("writable"), true, ctx)?;
        result.create_data_property_or_throw(js_string!("enumerable"), false, ctx)?;
        result.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
        return Ok(result.into());
    }
    let operation = data(&target).descriptor.clone();
    operation.call(&JsValue::undefined(), args, ctx)
}

fn reject(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    Ok(false.into())
}

fn set_prototype(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("WindowProperties target");
    Ok((target.prototype().map_or_else(JsValue::null, Into::into) == args[1]).into())
}

fn named_value(target: &JsObject, key: &JsValue, ctx: &mut Context) -> JsResult2<Option<JsValue>> {
    let Some((host, name, value)) = lookup(target, key, ctx)? else {
        return Ok(None);
    };
    let value = match value {
        NamedValue::Child(window) => window.into(),
        NamedValue::Element(node) => node_to_js(&host, node, ctx)?,
        NamedValue::Collection => table::window_named_collection(&host, name, ctx)?,
    };
    Ok(Some(value))
}

fn lookup(
    target: &JsObject,
    key: &JsValue,
    ctx: &mut Context,
) -> JsResult2<Option<(Rc<DomHost>, String, NamedValue)>> {
    let Some(name) = key
        .as_string()
        .and_then(|name| name.to_std_string().ok())
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    let (owner, origin) = {
        let data = data(target);
        (data.owner.upgrade(), data.origin.clone())
    };
    let Some(host) = owner.filter(|host| host.has_browsing_context.get()) else {
        return Ok(None);
    };
    if !caller_origin(ctx).is_some_and(|caller| caller.same_origin(&origin))
        || target.has_property(key.to_property_key(ctx)?, ctx)?
    {
        return Ok(None);
    }
    let (candidate_children, members) = {
        let doc = host.doc.borrow();
        let mut children = Vec::new();
        let mut members = Vec::new();
        for node in table::descendant_elements(&doc, DOCUMENT_NODE) {
            if table::window_named_member(&doc, node, &name) {
                members.push(node);
            }
            let is_frame = doc.is_frame_element(node);
            let target_name = if is_frame {
                doc.frame_target_name(node)
            } else if doc.is_html_element(node, "object") || doc.is_html_element(node, "embed") {
                doc.content_attribute(node, "name")
            } else {
                None
            };
            if target_name == Some(name.as_str()) {
                children.push((node, is_frame));
            }
        }
        (children, members)
    };
    let mut foreign_child = None;
    for (node, is_frame) in candidate_children {
        if is_frame {
            crate::document_realm::ensure_initial_frame(&host, node, ctx)?;
        }
        let child_window = {
            let doc = host.doc.borrow();
            let children = host.child_documents.borrow();
            children
                .get(&node)
                .filter(|child| {
                    child.lifetime.upgrade().is_some() && child.container.is_current(&doc, node)
                })
                .and_then(|child| {
                    child
                        .window
                        .clone()
                        .map(|window| (window, child.origin.same_origin(&origin)))
                })
        };
        if let Some((window, same_origin)) = child_window {
            if same_origin {
                return Ok(Some((host, name, NamedValue::Child(window))));
            }
            foreign_child = Some(window);
            break;
        }
    }
    let value = match (members.as_slice(), foreign_child) {
        ([], _) => return Ok(None),
        // The element makes the name visible. The first navigable still wins.
        (_, Some(window)) => NamedValue::Child(window),
        ([node], None) => NamedValue::Element(*node),
        (_, None) => NamedValue::Collection,
    };
    Ok(Some((host, name, value)))
}

#[cfg(test)]
mod tests {
    use crate::JsEngine;
    use donnatella_dom::DOCUMENT_NODE;

    fn engine(markup: &str) -> JsEngine {
        let mut doc = donnatella_html::parse(markup);
        doc.set_url(Some("https://example.test/".into()));
        JsEngine::new(doc).unwrap()
    }

    #[test]
    fn window_named_elements_follow_tree_mutations_and_javascript_shadowing() {
        let mut engine = engine(
            "<section id='uniqueNode'></section><svg><g id='svgNode'></g></svg>\
             <form name='duplicates'></form><img id='duplicates' name='duplicates'>\
             <input name='inputNameOnly'><span id='toString'></span>",
        );
        let ok = engine.eval(r#"
            function current() { return typeof uniqueNode === 'undefined' ? null : uniqueNode; }
            const section = document.querySelector('section');
            const npo = Object.getPrototypeOf(Window.prototype);
            const descriptor = Object.getOwnPropertyDescriptor(npo, 'uniqueNode');
            const matches = window.duplicates;
            if (!(window.uniqueNode === section && current() === section && 'uniqueNode' in window &&
                !Object.hasOwn(window, 'uniqueNode') && descriptor.value === section &&
                descriptor.writable && descriptor.configurable && !descriptor.enumerable &&
                !Reflect.ownKeys(npo).includes('uniqueNode') &&
                !Reflect.defineProperty(npo, 'uniqueNode', {}) && !Reflect.deleteProperty(npo, 'uniqueNode') &&
                !Reflect.set(npo, 'uniqueNode', 1) && !Reflect.preventExtensions(npo) &&
                !Reflect.setPrototypeOf(npo, null) &&
                svgNode === document.querySelector('g') && !('inputNameOnly' in window) &&
                window.toString === Object.prototype.toString && matches instanceof HTMLCollection &&
                matches.length === 2 && matches[0] === document.querySelector('form') &&
                matches[1] === document.querySelector('img'))) throw Error('initial named access');

            window.uniqueNode = 42;
            if (current() !== 42 || Reflect.get(npo, 'uniqueNode') !== section)
                throw Error('ordinary Window property did not shadow named access');
            delete window.uniqueNode;
            if (current() !== section) throw Error('deleting the shadow did not reveal the name');
            Window.prototype.uniqueNode = 17;
            if (current() !== 17 || npo.uniqueNode !== section) throw Error('Window prototype shadowing');
            delete Window.prototype.uniqueNode;
            section.id = 'renamed';
            if (current() !== null || renamed !== section) throw Error('id update');
            document.querySelector('form').remove();
            if (matches.length !== 1 || duplicates !== document.querySelector('img'))
                throw Error('named collection did not update');
            const detached = document.implementation.createHTMLDocument('other');
            const other = detached.createElement('div');
            other.id = 'otherDoc';
            detached.body.append(other);
            if ('otherDoc' in window) throw Error('another document provided a name');
            document.body.append(other);
            if (otherDoc !== other) throw Error('an adopted element did not provide a name');
            const replacement = document.createElement('p');
            replacement.id = '\ufffd';
            document.body.append(replacement);
            if (window['\ufffd'] !== replacement || window['\ud800'] !== undefined)
                throw Error('surrogate property key was not kept distinct');
            document.body.attachShadow({mode: 'open'}).innerHTML = '<div id="insideShadow"></div>';
            !('insideShadow' in window);
        "#).unwrap();
        assert_eq!(ok.as_boolean(), Some(true));
    }

    #[test]
    fn window_named_frame_priority_tracks_connection_and_origin() {
        let mut engine = engine(
            "<span id='targetName'></span><iframe id='leading' name='targetName'></iframe>\
             <iframe id='trailing' name='targetName'></iframe><p id='privateElement'></p>",
        );
        let first = engine.eval(r#"
            const firstFrame = document.getElementById('leading');
            const secondFrame = document.getElementById('trailing');
            const saved = targetName;
            saved === firstFrame.contentWindow && window.targetName === saved && saved !== secondFrame.contentWindow;
        "#).unwrap();
        assert_eq!(first.as_boolean(), Some(true));

        let node = engine
            .host
            .doc
            .borrow()
            .get_element_by_id("leading")
            .unwrap();
        let initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut foreign = donnatella_html::parse("<p id='childElement'></p>");
        foreign.set_url(Some("https://other.test/child".into()));
        let mut child = engine
            .create_window_document_realm(
                foreign,
                None,
                false,
                None,
                initial.document.window_proxy().cloned(),
            )
            .unwrap();
        engine.set_iframe_document(node, Some(&child));
        drop(initial);
        let ok = engine
            .eval(
                r#"
            if (targetName !== saved) throw Error('an element contributes the foreign navigable name');
            document.getElementById('targetName').remove();
            if (typeof targetName !== 'undefined' || saved !== firstFrame.contentWindow)
                throw Error('foreign first frame should hide duplicate name');
            firstFrame.name = 'foreignFrame';
            targetName === secondFrame.contentWindow && typeof foreignFrame === 'undefined';
        "#,
            )
            .unwrap();
        assert_eq!(ok.as_boolean(), Some(true));
        engine.with_document(&mut child, |child| {
            let ok = child.eval(r#"
                let blocked = false;
                try { parent.privateElement; } catch (error) { blocked = error.name === 'SecurityError'; }
                blocked && childElement === document.querySelector('p');
            "#).unwrap();
            assert_eq!(ok.as_boolean(), Some(true));
        });
    }

    #[test]
    fn window_named_onload_does_not_hide_the_body_handler() {
        let mut engine = engine("<body onload='window.loaded = true'><p id='onload'></p></body>");
        engine.dispatch_event(DOCUMENT_NODE, "load").unwrap();
        assert_eq!(
            engine.eval("loaded === true").unwrap().as_boolean(),
            Some(true)
        );
    }

    #[test]
    fn window_named_embed_returns_its_child_when_available() {
        let mut engine = engine("<embed id='element' name='embedName' src='/child'>");
        let node = engine
            .host
            .doc
            .borrow()
            .get_element_by_id("element")
            .unwrap();
        let initial = engine
            .eval("embedName === document.getElementById('element')")
            .unwrap();
        assert_eq!(initial.as_boolean(), Some(true));

        let mut child = donnatella_html::parse("<p id='inside'></p>");
        child.set_url(Some("https://example.test/child".into()));
        let child = engine
            .create_window_document_realm(child, None, false, None, None)
            .unwrap();
        let revision = engine.host.doc.borrow().embed_resource_revision(node);
        engine.set_embed_document(node, revision, Some(&child));
        let named = engine
            .eval("embedName !== element && embedName.document.getElementById('inside') !== null")
            .unwrap();
        assert_eq!(named.as_boolean(), Some(true));
    }
}
