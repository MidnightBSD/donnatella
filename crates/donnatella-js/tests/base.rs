use donnatella_js::JsEngine;

#[test]
fn base_properties_and_url_getters_follow_the_first_base_href() {
    let mut doc = donnatella_html::parse(
        "<base id='first' target='initial'><base id='second' href='/assets/'>\
         <a href='guide'>guide</a><area href='map'><img src='icon.png'>",
    );
    doc.url = Some("https://example.test/docs/page.html".into());
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(
        engine
            .eval(
                r#"
            (() => {
                const first = document.getElementById('first');
                const second = document.getElementById('second');
                const a = document.querySelector('a');
                const area = document.querySelector('area');
                const img = document.querySelector('img');
                const detached = document.createElement('span');
                if (!(first instanceof HTMLBaseElement) || first.target !== 'initial') return false;
                if (first.href !== document.URL ||
                    second.href !== 'https://example.test/assets/' ||
                    a.href !== 'https://example.test/assets/guide' ||
                    area.href !== 'https://example.test/assets/map' ||
                    img.src !== 'https://example.test/assets/icon.png') return false;
                if (a.baseURI !== second.href || detached.baseURI !== second.href ||
                    document.baseURI !== second.href) return false;

                first.target = 'updated';
                first.href = 'data:,invalid-base';
                if (first.getAttribute('target') !== 'updated' ||
                    first.href !== 'data:,invalid-base' ||
                    document.baseURI !== document.URL ||
                    a.href !== 'https://example.test/docs/guide') return false;

                first.href = 'nested/';
                if (first.getAttribute('href') !== 'nested/' ||
                    first.href !== 'https://example.test/docs/nested/' ||
                    document.baseURI !== first.href ||
                    second.href !== 'https://example.test/assets/' ||
                    img.src !== 'https://example.test/docs/nested/icon.png') return false;
                first.remove();
                return document.baseURI === second.href && detached.baseURI === second.href;
            })()
        "#
            )
            .unwrap()
            .as_boolean(),
        Some(true)
    );
}

#[test]
fn xhtml_nodes_share_the_live_document_base_uri() {
    let mut doc = donnatella_xml::parse(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:custom="urn:custom">
          <head><custom:base href="/ignored/"/><base href="assets/"/></head>
          <body><a href="read"><em>read</em></a></body>
        </html>"#,
    )
    .unwrap();
    doc.url = Some("https://example.test/docs/page.xhtml".into());
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(
        engine
            .eval(
                r#"
            document.baseURI === 'https://example.test/docs/assets/' &&
            document.querySelector('em').firstChild.baseURI === document.baseURI &&
            document.querySelector('a').href === document.baseURI + 'read'
        "#
            )
            .unwrap()
            .as_boolean(),
        Some(true)
    );
}
