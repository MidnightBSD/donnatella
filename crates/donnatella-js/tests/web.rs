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
        check('unbound', bare('id') === 'd');
        "#,
    );
}
