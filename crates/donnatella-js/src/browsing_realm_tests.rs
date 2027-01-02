use std::rc::Rc;

use boa_engine::{js_string, property::Attribute, realm::Realm, JsValue, Source};
use donnatella_dom::Document;

use crate::{bindings, DomHost, JsEngine};

fn document(markup: &str, path: &str) -> Document {
    let mut doc = donnatella_html::parse(markup);
    doc.set_url(Some(format!("https://example.test{path}")));
    doc
}

fn parent_and_child(child_markup: &str) -> (JsEngine, Rc<DomHost>, Realm) {
    let mut engine = JsEngine::new(document("<main id='parent'></main>", "/parent")).unwrap();
    let child = DomHost::new(document(child_markup, "/child"));
    let child_realm = engine.ctx.create_realm().unwrap();
    let parent_realm = engine.ctx.enter_realm(child_realm.clone());
    let child_document = bindings::install(&child, false, &mut engine.ctx).unwrap();
    engine.ctx.enter_realm(parent_realm);
    engine
        .ctx
        .register_global_property(
            js_string!("childDocument"),
            child_document,
            Attribute::READONLY,
        )
        .unwrap();
    (engine, child, child_realm)
}

fn child_eval(engine: &mut JsEngine, realm: &Realm, source: &str) -> JsValue {
    let parent_realm = engine.ctx.enter_realm(realm.clone());
    let result = engine.ctx.eval(Source::from_bytes(source));
    engine.ctx.enter_realm(parent_realm);
    result.unwrap()
}

#[test]
fn child_document_and_node_use_the_owning_realm_and_live_dom() {
    let (mut engine, child, realm) = parent_and_child("<div id='shared'>Initial</div>");
    let node = child.doc.borrow().get_element_by_id("shared").unwrap();
    let parent_realm = engine.ctx.realm().clone();

    // Force the first wrapper creation from the parent execution path.
    let wrapper = bindings::element_obj(&child, node, &mut engine.ctx).unwrap();
    assert_eq!(*engine.ctx.realm(), parent_realm);
    assert_eq!(
        child_eval(&mut engine, &realm, "document.getElementById('shared')").as_object(),
        Some(wrapper),
    );
    assert_eq!(
        engine
            .eval(
                r#"
        var shared = childDocument.getElementById('shared');
        shared.textContent = 'Edited by parent';
        shared === childDocument.querySelector('#shared') &&
          shared.ownerDocument === childDocument &&
          shared instanceof childDocument.defaultView.HTMLDivElement &&
          !(shared instanceof HTMLDivElement) &&
          childDocument.defaultView !== window &&
          childDocument.defaultView.document === childDocument &&
          childDocument.location === childDocument.defaultView.location &&
          childDocument.location.href === 'https://example.test/child' &&
          location.href === 'https://example.test/parent';
    "#
            )
            .unwrap()
            .as_boolean(),
        Some(true)
    );
    assert_eq!(
        child_eval(
            &mut engine,
            &realm,
            r#"
        const shared = document.getElementById('shared');
        if (shared.textContent !== 'Edited by parent') throw Error('stale child document');
        shared.textContent = 'Edited by child';
        document.defaultView === window && document.location === location;
    "#
        )
        .as_boolean(),
        Some(true)
    );
    assert_eq!(
        engine
            .eval("shared.textContent === 'Edited by child'")
            .unwrap()
            .as_boolean(),
        Some(true)
    );
}

#[test]
fn adopting_a_child_node_preserves_wrappers_and_routes_events_to_the_new_window() {
    let (mut engine, _child, realm) =
        parent_and_child("<button id='moving'><span id='label'>Go</span></button>");
    child_eval(
        &mut engine,
        &realm,
        r#"
        var childButton = document.getElementById('moving'), childHits = 0, targetPaths = [];
        window.addEventListener('realmprobe', () => ++childHits);
        childButton.addEventListener('realmprobe', function(event) {
          const owner = childButton.ownerDocument;
          const path = event.composedPath();
          targetPaths.push(this === childButton && event.target === childButton &&
            event.currentTarget === childButton && path[0] === childButton &&
            path[path.length - 2] === owner && path[path.length - 1] === owner.defaultView);
        });
    "#,
    );
    assert_eq!(engine.eval(r#"
        var moving = childDocument.getElementById('moving');
        var nested = childDocument.getElementById('label'), parentHits = [];
        window.addEventListener('realmprobe', function(event) {
          parentHits.push(this === window && event.currentTarget === window && event.target === moving);
        });
        moving.dispatchEvent(new Event('realmprobe', {bubbles: true}));
        var before = parentHits.length;
        var adopted = document.adoptNode(moving);
        document.body.append(adopted);
        moving.dispatchEvent(new Event('realmprobe', {bubbles: true}));
        before === 0 && parentHits.length === 1 && parentHits[0] &&
          adopted === moving && document.getElementById('moving') === moving &&
          document.getElementById('label') === nested && nested.ownerDocument === document &&
          moving.ownerDocument === document && childDocument.getElementById('moving') === null;
    "#).unwrap().as_boolean(), Some(true));
    assert_eq!(
        child_eval(
            &mut engine,
            &realm,
            "childHits === 1 && targetPaths.length === 2 && targetPaths.every(Boolean)"
        )
        .as_boolean(),
        Some(true)
    );
}

#[test]
fn adopting_a_child_form_preserves_proxy_and_control_collection_identity() {
    let (mut engine, _child, _realm) =
        parent_and_child("<form id='moving'><input name='field' value='value'></form>");
    assert_eq!(engine.eval(r#"
        const form = childDocument.getElementById('moving');
        const controls = form.elements, input = controls.namedItem('field');
        const adopted = document.adoptNode(form);
        document.body.append(adopted);
        adopted === form && document.getElementById('moving') === form &&
          form.elements === controls && controls[0] === input && controls.namedItem('field') === input &&
          input.ownerDocument === document && childDocument.getElementById('moving') === null;
    "#).unwrap().as_boolean(), Some(true));
}

#[test]
fn module_fetch_and_cache_follow_the_referrer_realm() {
    use crate::{ScriptResource, ScriptResourceLoader, module_loader, script};
    use std::cell::Cell;

    fn loader(value: &'static str, calls: &Rc<Cell<usize>>) -> ScriptResourceLoader {
        let calls = calls.clone();
        Rc::new(move |url| {
            assert_eq!(url, "https://example.test/shared.js");
            calls.set(calls.get() + 1);
            Some(ScriptResource {
                body: format!("export const value = '{value}';").into_bytes(),
                content_type: None,
                final_url: None,
                crossed_origin: false,
            nosniff: false,
            })
        })
    }

    let (mut engine, child, child_realm) = parent_and_child("<main></main>");
    let parent_realm = engine.ctx.realm().clone();
    let parent_calls = Rc::new(Cell::new(0));
    let child_calls = Rc::new(Cell::new(0));
    module_loader::install(Some(loader("parent", &parent_calls)), Default::default(), &parent_realm);
    module_loader::install(Some(loader("child", &child_calls)), Default::default(), &child_realm);

    const SOURCE: &str = r#"
        import { value } from './shared.js';
        globalThis.moduleValue = value;
    "#;
    let parent = engine.host.clone();
    script::eval_module(
        &parent,
        SOURCE,
        "https://example.test/first.js",
        &mut engine.ctx,
    )
    .unwrap();
    engine.ctx.enter_realm(child_realm.clone());
    script::eval_module(
        &child,
        SOURCE,
        "https://example.test/first.js",
        &mut engine.ctx,
    )
    .unwrap();
    script::eval_module(
        &child,
        SOURCE,
        "https://example.test/second.js",
        &mut engine.ctx,
    )
    .unwrap();
    engine.ctx.enter_realm(parent_realm);
    script::eval_module(
        &parent,
        SOURCE,
        "https://example.test/second.js",
        &mut engine.ctx,
    )
    .unwrap();

    assert_eq!(
        engine
            .eval("moduleValue === 'parent'")
            .unwrap()
            .as_boolean(),
        Some(true)
    );
    assert_eq!(
        child_eval(&mut engine, &child_realm, "moduleValue === 'child'").as_boolean(),
        Some(true)
    );
    assert_eq!((parent_calls.get(), child_calls.get()), (1, 1));
}

#[test]
fn detached_documents_have_no_window_event_parent() {
    let mut engine = JsEngine::new(document("<main></main>", "/parent")).unwrap();
    let observed = engine
        .eval(
            r#"
        const detached = document.implementation.createHTMLDocument('');
        const button = detached.createElement('button');
        detached.body.append(button);
        let windowHits = 0, documentHits = 0;
        window.addEventListener('detachedprobe', () => ++windowHits);
        detached.addEventListener('detachedprobe', () => ++documentHits);
        button.dispatchEvent(new Event('detachedprobe', { bubbles: true }));
        detached.defaultView === null && detached.location === null
          && documentHits === 1 && windowHits === 0;
    "#,
        )
        .unwrap();
    assert_eq!(observed.as_boolean(), Some(true));
}
