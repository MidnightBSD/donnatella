use donnatella_js::JsEngine;

#[test]
fn object_resource_events_use_event_and_invoke_idl_and_content_handlers() {
    let doc = donnatella_html::parse(
        "<object id='item' onerror=\"received.push(check(this, event, 'error'))\"></object>",
    );
    let object = doc.get_element_by_id("item").unwrap();
    let mut engine = JsEngine::new(doc).unwrap();
    let registered = engine.eval(r#"
        var item = document.getElementById('item'), received = [], bubbled = 0;
        function check(receiver, event, type) {
            event.preventDefault();
            return receiver === item && event.target === item && event.currentTarget === item &&
                event.type === type && Object.getPrototypeOf(event) === Event.prototype &&
                event.constructor === Event && event.isTrusted && !event.bubbles &&
                !event.cancelable && !event.defaultPrevented;
        }
        const loadHandler = function(event) { received.push(check(this, event, 'load')); };
        document.body.addEventListener('load', () => ++bubbled);
        document.body.addEventListener('error', () => ++bubbled);
        item.onload = loadHandler;
        item.onload === loadHandler && typeof item.onerror === 'function';
    "#).unwrap();
    assert_eq!(registered.as_boolean(), Some(true));
    for kind in ["load", "error"] {
        assert!(!engine.dispatch_ui_event(object, donnatella_js::UiEvent {
            kind, bubbles: false, cancelable: false,
        }).unwrap());
    }
    assert_eq!(
        engine.eval("received.length === 2 && received.every(Boolean) && bubbled === 0").unwrap().as_boolean(),
        Some(true),
    );
}

#[test]
fn frame_elements_reflect_attributes_in_html_and_xhtml() {
    let markup = "<html xmlns='http://www.w3.org/1999/xhtml'><head><base href='/frames/' /></head>
        <body><iframe id='inline' src='child.html'></iframe></body></html>";
    for mut doc in [donnatella_html::parse(markup), donnatella_xml::parse(markup).unwrap()] {
        doc.set_url(Some("https://example.test/path/index.html".into()));
        let mut engine = JsEngine::new(doc).unwrap();
        let result = engine.eval(r#"
            const iframe = document.getElementById('inline');
            const frame = document.createElement('frame');
            const frameset = document.createElement('frameset');
            iframe.srcdoc = '<p>embedded</p>';
            iframe.allowFullscreen = true;
            iframe.loading = 'LAZY';
            iframe.referrerPolicy = 'Same-Origin';
            iframe.marginWidth = null;
            frame.src = 'legacy.html';
            frame.longDesc = 'description.html';
            frame.noResize = true;
            frame.scrolling = 'no';
            frameset.rows = '25%,*';
            frameset.cols = '2*,*';
            iframe instanceof HTMLIFrameElement &&
                iframe.src === 'https://example.test/frames/child.html' &&
                iframe.getAttribute('srcdoc') === '<p>embedded</p>' &&
                iframe.hasAttribute('allowfullscreen') &&
                iframe.loading === 'lazy' && iframe.getAttribute('loading') === 'LAZY' &&
                iframe.referrerPolicy === 'same-origin' && iframe.getAttribute('marginwidth') === '' &&
                frame instanceof HTMLFrameElement && frame.hasAttribute('noresize') &&
                frame.src === 'https://example.test/frames/legacy.html' &&
                frame.longDesc === 'https://example.test/frames/description.html' &&
                frame.getAttribute('scrolling') === 'no' &&
                frameset instanceof HTMLFrameSetElement &&
                frameset.getAttribute('rows') === '25%,*' && frameset.getAttribute('cols') === '2*,*'
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }
}

#[test]
fn embedded_elements_reflect_standard_and_legacy_attributes() {
    let mut doc = donnatella_html::parse(
        "<base href='/assets/'><object name='child' data='page.html' width='100%'></object>\
         <param name='mode' value='compact' valuetype='data'><embed src='sound.ogg'>",
    );
    doc.url = Some("https://example.test/docs/page.html".into());
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(
        engine.eval(r#"
            (() => {
                const obj = document.querySelector('object');
                const param = document.querySelector('param');
                const embed = document.querySelector('embed');
                if (!(obj instanceof HTMLObjectElement && param instanceof HTMLParamElement &&
                      embed instanceof HTMLEmbedElement)) return false;
                if (obj.data !== 'https://example.test/assets/page.html' ||
                    obj.width !== '100%' || obj.name !== 'child' || obj.height !== '' ||
                    param.name !== 'mode' || param.value !== 'compact' || param.valueType !== 'data' ||
                    embed.src !== 'https://example.test/assets/sound.ogg') return false;

                const strings = {
                    align: 'left', archive: 'archive.jar', code: 'Example.class',
                    standby: 'wait', codeType: 'text/example', useMap: '#photo',
                    type: 'text/html', name: 'renamed', width: '120', height: '40'
                };
                for (const [name, value] of Object.entries(strings)) {
                    obj[name] = value;
                    if (obj[name] !== value || obj.getAttribute(name.toLowerCase()) !== value) return false;
                }
                obj.codeBase = 'code/';
                obj.border = null;
                obj.setAttribute('hspace', ' +12px');
                obj.vspace = 9.5;
                obj.declare = true;
                if (obj.codeBase !== 'https://example.test/assets/code/' ||
                    obj.getAttribute('codebase') !== 'code/' || obj.getAttribute('border') !== '' ||
                    obj.hspace !== 12 || obj.getAttribute('vspace') !== '9' || !obj.declare) return false;
                obj.declare = false;
                obj.vspace = 2147483648;
                if (obj.hasAttribute('declare') || obj.getAttribute('vspace') !== '0') return false;

                param.valueType = 'ref';
                param.type = 'text/plain';
                embed.width = 40;
                embed.align = 'right';
                embed.src = 'new.ogg';
                return param.getAttribute('valuetype') === 'ref' && param.type === 'text/plain' &&
                    embed.width === '40' && embed.getAttribute('align') === 'right' &&
                    embed.getAttribute('src') === 'new.ogg' &&
                    embed.src === 'https://example.test/assets/new.ogg';
            })()
        "#).unwrap().as_boolean(),
        Some(true)
    );
}

#[test]
fn xhtml_object_has_a_live_form_owner_and_barred_validation() {
    let doc = donnatella_xml::parse(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:other="urn:other"><body>
          <form id="first"><object id="item"/></form>
          <form id="second"/>
          <other:object id="foreign"/>
        </body></html>"#,
    )
    .unwrap();
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(
        engine.eval(r#"
            (() => {
                const obj = document.getElementById('item');
                const state = obj.validity;
                const foreign = document.getElementById('foreign');
                if (!(obj instanceof HTMLObjectElement) || foreign instanceof HTMLObjectElement ||
                    obj.form !== document.getElementById('first') ||
                    !state.valid || obj.willValidate) return false;

                obj.setAttribute('form', 'second');
                obj.setCustomValidity('custom');
                if (obj.form !== document.getElementById('second') ||
                    !state.customError || state.valid || state !== obj.validity ||
                    obj.validationMessage !== '' || !obj.checkValidity() || !obj.reportValidity()) return false;

                obj.setCustomValidity('');
                obj.remove();
                return state.valid && !state.customError && obj.form === null;
            })()
        "#).unwrap().as_boolean(),
        Some(true)
    );
}

#[test]
fn iframe_sandbox_is_same_object_and_forwards_value_in_html_and_xhtml() {
    let markup = "<html xmlns='http://www.w3.org/1999/xhtml'><body>
        <iframe id='child'></iframe><iframe id='other'></iframe><output id='out' for='x'></output>
        <svg xmlns='http://www.w3.org/2000/svg'><iframe id='foreign'></iframe></svg></body></html>";
    for doc in [donnatella_html::parse(markup), donnatella_xml::parse(markup).unwrap()] {
        let mut engine = JsEngine::new(doc).unwrap();
        let result = engine.eval(r#"
            (() => {
                const child = document.getElementById('child');
                const list = child.sandbox;
                const foreign = document.getElementById('foreign');
                const descriptor = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'sandbox');
                if (Object.prototype.toString.call(list) !== '[object DOMTokenList]' ||
                    list !== descriptor.get.call(child) || list !== child.sandbox ||
                    list === document.getElementById('other').sandbox ||
                    !foreign || foreign.sandbox !== undefined ||
                    list.length !== 0 || list.item(0) !== null) return 'initial reflection';
                try { descriptor.get.call({}); return 'unbranded getter'; }
                catch (error) { if (!(error instanceof TypeError)) return 'wrong receiver error'; }

                list.remove('unused');
                list.toggle('unused', false);
                if (child.hasAttribute('sandbox')) return 'empty no-op created sandbox';
                child.sandbox = '';
                if (!child.hasAttribute('sandbox') || list.value !== '') return 'empty assignment was removed';
                child.setAttribute('sandbox', '  allow-scripts\tallow-scripts allow-forms  ');
                if (list.length !== 2 || list[0] !== 'allow-scripts' || !(1 in list) ||
                    (2 in list) || list.item(1) !== 'allow-forms' || !list.contains('allow-forms') ||
                    list.contains('Allow-Forms') || [...list].join('|') !== 'allow-scripts|allow-forms' ||
                    String(list) !== child.getAttribute('sandbox')) return 'attribute-to-list mutation';

                if (!list.supports('ALLOW-FORMS') || !list.supports('allow-top-navigation-to-custom-protocols') ||
                    !list.supports('allow-popups-to-escape-sandbox') || list.supports('unknown') ||
                    list.supports('allow-\u017Fcripts') || list.supports('allow-forms allow-scripts')) {
                    return 'supported tokens';
                }
                list.add('custom');
                list.replace('allow-scripts', 'allow-modals');
                list.remove('allow-forms');
                if (child.getAttribute('sandbox') !== 'allow-modals custom') return 'list-to-attribute mutation';
                try { list.add('allow-forms', 'bad token'); return 'bad token accepted'; }
                catch (error) { if (error.name !== 'InvalidCharacterError') return 'bad token error'; }
                if (list.contains('allow-forms')) return 'partial mutation';

                child.removeAttribute('sandbox');
                if (list !== child.sandbox || list.length !== 0 || list.value !== '') return 'removal';
                list.value = 'allow-pointer-lock';
                if (child.getAttribute('sandbox') !== 'allow-pointer-lock') return 'value assignment';
                let forwarded;
                Object.defineProperty(list, 'value', {set: value => { forwarded = value; }});
                const value = { sample: true };
                child.sandbox = value;
                if (forwarded !== value || child.getAttribute('sandbox') !== 'allow-pointer-lock') {
                    return 'PutForwards did not use the live value setter';
                }
                const out = document.getElementById('out');
                const htmlFor = out.htmlFor;
                out.htmlFor = 'a b';
                if (htmlFor !== out.htmlFor || out.getAttribute('for') !== 'a b') return 'htmlFor regression';
                try { htmlFor.supports('a'); return 'htmlFor has supported tokens'; }
                catch (error) { if (!(error instanceof TypeError)) return 'htmlFor wrong supports error'; }
                return 'ok';
            })()
        "#).unwrap();
        assert_eq!(result.as_string().unwrap().to_std_string_escaped(), "ok");
    }
}
