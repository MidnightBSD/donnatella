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
