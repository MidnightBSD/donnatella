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
