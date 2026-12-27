use donnatella_js::JsEngine;

fn holds(script: &str) {
    let mut doc = donnatella_html::parse("<!DOCTYPE html><p>x</p>");
    doc.url = Some("https://example.test/docs/page.html?a=1".into());
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(&format!(
        "const failed = [];
         const check = (name, ok) => {{ if (!ok) failed.push(name); }};
         {script}
         failed.join(', ') || 'ok'"
    ));
    let text = result.unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert_eq!(text, "ok");
}

#[test]
fn url_resolves_reads_and_updates_its_parts() {
    holds(
        r#"
        const u = new URL('../a b/c?q=1&q=2#top', 'https://user:pw@Example.test:8080/x/y/z');
        check('href', u.href === 'https://user:pw@example.test:8080/x/a%20b/c?q=1&q=2#top');
        check('parts', u.protocol === 'https:' && u.username === 'user' && u.password === 'pw'
            && u.host === 'example.test:8080' && u.hostname === 'example.test' && u.port === '8080'
            && u.pathname === '/x/a%20b/c' && u.search === '?q=1&q=2' && u.hash === '#top'
            && u.origin === 'https://example.test:8080');
        check('query', u.searchParams.getAll('q').join() === '1,2');
        const same = u.searchParams;
        u.searchParams.set('q', 'a b&c');
        check('live', u.search === '?q=a+b%26c' && String(u).includes('?q=a+b%26c#top'));
        u.search = 'z=1';
        check('setter', u.searchParams === same && same.get('z') === '1' && !same.has('q'));
        u.hash = ''; u.pathname = 'p'; u.port = '';
        check('rebuilt', u.href === 'https://user:pw@example.test/p?z=1');
        check('mail', new URL('mailto:a@b.test').pathname === 'a@b.test'
            && new URL('mailto:a@b.test').origin === 'null');
        check('invalid', !URL.canParse('nonsense') && URL.parse('/x') === null
            && URL.canParse('/x', 'http://h.test'));
        let threw = false;
        try { new URL('//') ; } catch (e) { threw = e instanceof TypeError; }
        check('throws', threw);
        check('document', new URL(document.URL).searchParams.get('a') === '1');
        const p = new URLSearchParams({ k: 'v w', x: '%' });
        check('form', p.toString() === 'k=v+w&x=%25' && [...p].length === 2 && p.size === 2);
        "#,
    );
}

#[test]
fn the_doctype_is_an_instance_of_document_type() {
    holds(
        r#"
        check('instance', document.doctype instanceof DocumentType);
        check('chain', document.doctype instanceof Node && !(document.body instanceof DocumentType));
        check('tag', Object.prototype.toString.call(document.doctype) === '[object DocumentType]');
        "#,
    );
}

#[test]
fn url_setters_cannot_smuggle_another_component() {
    holds(
        r#"
        const u = new URL('https://good.test/p?q=1');
        const same = () => u.href === 'https://good.test/p?q=1';
        u.port = '@evil.test'; u.port = '1@evil.test/'; check('port', u.hostname === 'good.test');
        u.port = '';
        u.hostname = 'a@evil.test'; u.hostname = 'evil.test:9'; u.hostname = ''; check('hostname', same());
        u.host = 'user@evil.test'; check('host', same());
        u.protocol = 'javascript:alert(1)'; u.protocol = 'ht tp'; check('protocol', same());
        u.hostname = 'other.test/x?y'; u.port = '8x';
        check('cut', u.href === 'https://other.test:8/p?q=1');
        u.host = '[::1]:90';
        check('ipv6', u.href === 'https://[::1]:90/p?q=1');
        "#,
    );
}
