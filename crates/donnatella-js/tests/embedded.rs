use donnatella_js::JsEngine;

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
