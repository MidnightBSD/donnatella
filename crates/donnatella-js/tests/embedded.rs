use donnatella_js::JsEngine;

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
