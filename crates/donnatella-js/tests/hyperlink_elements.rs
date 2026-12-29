use donnatella_js::JsEngine;

#[test]
fn hyperlink_interfaces_follow_live_urls_and_the_document_base() {
    let markup = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
        <base href="https://example.test/docs/" />
        </head><body>
        <a id="link" href="../guide?old=1#intro">Go <strong>there</strong></a>
        <map id="map" name="links"><area id="spot" shape="rect" coords="1,2,3,4" href="details" /></map>
        <pre id="pre" width="60">formatted</pre><div id="div" align="right">aligned</div>
        </body></html>"#;
    for doc in [
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_html::parse(markup),
        donnatella_xml::parse(markup).unwrap(),
    ] {
        let mut e = JsEngine::new(doc).unwrap();
        let result = e.eval(r##"
            const node = id => document.getElementById(id);
            const assert = (value, message) => { if (!value) throw new Error(message); };
            const a = node("link"), area = node("spot"), map = node("map");

            assert(a instanceof HTMLAnchorElement && area instanceof HTMLAreaElement, "hyperlink brands");
            assert(!Object.hasOwn(a, "href") && !Object.hasOwn(area, "coords"), "prototype properties");
            assert(a.href === "https://example.test/guide?old=1#intro" &&
                a.origin === "https://example.test" && a.protocol === "https:" &&
                a.hostname === "example.test" && a.pathname === "/guide" &&
                a.search === "?old=1" && a.hash === "#intro" && String(a) === a.href,
                "relative hyperlink components");
            assert(area.href === "https://example.test/docs/details" && String(area) === area.href, "area stringifier");
            document.querySelector("base").href = "https://another.test/elsewhere/";
            assert(area.href === "https://another.test/elsewhere/details", "live base");
            a.search = "q=hello world#here";
            a.hash = "one two";
            a.port = "1234";
            assert(a.getAttribute("href") === "https://another.test:1234/guide?q=hello%20world%23here#one%20two",
                "component setters update the content attribute");
            a.port = "65536";
            assert(a.port === "1234", "out-of-range port ignored");

            const original = URL;
            Object.defineProperty(original.prototype, "protocol", { get: () => "spoofed:" });
            window.URL = function () { throw new Error("page-modified constructor"); };
            assert(a.origin === "https://another.test:1234" && a.protocol === "https:",
                "link access uses the installed URL implementation");
            a.href = "mailto:test@example.test";
            a.pathname = "/ignored";
            assert(a.href === "mailto:test@example.test" && a.origin === "null", "opaque path");
            a.removeAttribute("href");
            assert(a.href === "" && a.protocol === ":" && a.origin === "", "missing href");
            a.setAttribute("href", "https://[broken");
            assert(a.href === "https://[broken" && a.protocol === ":", "invalid href");

            assert(a.text === "Go there", "anchor descendant text");
            a.text = "<test>";
            assert(a.childNodes.length === 1 && a.textContent === "<test>", "anchor text setter");
            const rels = a.relList;
            a.relList = "noopener noreferrer";
            assert(rels === a.relList && rels.supports("noopener") && a.rel === "noopener noreferrer",
                "live rel list");
            let invalid = false;
            try { Object.getOwnPropertyDescriptor(HTMLAreaElement.prototype, "href").get.call(a); }
            catch (error) { invalid = error instanceof TypeError; }
            assert(invalid, "incorrect hyperlink receiver");

            const areas = map.areas;
            assert(map instanceof HTMLMapElement && areas instanceof HTMLCollection &&
                areas === map.areas && areas.spot === area, "stable map area collection");
            const nested = document.createElementNS("http://www.w3.org/1999/xhtml", "div");
            map.appendChild(nested);
            const child = document.createElementNS("http://www.w3.org/1999/xhtml", "area");
            nested.appendChild(child);
            const foreign = document.createElementNS("urn:other", "area");
            nested.appendChild(foreign);
            assert(areas.length === 2 && areas[1] === child && !(foreign instanceof HTMLAreaElement),
                "live HTML map descendants");
            area.remove();
            assert(areas.length === 1 && areas[0] === child, "removing an area updates the collection");

            assert(node("div") instanceof HTMLDivElement && node("div").align === "right", "div reflection");
            assert(node("pre") instanceof HTMLPreElement && node("pre").width === 60, "pre reflection");
            node("pre").width = -3;
            assert(node("pre").getAttribute("width") === "-3", "signed pre width");
        "##);
        assert!(result.is_ok(), "{:?}", e.host.take_console());
    }
}

#[test]
fn native_mouse_motion_dispatches_area_boundary_events() {
    let mut engine = JsEngine::new(donnatella_html::parse_document(
        "<!doctype html><map name=regions id=map><area id=first><area id=second></map>",
    )).unwrap();
    let (first, second) = {
        let doc = engine.host.doc.borrow();
        (doc.get_element_by_id("first").unwrap(), doc.get_element_by_id("second").unwrap())
    };
    engine.eval(r#"
        const trace = [];
        for (const node of document.querySelectorAll('map, area')) {
            for (const type of ['mouseover', 'mouseout', 'mouseenter', 'mouseleave', 'mousemove']) {
                node.addEventListener(type, event => {
                    if (type === 'mousemove' && event.target !== node) return;
                    const boundary = type === 'mouseenter' || type === 'mouseleave';
                    if (!(event instanceof MouseEvent) || !event.isTrusted ||
                        event.clientX !== 30 || event.clientY !== 20 ||
                        event.x !== 30 || event.buttons !== 1 || !event.shiftKey ||
                        event.cancelable === boundary || event.bubbles === boundary ||
                        event.composed === boundary || !event.getModifierState('Shift')) {
                        trace.push('invalid mouse event');
                    }
                    trace.push(node.id + ':' + type + ':' + (event.relatedTarget?.id ?? 'none'));
                });
            }
        }
    "#).unwrap();
    let input = donnatella_js::MousePosition {
        client: [30, 20], buttons: 1, shift: true, ..Default::default()
    };
    engine.dispatch_native_mouse_motion(None, Some(first), input).unwrap();
    engine.dispatch_native_mouse_motion(Some(first), Some(first), input).unwrap();
    engine.dispatch_native_mouse_motion(Some(first), Some(second), input).unwrap();
    engine.dispatch_native_mouse_motion(Some(second), None, input).unwrap();
    assert_eq!(
        engine.eval("trace.join(',')").unwrap().as_string().unwrap().to_std_string_escaped(),
        concat!(
            "first:mouseover:none,map:mouseover:none,map:mouseenter:none,",
            "first:mouseenter:none,first:mousemove:none,first:mousemove:none,",
            "first:mouseout:second,map:mouseout:second,first:mouseleave:second,",
            "second:mouseover:first,map:mouseover:first,second:mouseenter:first,",
            "second:mousemove:none,second:mouseout:none,map:mouseout:none,",
            "second:mouseleave:none,map:mouseleave:none",
        ),
    );
}

#[test]
fn image_map_cursor_inherits_from_the_displayed_image() {
    let mut doc = donnatella_html::parse_document(
        "<!doctype html><base href='/assets/'><img id=image usemap='#regions' style='cursor:crosshair'>
         <map name=regions style='cursor:wait'><area id=first style='cursor:inherit'>
           <area id=second style='cursor:url(images/cursor.png) 1 2, help'>
           <area id=third style='cursor:initial'></map>",
    );
    doc.set_url(Some("https://example.test/index.html".into()));
    let image = doc.get_element_by_id("image").unwrap();
    let first = doc.get_element_by_id("first").unwrap();
    let third = doc.get_element_by_id("third").unwrap();
    let mut engine = JsEngine::new(doc).unwrap();
    assert_eq!(engine.image_map_cursor(image, first).as_deref(), Some("crosshair"));
    let cursor = engine.eval("getComputedStyle(document.getElementById('second')).cursor").unwrap();
    assert_eq!(
        cursor.as_string().unwrap().to_std_string_escaped(),
        "url(\"https://example.test/assets/images/cursor.png\") 1 2, help",
    );
    let computed = engine.eval("getComputedStyle(document.getElementById('first')).cursor").unwrap();
    assert_eq!(computed.as_string().unwrap().to_std_string_escaped(), "wait");
    assert_eq!(engine.image_map_cursor(image, third).as_deref(), Some("auto"));
}
