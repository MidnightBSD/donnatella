use donnatella_js::JsEngine;

#[test]
fn legacy_applet_exposes_attributes_and_keeps_fallback_children() {
    let mut doc = donnatella_html::parse_with_mode(
        "<applet name=demo code=Demo codebase='./java/' hspace=3 alt=example><param name=p value=v><a href='/help'>Fallback</a></applet>",
        donnatella_html::ParserMode::Html4,
    );
    doc.url = Some("https://example.test/docs/page".into());
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(engine.eval(r#"
        (() => {
            const element = document.querySelector('applet');
            if (!(element instanceof HTMLAppletElement) || element.name !== 'demo' ||
                element.hspace !== 3 || element.code !== 'Demo' ||
                element.codeBase !== 'https://example.test/docs/java/' ||
                element.querySelector('a').textContent !== 'Fallback') return false;
            element.vspace = 4;
            element.alt = 'change';
            return element.getAttribute('vspace') === '4' && element.getAttribute('alt') === 'change';
        })()
    "#).unwrap().as_boolean(), Some(true));

    let mut engine = JsEngine::new(donnatella_html::parse("<applet><b>Fallback</b></applet>")).unwrap();
    assert_eq!(engine.eval("typeof HTMLAppletElement === 'undefined' && document.querySelector('applet').textContent === 'Fallback'")
        .unwrap().as_boolean(), Some(true));
}

#[test]
fn reflects_font_and_legacy_basefont_attributes() {
    let doc = donnatella_html::parse_with_mode(
        "<basefont size='5' color='red' face='serif'><font size='+1'>text</font>",
        donnatella_html::ParserMode::Html4,
    );
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(engine.eval(r#"
        (() => {
            const base = document.querySelector('basefont');
            const font = document.querySelector('font');
            if (!(base instanceof HTMLBaseFontElement && font instanceof HTMLFontElement) ||
                base.color !== 'red' || base.face !== 'serif' || base.size !== 5 || font.size !== '+1') {
                return false;
            }
            base.size = 6;
            font.color = null;
            font.face = 'monospace';
            return base.getAttribute('size') === '6' && font.getAttribute('color') === '' &&
                font.getAttribute('face') === 'monospace';
        })()
    "#).unwrap().as_boolean(), Some(true));

    let doc = donnatella_html::parse("<basefont size='5'><font>text</font>");
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(engine.eval("typeof HTMLBaseFontElement === 'undefined' && document.querySelector('font') instanceof HTMLFontElement")
        .unwrap().as_boolean(), Some(true));
}

#[test]
fn legacy_basefont_computed_style_matches_layout_after_attribute_changes() {
    let html = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
        <p id="early">M</p>
        <basefont id="base" size="5" color="red" face="monospace"/>
        <p id="regular"><span id="inline">M</span></p>
        <font id="relative" size="+1"><span id="inherited">M</span></font>
        <h1><span id="heading">M</span></h1>
        <div style="font-size:20px;color:purple;font-family:serif"><p id="author">M</p></div>
        <p id="hidden" style="display:none">M</p>
        <p id="reference" style="font-size:24px;font-family:monospace">M</p>
        <p id="updated" style="font-size:48px;font-family:serif">M</p>
        </body></html>"#;
    let xhtml = |dtd| {
        donnatella_xml::parse(&format!("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 {dtd}//EN' 'about:legacy-compat'>{html}"))
            .unwrap()
    };
    for (legacy, doc) in [
        (true, donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4)),
        (true, xhtml("Transitional")),
        (true, xhtml("Frameset")),
        (false, donnatella_html::parse(html)),
        (false, xhtml("Strict")),
    ] {
        let mut engine = JsEngine::new(doc).unwrap();
        let value = engine.eval(&format!(r#"
            (() => {{
                const legacy = {legacy};
                const get = id => document.getElementById(id);
                const read = id => {{
                    const css = getComputedStyle(get(id));
                    return [css.fontSize, css.fontFamily, css.color].join('/');
                }};
                const initial = '16px/sans-serif/rgb(0, 0, 0)';
                const before = legacy ? '24px/monospace/rgb(255, 0, 0)' : initial;
                const after = legacy ? '48px/serif/rgb(0, 0, 255)' : initial;
                function check(id, expected) {{
                    if (read(id) !== expected) {{
                        throw Error(id + ' expected ' + expected + ', got ' + read(id));
                    }}
                }}
                check('early', initial);
                check('author', '20px/serif/rgb(128, 0, 128)');
                for (const id of ['regular', 'inline', 'hidden']) check(id, before);
                if (legacy) {{
                    check('relative', '32px/monospace/rgb(255, 0, 0)');
                    check('inherited', '32px/monospace/rgb(255, 0, 0)');
                    check('heading', '32px/monospace/rgb(255, 0, 0)');
                    if (get('regular').offsetHeight !== get('reference').offsetHeight) {{
                        throw Error('legacy layout differs from 24px author reference');
                    }}
                }}
                get('base').setAttribute('size', '7');
                get('base').setAttribute('color', 'blue');
                get('base').setAttribute('face', 'serif');
                check('early', initial);
                check('author', '20px/serif/rgb(128, 0, 128)');
                for (const id of ['regular', 'inline', 'hidden']) check(id, after);
                if (legacy) {{
                    check('relative', '48px/serif/rgb(0, 0, 255)');
                    check('inherited', '48px/serif/rgb(0, 0, 255)');
                    check('heading', '32px/serif/rgb(0, 0, 255)');
                    if (get('regular').offsetHeight !== get('updated').offsetHeight) {{
                        throw Error('updated legacy layout differs from 48px author reference');
                    }}
                }}
                return true;
            }})()
        "#)).unwrap();
        assert_eq!(value.as_boolean(), Some(true));
    }
}

#[test]
fn reflects_quote_edit_time_and_data_attributes() {
    let mut doc = donnatella_html::parse(
        "<base href='/references/'><q id='quote'></q><blockquote cite='source.html'></blockquote>\
         <ins></ins><del datetime='not a date'></del><time datetime='2026-12-26'></time><data>Visible</data>",
    );
    doc.url = Some("https://example.test/a/page.html".into());
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(
        engine.eval(r#"
            (() => {
                const quote = document.getElementById('quote');
                const block = document.querySelector('blockquote');
                const edit = document.querySelector('ins');
                const deletion = document.querySelector('del');
                const time = document.querySelector('time');
                const data = document.querySelector('data');
                if (!(quote instanceof HTMLQuoteElement && block instanceof HTMLQuoteElement &&
                      edit instanceof HTMLModElement && deletion instanceof HTMLModElement &&
                      time instanceof HTMLTimeElement && data instanceof HTMLDataElement)) return false;
                if (quote !== document.querySelector('q') || quote.cite !== '' ||
                    block.cite !== 'https://example.test/references/source.html') return false;
                quote.cite = 'original.html';
                edit.cite = '';
                if (quote.getAttribute('cite') !== 'original.html' ||
                    quote.cite !== 'https://example.test/references/original.html' ||
                    edit.cite !== 'https://example.test/references/') return false;
                if (edit.dateTime !== '' || deletion.dateTime !== 'not a date' ||
                    time.dateTime !== '2026-12-26' || data.value !== '') return false;
                edit.dateTime = 43;
                time.removeAttribute('datetime');
                time.textContent = '2026-12-27';
                data.value = null;
                if (edit.getAttribute('datetime') !== '43' || time.dateTime !== '' ||
                    data.getAttribute('value') !== 'null' || data.textContent !== 'Visible') return false;
                const descriptor = Object.getOwnPropertyDescriptor(HTMLTimeElement.prototype, 'dateTime');
                try {
                    descriptor.get.call(edit);
                    return false;
                } catch (e) {
                    return e instanceof TypeError && descriptor.get.call(time) === '';
                }
            })()
        "#).unwrap().as_boolean(),
        Some(true)
    );
}

#[test]
fn uses_html_metadata_interfaces_only_in_html_namespace() {
    let doc = donnatella_xml::parse(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:other="urn:other"><body>
            <time id="html" datetime="2026-12-26"/><other:time id="foreign" datetime="2026-12-26"/>
        </body></html>"#,
    )
    .unwrap();
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(
        engine
            .eval(
                r#"
            document.getElementById('html') instanceof HTMLTimeElement &&
            document.getElementById('html').dateTime === '2026-12-26' &&
            document.getElementById('foreign').dateTime === undefined
        "#
            )
            .unwrap()
            .as_boolean(),
        Some(true)
    );
}
#[test]
fn structural_elements_expose_their_html_interfaces_and_body_replacement() {
    let mut engine = donnatella_js::JsEngine::new(donnatella_html::parse(
        "<html><head></head><body text=maroon bgcolor=silver background='tile.png'></body></html>",
    )).unwrap();
    engine.eval(r#"
        function check(expected, message) { if (!expected) throw Error(message); }
        function throws(name, action) {
            try { action(); } catch (error) {
                check(error.name === name, error.name);
                if (name !== 'TypeError') {
                    check(error instanceof DOMException &&
                          error.code === (name === 'NotFoundError' ? 8 : 3), 'DOMException brand and code');
                }
                return;
            }
            throw Error('expected ' + name);
        }
        const html = document.documentElement, head = document.head, body = document.body;
        check(html instanceof HTMLHtmlElement && head instanceof HTMLHeadElement &&
              body instanceof HTMLBodyElement, 'HTML element interfaces');
        check(Object.prototype.toString.call(body) === '[object HTMLBodyElement]', 'body tag');
        check(body.bgColor === 'silver' && body.text === 'maroon' && body.background === 'tile.png', 'body attributes');
        body.vLink = 'purple'; body.aLink = null; html.version = '4.01'; head.profile = 'metadata';
        check(body.getAttribute('vlink') === 'purple' && body.getAttribute('alink') === '' &&
              html.getAttribute('version') === '4.01' && head.getAttribute('profile') === 'metadata', 'reflected attributes');

        let nested = document.createElement('div');
        nested.appendChild(document.createElement('head'));
        nested.appendChild(document.createElement('body'));
        html.insertBefore(nested, head);
        const foreign = document.createElementNS('urn:foreign', 'body');
        html.insertBefore(foreign, body);
        check(document.head === head && document.body === body, 'only direct HTML elements qualify');
        const prefixed = document.createElementNS('http://www.w3.org/1999/xhtml', 'x:head');
        html.insertBefore(prefixed, head);
        check(document.head === prefixed && prefixed instanceof HTMLHeadElement, 'prefixed XHTML head');

        throws('TypeError', () => document.body = 'not an element');
        throws('TypeError', () => document.body = foreign);
        throws('HierarchyRequestError', () => document.body = null);
        throws('HierarchyRequestError', () => document.body = nested);
        check(document.body === body, 'failed assignments preserve the body');

        const extra = document.createElement('body');
        html.appendChild(extra);
        const frameset = document.createElement('frameset');
        document.body = frameset;
        check(document.body === frameset && frameset instanceof HTMLFrameSetElement &&
              body.parentNode === null && frameset.nextSibling === extra, 'replace body with frameset in place');
        document.body = frameset;
        document.body = extra;
        check(document.body === extra && frameset.parentNode === null, 'move an existing replacement');
        extra.remove();
        document.body = body;
        check(document.body === body, 'append when no prior body exists');
        throws('HierarchyRequestError', () => document.appendChild(document.createTextNode('text')));
        throws('HierarchyRequestError', () => document.appendChild(document.createElement('html')));
        throws('NotFoundError', () => document.removeChild(body));
        check(document.removeChild(html) === html, 'remove the document element');
        check(document.head === null && document.body === null, 'no document root');
        throws('HierarchyRequestError', () => document.body = body);
        const fragment = document.createDocumentFragment();
        fragment.appendChild(html);
        fragment.appendChild(document.createElement('html'));
        throws('HierarchyRequestError', () => document.appendChild(fragment));
        check(fragment.firstChild === html && document.documentElement === null, 'append validation is atomic');
        fragment.removeChild(fragment.lastChild);
        check(document.appendChild(fragment) === fragment && document.body === body, 'append a document fragment');
    "#).unwrap();
}

#[test]
fn title_text_metadata_and_document_title_follow_the_live_tree() {
    let mut engine = JsEngine::new(donnatella_html::parse(
        "<!doctype html><head><meta id=meta><title>  A   page  </title></head><body>\
         <svg><title>Illustration</title></svg></body>",
    )).unwrap();
    engine.eval(r#"
        function check(ok, message) { if (!ok) throw Error(message); }
        const title = document.head.lastChild;
        check(title instanceof HTMLTitleElement && title.text === '  A   page  ' &&
              document.title === 'A page', 'title element versus document title');
        title.appendChild(document.createComment('ignored'));
        const nested = title.appendChild(document.createElement('span'));
        nested.textContent = 'nested';
        check(title.text === '  A   page  ' && title.textContent.endsWith('nested'), 'child text');
        title.firstChild.nodeValue = 'two\n\tspaces';
        check(document.title === 'two spaces' && title.firstChild.nodeValue === 'two\n\tspaces', 'live character data');
        title.text = '\u00a0  keep nonbreaking space  ';
        check(title.childNodes.length === 1 && document.title === '\u00a0 keep nonbreaking space', 'ASCII-only whitespace');
        title.text = '';
        check(!title.firstChild && document.title === '', 'empty title assignment');
        document.head.removeChild(title);
        check(document.title === '', 'ignore an embedded SVG title');
        document.title = ' New title ';
        check(document.head.lastChild.text === ' New title ' && document.title === 'New title', 'make a new title');

        const meta = document.getElementById('meta');
        check(meta instanceof HTMLMetaElement, 'meta interface');
        for (const [property, attribute] of [['name','name'], ['httpEquiv','http-equiv'],
            ['content','content'], ['media','media'], ['scheme','scheme']]) {
            check(meta[property] === '', 'empty reflection ' + property);
            meta[property] = 'value';
            check(meta.getAttribute(attribute) === 'value', 'setter ' + property);
            meta.setAttribute(attribute, 'markup');
            check(meta[property] === 'markup', 'getter ' + property);
        }
        let created = document.implementation.createHTMLDocument(' detached\t title ');
        check(created.title === 'detached title' && created.head.lastChild.text === ' detached\t title ',
              'initial title of detached HTML document');
        check(document.implementation.createHTMLDocument().head.firstChild === null, 'omitted factory title');
    "#).unwrap();
}

#[test]
fn standalone_svg_title_uses_a_direct_svg_child_and_preserves_other_titles() {
    let source = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:h="http://www.w3.org/1999/xhtml">
        <g><title>Nested SVG title</title></g><h:title>HTML title</h:title>
    </svg>"#;
    let mut engine = JsEngine::new(donnatella_xml::parse(source).unwrap()).unwrap();
    engine.eval(r#"
        if (document.title !== '') throw Error('only direct SVG title children');
        const ignored = document.getElementsByTagName('title')[0];
        document.title = ' SVG    page ';
        const shown = document.documentElement.firstChild;
        if (document.title !== 'SVG page' || shown.localName !== 'title' ||
            shown.namespaceURI !== 'http://www.w3.org/2000/svg' ||
            ignored.textContent !== 'Nested SVG title') throw Error('new SVG title');
        document.title = '';
        if (shown.firstChild !== null || document.title !== '') throw Error('clear SVG title');
    "#).unwrap();
}

#[test]
fn stylesheet_elements_use_document_order_and_live_media_and_disabled_state() {
    let mut doc = donnatella_html::parse(
        "<base href='/styles/'><style>#box{width:40px}</style>\
         <link id=external rel=stylesheet href=external.css media=print>\
         <style id=inline>#box{width:100px}</style>\
         <style type=text/plain>#box{width:1px}</style>\
         <link rel=stylesheet disabled href=disabled.css>\
         <div id=box></div>",
    );
    doc.set_url(Some("https://example.test/document".into()));
    let fetched = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let requests = fetched.clone();
    let mut engine = JsEngine::with_loader(doc, Some(std::rc::Rc::new(move |url| {
        requests.borrow_mut().push(url.to_owned());
        Some(b"#box{width:70px}".to_vec())
    }))).unwrap();
    engine.eval(r#"
        const box = document.getElementById('box');
        const external = document.getElementById('external');
        const inline = document.getElementById('inline');
        function width(value) { if (getComputedStyle(box).width !== value) throw Error('expected ' + value); }
        if (!(external instanceof HTMLLinkElement) || !(inline instanceof HTMLStyleElement) ||
            external.relList !== external.relList || !external.relList.supports('stylesheet')) throw Error('interfaces');
        width('100px');
        external.media = 'all';
        width('100px');
        inline.disabled = true;
        if (inline.hasAttribute('disabled')) throw Error('style.disabled should not reflect an attribute');
        width('70px');
        external.disabled = true;
        width('40px');
        external.disabled = false;
        width('70px');
        inline.disabled = false;
        inline.media = 'print';
        width('70px');
        inline.media = '(min-width: 700px)';
        width('100px');
    "#).unwrap();
    engine.set_viewport(600.0, Some(600.0));
    assert_eq!(engine.eval("getComputedStyle(box).width").unwrap().as_string().unwrap().to_std_string_lossy(), "70px");
    assert_eq!(*fetched.borrow(), ["https://example.test/styles/external.css"]);
}

#[test]
fn preferred_stylesheet_follows_association_order_and_survives_removal() {
    let doc = donnatella_html::parse("<div id=box></div>");
    let mut engine = JsEngine::new(doc).unwrap();
    assert!(engine.eval(r#"
        function style(title, width) {
            const element = document.createElement('style');
            element.title = title;
            element.textContent = '#box { width: ' + width + 'px }';
            return element;
        }
        const width = () => getComputedStyle(document.getElementById('box')).width;
        const preferred = style('Preferred', 20);
        const earlier = style('Other', 30);
        document.head.appendChild(preferred);
        document.head.insertBefore(earlier, preferred);
        if (width() !== '20px' || preferred.sheet.disabled || !earlier.sheet.disabled) {
            throw Error('first associated sheet must establish the preferred set');
        }
        document.head.removeChild(preferred);
        if (!earlier.disabled || width() === '30px') {
            throw Error('preferred set must survive removing its first sheet');
        }
        const matching = style('Preferred', 40);
        document.head.insertBefore(matching, earlier);
        if (width() !== '40px') throw Error('matching sheet must use the established set');
        earlier.sheet.disabled = false;
        width() === '30px' && !earlier.disabled;
    "#).unwrap().to_boolean());
}

#[test]
fn failed_link_cannot_preempt_the_first_successful_stylesheet_set() {
    let mut doc = donnatella_html::parse("\
        <link rel=stylesheet title=Failed href=failed.css>
        <link id=valid rel=stylesheet title=Preferred href=valid.css>
        <style title=Other>#box { width: 30px }</style>
        <div id=box></div>");
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_loader(std::rc::Rc::new(|url| {
        url.ends_with("/valid.css").then(|| b"#box { width: 40px }".to_vec())
    }));
    engine.pump_stylesheet_tasks().unwrap();
    assert!(engine.eval(r#"
        !document.getElementById('valid').sheet.disabled
            && getComputedStyle(document.getElementById('box')).width === '40px'
    "#).unwrap().to_boolean());
}

#[test]
fn explicitly_enabling_an_alternate_link_fetches_and_applies_its_styles() {
    let mut doc = donnatella_html::parse("\
        <style>#box { width: 20px }</style>
        <link id=alt rel='alternate stylesheet' title='Wide' href='wide.css' disabled>
        <div id=box></div>");
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let requests = std::rc::Rc::new(std::cell::Cell::new(0));
    engine.set_stylesheet_loader({
        let requests = requests.clone();
        std::rc::Rc::new(move |url| {
            assert_eq!(url, "https://example.test/wide.css");
            requests.set(requests.get() + 1);
            Some(b"#box { width: 45px }".to_vec())
        })
    });
    engine.eval(r#"
        const link = document.getElementById('alt');
        const box = document.getElementById('box');
        let loads = 0;
        link.onload = () => loads++;
        if (!link.disabled || getComputedStyle(box).width !== '20px') throw Error('disabled');
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    assert_eq!(requests.get(), 0);
    engine.eval("link.disabled = false").unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    assert!(engine.eval(r#"
        loads === 1 && !link.hasAttribute('disabled') && getComputedStyle(box).width === '45px'
    "#).unwrap().to_boolean());
    engine.eval(r#"
        link.disabled = true;
        if (getComputedStyle(box).width !== '20px') throw Error('disabled again');
        link.removeAttribute('disabled');
        if (getComputedStyle(box).width !== '45px') throw Error('enabled again');
    "#).unwrap();
    assert_eq!(requests.get(), 1);
}

#[test]
fn stylesheet_events_follow_current_sources_and_share_cached_responses() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let mut doc = donnatella_html::parse(
        r#"<style id="inline" onload="events.push('inline')">body { color: red }</style>
           <style id="imported" onerror="events.push('import error')">@import "missing.css";</style>
           <link id="linked" rel="stylesheet" href="a.css" media="print">
           <link id="stale" rel="stylesheet" href="stale.css">"#,
    );
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let requests = Rc::new(RefCell::new(Vec::new()));
    engine.set_stylesheet_loader({
        let requests = requests.clone();
        Rc::new(move |url| {
            requests.borrow_mut().push(url.to_owned());
            url.ends_with("/a.css").then(|| b"body { color: green }".to_vec())
        })
    });
    engine.eval(r#"
        const events = [];
        const link = document.getElementById('linked');
        document.addEventListener('load', () => events.push('bubbled'));
        link.onload = function (event) {
            if (event.isTrusted && event.target === this && !event.bubbles) {
                events.push('linked');
            }
            const stale = document.getElementById('stale');
            if (stale) stale.parentNode.removeChild(stale);
        };
        link.onerror = () => events.push('link error');
    "#).unwrap();
    assert_eq!(engine.eval("events.length").unwrap().as_number(), Some(0.0));
    engine.pump_stylesheet_tasks().unwrap();
    engine.eval(r#"
        link.media = 'screen';
        document.getElementById('inline').textContent = 'body { color: blue }';
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    let viewport = donnatella_render::ImageViewport {
        width: 800.0,
        height: Some(600.0),
        device_pixel_ratio: 1.0,
    };
    let css = engine.author_stylesheets(&engine.host.doc.borrow(), viewport);
    assert!(css.contains("green"));
    engine.eval("link.href = 'next.css'").unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    assert_eq!(
        engine.eval("events.join(',') === 'inline,import error,linked,inline,link error'")
            .unwrap().as_boolean(),
        Some(true)
    );
    assert_eq!(*requests.borrow(), [
        "https://example.test/missing.css", "https://example.test/a.css", "https://example.test/next.css",
    ]);
}

#[test]
fn stylesheet_link_uses_legacy_encoding_for_request_and_reflected_query() {
    let mut doc = donnatella_html::parse_document("<body><p id=sample>Text</p></body>");
    doc.set_url(Some("https://example.test/page".into()));
    doc.character_encoding = "windows-1252";
    let expected = "https://example.test/stra%C3%9Fe.css?test=%DF#%C3%A9";
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_loader(std::rc::Rc::new(move |url| {
        (url == expected).then(|| b"p { color: green }".to_vec())
    }));
    engine.eval(r#"
        const sheet = document.createElement('link');
        sheet.rel = 'stylesheet';
        sheet.href = '/straße.css?test=ß#é';
        document.head.appendChild(sheet);
    "#).unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    let result = engine.eval(r#"
        [sheet.href, document.styleSheets[0].href,
         getComputedStyle(document.getElementById('sample')).color].join(',')
    "#).unwrap();
    assert_eq!(
        result.as_string().unwrap().to_std_string_escaped(),
        format!("{expected},{expected},rgb(0, 128, 0)")
    );
}

#[test]
fn picture_span_and_details_interfaces_preserve_disclosure_state() {
    let doc = donnatella_xml::parse(r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:x="urn:foreign"><body>
            <picture id="p"/><span id="s"/>
            <details id="a" name="group" open=""/>
            <details id="b" name="group"/><x:details id="x"/>
        </body></html>"#).unwrap();
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(engine.eval(r#"(() => {
        const p = document.getElementById("p"), s = document.getElementById("s");
        const a = document.getElementById("a"), b = document.getElementById("b");
        if (!(p instanceof HTMLPictureElement && s instanceof HTMLSpanElement && a instanceof HTMLDetailsElement)) return false;
        if (document.getElementById("x") instanceof HTMLDetailsElement) return false;
        const desc = Object.getOwnPropertyDescriptor(HTMLDetailsElement.prototype, "open");
        if (!desc || a.hasOwnProperty("open") || !desc.get.call(a)) return false;
        try { desc.get.call(p); return false; } catch (e) { if (!(e instanceof TypeError)) return false; }
        desc.set.call(b, true);
        if (a.open || !b.open) return false;
        b.name = "other";
        a.open = true;
        return a.open && b.open && b.getAttribute("name") === "other";
    })()"#).unwrap().as_boolean(), Some(true));
}

#[test]
fn preload_links_report_their_resource() {
    let mut doc = donnatella_html::parse("<link id=early rel=preload as=font href=/a.woff2 onload='log.push(\"early\")'>");
    doc.url = Some("https://example.test/dir/page".into());
    let mut engine = JsEngine::new(doc).unwrap();
    engine.set_stylesheet_loader(std::rc::Rc::new(|url| {
        (url == "https://example.test/dir/good.css").then(|| b"p { width: 40px }".to_vec())
    }));
    engine.eval(r#"
        var log = [];
        const add = (rel, as, href) => {
            const link = document.createElement('link');
            link.rel = rel; link.as = as; link.href = href;
            for (const type of ['load', 'error']) link.addEventListener(type, () => log.push(type + ' ' + href));
            document.head.appendChild(link);
            return link;
        };
        const good = add('preload', 'style', 'good.css');
        add('preload', 'style', 'bad.css');
        add('prefetch', 'style', 'later.css');
    "#).unwrap();
    for _ in 0..2 { engine.pump_stylesheet_tasks().unwrap(); }
    engine.eval("good.rel = 'preload stylesheet'; good.href = 'bad.css'").unwrap();
    engine.pump_stylesheet_tasks().unwrap();
    let log = engine.eval("log.join()").unwrap().to_string(&mut engine.ctx).unwrap().to_std_string_lossy();
    assert!(log.starts_with("early,load good.css,error bad.css"), "{log}");
    assert!(!log.contains("later"), "{log}");
}
