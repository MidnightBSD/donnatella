use donnatella_js::JsEngine;
use donnatella_net::client::base64_decode;

fn canvas_engine(width: u32, height: u32) -> JsEngine {
    let doc = donnatella_html::parse(&format!(
        "<canvas id=c width={width} height={height}></canvas>"
    ));
    let mut engine = JsEngine::new(doc).unwrap();
    engine
        .eval("var c = document.getElementById('c');")
        .unwrap();
    engine
}

fn data_url(engine: &mut JsEngine, expression: &str) -> (String, Vec<u8>) {
    let value = engine
        .eval(expression)
        .unwrap()
        .as_string()
        .unwrap()
        .to_std_string_lossy();
    let (mime, base64) = value
        .strip_prefix("data:")
        .unwrap()
        .split_once(";base64,")
        .unwrap();
    (mime.to_owned(), base64_decode(base64).unwrap())
}

#[test]
fn png_export_uses_bitmap_size_and_pixels_even_before_a_context_exists() {
    let mut engine = canvas_engine(3, 2);
    let (mime, blank) = data_url(&mut engine, "c.toDataURL()");
    assert_eq!(mime, "image/png");
    assert!(engine.canvas_bitmaps().is_empty());
    let decoder = png::Decoder::new(std::io::Cursor::new(&blank));
    let mut reader = decoder.read_info().unwrap();
    assert_eq!(
        reader.info().srgb,
        Some(png::SrgbRenderingIntent::Perceptual)
    );
    let density = reader.info().pixel_dims.unwrap();
    assert_eq!(
        (density.xppu, density.yppu, density.unit),
        (3780, 3780, png::Unit::Meter)
    );
    let mut pixels = [0xff; 24];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height), (3, 2));
    assert_eq!(pixels, [0; 24]);

    let (mime, painted) = data_url(
        &mut engine,
        "
        c.style.width = '300px';
        var g = c.getContext('2d');
        g.fillStyle = 'rgba(255, 0, 0, 0.5)';
        g.fillRect(0, 0, 1, 2);
        g.fillStyle = 'blue';
        g.fillRect(1, 0, 1, 1);
        c.toDataURL('IMAGE/PNG', { valueOf() { throw new Error('quality was coerced'); } });
    ",
    );
    assert_eq!(mime, "image/png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(&painted))
        .read_info()
        .unwrap();
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height), (3, 2));
    assert_eq!(&pixels[..4], &[255, 0, 0, 128]);
    assert_eq!(&pixels[4..8], &[0, 0, 255, 255]);
    assert_eq!(&pixels[8..12], &[0, 0, 0, 0]);
    assert_eq!(
        data_url(&mut engine, "c.toDataURL('image/png;x=1')").1,
        painted
    );
    assert_eq!(
        data_url(&mut engine, "c.toDataURL('image/unknown')").1,
        painted
    );
    assert_eq!(data_url(&mut engine, "c.width = 3; c.toDataURL()").1, blank);
}

#[test]
fn jpeg_export_flattens_alpha_and_only_accepts_numeric_quality() {
    let mut engine = canvas_engine(32, 16);
    let (mime, jpeg) = data_url(
        &mut engine,
        "
        var g = c.getContext('2d');
        g.fillStyle = 'rgba(255,0,0,0.5)';
        g.fillRect(0, 0, 16, 16);
        c.toDataURL('IMAGE/JPEG');
    ",
    );
    assert_eq!(mime, "image/jpeg");
    let image = image::load_from_memory(&jpeg).unwrap().to_rgb8();
    assert_eq!(image.dimensions(), (32, 16));
    let [r, g, b] = image.get_pixel(4, 4).0;
    assert!((124..=132).contains(&r) && g < 4 && b < 4);
    assert_eq!(image.get_pixel(28, 4).0, [0, 0, 0]);
    assert_eq!(
        data_url(&mut engine, "c.toDataURL('image/jpeg', '0')").1,
        jpeg
    );
    assert_eq!(
        data_url(&mut engine, "c.toDataURL('image/jpeg', NaN)").1,
        jpeg
    );
    assert_eq!(
        data_url(&mut engine, "c.toDataURL('image/jpeg', 2)").1,
        jpeg
    );
    assert_ne!(
        data_url(&mut engine, "c.toDataURL('image/jpeg', 0)").1,
        jpeg
    );
}

#[test]
fn blob_export_is_deferred_and_retains_call_time_pixels() {
    let mut engine = canvas_engine(2, 1);
    let (_, expected) = data_url(
        &mut engine,
        "
        var g = c.getContext('2d');
        g.fillStyle = 'green';
        g.fillRect(0, 0, 2, 1);
        c.toDataURL();
    ",
    );
    let called = engine
        .eval(
            "
        var callbacks = [];
        var saved, bytes;
        Promise.resolve().then(() => callbacks.push('microtask'));
        var result = c.toBlob(blob => {
            callbacks.push('png');
            saved = blob;
            blob.arrayBuffer().then(buffer => { bytes = new Uint8Array(buffer); });
        }, 'unsupported/image');
        g.fillStyle = 'red';
        g.fillRect(0, 0, 2, 1);
        c.toBlob(blob => callbacks.push(blob.type), 'image/jpeg', 0.7);
        c.width = 0;
        c.toBlob(blob => callbacks.push(blob));
        result === undefined && callbacks.length === 0;
    ",
        )
        .unwrap();
    assert_eq!(called.as_boolean(), Some(true));
    assert_eq!(engine.pump_timers_until_quiet(4).unwrap(), 3);
    let valid = engine
        .eval(
            "
        callbacks.join(',') === 'microtask,png,image/jpeg,' && callbacks[3] === null &&
        saved instanceof Blob && saved.type === 'image/png' && saved.size === bytes.length &&
        Object.prototype.toString.call(saved) === '[object Blob]' && c.toDataURL() === 'data:,';
    ",
        )
        .unwrap();
    assert_eq!(valid.as_boolean(), Some(true));
    let csv = engine
        .eval("Array.from(bytes).join(',')")
        .unwrap()
        .as_string()
        .unwrap()
        .to_std_string_lossy();
    let actual: Vec<u8> = csv.split(',').map(|byte| byte.parse().unwrap()).collect();
    assert_eq!(actual, expected);

    let valid = engine.eval("
        var invalid = 0;
        for (let test of [() => c.toBlob(), () => c.toBlob(null), () => c.toBlob(() => {}, Symbol())]) {
            try { test(); } catch (error) { if (error instanceof TypeError) ++invalid; }
        }
        c.width = 2; c.height = 0;
        invalid === 3 && c.toDataURL('image/jpeg') === 'data:,';
    ").unwrap();
    assert_eq!(valid.as_boolean(), Some(true));
    assert_eq!(engine.pump_timers().unwrap(), 0);
}

#[test]
fn blob_byte_views_and_slices_are_independent() {
    let mut engine = canvas_engine(1, 1);
    engine.eval(r#"
        var data = new Uint8Array([10, 98, 99, 11]);
        var original = new Blob(['a', data.subarray(1, 3), new Blob(['d'])], {type: 'TEXT/PLAIN'});
        var slice = original.slice(-3, -1, 'TEXT/X-SLICE');
        data[1] = 0;
        var decoded = [];
        slice.bytes().then(view => { decoded.push(view instanceof Uint8Array && view.join(',') === '98,99'); view[0] = 0; });
        slice.text().then(text => decoded.push(text === 'bc'));
        original.text().then(text => decoded.push(text === 'abcd'));
    "#).unwrap();
    engine.ctx.run_jobs().unwrap();
    let valid = engine
        .eval(
            "
        original.size === 4 && original.type === 'text/plain' && slice.size === 2 &&
        slice.type === 'text/x-slice' && decoded.length === 3 && decoded.every(Boolean);
    ",
        )
        .unwrap();
    assert_eq!(valid.as_boolean(), Some(true));
}
