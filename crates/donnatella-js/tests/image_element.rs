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

#[test]
fn image_preload_handlers_process_current_requests_and_skip_other_modes() {
    let mut doc = donnatella_html::parse("<!doctype html><p>preload</p>");
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    engine.eval(r#"
        const results = [];
        function preload(srcset) {
            const link = document.createElement('link');
            link.rel = 'preload';
            link.as = 'IMAGE';
            link.imageSrcset = srcset;
            return link;
        }
        const first = preload('/small.png 50w 50h, /wide.png 100w 100h');
        first.imageSizes = 'cover 10px 100px';
        first.href = '/fallback.png';
        const second = preload('/stale.png 1x');
        const missing = preload('/missing.png 1x');
        const protectedLink = preload('/credentials.png 1x');
        protectedLink.crossOrigin = 'use-credentials';
        const verified = preload('/integrity.png 1x');
        verified.integrity = 'sha256-invalid';
        const privateLink = preload('/no-referrer.png 1x');
        privateLink.referrerPolicy = 'no-referrer';
        const local = preload('file:///some-local-image.png 1x');
        first.onload = event => {
            results.push(event.type + ':' + event.bubbles + ':' + first.as);
            second.imageSrcset = '/fresh.png 1x';
        };
        second.addEventListener('load', () => results.push('fresh'));
        missing.onerror = event => results.push(event.type);
        document.head.append(first, second, missing, protectedLink, verified, privateLink, local);
    "#).unwrap();

    let requested = std::cell::RefCell::new(Vec::new());
    let viewport = donnatella_render::ImageViewport {
        width: 800.0, height: Some(600.0), device_pixel_ratio: 1.0,
    };
    let load = |url: &str| {
        requested.borrow_mut().push(url.to_owned());
        if url.ends_with("/missing.png") {
            return None;
        }
        Some(donnatella_render::DecodedImageResource::from_navigation(
            donnatella_render::Image::from_rgba(1, 1, vec![0, 255, 0, 255]),
            donnatella_net::Url::parse(url).unwrap(),
        ))
    };
    engine.pump_image_tasks(viewport, &load).unwrap();
    engine.pump_image_tasks(viewport, &load).unwrap();
    assert_eq!(*requested.borrow(), [
        "https://example.test/wide.png",
        "https://example.test/missing.png",
        "https://example.test/fresh.png",
    ]);
    let result = engine.eval("results.join(',')").unwrap();
    assert_eq!(result.as_string().unwrap().to_std_string_escaped(), "load:false:image,error,fresh");
}

#[test]
fn broken_image_sources_complete_without_a_fetch_and_notify_once() {
    let mut doc = donnatella_html::parse_document(
        r#"<!doctype html><img id="empty" src=""><img id="invalid"><img id="empty-set" srcset="">
           <picture><img id="no-picture-source"></picture><img id="no-source">
           <picture><source srcset="good.png"><img id="valid-picture" src=""></picture>"#,
    );
    doc.set_url(Some("https://example.test/page".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let viewport = donnatella_render::ImageViewport {
        width: 800.0, height: Some(600.0), device_pixel_ratio: 1.0,
    };
    engine.enable_lazy_image_loading(viewport);
    assert_eq!(engine.eval(r#"
        const errors = [];
        function watch(img, id) {
            img.onerror = e => errors.push([id, e.isTrusted, e.bubbles, img.complete, img.currentSrc]);
        }
        for (const id of ['empty', 'invalid', 'empty-set', 'no-picture-source', 'no-source', 'valid-picture']) {
            watch(document.getElementById(id), id);
        }
        const invalid = document.getElementById('invalid');
        invalid.src = 'http://[';
        const lazy = new Image();
        lazy.loading = 'lazy';
        lazy.src = '';
        watch(lazy, 'lazy');
        errors.length === 0 && !invalid.complete;
    "#).unwrap().as_boolean(), Some(true));

    let load = |url: &str| {
        assert!(matches!(url, "https://example.test/good.png" | "https://example.test/recovered.png"));
        Some(donnatella_render::DecodedImageResource::from_navigation(
            donnatella_render::Image::from_rgba(1, 1, vec![0, 255, 0, 255]),
            donnatella_net::Url::parse(url).unwrap(),
        ))
    };
    engine.pump_image_tasks(viewport, &load).unwrap();
    engine.pump_image_tasks(viewport, &load).unwrap();
    assert_eq!(engine.eval(r#"
        JSON.stringify(errors) === '[["empty",true,false,true,""],["invalid",true,false,true,"http://["]]'
    "#).unwrap().as_boolean(), Some(true));

    engine.eval(r#"
        document.body.appendChild(lazy);
        invalid.src = 'recovered.png';
    "#).unwrap();
    engine.pump_image_tasks(viewport, &load).unwrap();
    assert_eq!(engine.eval(r#"
        errors.length === 3 && errors[2][0] === 'lazy' && lazy.complete &&
            invalid.complete && invalid.naturalWidth === 1 &&
            invalid.currentSrc === 'https://example.test/recovered.png'
    "#).unwrap().as_boolean(), Some(true));
}
