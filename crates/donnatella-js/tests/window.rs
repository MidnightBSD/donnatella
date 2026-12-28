use donnatella_js::JsEngine;

fn engine() -> JsEngine {
    let mut doc = donnatella_html::parse("<!DOCTYPE html><div id=d><b>x</b><!--c--><i>y<u>z</u></i></div>");
    doc.url = Some("https://example.test/".into());
    JsEngine::new(doc).unwrap()
}

fn text(engine: &mut JsEngine, script: &str) -> String {
    engine.eval(script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy()
}

fn holds(script: &str) {
    let mut engine = engine();
    let script = format!(
        "const failed = [];
         const check = (name, ok) => {{ if (!ok) failed.push(name); }};
         const d = document.getElementById('d');
         {script}
         failed.join(', ') || 'ok'"
    );
    assert_eq!(text(&mut engine, &script), "ok");
}

#[test]
fn navigator_has_the_firefox_shape() {
    holds(
        r#"
        check('interface', navigator instanceof Navigator && Object.getOwnPropertyNames(navigator).length === 0
            && String(navigator) === '[object Navigator]' && !navigator.hasOwnProperty('userAgent'));
        check('strings', navigator.appCodeName === 'Mozilla' && navigator.productSub === '20100101'
            && navigator.vendorSub === '' && navigator.oscpu === navigator.platform && /Donnatella/.test(navigator.userAgent));
        check('flags', navigator.javaEnabled() === false && navigator.doNotTrack === 'unspecified'
            && navigator.globalPrivacyControl === false && navigator.pdfViewerEnabled === false && navigator.onLine);
        check('lists', navigator.languages.join() === 'en-US,en' && navigator.plugins.length === 0
            && navigator.plugins.namedItem('Flash') === null && navigator.mimeTypes['application/pdf'] === undefined);
        check('activation', navigator.userActivation.isActive === false);
        check('beacon', navigator.sendBeacon('https://other.test/log', 'a') === false
            && navigator.sendBeacon('/log', 'a') === true);
        check('unimplemented', !('serviceWorker' in navigator) && !('userAgentData' in navigator));
        "#,
    );
}

#[test]
fn window_members_and_singleton_interfaces() {
    holds(
        r#"
        check('noops', [focus, blur, close, stop, print, resizeTo].every(f => typeof f === 'function')
            && open('/x') === null && find('x') === false);
        check('values', opener === null && screenX === 0 && status === '' && name === '' && length === 0
            && clientInformation === navigator && menubar.visible && visualViewport.width === innerWidth);
        window.name = 5;
        check('name', name === '5');
        check('selection', getSelection().toString() === '' && document.getSelection().rangeCount === 0);
        check('singletons', history instanceof History && screen instanceof Screen && location instanceof Location
            && localStorage instanceof Storage && location.href === 'https://example.test/');
        const written = [];
        const real = Storage.prototype.setItem;
        Storage.prototype.setItem = function (key, value) { written.push(key); return real.call(this, key, value); };
        localStorage.setItem('a', '1'); sessionStorage.setItem('b', '2');
        // no store is attached here, so only the dispatch is checked
        check('storage', written.join() === 'a,b' && Object.getPrototypeOf(localStorage) === Storage.prototype
            && Object.getOwnPropertyNames(localStorage).length === 0 && localStorage.length === 0
            && localStorage.getItem('a') === null);
        let illegal = false;
        try { real.call({}, 'a', '1'); } catch (error) { illegal = error instanceof TypeError; }
        check('receiver', illegal);
        check('geometry', new DOMRect(1, 2, 3, 4).bottom === 6 && new DOMPoint(1).w === 1);
        check('events', new TransitionEvent('transitionend', { propertyName: 'x' }).propertyName === 'x'
            && new CloseEvent('close') instanceof Event);
        "#,
    );
}

#[test]
fn page_variables_replace_window_members() {
    let mut engine = engine();
    engine.eval("var length = 7; var screenX = 'mine'; var status = 1;").unwrap();
    assert_eq!(text(&mut engine, "[length, screenX, status].join()"), "7,mine,1");
}

#[test]
fn tree_walkers_and_node_iterators() {
    holds(
        r#"
        const names = (walk) => { const out = []; let n; while ((n = walk.nextNode())) out.push(n.nodeName); return out.join(); };
        check('elements', names(document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT)) === 'B,I,U');
        check('comments', names(document.createTreeWalker(d, NodeFilter.SHOW_COMMENT)) === '#comment');
        const rejecting = { acceptNode: n => n.nodeName === 'I' ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT };
        check('reject', names(document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT, rejecting)) === 'B');
        const walk = document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT);
        check('moves', walk.lastChild().nodeName === 'I' && walk.firstChild().nodeName === 'U'
            && walk.parentNode().nodeName === 'I' && walk.previousSibling().nodeName === 'B'
            && walk.nextSibling().nodeName === 'I' && walk.previousNode().nodeName === 'B');
        const iterator = document.createNodeIterator(d, NodeFilter.SHOW_ELEMENT);
        check('iterator', names(iterator) === 'DIV,B,I,U' && iterator.previousNode().nodeName === 'U'
            && iterator.previousNode().nodeName === 'I');
        "#,
    );
}

#[test]
fn abort_signals_messages_and_file_reader() {
    let mut engine = engine();
    engine
        .eval(
            r#"
        var log = [];
        const controller = new AbortController();
        controller.signal.addEventListener('abort', () => log.push('listener'));
        controller.signal.onabort = () => log.push('handler');
        controller.abort();
        controller.abort();
        log.push(controller.signal.aborted, controller.signal.reason.name, AbortSignal.abort('why').reason);
        fetch('/x', { signal: controller.signal }).catch(e => log.push('fetch ' + e.name));
        addEventListener('message', e => log.push('message ' + e.data.n + ' ' + e.origin + ' ' + (e.source === window)));
        postMessage({ n: 1 }, '*');
        postMessage({ n: 2 }, 'https://other.test');
        const reader = new FileReader();
        reader.onload = () => log.push(reader.result);
        reader.readAsDataURL(new Blob(['hi'], { type: 'text/plain' }));
        "#,
        )
        .unwrap();
    for _ in 0..3 {
        engine.pump_timers().unwrap();
    }
    let log = text(&mut engine, "log.sort().join('|')");
    assert_eq!(
        log,
        "AbortError|data:text/plain;base64,aGk=|fetch AbortError|handler|listener|message 1 https://example.test true|true|why"
    );
}

#[test]
fn document_node_and_legacy_members() {
    holds(
        r#"
        check('tree', document.parentNode === null && document.textContent === null && document.ownerDocument === null
            && document.firstElementChild === document.documentElement && document.children.length === 1);
        check('constants', document.DOCUMENT_NODE === 9 && Node.ELEMENT_NODE === 1 && d.TEXT_NODE === 3);
        const b = d.querySelector('b'), i = d.querySelector('i');
        check('position', b.compareDocumentPosition(i) === Node.DOCUMENT_POSITION_FOLLOWING
            && i.compareDocumentPosition(b) === Node.DOCUMENT_POSITION_PRECEDING
            && d.compareDocumentPosition(b) === 20 && b.compareDocumentPosition(d) === 10
            && document.compareDocumentPosition(d) === 20);
        document.dir = 'rtl'; document.bgColor = 'red';
        check('reflected', document.documentElement.getAttribute('dir') === 'rtl'
            && document.body.getAttribute('bgcolor') === 'red' && document.designMode === 'off');
        check('refused', document.execCommand('copy') === false && document.fullscreenEnabled === false
            && document.fullscreenElement === null);
        check('fonts', document.fonts.status === 'loaded' && typeof document.fonts.ready.then === 'function'
            && document.fonts.check('12px serif'));
        check('lists', document.anchors.length === 0 && document.open() === document && document.close() === undefined);
        "#,
    );
}
