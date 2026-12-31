use donnatella_js::JsEngine;

fn holds(script: &str) {
    let mut doc = donnatella_html::parse("<!DOCTYPE html><div id=d><b>x</b></div><form><input name=a value=1><input type=checkbox name=c></form>");
    doc.url = Some("https://example.test/".into());
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(&format!(
        "const failed = [];
         const check = (name, ok) => {{ if (!ok) failed.push(name); }};
         const d = document.getElementById('d');
         {script}
         failed.join(', ') || 'ok'"
    ));
    let text = result.unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(text, "ok");
}

#[test]
fn encoding_cloning_and_random_values() {
    holds(
        r#"
        check('base64', btoa('hi?') === 'aGk/' && atob('aGk=') === 'hi' && atob(btoa('\xff\x00')) === '\xff\x00');
        const bytes = new TextEncoder().encode('a\u00e9\u20ac\u{1f600}');
        check('utf8', bytes.length === 10 && new TextDecoder().decode(bytes) === 'a\u00e9\u20ac\u{1f600}');
        const stream = new TextDecoder();
        check('split', stream.decode(bytes.slice(0, 2), { stream: true }) + stream.decode(bytes.slice(2)) === new TextDecoder().decode(bytes));
        check('bad', new TextDecoder().decode(new Uint8Array([0xff, 0x41])) === '\ufffdA');
        const source = { list: [new Map([[1, new Date(0)]])] };
        source.self = source;
        const copy = structuredClone(source);
        check('clone', copy !== source && copy.self === copy && copy.list[0].get(1).getTime() === 0);
        check('random', /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID())
            && crypto.getRandomValues(new Uint8Array(32)).some(v => v));
        check('intl', new Intl.NumberFormat('en-US').format(1234.5) === '1,234.5');
        "#,
    );
}

#[test]
fn dom_conveniences_edit_the_tree() {
    holds(
        r#"
        const names = () => Array.from(d.childNodes, n => n.nodeName === '#text' ? n.data : n.localName).join();
        d.append('end', document.createElement('i'));
        d.prepend(document.createElement('u'));
        check('append', names() === 'u,b,end,i');
        const b = d.querySelector('b');
        b.before('1'); b.after('2');
        b.replaceWith(document.createElement('s'));
        check('replace', names() === 'u,1,s,2,end,i');
        d.replaceChild(document.createElement('p'), d.firstChild);
        d.insertAdjacentHTML('beforeend', '<em class=k>y</em>');
        check('html', names() === 'p,1,s,2,end,i,em' && d.getElementsByClassName('k').length === 1);
        d.normalize();
        check('attributes', d.toggleAttribute('hidden') && d.hidden && d.getAttributeNames().join() === 'id,hidden');
        check('equal', d.isEqualNode(d.cloneNode(true)) && !d.isEqualNode(document.body));
        const data = new FormData(document.querySelector('form'));
        check('form', [...data].join() === 'a,1');
        check('event', new KeyboardEvent('keydown', { key: 'a' }) instanceof Event
            && new KeyboardEvent('keydown', { key: 'a' }).key === 'a');
        check('headers', new Headers({ 'X-A': '1' }).get('x-a') === '1' && typeof fetch === 'function'
            && typeof new MessageChannel().port1.postMessage === 'function');
        "#,
    );
}

#[test]
fn per_tag_interfaces_answer_instanceof() {
    holds(
        r#"
        check('div', d instanceof HTMLDivElement && d instanceof HTMLElement && d instanceof Element);
        check('other', !(d instanceof HTMLSpanElement) && !(d instanceof SVGElement) && !({} instanceof SVGElement));
        const circle = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
        check('svg', circle instanceof SVGElement && !(circle instanceof HTMLDivElement));
        "#,
    );
}

#[test]
fn mutation_observers_report_wanted_changes() {
    let mut engine = JsEngine::new(donnatella_html::parse("<div id=d class=a><b>x</b></div><p id=p></p>")).unwrap();
    engine.eval(
        r#"
        var log = [];
        const d = document.getElementById('d');
        const seen = new MutationObserver((records, observer) => {
            log.push(records.map(r => [r.type, r.target.localName || r.target.data, r.attributeName, r.oldValue,
                r.addedNodes.length, r.removedNodes.length].join(':')).join(' ') + (observer === seen));
        });
        d.title = 'before';
        seen.observe(d, { childList: true, subtree: true, attributeFilter: ['class'], attributeOldValue: true, characterData: true });
        d.classList.add('b');
        d.title = 'not wanted';
        d.firstChild.firstChild.data = 'y';
        document.getElementById('p').className = 'outside';
        d.firstChild.appendChild(document.createElement('i'));
        d.removeChild(d.firstChild);
        var early = log.length;
        "#,
    ).unwrap();
    engine.pump_timers().unwrap();
    let mut text = |script: &str| engine.eval(script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(text("early + '|' + log.join('|')"),
        "0|attributes:div:class:a:0:0 characterData:y:::0:0 childList:b:::1:0 childList:div:::0:1true");
    assert_eq!(text("d.className = 'c'; const left = seen.takeRecords(); seen.disconnect(); d.className = 'd'; left.length + ':' + seen.takeRecords().length"), "1:0");
}

#[test]
fn class_lists_animations_and_supports() {
    holds(
        r#"
        d.className = 'a b';
        check('replace', d.classList.replace('a', 'c') && d.className === 'c b' && !d.classList.replace('x', 'y'));
        const names = [];
        d.classList.forEach((name, i) => names.push(name + i));
        check('list', names.join() === 'c0,b1' && [...d.classList].join() === 'c,b' && d.classList.length === 2 && d.classList.value === 'c b');
        check('contains', document.contains(d) && !d.contains(document));
        check('supports', CSS.supports('display', 'grid') && CSS.supports('(display: grid)')
            && !CSS.supports('selector(::nothing)') && !CSS.supports('-webkit-touch-callout', 'none'));
        let ended = 0;
        const fade = d.animate([{ opacity: 0 }, { opacity: 0.5 }], { duration: 1e6, fill: 'forwards' });
        fade.onfinish = () => ended++;
        check('running', fade.playState === 'running' && d.getAnimations()[0] === fade && d.style.opacity === '');
        fade.finish();
        check('finished', ended === 1 && d.style.opacity === '0.5' && d.getAnimations().length === 0);
        fade.cancel();
        check('canceled', d.style.opacity === '' && fade.playState === 'idle');
        const video = document.createElement('video');
        check('video', video.load() === undefined && video.canPlayType('video/mp4') === '');
        "#,
    );
}

#[test]
fn node_methods_act_on_the_node_they_are_called_on() {
    holds(
        r#"
        const root = document.documentElement, b = d.querySelector('b');
        check('matches', root.matches.call(d, 'div') && !d.matches.call(b, 'div'));
        check('closest', root.closest.call(b, 'div') === d);
        check('attributes', root.getAttribute.call(d, 'id') === 'd');
        check('query', root.querySelector.call(d, 'b') === b);
        const bare = d.getAttribute;
        let thrown = null;
        try { bare('id'); } catch (e) { thrown = e.name; }
        check('unbound', thrown === 'TypeError');
        "#,
    );
}

#[test]
fn dataset_is_a_live_view_of_the_data_attributes() {
    holds(
        r#"
        d.setAttribute('data-foo-bar', 'a');
        const set = d.dataset;
        check('same', set === d.dataset);
        check('read', set.fooBar === 'a' && 'fooBar' in set && set.nope === undefined && !('nope' in set));
        set.itemId = 7;
        check('write', d.getAttribute('data-item-id') === '7' && set.itemId === '7');
        d.setAttribute('data-late', '');
        check('live', set.late === '');
        check('keys', Object.keys(set).join() === 'fooBar,itemId,late' && JSON.stringify({ ...set }) === '{"fooBar":"a","itemId":"7","late":""}');
        check('delete', delete set.fooBar && !d.hasAttribute('data-foo-bar') && set.fooBar === undefined);
        Object.assign(set, { a: 1, b: null });
        check('assign', d.dataset.a === '1' && d.getAttribute('data-b') === 'null');
        let thrown = '';
        try { set['x-y'] = 1; } catch (error) { thrown = error.name; }
        check('invalid', thrown === 'SyntaxError');
        check('object', typeof set.hasOwnProperty === 'function' && String(set).startsWith('[object'));
        "#,
    );
}

#[test]
fn streams_carry_chunks_and_bodies() {
    let mut doc = donnatella_html::parse("<p></p>");
    doc.url = Some("https://example.test/".into());
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(
        r#"
        var log = [];
        const read = async (stream) => { const out = []; for await (const chunk of stream) out.push(chunk); return out.join('|'); };
        (async () => {
            let control;
            const early = new ReadableStream({ start(c) { control = c; c.enqueue('a'); } });
            const reader = early.getReader();
            log.push(early.locked, control.desiredSize, (await reader.read()).value);
            const later = reader.read();
            control.enqueue('b'); control.close();
            log.push((await later).value, (await reader.read()).done, control.desiredSize);
            let n = 0;
            const pulled = new ReadableStream({ pull(c) { n < 3 ? c.enqueue(n++) : c.close(); } });
            const [left, right] = pulled.tee();
            log.push(await read(left), await read(right));
            const upper = new TransformStream({ transform(chunk, c) { c.enqueue(chunk.toUpperCase()); }, flush(c) { c.enqueue('END'); } });
            log.push(await read(ReadableStream.from(['x', 'y']).pipeThrough(upper)));
            const bytes = new TextEncoder().encode('h\u00e9');
            log.push(await read(ReadableStream.from([bytes.slice(0, 2), bytes.slice(2)]).pipeThrough(new TextDecoderStream())));
            const failed = new ReadableStream({ pull() { throw new Error('no'); } });
            log.push(await failed.getReader().read().catch((error) => error.message));
            const response = new Response('body');
            const copy = response.clone();
            log.push(new TextDecoder().decode((await response.body.getReader().read()).value), await copy.text());
            log.push(await new Response(ReadableStream.from([bytes])).text(), new Response(null).body);
        })().catch((error) => log.push('threw ' + error));
        "#,
    ).unwrap();
    engine.pump_timers_until_quiet(20).unwrap();
    let log = engine.eval("log.map(String).join(' ')").unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(log, "true 0 a b true 0 0|1|2 0|1|2 X|Y|END h|\u{e9} no body body h\u{e9} null");
}

#[test]
fn tree_walkers_and_node_iterators_visit_what_the_filter_accepts() {
    holds(
        r#"
        d.innerHTML = '<p>a<i>b</i></p><u><b>c</b></u><s>d</s>';
        const names = (walker, step = 'nextNode') => { const out = []; for (let n; (n = walker[step]());) out.push(n.localName || n.data); return out.join(); };
        check('all', names(document.createTreeWalker(d)) === 'p,a,i,b,u,b,c,s,d');
        check('text', names(document.createTreeWalker(d, NodeFilter.SHOW_TEXT)) === 'a,b,c,d');
        const filter = (n) => n.localName === 'u' ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
        const walker = document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT, { acceptNode: filter });
        check('reject', names(walker) === 'p,i,s' && names(walker, 'previousNode') === 'i,p,div');
        walker.currentNode = d;
        check('steps', walker.firstChild().localName === 'p' && walker.nextSibling().localName === 's'
            && walker.nextSibling() === null && walker.parentNode() === d && walker.lastChild().localName === 's');
        const iterator = document.createNodeIterator(d, NodeFilter.SHOW_ELEMENT, filter);
        check('iterator', names(iterator) === 'div,p,i,b,s' && names(iterator, 'previousNode') === 's,b,i,p,div');
        "#,
    );
}

#[test]
fn the_attribute_list_is_live() {
    holds(
        r#"
        const map = d.attributes;
        d.setAttribute('data-x', '1');
        check('same', d.attributes === map && map instanceof NamedNodeMap && map[0] instanceof Attr);
        check('live', map.length === 2 && map[1].name === 'data-x' && map['data-x'].value === '1' && map[2] === undefined);
        check('loops', [...map].map((a) => a.name).join() === 'id,data-x' && Object.keys(map).join() === '0,1' && 1 in map && !(2 in map));
        const attr = d.getAttributeNode('data-x');
        attr.value = '2';
        check('writes', d.getAttribute('data-x') === '2' && attr.ownerElement === d);
        check('removes', d.removeAttributeNode(attr) === attr && attr.ownerElement === null && attr.value === '2' && map.length === 1);
        let missing;
        try { d.removeAttributeNode(attr); } catch (error) { missing = error.name; }
        check('missing', missing === 'NotFoundError');
        const made = document.createAttribute('Title');
        made.value = 'new';
        check('sets', d.setAttributeNode(made) === null && d.title === 'new' && map.getNamedItem('title').value === 'new');
        d.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '#a');
        check('namespaced', map['xlink:href'].prefix === 'xlink' && d.hasAttributeNS('http://www.w3.org/1999/xlink', 'href'));
        while (map.length) d.removeAttributeNode(map[0]);
        check('emptied', !d.hasAttributes() && d.outerHTML.startsWith('<div>'));
        "#,
    );
}

#[test]
fn scripts_may_nest_a_few_thousand_calls() {
    std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(|| holds(
        r#"
        const down = (n) => n && 1 + down(n - 1);
        check('deep', down(3000) === 3000);
        const each = (n) => { let r = 0; if (n) [1].forEach(() => { r = 1 + each(n - 1); }); return r; };
        check('native', each(1500) === 1500);
        "#,
    )).unwrap().join().unwrap();
}

#[test]
fn slow_requests_hold_up_neither_timers_nor_each_other() {
    use std::sync::{Arc, Condvar, Mutex};
    let mut doc = donnatella_html::parse("<p></p>");
    doc.url = Some("https://example.test/".into());
    let mut engine = JsEngine::new(doc).unwrap();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = gate.clone();
    engine.set_requester(Arc::new(move |request| {
        if request.url.ends_with("/slow") {
            let guard = held.0.lock().unwrap();
            drop(held.1.wait_while(guard, |open| !*open).unwrap());
        }
        assert!(!request.url.ends_with("/crash"), "expected by the test");
        let mut answer = format!("{} {:?} {}", request.method, request.credentials, request.url);
        if !request.body.is_empty() { answer += &format!(" {}", String::from_utf8_lossy(&request.body)); }
        Some(donnatella_js::ScriptResponse {
            url: request.url.clone(), status: 200, status_text: "OK".into(), headers: Vec::new(), body: answer.into_bytes(),
        })
    }));
    engine.eval(
        r#"
        var log = [];
        const note = (name) => (value) => log.push(name + ':' + (value && value.name || value));
        const get = (url, init) => fetch(url, init).then((r) => r.text());
        get('/slow').then(note('slow'));
        const stop = new AbortController();
        stop.signal.onabort = () => log.push('onabort');
        get('/slow', { signal: stop.signal }).catch(note('stopped'));
        get('/slow', { signal: AbortSignal.timeout(30) }).catch(note('late'));
        fetch('/x', { signal: AbortSignal.abort() }).catch(note('never'));
        get('/crash').catch(note('crash'));
        get('https://other.test/api', { method: 'POST', body: new URLSearchParams({ a: 1 }), credentials: 'include' }).then(note('other'));
        const xhr = new XMLHttpRequest();
        xhr.open('GET', '/slow'); xhr.timeout = 30; xhr.ontimeout = () => log.push('timeout ' + xhr.readyState); xhr.send();
        setTimeout(() => { log.push('timer'); stop.abort(); }, 20);
        "#,
    ).unwrap();
    let mut done = |text: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            engine.pump_timers().unwrap();
            let log = engine.eval("log.join('\\n')").unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
            if log.contains(text) || std::time::Instant::now() > end { return log; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let mut log = String::new();
    for line in ["timer", "onabort", "stopped:AbortError", "late:TimeoutError", "never:AbortError", "crash:TypeError",
        "timeout 4", "other:POST Include https://other.test/api a=1"] {
        log = done(line);
        assert!(log.lines().any(|l| l == line), "{line} missing in\n{log}");
    }
    assert!(!log.contains("slow:"));
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert!(done("slow:").contains("slow:GET SameOrigin https://example.test/slow"));
}

#[test]
fn request_and_response_bytes_are_not_read_as_text() {
    use std::sync::Arc;
    let mut doc = donnatella_html::parse("<p></p>");
    doc.url = Some("https://example.test/".into());
    let mut engine = JsEngine::new(doc).unwrap();
    // the reply is what was sent, so both directions are covered
    engine.set_requester(Arc::new(|request| Some(donnatella_js::ScriptResponse {
        url: request.url.clone(), status: 200, status_text: "OK".into(), headers: Vec::new(), body: request.body.clone(),
    })));
    engine.eval(r#"
        var log = [];
        const bytes = new Uint8Array([0, 255, 128, 13, 10]);
        const post = (name, body) => fetch('/echo', { method: 'POST', body })
            .then((r) => r.arrayBuffer()).then((b) => log.push(name + ' ' + new Uint8Array(b).join()));
        post('view', bytes);
        post('blob', new Blob([bytes]));
        const xhr = new XMLHttpRequest();
        xhr.open('POST', '/echo');
        xhr.responseType = 'arraybuffer';
        xhr.onload = () => log.push('xhr ' + new Uint8Array(xhr.response).join());
        xhr.send(bytes.buffer);
        const form = new FormData();
        form.append('a"b', 'one\ntwo');
        form.append('f', new File(['hi'], 'x.txt', { type: 'text/plain' }));
        const describe = async (response) => {
            const type = response.headers.get('content-type');
            const sent = await response.formData();
            return `${sent.get('a%22b')} ${sent.get('f').name} ${await sent.get('f').text()}`;
        };
        // the reply carries the request's type, so read it as the form it is
        const request = new Request('/echo', { method: 'POST', body: form });
        const type = request.headers.get('content-type');
        fetch(request).then((r) => r.arrayBuffer())
            .then((b) => new Response(b, { headers: { 'Content-Type': type } }).formData())
            .then(async (sent) => log.push('form ' + JSON.stringify(sent.get('a%22b')) + ' ' + await sent.get('f').text()));
    "#).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        engine.pump_timers().unwrap();
        let log = engine.eval("log.sort().join(';')").unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
        if log.matches(';').count() == 3 || std::time::Instant::now() > end {
            assert_eq!(log, "blob 0,255,128,13,10;form \"one\\r\\ntwo\" hi;view 0,255,128,13,10;xhr 0,255,128,13,10");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn observers_look_native_to_scripts_that_would_replace_them() {
    let mut engine = JsEngine::new(donnatella_html::parse("<p id=p>text</p>")).unwrap();
    engine.eval(r#"
        var seen = [];
        var kept = 'IntersectionObserver' in window && 'IntersectionObserverEntry' in window
            && 'intersectionRatio' in IntersectionObserverEntry.prototype
            && 'isIntersecting' in IntersectionObserverEntry.prototype
            && 'contentRect' in ResizeObserverEntry.prototype;
        new IntersectionObserver(([entry]) => seen.push(
            entry instanceof IntersectionObserverEntry && entry.isIntersecting && entry.target.id === 'p'
        )).observe(document.getElementById('p'));
        new ResizeObserver(([entry]) => seen.push(
            entry instanceof ResizeObserverEntry && entry.contentRect.width > 0
        )).observe(document.getElementById('p'));
    "#).unwrap();
    engine.pump_animation_frame().unwrap();
    assert!(engine.eval("kept && seen.join() === 'true,true'").unwrap().to_boolean());
}

#[test]
fn timers_run_by_deadline_unless_cleared_and_stop_after_their_slice() {
    let mut engine = JsEngine::new(donnatella_html::parse("<p></p>")).unwrap();
    engine.eval(r#"
        var log = [];
        setTimeout(() => log.push('later'), 5);
        setTimeout(() => { log.push('first'); clearTimeout(gone); }, 0);
        const gone = setTimeout(() => log.push('cleared'), 1);
        const tick = setInterval(() => { if (log.push('tick') > 6) clearInterval(tick); }, 2);
    "#).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    engine.pump_timers().unwrap();
    assert!(engine.eval("log.join() === 'first,tick,later'").unwrap().to_boolean());

    engine.set_task_slice(std::time::Duration::ZERO);
    engine.eval("log = []; clearInterval(tick); for (const n of [1, 2, 3]) setTimeout(() => log.push(n), 0)").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    for done in ["1", "1,2", "1,2,3"] {
        engine.pump_timers().unwrap();
        assert!(engine.eval(&format!("log.join() === '{done}'")).unwrap().to_boolean(), "{done}");
    }
}

#[test]
fn scrolling_by_the_user_replaces_a_script_scroll_not_yet_shown() {
    let mut engine = JsEngine::new(donnatella_html::parse("<div style='height: 5000px'></div>")).unwrap();
    engine.set_viewport(800.0, Some(600.0));
    let offset = |engine: &mut JsEngine| engine.eval("scrollY").unwrap().as_number().unwrap();
    engine.eval("scrollTo(0, 0)").unwrap();
    assert!(engine.requested_viewport_scroll().is_none(), "already there");

    engine.sync_viewport_scroll([0.0, 900.0], None);
    engine.eval("scrollTo(0, 100)").unwrap();
    // the front end repeats the position it had when the script ran
    engine.sync_viewport_scroll([0.0, 900.0], None);
    assert_eq!(engine.requested_viewport_scroll().map(|request| request.offset), Some([0.0, 100.0]));
    assert_eq!(offset(&mut engine), 100.0);

    engine.sync_viewport_scroll([0.0, 1000.0], None);
    assert!(engine.requested_viewport_scroll().is_none());
    assert_eq!(offset(&mut engine), 1000.0);
}

#[test]
fn closed_disclosures_report_descendant_geometry_without_revealing_content() {
    let mut engine = JsEngine::new(donnatella_html::parse(r#"
        <!doctype html><style>
        body { margin: 0 }
        .frame { position: relative; top: 5px; left: 9px; width: 160px }
        summary { line-height: 20px }
        details::details-content { padding-inline: 6px }
        #item { height: 25px }
        </style><div class=frame>
        <details id=outer><summary>Outer</summary>
        <details id=inner><summary>Inner</summary><div id=item></div></details>
        </details><div id=after></div></div>
    "#)).unwrap();
    let result = engine.eval(r#"
        const [outer, inner, item, after] = ['outer', 'inner', 'item', 'after']
            .map(id => document.getElementById(id));
        const following = after.getBoundingClientRect().top;
        const closed = item.getBoundingClientRect();
        const measured = closed.x === 21 && closed.y === 45 && closed.width === 136 &&
            closed.height === 25 && item.offsetWidth === 136 && item.offsetHeight === 25 &&
            item.offsetParent.className === 'frame' && item.offsetTop === 40;
        const unchanged = !outer.open && !inner.open && !item.checkVisibility() &&
            after.getBoundingClientRect().top === following;
        outer.open = true;
        inner.open = true;
        const open = item.getBoundingClientRect();
        inner.open = false;
        outer.open = false;
        item.style.height = '31px';
        const reclosed = item.getBoundingClientRect();
        measured && unchanged && open.x === closed.x && open.y === closed.y &&
            item.getClientRects().length === 1 && reclosed.height === 31 &&
            after.getBoundingClientRect().top === following;
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn engine_internals_survive_a_patched_iterator() {
    let mut engine = JsEngine::new(donnatella_html::parse("<p>x</p>")).unwrap();
    engine.eval(
        r#"
        let reads = 0;
        const pairs = {};
        Object.defineProperty(pairs, Symbol.iterator, {
            get() { ++reads; return function* () { yield ['a', 'b']; }; },
        });
        const query = new URLSearchParams(pairs).toString();

        const controller = new AbortController();
        const follower = AbortSignal.any([controller.signal]);
        const iterator = Object.getPrototypeOf([][Symbol.iterator]());
        const next = iterator.next;
        let calls = 0;
        iterator.next = () => (calls++ ? { done: true } : { done: false, value: 8 });
        controller.abort();
        iterator.next = next;
        document.title = `${query} ${reads} ${follower.aborted}`;
        "#,
    ).unwrap();
    assert_eq!(engine.eval("document.title").unwrap().as_string().unwrap().to_std_string_lossy(), "a=b 1 true");
}

#[test]
fn style_declarations_answer_which_properties_exist() {
    let mut engine = JsEngine::new(donnatella_html::parse("<p style='color: red'>x</p>")).unwrap();
    let result = engine.eval(r#"
        const inline = document.querySelector('p').style, computed = getComputedStyle(document.querySelector('p'));
        const detached = document.createElement('div').style;
        [inline, computed, detached].every(style => 'transform' in style && 'transformOrigin' in style &&
            'margin-left' in style && !('noSuchThing' in style) && !('msTransform' in style) &&
            style instanceof CSSStyleDeclaration && typeof style.getPropertyValue === 'function') &&
            inline.color === 'red'
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn assigning_class_list_sets_the_class() {
    let mut engine = JsEngine::new(donnatella_html::parse("<p class='a'>x</p>")).unwrap();
    let result = engine.eval(r#"
        const p = document.querySelector('p'), list = p.classList;
        p.classList = 'b c';
        p.className === 'b c' && p.classList === list && [...list.values()].join() === 'b,c'
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn message_ports_queue_until_started_and_can_be_transferred() {
    let mut doc = donnatella_html::parse("<!DOCTYPE html><p>x</p>");
    doc.url = Some("https://example.test/".into());
    let mut engine = JsEngine::new(doc).unwrap();
    let text = |engine: &mut JsEngine, script: &str| {
        engine.eval(script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy()
    };
    engine.eval(r#"
        var log = [];
        const a = new MessageChannel(), b = new MessageChannel();
        // nothing is delivered to a port that only has a listener
        a.port2.addEventListener('message', (event) => log.push('early ' + event.data));
        a.port1.postMessage(1);
        a.port1.postMessage(2);
        var late = () => a.port2.start();

        // a port goes through another port, and through structuredClone
        b.port2.onmessage = (event) => {
            const moved = event.ports[0];
            log.push('ports ' + event.ports.length + ' ' + (moved instanceof MessagePort) + ' ' + (moved !== c.port2));
            moved.onmessage = (inner) => log.push('inner ' + inner.data.text + ' ' + (inner.target === moved));
        };
        const c = new MessageChannel();
        c.port1.postMessage({ text: 'queued' });
        b.port1.postMessage('carry', [c.port2]);
        const errors = [];
        for (const attempt of [
            () => b.port1.postMessage(0, [c.port2]),          // already transferred
            () => b.port1.postMessage(0, [b.port1]),          // itself
            () => b.port1.postMessage(0, [b.port2]),          // its own other end
            () => structuredClone(c.port1),                   // not in the transfer list
        ]) {
            try { attempt(); errors.push('none'); } catch (error) { errors.push(error.name); }
        }
        log.push(errors.join(','));
        const d = new MessageChannel();
        const copy = structuredClone({ port: d.port2 }, { transfer: [d.port2] });
        copy.port.onmessage = (event) => log.push('cloned ' + event.data);
        d.port1.postMessage('x');
        d.port2.onmessage = () => log.push('old port still receives');
        // a closed channel carries nothing
        const e = new MessageChannel();
        e.port2.onmessage = () => log.push('closed channel delivered');
        e.port1.close();
        e.port1.postMessage('lost');
        e.port2.postMessage('lost');
    "#).unwrap();
    for _ in 0..3 {
        engine.pump_timers().unwrap();
    }
    assert_eq!(text(&mut engine, "log.join('|')"),
        "DataCloneError,DataCloneError,DataCloneError,DataCloneError|ports 1 true true|inner queued true|cloned x");
    engine.eval("late()").unwrap();
    for _ in 0..2 {
        engine.pump_timers().unwrap();
    }
    assert_eq!(text(&mut engine, "log.slice(4).join('|')"), "early 1|early 2");
}
