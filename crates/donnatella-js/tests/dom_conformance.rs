//! Behaviour that the DOM and HTML web-platform-tests rely on.
use donnatella_html::parse;
use donnatella_js::JsEngine;

/// Run `script` over `html`; it must end with every `check` passing.
fn holds(html: &str, script: &str) {
    let mut engine = JsEngine::new(parse(html)).unwrap();
    let script = format!(
        "const failed = []; const check = (name, ok) => {{ if (!ok) failed.push(name); }};\n\
         const throws = (name, run) => {{ try {{ run(); return ''; }} catch (e) {{ return e.name; }} }};\n\
         {script}\n;failed.join(', ') || 'ok'"
    );
    let result = engine.eval(&script).unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(result, "ok");
}

#[test]
fn embedded_http_documents_use_the_requester_with_their_own_origin_policy() {
    use donnatella_js::{Credentials, ScriptResponse};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    let mut parent = parse("<iframe></iframe>");
    parent.set_url(Some("https://parent.test/page.html".into()));
    let mut engine = JsEngine::new(parent).unwrap();
    let (capture, requests) = mpsc::channel();
    engine.set_requester(Arc::new(move |request| {
        capture.send(request.clone()).unwrap();
        Some(ScriptResponse {
            url: request.url.clone(),
            status: 200,
            status_text: "OK".into(),
            headers: vec![],
            body: b"child response".to_vec(),
        })
    }));

    for opaque_origin in [false, true] {
        let mut child = parse("<body></body>");
        let page = "https://child.test/nested/frame.html";
        child.set_url(Some(page.into()));
        let mut realm = engine.create_document_realm(child, None, opaque_origin, None).unwrap();
        engine.with_document(&mut realm, |child| {
            child.eval(r#"
                let xhrText = '', fetchText = '';
                const xhr = new XMLHttpRequest();
                xhr.open('GET', 'xhr.txt');
                xhr.onload = () => xhrText = xhr.responseText;
                xhr.onerror = () => xhrText = 'request failed';
                xhr.send();
                fetch('fetch.txt', {credentials: 'omit', mode: 'same-origin'})
                    .then(response => response.text())
                    .then(text => fetchText = text, error => fetchText = String(error));
            "#).unwrap();
            child.pump_timers_until_quiet(10).unwrap();
            child.pump_requests(Duration::from_secs(2)).unwrap();
            let responses = child.eval("xhrText + ' / ' + fetchText").unwrap();
            assert_eq!(responses.to_string(&mut child.ctx).unwrap().to_std_string_lossy(),
                "child response / child response");
        });

        let mut sent: Vec<_> = requests.try_iter().collect();
        sent.sort_by(|a, b| a.url.cmp(&b.url));
        assert_eq!(sent.len(), 2);
        for (request, file, credentials, same_origin_only) in [
            (&sent[0], "fetch.txt", Credentials::Omit, true),
            (&sent[1], "xhr.txt", Credentials::SameOrigin, false),
        ] {
            assert_eq!(request.url, format!("https://child.test/nested/{file}"));
            assert_eq!(request.page, page);
            assert_eq!(request.opaque_origin, opaque_origin);
            assert_eq!(request.credentials, credentials);
            assert_eq!(request.same_origin_only, same_origin_only);
        }
    }
}

#[test]
fn collections_are_live() {
    holds(
        "<div id=host><p id=a>x</p><p class=c>y</p></div>",
        r#"
        const host = document.getElementById('host');
        const children = host.children, nodes = host.childNodes;
        const paragraphs = document.getElementsByTagName('P'), marked = host.getElementsByClassName('c');
        check('types', children instanceof HTMLCollection && nodes instanceof NodeList && paragraphs instanceof HTMLCollection);
        check('same', host.children === children && host.childNodes === nodes);
        check('before', children.length === 2 && paragraphs.length === 2 && marked.length === 1);
        const extra = host.appendChild(document.createElement('p'));
        extra.className = 'c';
        check('after', children.length === 3 && paragraphs[2] === extra && marked.length === 2 && nodes.length === 3);
        check('named', paragraphs.namedItem('a') === children[0] && paragraphs.a === children[0]);
        check('iterable', [...nodes].length === 3 && Array.from(children).length === 3);
        "#,
    );
}

#[test]
fn attributes_are_nodes() {
    holds(
        "<div id=host title=t></div><p></p>",
        r#"
        const host = document.getElementById('host'), other = document.querySelector('p');
        const map = host.attributes, id = host.getAttributeNode('id');
        check('types', map instanceof NamedNodeMap && id instanceof Attr && id instanceof Node);
        check('map', map.length === 2 && map[1].name === 'title' && map.id === id && map.getNamedItem('ID') === id);
        id.value = 'changed';
        check('write through', host.id === 'changed' && id.ownerElement === host && id.nodeValue === 'changed');
        const made = document.createAttribute('Data-X');
        made.value = 'v';
        check('set', host.setAttributeNode(made) === null && host.getAttribute('data-x') === 'v' && made.name === 'data-x');
        check('in use', throws('in use', () => other.setAttributeNode(made)) === 'InUseAttributeError');
        check('removed', host.removeAttributeNode(made) === made && made.ownerElement === null && made.value === 'v'
          && !host.hasAttribute('data-x'));
        host.setAttributeNS('urn:a', 'a:k', '1');
        check('namespaced', host.hasAttributeNS('urn:a', 'k') && map.getNamedItemNS('urn:a', 'k').prefix === 'a');
        host.removeAttributeNS('urn:a', 'k');
        check('namespaced removal', !host.hasAttributeNS('urn:a', 'k') && map.length === 2);
        "#,
    );
}

#[test]
fn ranges_and_selection() {
    holds(
        "<p id=p>hello <b>bold</b> world</p>",
        r#"
        const p = document.getElementById('p'), first = p.firstChild;
        const range = document.createRange();
        check('new', range instanceof Range && range.collapsed && range.startContainer === document);
        range.setStart(first, 2);
        range.setEnd(p.lastChild, 3);
        check('text', range.toString() === 'llo bold wo' && range.commonAncestorContainer === p);
        check('clone', range.cloneContents().textContent === 'llo bold wo' && p.textContent === 'hello bold world');
        const selection = getSelection();
        check('empty', selection.rangeCount === 0 && selection === document.getSelection());
        selection.addRange(range);
        check('selected', selection.toString() === 'llo bold wo' && selection.anchorNode === first
          && selection.getRangeAt(0) === range);
        selection.extend(first, 0);
        check('extend', selection.direction === 'backward' && selection.focusOffset === 0);
        check('offset', throws('offset', () => range.setStart(first, 99)) === 'IndexSizeError');
        range.setStart(first, 2);
        range.setEnd(p.lastChild, 3);
        const gone = range.extractContents();
        check('extract', gone.textContent === 'llo bold wo' && p.textContent === 'herld' && range.collapsed);
        range.insertNode(document.createTextNode('--'));
        check('insert', p.textContent === 'he--rld' && range.toString() === '--');
        "#,
    );
}

#[test]
fn events_constructors_listeners_and_activation() {
    holds(
        "<input type=checkbox id=c><input type=radio name=r id=a checked><input type=radio name=r id=b>",
        r#"
        class Mine extends Event {}
        check('new', throws('new', () => Event('x')) === 'TypeError' && new Mine('x') instanceof Mine);
        check('detail', new CustomEvent('x').detail === null);
        const made = document.createEvent('Event'), box = document.getElementById('c');
        check('uninitialized', throws('u', () => box.dispatchEvent(made)) === 'InvalidStateError');
        made.initEvent('ping', true, true);
        let seen = 0;
        box.addEventListener('ping', e => { e.preventDefault(); seen++; }, { passive: true });
        check('passive', box.dispatchEvent(made) && seen === 1 && !made.defaultPrevented);
        const controller = new AbortController();
        box.addEventListener('ping', () => seen += 10, { signal: controller.signal });
        controller.abort();
        box.dispatchEvent(new Event('ping'));
        check('signal', seen === 2);
        const log = [];
        for (const type of ['click', 'input', 'change']) box.addEventListener(type, () => log.push(type + box.checked));
        box.click();
        check('checkbox', log.join() === 'clicktrue,inputtrue,changetrue' && box.checked);
        box.addEventListener('click', e => e.preventDefault(), { once: true });
        box.click();
        check('canceled', box.checked);
        const a = document.getElementById('a'), b = document.getElementById('b');
        b.click();
        check('radio', b.checked && !a.checked);
        "#,
    );
}

#[test]
fn computed_writing_mode_exposes_the_live_cascaded_value() {
    holds(
        "<style>td::before { content: 'marker' } #cell { writing-mode: unset }</style>
         <table id=table><tr><td id=cell></td></tr></table>",
        r#"
        const table = document.getElementById('table'), cell = document.getElementById('cell');
        const style = getComputedStyle(table), inherited = getComputedStyle(cell);
        const generated = getComputedStyle(cell, '::before');
        check('default', style.writingMode === 'horizontal-tb');
        check('listed', [...Array(style.length).keys()].some(index => style.item(index) === 'writing-mode'));
        check('pseudo default', generated.writingMode === 'horizontal-tb');
        table.style.writingMode = 'VERTICAL-LR';
        check('css spelling', style.getPropertyValue('writing-mode') === 'vertical-lr');
        check('inheritance', inherited.writingMode === 'vertical-lr' && generated.writingMode === 'vertical-lr');
        cell.style.writingMode = 'initial';
        check('reset on the cell', inherited.writingMode === 'horizontal-tb' && generated.writingMode === 'horizontal-tb');
        "#,
    );
}

#[test]
fn collapsed_borders_report_computed_widths_and_styles() {
    holds(
        "<style>table {border-collapse:collapse} #a {border-right:14px dashed green}
         #b {border-left:6px dotted red}</style>
         <table id=t border=8><tr><td id=a>1</td><td id=b>2</td></tr></table>",
        r#"
        const byId = id => document.getElementById(id);
        const table = getComputedStyle(byId('t')), a = getComputedStyle(byId('a')), b = getComputedStyle(byId('b'));
        check('table attributes', table.borderWidth === '8px' && table.borderStyle === 'outset');
        check('winning border', a.borderRightWidth === '14px' && a.borderRightStyle === 'dashed');
        check('losing border', b.borderLeftWidth === '6px' && b.borderLeftStyle === 'dotted');
        check('shorthand', b.borderWidth === '1px 1px 1px 6px' && b.borderStyle === 'inset inset inset dotted');
        check('client geometry', byId('b').clientLeft === 7);
        byId('a').style.borderRightWidth = '18px';
        check('live CSSOM', a.borderRightWidth === '18px' && b.borderLeftWidth === '6px');
        check('live client geometry', byId('b').clientLeft === 9);
        "#,
    );
}

#[test]
fn errors_cloning_and_abort_order() {
    holds(
        "<div id=t class=a>text</div>",
        r#"
        const t = document.getElementById('t'), text = t.firstChild;
        check('offset', throws('o', () => text.substringData(9, 0)) === 'IndexSizeError' && text.substringData(1, -1) === 'ext');
        check('token', throws('k', () => t.classList.add('a b')) === 'InvalidCharacterError');
        check('selector', throws('s', () => document.querySelector('[')) === 'SyntaxError'
            && throws('m', () => t.matches('')) === 'SyntaxError' && document.querySelector('div:has(p)') === null);
        const copy = document.cloneNode(true);
        check('clone', copy !== document && copy.getElementById('t').className === 'a');
        const detached = document.createElement('p'), there = t.compareDocumentPosition(detached);
        check('disconnected', (there & 33) === 33 && (there & 6) + (detached.compareDocumentPosition(t) & 6) === 6);
        const controller = new AbortController(), log = [];
        const first = AbortSignal.any([controller.signal]), second = AbortSignal.any([first]);
        second.onabort = () => log.push(2);
        first.onabort = () => log.push('1' + second.aborted);
        controller.signal.onabort = () => log.push(0);
        controller.abort();
        check('abort', log.join() === '0,1true,2');
        const event = new Event('x', { cancelable: true });
        check('legacy', event.srcElement === null && event.returnValue);
        "#,
    );
}

#[test]
fn clicks_activate_the_enclosing_control() {
    holds(
        "<form id=f><button><span id=s>go</span></button></form><label><input type=checkbox id=c><b id=t>x</b></label>",
        r#"
        let sent = 0;
        document.getElementById('f').onsubmit = e => { sent++; e.preventDefault(); };
        document.getElementById('s').click();
        document.getElementById('s').dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
        check('submit', sent === 2);
        const box = document.getElementById('c');
        document.getElementById('t').click();
        check('label', box.checked);
        box.dispatchEvent(new MouseEvent('click'));
        check('synthetic', !box.checked);
        "#,
    );
}

#[test]
fn clicks_inside_a_summary_open_it_and_commands_reach_any_html_element() {
    holds(
        "<details id=d><summary><a><span id=s>more</span></a></summary>x</details>\
         <button id=b command=show-popover commandfor=plain></button><div id=plain></div>",
        r#"
        document.getElementById('s').click();
        check('summary', document.getElementById('d').open);
        let heard = 0;
        document.getElementById('plain').addEventListener('command', () => heard++);
        document.getElementById('b').click();
        check('command', heard === 1);
        "#,
    );
}

#[test]
fn handler_properties_run() {
    holds(
        "<form id=f><input id=i></form>",
        r#"
        const form = document.getElementById('f'), input = document.getElementById('i'), log = [];
        form.onsubmit = () => { log.push('submit'); return false; };
        input.oninput = () => log.push('input');
        input.onkeydown = () => log.push('key');
        form.onkeydown = () => log.push('bubbled');
        document.onkeydown = () => log.push('document');
        window.onkeydown = () => log.push('window');
        form.requestSubmit();
        input.dispatchEvent(new Event('input'));
        input.dispatchEvent(new Event('keydown', { bubbles: true }));
        check('order', log.join() === 'submit,input,key,bubbled,document,window');
        check('detect', 'oninput' in input && 'onscroll' in window && window.onclick === null);
        "#,
    );
}

#[test]
fn json_keeps_unpaired_surrogates() {
    holds(
        "",
        r#"
        const parsed = JSON.parse('{"a\\ud800":["\\udc00\\udc00","x\\\\udc00","\\ud83d\\ude00",1]}');
        const [lone, literal, pair] = parsed['a\ud800'];
        check('lone', lone.length === 2 && lone.charCodeAt(1) === 0xdc00);
        check('literal', literal === 'x\\udc00' && pair.length === 2);
        check('errors', throws('j', () => JSON.parse('{"\\ud800"')) === 'SyntaxError');
        "#,
    );
}

#[test]
fn onerror_is_muted_after_fetched_scripts() {
    use std::rc::Rc;
    let page = "<script>window.onerror = (m, u, l, c, e) => console.log(m, e === null)</script>\
        <script src='https://other.example/a.js'></script>";
    let mut doc = donnatella_html::parse(page);
    doc.url = Some("https://page.example/".into());
    let mut engine = donnatella_js::JsEngine::with_loader(doc, Some(Rc::new(|_: &str| {
        Some(b"secretName()".to_vec())
    }))).unwrap();
    engine.run_document_scripts().unwrap();
    let log: Vec<String> = engine.host.console_log.lock().unwrap().iter().map(|entry| entry.1.clone()).collect();
    assert!(log.iter().any(|line| line == "Script error. true"), "{log:?}");
}

#[test]
fn legacy_character_encodings() {
    let mut doc = donnatella_html::parse("<a id=a></a><p id=out></p>");
    doc.url = Some("https://example.com/".into());
    doc.character_encoding = "Shift_JIS";
    let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const a = document.getElementById('a');
        a.href = '?\u3042\u00e9';
        const stream = new TextDecoder('Shift_JIS');
        const split = stream.decode(new Uint8Array([0x82]), { stream: true }) + stream.decode(new Uint8Array([0xa0]));
        let refused;
        try { new TextDecoder('nope'); } catch (e) { refused = e.name; }
        if (a.search !== '?%82%A0%26%23233%3B') throw new Error(a.search);
        if (split !== '\u3042' || refused !== 'RangeError') throw new Error(split + refused);
        if (new URL('?\u3042', 'https://example.com/').search !== '?%E3%81%82') throw new Error('URL');
        if (new TextDecoder('utf-16le').decode(new Uint8Array([0xff, 0xfe, 65, 0])) !== 'A') throw new Error('utf-16');
    "#).unwrap();
}

#[test]
fn popovers_show_and_hide() {
    holds(
        "<button id=b popovertarget=a>x</button><div popover id=a>a</div><div popover id=c>c</div><div popover=manual id=m>m</div><p id=p></p>",
        r#"
        const [a, b, c, m, p] = ['a', 'b', 'c', 'm', 'p'].map(id => document.getElementById(id));
        const open = e => e.matches(':popover-open');
        check('reflect', a.popover === 'auto' && p.popover === null && b.popoverTargetElement === a && b.popoverTargetAction === 'toggle');
        check('hidden', getComputedStyle(a).display === 'none' && !open(a));
        b.click();
        check('invoked', open(a) && getComputedStyle(a).display === 'block');
        m.showPopover();
        check('light', open(a) && open(m));
        c.showPopover();
        check('auto', !open(a) && open(c) && open(m));
        c.addEventListener('beforetoggle', e => check('states', e.oldState === 'open' && e.newState === 'closed'));
        check('toggle', c.togglePopover() === false && !open(c));
        check('errors', throws('p', () => p.showPopover()) === 'NotSupportedError');
        a.onbeforetoggle = e => e.preventDefault();
        b.click();
        check('canceled', !open(a));
        "#,
    );
}

#[test]
fn storage_keys_are_properties() {
    let mut doc = donnatella_html::parse("<p id=p></p>");
    doc.url = Some("https://example.com/".into());
    let store = std::sync::Arc::new(donnatella_storage::Store::in_memory().unwrap());
    let mut engine = donnatella_js::JsEngine::with_storage(doc, None, Some(store)).unwrap();
    engine.eval(r#"
        const fail = (what) => { throw new Error(what); };
        localStorage.a = 1;
        localStorage['b'] = 'two';
        if (localStorage.getItem('a') !== '1' || localStorage.b !== 'two' || localStorage.length !== 2) fail('set');
        if (!('a' in localStorage) || Object.keys(localStorage).join() !== 'a,b') fail('keys ' + Object.keys(localStorage));
        delete localStorage.a;
        if (localStorage.getItem('a') !== null || localStorage.a !== undefined) fail('delete');
        localStorage.setItem('getItem', 'x');
        if (typeof localStorage.getItem !== 'function' || !(localStorage instanceof Storage)) fail('hidden');
        if (document.getElementById('p').webkitMatchesSelector('p') !== true) fail('matches');
    "#).unwrap();
}

#[test]
fn streams() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<p></p>")).unwrap();
    engine.eval(r#"
        var seen = [];
        const source = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); } });
        const upper = new TransformStream({ transform(chunk, c) { c.enqueue(chunk.toUpperCase()); } });
        source.pipeThrough(upper).pipeTo(new WritableStream({ write(chunk) { seen.push(chunk); } }))
            .then(() => seen.push('done'));
        const bytes = new ReadableStream({ type: 'bytes', start(c) { c.enqueue(new Uint8Array([1, 2, 3])); c.close(); } });
        bytes.getReader({ mode: 'byob' }).read(new Uint8Array(8)).then((r) => seen.push('bytes ' + r.value));
        const buffer = new ArrayBuffer(4);
        if (buffer.transfer(2).byteLength !== 2 || !buffer.detached) throw new Error('transfer');
    "#).unwrap();
    engine.pump_timers().unwrap();
    engine.eval("if (seen.sort().join() !== 'A,B,bytes 1,2,3,done') throw new Error(seen.join());").unwrap();
}

#[test]
fn forms_submit_in_the_documents_encoding() {
    let mut doc = donnatella_html::parse("<form id=f></form><form id=g accept-charset=utf-8></form>");
    doc.character_encoding = "Shift_JIS";
    let entries = [donnatella_js::form_entries::FormEntry::text("a b", "\u{391}\u{ac00}\n")];
    let form = |id| doc.get_element_by_id(id).unwrap();
    let encode = |id| donnatella_js::form_entries::urlencoded(&doc, form(id), &entries);
    assert_eq!(encode("f"), "a+b=%83%9F%26%2344032%3B%0D%0A");
    assert_eq!(encode("g"), "a+b=%CE%91%EA%B0%80%0D%0A");
}

#[test]
fn inner_text_follows_rendering() {
    holds(
        "<div id=d>  one \n <b>two</b><p>three</p><span style='display:none'>gone</span>\
         <table><tr><td>a<td>b</table></div>",
        "check('text', d.innerText === 'one two\\n\\nthree\\n\\na\\tb'); d.innerText = 'x\\ny'; check('set', d.innerHTML === 'x<br>y')",
    );
}

#[test]
fn fetch_bodies_lock_once_consumed_and_take_bytes_and_streams() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<p></p>")).unwrap();
    engine.eval(r#"
        var seen = [];
        const used = new Response('x');
        used.text();
        try { used.body.getReader(); } catch (e) { seen.push(e.name); }
        const source = new ReadableStream({ start(c) { c.enqueue(new Uint8Array([104, 105])); c.close(); } });
        const streamed = new Response(source);
        streamed.clone().text().then((t) => seen.push('copy ' + t));
        streamed.text().then((t) => seen.push('own ' + t));
        new Response(new Uint8Array([1, 2])).arrayBuffer().then((b) => seen.push('bytes ' + new Uint8Array(b)));
        new Response(new Blob(['z'], { type: 'a/b' })).blob().then((b) => seen.push(b.type));
        var order = [];
        const id = setInterval(() => { order.push('interval'); clearInterval(id); });
        setTimeout(() => order.push('timeout'));
        document.body.appendChild(document.createElement('a-\u0001'));
        customElements.define('a-\u0001', class extends HTMLElement { connectedCallback() { seen.push('upgraded'); } });
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    engine.eval("if (seen.sort().join() !== 'TypeError,a/b,bytes 1,2,copy hi,own hi,upgraded') throw new Error(seen.join())").unwrap();
    engine.eval("if (order.join() !== 'interval,timeout') throw new Error(order.join())").unwrap();
}

#[test]
fn processing_instructions_have_attributes_read_from_their_data() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<p></p>")).unwrap();
    engine.eval(r#"
        const pi = document.createProcessingInstruction('t', 'a="1&amp;2"');
        if (pi.getAttribute('a') !== '1&2') throw new Error('read');
        pi.setAttribute('b', '<');
        if (pi.data !== 'a="1&amp;2" b="&lt;"') throw new Error(pi.data);
        pi.data = 'a="1" junk';
        if (pi.hasAttributes()) throw new Error('malformed');
    "#).unwrap();
}

#[test]
fn html_insertion_methods_sanitize_and_stream() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<div id=d><i>x</i></div>")).unwrap();
    engine.eval(r#"
        const d = document.getElementById('d');
        d.firstChild.beforeHTML('<b onclick="y()">a</b><script>window.ran = 1</' + 'script>');
        d.appendHTML('<a href="javascript:y()">c</a>');
        if (d.innerHTML !== '<b>a</b><i>x</i><a>c</a>') throw new Error(d.innerHTML);
        const table = document.createElement('table');
        table.appendHTMLUnsafe('<tr><td>1');
        if (table.innerHTML !== '<tbody><tr><td>1</td></tr></tbody>') throw new Error(table.innerHTML);
        d.setHTMLUnsafe('<span>s</span>', { sanitizer: { removeElements: ['span'] } });
        if (d.innerHTML !== '') throw new Error(d.innerHTML);
        var streamed = '';
        const writer = d.streamHTML().getWriter();
        writer.write('<p>one');
        writer.write(' two</p>');
        writer.close().then(() => streamed = d.innerHTML);
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    engine.eval("if (streamed !== '<p>one two</p>') throw new Error(streamed)").unwrap();
}

#[test]
fn sanitizing_cannot_be_dodged_by_names_or_closed_shadow_roots() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<div id=d></div>")).unwrap();
    engine.eval(r#"
        const d = document.getElementById('d');
        for (const name of ['attributes', 'childNodes', 'localName', 'nodeType', 'remove', 'removeAttribute']) {
            d.setHTML(`<form onclick=a()><input name=${name}><img src=x onerror=a()></form><a href="java&#9;script:a()">l</a>`);
            if (/onerror|onclick|script:/.test(d.innerHTML)) throw new Error(name + ' ' + d.innerHTML);
            d.setHTML(`<div><input name=${name}><img onerror=a()></div>`, { sanitizer: {} });
            if (/onerror/.test(d.innerHTML)) throw new Error(name + ' ' + d.innerHTML);
        }
        d.setHTML('<div><template shadowrootmode=closed><img onerror=a()><script>a()</' + 'script></template></div>',
            { sanitizer: {} });
        const shadow = d.firstChild.getHTML({ serializableShadowRoots: true });
        d.setHTMLUnsafe('<span><b>k<span>n</span></b></span>', { sanitizer: { replaceWithChildrenElements: ['span'] } });
        if (d.innerHTML !== '<b>kn</b>') throw new Error(d.innerHTML);
        d.appendHTML('</div><b id=escaped></b>');
        if (document.getElementById('escaped').parentNode !== d) throw new Error('escaped');
    "#).unwrap();
}

#[test]
fn urls_keep_ascii_hosts_and_bodies_read_as_form_data() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<p></p>")).unwrap();
    engine.eval(r#"
        const url = new URL('https://xn--0.pt/xn--a?q=xn--a');
        if (url.host !== 'xn--0.pt' || url.href !== 'https://xn--0.pt/xn--a?q=xn--a') throw new Error(url.href);
        if (new URLSearchParams('a=%FE%41').get('a') !== '\uFFFDA') throw new Error('decode');
        var seen = [];
        const body = '--b\r\nContent-Disposition: form-data; name="t"\r\n\r\nv\r\n--b\r\n'
            + 'Content-Disposition: form-data; name="f"; filename="a.txt"\r\n\r\nz\r\n--b--\r\n';
        new Response(body, { headers: { 'content-type': 'multipart/form-data; boundary=b' } }).formData()
            .then((form) => seen.push(form.get('t'), form.get('f').name, form.get('f').size));
        new Request('https://a.test/', { method: 'POST', body: new URLSearchParams({ x: '1 2' }) }).formData()
            .then((form) => seen.push(form.get('x')));
    "#).unwrap();
    engine.pump_timers_until_quiet(10).unwrap();
    engine.eval("if (seen.sort().join() !== '1,1 2,a.txt,v') throw new Error(seen.join())").unwrap();
}

#[test]
fn sanitizing_reaches_into_shadow_roots() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<div id=d></div>")).unwrap();
    engine.eval(r#"
        const d = document.getElementById('d');
        const markup = (mode) => `<div><template shadowrootmode=${mode} shadowrootserializable>`
            + '<b onclick=a()>k</b><img onerror=a()><iframe></iframe><script>a()</' + 'script></template></div>';
        for (const mode of ['open', 'closed']) {
            for (const [method, options] of [['setHTML', undefined], ['setHTML', { sanitizer: {} }],
                    ['setHTML', { sanitizer: { elements: ['div', 'b', 'img'] } }],
                    ['setHTMLUnsafe', { sanitizer: { elements: ['div', 'b'] } }]]) {
                d[method](markup(mode), options);
                const inside = d.getHTML({ serializableShadowRoots: true });
                const unsafe = method === 'setHTMLUnsafe' ? /iframe|script>|<img/ : /onclick|onerror|iframe|script>/;
                if (!inside.includes('>k</b>') || unsafe.test(inside)) throw new Error(`${mode} ${method} ${inside}`);
            }
        }
    "#).unwrap();
}

#[test]
fn structured_clone_keeps_types_and_refuses_platform_objects() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse("<p></p>")).unwrap();
    engine.eval(r#"
        const source = { n: new Number(2), r: /a\/b/g, e: new TypeError('m', { cause: 'c' }), b: new Blob(['x']) };
        source.self = source;
        const copy = structuredClone(source);
        if (!(copy.n instanceof Number) || copy.r.source !== source.r.source || copy.self !== copy) throw new Error('values');
        if (!(copy.e instanceof TypeError) || copy.e.cause !== 'c' || !(copy.b instanceof Blob)) throw new Error('objects');
        for (const value of [document.body, window, new WeakMap(), () => 1]) {
            let name = '';
            try { structuredClone(value); } catch (e) { name = e.name; }
            if (name !== 'DataCloneError') throw new Error(String(value) + name);
        }
        const buffer = new ArrayBuffer(4);
        if (structuredClone(buffer, { transfer: [buffer] }).byteLength !== 4 || !buffer.detached) throw new Error('transfer');
    "#).unwrap();
}

#[test]
fn selectors_skip_text_between_siblings_and_match_language_and_namespace() {
    let mut js = donnatella_js::JsEngine::new(donnatella_html::parse(
        "<div lang=en-GB><p id=a></p>\n<!-- between -->\n<p id=b> </p></div>",
    ))
    .unwrap();
    js.eval(r#"
        const count = (selector) => document.querySelectorAll(selector).length;
        if (count('#a + #b') !== 1) throw Error('adjacent sibling');
        if (count('p:empty') !== 1) throw Error('whitespace is not empty');
        if (count('#b:lang(en)') !== 1 || count('#b:lang(fr)') !== 0) throw Error('language');
        const plain = document.createElementNS(null, 'item');
        document.body.append(plain);
        if (count('|item') !== 1 || count('|p') !== 0) throw Error('no namespace');
        let name;
        try { count('ns|p'); } catch (error) { name = error.name; }
        if (name !== 'SyntaxError') throw Error('undeclared prefix');
    "#).unwrap();
}

/// Libraries take members from the interface prototypes: to wrap a getter
/// (react-aria does this to `firstChild`) or to call a method on a node that
/// may have shadowed it.
#[test]
fn node_and_element_members_can_be_taken_from_their_prototypes() {
    holds("<p id=a class=x>one<b>two</b></p><template id=t><i>in</i></template>", r#"
        const a = document.getElementById('a');
        const first = Object.getOwnPropertyDescriptor(Node.prototype, 'firstChild');
        check('getter', typeof first.get === 'function' && first.get.call(a) === a.firstChild);
        check('text node', first.get.call(a.firstChild) === null);
        const id = Object.getOwnPropertyDescriptor(Element.prototype, 'id');
        id.set.call(a, 'renamed');
        check('setter', a.id === 'renamed' && id.get.call(a) === 'renamed');
        check('method', Element.prototype.matches.call(a, 'p.x')
            && Element.prototype.getAttribute.call(a, 'class') === 'x'
            && Node.prototype.contains.call(a, a.firstChild));
        check('html element', typeof Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'style').get === 'function'
            && typeof HTMLElement.prototype.click === 'function');
        check('in', 'firstChild' in Node.prototype && 'querySelector' in Element.prototype);

        // the override that DuckDuckGo's result page installs
        Object.defineProperty(HTMLTemplateElement.prototype, 'firstChild', {
            configurable: true, enumerable: true,
            get() { return this.dataset.hidden ? this.content.firstChild : first.get.call(this); },
        });
        check('unaffected', a.firstChild.nodeValue === 'one');

        // a stray receiver must not break a page that only probes
        check('not a node', Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get.call({}) === undefined);
        check('document keeps its own', document.firstChild === document.documentElement
            && document.nodeType === 9 && typeof document.querySelector === 'function');
        const text = a.firstChild;
        check('text keeps its own', text.nodeType === 3 && text.nodeName === '#text' && text.textContent === 'one');
    "#);
}
