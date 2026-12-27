use donnatella_js::JsEngine;

#[test]
fn canvas_prototype_preserves_backing_state_and_checks_receivers() {
    let doc = donnatella_xml::parse(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:x="urn:other"><body>
        <canvas id="a"/><canvas id="b"/><x:canvas id="foreign"/>
    </body></html>"#,
    )
    .unwrap();
    let mut js = JsEngine::new(doc).unwrap();
    assert_eq!(js.eval(r#"(() => {
        const a = document.getElementById("a"), b = document.getElementById("b");
        if (!(a instanceof HTMLCanvasElement) || document.getElementById("foreign") instanceof HTMLCanvasElement) return false;
        const width = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, "width");
        const height = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, "height");
        const context = HTMLCanvasElement.prototype.getContext;
        if (width.get.call(a) !== 300 || height.get.call(a) !== 150) return false;
        if (a.width !== 300 || a.height !== 150 || a.getContext !== context ||
            a.hasOwnProperty("width") || a.hasOwnProperty("getContext")) return false;
        try { width.get.call({}); return false; } catch (e) { if (!(e instanceof TypeError)) return false; }
        try { context.call(document.getElementById("foreign"), "2d"); return false; } catch (e) { if (!(e instanceof TypeError)) return false; }
        width.set.call(a, 12); height.set.call(a, 10);
        const c = context.call(a, "2d");
        if (!c || c !== a.getContext("2d") || c === b.getContext("2d")) return false;
        c.fillStyle = "red"; c.fillRect(0, 0, 1, 1);
        if (c.getImageData(0, 0, 1, 1).data[0] !== 255) return false;
        width.set.call(a, 12);
        return c.getImageData(0, 0, 1, 1).data[3] === 0 &&
            HTMLCanvasElement.prototype.toDataURL.call(a).startsWith("data:image/png");
    })()"#).unwrap().as_boolean(), Some(true));
}
