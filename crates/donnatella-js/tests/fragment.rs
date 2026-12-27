use donnatella_js::JsEngine;

#[test]
fn assigning_location_hash_updates_target_and_queues_navigation() {
    let mut doc = donnatella_html::parse(
        r#"<!doctype html>
           <style>:target { height: 44px } :target + p { color: green }</style>
           <a name="résumé" id="legacy">first</a>
           <p id="r%C3%A9sum%C3%A9">literal</p><p id="following">adjacent</p>"#,
    );
    doc.url = Some("https://example.test/page.html#legacy".into());
    let mut engine = JsEngine::new(doc).unwrap();
    for assertion in [
        "document.compatMode === 'CSS1Compat'",
        "document.querySelector(':target').id === 'legacy'",
        "(location.hash = 'résumé', location.hash === '#r%C3%A9sum%C3%A9')",
        "document.getElementById('r%C3%A9sum%C3%A9').matches(':target')",
        "document.querySelector(':target + p') === document.getElementById('following')",
        "document.getElementById('r%C3%A9sum%C3%A9').offsetHeight === 44",
    ] {
        let result = engine.eval(assertion).unwrap_or_else(|error| panic!("{assertion}: {error}"));
        assert_eq!(result.as_boolean(), Some(true), "{assertion}");
    }
    assert_eq!(
        engine.take_navigation().as_deref(),
        Some("https://example.test/page.html#r%C3%A9sum%C3%A9")
    );
    engine.eval("location.hash = '#r%C3%A9sum%C3%A9'").unwrap();
    assert_eq!(engine.take_navigation(), None);
    let result = engine.eval("location.hash = ''; location.hash === '' && document.querySelector(':target') === null").unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    assert_eq!(
        engine.take_navigation().as_deref(),
        Some("https://example.test/page.html#")
    );
}

#[test]
fn assigning_window_location_keeps_the_location_object_and_uses_the_document_base() {
    let mut doc = donnatella_html::parse("<base href='/assets/'>");
    doc.set_url(Some("https://example.test/container/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    assert!(engine.eval(
        "const original = window.location; window.location = 'one';
         document.location === original && location === original",
    ).unwrap().to_boolean());
    assert_eq!(engine.take_navigation().as_deref(), Some("https://example.test/assets/one"));
    engine.eval("location.replace('two')").unwrap();
    assert_eq!(engine.take_navigation().as_deref(), Some("https://example.test/assets/two"));
    engine.eval("location.href = 'file:///private'").unwrap();
    assert_eq!(engine.take_navigation(), None);
}

#[test]
fn trusted_hashchange_targets_only_the_window_and_reports_both_urls() {
    let mut engine = JsEngine::new(donnatella_html::parse("<title>fragment</title>")).unwrap();
    engine.eval(r#"
        let captured, count = 0, documentCount = 0, removedCount = 0, once = 0;
        const removed = () => { ++removedCount; };
        window.addEventListener('hashchange', removed);
        window.removeEventListener('hashchange', removed);
        document.addEventListener('hashchange', () => { ++documentCount; });
        window.addEventListener('hashchange', () => { ++once; }, { once: true });
        window.onhashchange = function (event) {
            ++count;
            event.preventDefault();
            if (this === window && event instanceof HashChangeEvent && event instanceof Event &&
                event.isTrusted && event.target === window && event.currentTarget === window &&
                event.eventPhase === 2 && !event.bubbles && !event.cancelable && !event.defaultPrevented)
            {
                captured = event;
            }
        };
    "#).unwrap();
    engine
        .dispatch_hashchange(
            "https://example.test/frame#a",
            "https://example.test/frame#b",
        )
        .unwrap();
    engine
        .dispatch_hashchange(
            "https://example.test/frame#b",
            "https://example.test/frame#c",
        )
        .unwrap();
    assert!(
        engine
            .eval(
                r#"
        count === 2 && documentCount === 0 && removedCount === 0 && once === 1 &&
        captured.type === 'hashchange' && captured.currentTarget === null &&
        captured.eventPhase === 0 && captured.oldURL === 'https://example.test/frame#b' &&
        captured.newURL === 'https://example.test/frame#c' &&
        (new HashChangeEvent('change', { oldURL: 'old', newURL: 'new' })).newURL === 'new'
    "#
            )
            .unwrap()
            .to_boolean()
    );
}

#[test]
fn child_history_queues_traversal_and_distinguishes_assign_from_replace() {
    use donnatella_js::NavigationRequest::{Load, Traverse};

    let mut doc = donnatella_html::parse("<!doctype html>");
    doc.set_url(Some("https://example.test/frame".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval("history.back()").unwrap();
    assert_eq!(engine.take_navigation_request(), None);

    engine.set_child_history_length(3);
    assert!(engine.eval("history.length === 3").unwrap().to_boolean());
    for (script, request) in [
        ("history.back()", Traverse(-1)),
        ("history.forward()", Traverse(1)),
        ("history.go(-2)", Traverse(-2)),
        ("location.assign('#a')", Load {
            url: "https://example.test/frame#a".into(),
            replace: false,
        }),
        ("location.replace('#b')", Load {
            url: "https://example.test/frame#b".into(),
            replace: true,
        }),
    ] {
        engine.eval(script).unwrap();
        assert_eq!(engine.take_navigation_request(), Some(request));
    }
}
