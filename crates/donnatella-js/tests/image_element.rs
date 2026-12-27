use donnatella_js::JsEngine;

#[test]
fn html_image_reflections_live_on_the_shared_prototype() {
    let xml = r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:f="urn:foreign">
      <head><base href="/images/"/></head>
      <body><img id="image" f:src="foreign.png"/><f:img id="foreign"/></body>
    </html>"#;
    let mut doc = donnatella_xml::parse(xml).unwrap();
    doc.set_url(Some("https://example.test/start".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let result = engine.eval(r##"
        (() => {
            const image = document.getElementById("image");
            const foreign = document.getElementById("foreign");
            const proto = HTMLImageElement.prototype;
            const src = Object.getOwnPropertyDescriptor(proto, "src");
            if (!(image instanceof HTMLImageElement) || foreign instanceof HTMLImageElement) return false;
            if (Image.prototype !== proto || Object.getPrototypeOf(new Image(12, 7)) !== proto) return false;
            if (image.hasOwnProperty("src") || image.src !== "") return false;
            src.set.call(image, "local.png");
            if (src.get.call(image) !== "https://example.test/images/local.png") return false;
            if (image.getAttributeNS("urn:foreign", "src") !== "foreign.png") return false;
            try { src.get.call(foreign); return false; } catch (e) { if (!(e instanceof TypeError)) return false; }
            image.srcset = "\ud800";
            image.longDesc = "details";
            image.alt = "Test image";
            image.hspace = 8;
            image.vspace = 4;
            image.border = null;
            image.useMap = "#chart";
            image.isMap = true;
            image.decoding = "AsYnC";
            image.fetchPriority = "HIGH";
            image.crossOrigin = "UNSUPPORTED";
            if (image.crossOrigin !== "anonymous" || image.srcset !== "\ufffd") return false;
            image.crossOrigin = null;
            return image.alt === "Test image" && image.longDesc === "https://example.test/images/details"
                && image.getAttribute("hspace") === "8" && image.vspace === 4 && image.border === ""
                && image.useMap === "#chart" && image.isMap && image.fetchPriority === "high"
                && image.decoding === "async" && image.crossOrigin === null;
        })()
    "##).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}
