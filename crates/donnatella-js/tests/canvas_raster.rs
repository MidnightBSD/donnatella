use donnatella_js::JsEngine;

fn engine() -> JsEngine {
    JsEngine::new(donnatella_html::parse(
        "<canvas id=source width=6 height=4></canvas><canvas id=dest width=8 height=6></canvas>",
    ))
    .unwrap()
}

#[test]
fn canvas_pattern_snapshots_and_rotates_single_axis_repetition() {
    let result = engine().eval(r#"
        const source = document.getElementById('source');
        const src = source.getContext('2d');
        const dst = document.getElementById('dest').getContext('2d');
        src.fillStyle = '#0f0';
        src.fillRect(0, 0, 6, 4);
        const pattern = dst.createPattern(source, 'repeat-x');
        src.fillStyle = '#f00';
        src.fillRect(0, 0, 6, 4);
        pattern.setTransform({a: 0, b: 1, c: -1, d: 0, e: 4, f: 0});
        dst.translate(1, 1);
        dst.imageSmoothingEnabled = false;
        dst.globalAlpha = .5;
        dst.fillStyle = pattern;
        dst.fillRect(-1, -1, 8, 6);
        const pixel = (x, y) => String(dst.getImageData(x, y, 1, 1).data);
        pattern instanceof CanvasPattern && dst.fillStyle === pattern &&
            pixel(2, 2) === '0,255,0,128' && pixel(4, 5) === '0,255,0,128' &&
            pixel(0, 2) === '0,0,0,0' && pixel(5, 2) === '0,0,0,0';
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn image_data_replaces_pixels_without_using_transform_clip_or_alpha() {
    let result = engine()
        .eval(
            r#"
        const ctx = document.getElementById('dest').getContext('2d');
        const values = new Uint8ClampedArray([255,0,0,255, 0,255,0,128, 0,0,255,255]);
        const data = new ImageData(values, 3, 1);
        const blank = ctx.createImageData(data);
        const typed = data.data === values && blank instanceof ImageData &&
                      blank.width === 3 && blank.height === 1 && blank.data.every(v => v === 0);
        ctx.fillStyle = '#fff';
        ctx.fillRect(0, 0, 8, 6);
        ctx.beginPath();
        ctx.rect(0, 0, 1, 1);
        ctx.clip();
        ctx.translate(3, 3);
        ctx.globalAlpha = 0;
        ctx.putImageData(data, 1, 0, 2, 0, -1, 1);
        const actual = ctx.getImageData(1, 0, 3, 1);
        actual instanceof ImageData && typed &&
            String(actual.data) === '255,255,255,255,0,255,0,128,255,255,255,255';
    "#,
        )
        .unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn draw_image_clips_source_and_snapshots_overlapping_self_copies() {
    let result = engine()
        .eval(
            r#"
        const source = document.getElementById('source');
        const src = source.getContext('2d');
        const dst = document.getElementById('dest').getContext('2d');
        src.fillStyle = '#f00';
        src.fillRect(0, 0, 2, 4);
        src.fillStyle = '#0f0';
        src.fillRect(2, 0, 2, 4);
        src.fillStyle = '#00f';
        src.fillRect(4, 0, 2, 4);
        src.imageSmoothingEnabled = false;
        src.drawImage(source, 0, 0, 4, 4, 2, 0, 4, 4);
        const channels = (ctx, x, y) => String(ctx.getImageData(x,y,1,1).data);
        const overlap = channels(src, 2, 2) === '255,0,0,255' &&
                        channels(src, 4, 2) === '0,255,0,255';
        dst.imageSmoothingEnabled = false;
        dst.translate(1, 1);
        dst.drawImage(source, -2, 0, 8, 4, 7, 0, -8, 4);
        overlap && channels(dst, 1, 2) === '0,0,0,0' &&
            channels(dst, 2, 2) === '255,0,0,255' &&
            channels(dst, 7, 2) === '0,255,0,255' &&
            channels(dst, 2, 0) === '0,0,0,0';
    "#,
        )
        .unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn detached_images_draw_decoded_export_pixels_and_follow_up_loads() {
    let mut engine = engine();
    let pending = engine.eval(r#"
        var c = document.getElementById('source');
        var ctx = c.getContext('2d');
        ctx.fillStyle = '#f00';
        ctx.fillRect(0, 0, 3, 4);
        ctx.fillStyle = '#0f0';
        ctx.fillRect(3, 0, 3, 4);
        var url = c.toDataURL();
        var dest = document.getElementById('dest').getContext('2d');
        dest.imageSmoothingEnabled = false;
        var image = new Image(7, 4);
        var loads = 0;
        var interfaces = image instanceof Image && image instanceof HTMLImageElement && image.width === 7;
        image.onload = function(event) {
            interfaces &&= this === image && event.target === image && image.complete && image.naturalWidth === 3;
            dest.drawImage(image, 0, 0);
            const second = document.createElement('img');
            second.onload = () => {
                dest.drawImage(second, 3, 0, 3, 4, 3, 0, 3, 4);
                ++loads;
            };
            second.src = url;
            ++loads;
        };
        image.srcset = url + ' 2x';
        image.src = url;
        dest.drawImage(image, 0, 0);
        !image.complete && String(dest.getImageData(0, 0, 1, 1).data) === '0,0,0,0';
    "#).unwrap();
    assert_eq!(pending.as_boolean(), Some(true));
    let client = donnatella_net::Client::default();
    let viewport = donnatella_render::ImageViewport {
        width: 800.0,
        height: None,
        device_pixel_ratio: 2.0,
    };
    engine
        .pump_image_tasks(viewport, &|url| {
            donnatella_render::fetch_decoded_image(&client, url, false)
        })
        .unwrap();
    let drawn = engine.eval(r#"
        const pixel = (x,y) => String(dest.getImageData(x,y,1,1).data);
        const valid = interfaces && loads === 2 && pixel(0,0) === '255,0,0,255' &&
            pixel(2,0) === '0,255,0,255' && pixel(2,2) === '0,0,0,0' && pixel(5,3) === '0,255,0,255';
        image.srcset = '';
        image.src = 'data:,broken-image';
        dest.drawImage(image, 6, 0);
        valid && pixel(6,0) === '0,0,0,0';
    "#).unwrap();
    assert_eq!(drawn.as_boolean(), Some(true));
    engine
        .pump_image_tasks(viewport, &|url| {
            donnatella_render::fetch_decoded_image(&client, url, false)
        })
        .unwrap();
    let broken = engine
        .eval("try { dest.drawImage(image, 0, 0); '' } catch (error) { error.name }")
        .unwrap();
    assert_eq!(
        broken.as_string().unwrap().to_std_string_lossy(),
        "InvalidStateError"
    );
}

#[test]
fn unclean_image_pixels_block_all_readback_and_taint_canvas_copies() {
    let mut engine = engine();
    let image = engine
        .host
        .doc
        .borrow_mut()
        .create_element("img", donnatella_dom::Namespace::Html);
    engine
        .host
        .doc
        .borrow_mut()
        .set_attribute(image, "id", "foreign");
    let body = engine.host.doc.borrow().body().unwrap();
    engine.host.doc.borrow_mut().append_child(body, image);
    engine
        .update_image_requests([(
            image,
            donnatella_js::ImageRequest {
                options: Default::default(),
                url: "https://other.example/image.png".into(),
                natural_size: Some((1, 1)),
                bitmap: Some(donnatella_render::Image::from_rgba(1, 1, vec![255, 128, 32, 255])),
                origin_clean: false,
            },
        )])
        .unwrap();
    let guarded = engine.eval(r#"
        const source = document.getElementById('source');
        const dest = document.getElementById('dest');
        const image = document.getElementById('foreign');
        const ctx = source.getContext('2d');
        const copy = dest.getContext('2d');
        const secure = fn => { try { fn(); return false; } catch (e) { return e.name === 'SecurityError'; } };
        const patterned = document.createElement('canvas');
        const painter = patterned.getContext('2d');
        painter.fillStyle = painter.createPattern(image, 'repeat');
        const initiallyClean = painter.getImageData(0, 0, 1, 1).data[3] === 0;
        painter.fillRect(0, 0, 1, 1);
        const patternTainted = secure(() => patterned.toDataURL());
        ctx.drawImage(image, 100, 0, 1, 1, 0, 0, 1, 1);
        const skipped = ctx.getImageData(0, 0, 1, 1).data[3] === 0;
        ctx.drawImage(image, 0, 0);
        copy.drawImage(source, 0, 0);
        const guarded = secure(() => ctx.getImageData(0, 0, 1, 1)) && secure(() => source.toDataURL()) &&
            secure(() => source.toBlob(() => { throw Error('must not queue'); })) && secure(() => dest.toDataURL());
        ctx.clearRect(0, 0, 6, 4);
        const stillTainted = secure(() => source.toDataURL());
        source.width = source.width;
        initiallyClean && patternTainted && skipped && guarded && stillTainted &&
            source.toDataURL().startsWith('data:image/png') && secure(() => dest.toDataURL());
    "#).unwrap();
    assert_eq!(guarded.as_boolean(), Some(true));
    assert_eq!(engine.pump_timers().unwrap(), 0);
    engine.eval(r#"
        let bitmapGuarded = false;
        const expectedSecurityError = canvas => secure(() => canvas.toDataURL());
        Promise.all([createImageBitmap(image), createImageBitmap(dest)]).then(async ([direct, copied]) => {
            const drawCanvas = document.createElement('canvas');
            const draw = drawCanvas.getContext('2d');
            draw.drawImage(direct, 0, 0);
            const patternCanvas = document.createElement('canvas');
            const pattern = patternCanvas.getContext('2d');
            pattern.fillStyle = pattern.createPattern(await createImageBitmap(copied), 'repeat');
            const before = !expectedSecurityError(patternCanvas);
            pattern.fillRect(0, 0, 1, 1);
            const rejectsClone = transfer => {
                try { structuredClone(direct, transfer ? {transfer: [direct]} : undefined); }
                catch (error) { return error.name === 'DataCloneError'; }
                return false;
            };
            bitmapGuarded = expectedSecurityError(drawCanvas) && before && expectedSecurityError(patternCanvas) &&
                rejectsClone(false) && rejectsClone(true) && direct.width === 1;
        });
    "#).unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    assert_eq!(
        engine.eval("bitmapGuarded").unwrap().as_boolean(),
        Some(true)
    );
    engine.eval(r#"
        let transferGuarded = false;
        const offscreen = new OffscreenCanvas(2, 2);
        const off = offscreen.getContext('2d');
        off.drawImage(image, 0, 0);
        const rejected = offscreen.convertToBlob().then(() => false, e => e.name === 'SecurityError');
        const bitmap = offscreen.transferToImageBitmap();
        const result = document.createElement('canvas');
        result.getContext('2d').drawImage(bitmap, 0, 0);
        rejected.then(async denied => {
            transferGuarded = denied && expectedSecurityError(result) &&
                String(off.getImageData(0, 0, 1, 1).data) === '0,0,0,0' &&
                (await offscreen.convertToBlob()).type === 'image/png';
        });
    "#).unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    assert_eq!(engine.eval("transferGuarded").unwrap().as_boolean(), Some(true));
    engine.eval(r#"
        const placeholder = document.createElement('canvas');
        const linked = placeholder.transferControlToOffscreen();
        linked.getContext('2d').drawImage(image, 0, 0);
    "#).unwrap();
    engine.pump_animation_frame().unwrap();
    assert_eq!(
        engine.eval("expectedSecurityError(placeholder)").unwrap().as_boolean(),
        Some(true)
    );
}

#[test]
fn image_bitmap_snapshots_pixels_and_checks_closed_sources() {
    let mut engine = engine();
    engine.eval(r#"
        const source = document.getElementById('source');
        const src = source.getContext('2d');
        const dst = document.getElementById('dest').getContext('2d');
        const pixel = (x, y) => String(dst.getImageData(x, y, 1, 1).data);
        const throws = (name, run) => {
            try { run(); return false; } catch (error) { return error.name === name; }
        };
        let actual = 'pending';
        let order = '';
        src.fillStyle = '#f00';
        src.fillRect(0, 0, 6, 2);
        src.fillStyle = '#0f0';
        src.fillRect(0, 2, 6, 2);
        const bytes = Uint8Array.from(atob(source.toDataURL().split(',')[1]), c => c.charCodeAt(0));
        const blob = new Blob([bytes], {type: 'text/html'});
        const jpeg = new Blob([Uint8Array.from(atob(source.toDataURL('image/jpeg').split(',')[1]),
            c => c.charCodeAt(0))]);
        createImageBitmap(source, 2, 4, -3, -4, {
            resizeWidth: 6, imageOrientation: 'flipY', resizeQuality: 'pixelated'
        }).then(async bitmap => {
            order += 'b';
            const initial = bitmap instanceof ImageBitmap && bitmap.width === 6 && bitmap.height === 8;
            const clone = await createImageBitmap(bitmap, 0, 0, 6, 4);
            dst.imageSmoothingEnabled = false;
            dst.drawImage(clone, 0, 0);
            const cropped = clone.width === 6 && clone.height === 4 &&
                pixel(0, 0) === '0,0,0,0' && pixel(2, 0) === '0,255,0,255';
            const pattern = dst.createPattern(bitmap, 'no-repeat');
            bitmap.close();
            bitmap.close();
            const closed = bitmap.width === 0 && bitmap.height === 0 &&
                throws('InvalidStateError', () => dst.drawImage(bitmap, 0, 0)) &&
                throws('InvalidStateError', () => dst.createPattern(bitmap, 'repeat'));
            dst.fillStyle = pattern;
            dst.fillRect(0, 0, 8, 6);
            const retained = pixel(2, 5) === '255,0,0,255';
            const png = await createImageBitmap(blob);
            dst.drawImage(png, 1, 2, 6, 4);
            const raster = png.width === 6 && png.height === 4 && pixel(2, 3) === '255,0,0,255';
            const jpg = await createImageBitmap(jpeg);
            const jpegDecoded = jpg.width === 6 && jpg.height === 4;
            const zero = await createImageBitmap(source, 0, 0, 0, 1)
                .then(() => '', error => error.name);
            const broken = await createImageBitmap(new Blob(['not an image']))
                .then(() => '', error => error.name);
            actual = [initial, cropped, closed, retained, raster, jpegDecoded, zero, broken, order].join('/');
        }).catch(error => actual = String(error));
        Promise.resolve().then(() => order += 'm');
        src.clearRect(0, 0, 6, 4);
    "#).unwrap();
    assert_eq!(
        engine
            .eval("actual")
            .unwrap()
            .as_string()
            .unwrap()
            .to_std_string_lossy(),
        "pending",
    );
    engine.pump_timers_until_quiet(10).unwrap();
    assert_eq!(
        engine
            .eval("actual")
            .unwrap()
            .as_string()
            .unwrap()
            .to_std_string_lossy(),
        "true/true/true/true/true/true/RangeError/InvalidStateError/mb",
    );
}

#[test]
fn svg_image_canvas_sources_use_loaded_resource_pixels_and_state() {
    let mut doc = donnatella_html::parse(r#"
        <canvas id=dest width=8 height=2></canvas>
        <svg>
          <image id=loaded width=0 height=10
                 href="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='4'%20height='2'%3E%3Crect%20width='4'%20height='2'%20fill='lime'/%3E%3C/svg%3E"/>
          <image id=missing xlink:href="data:,broken-image"/>
          <image id=zero href="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='0'%20height='2'/%3E"/>
          <image id="empty"/>
        </svg>
    "#);
    doc.set_url(Some("https://example.test/".into()));
    let mut engine = JsEngine::new(doc).unwrap();
    let client = donnatella_net::Client::default();
    let viewport = donnatella_render::ImageViewport {
        width: 800.0,
        height: None,
        device_pixel_ratio: 1.0,
    };
    engine
        .pump_image_tasks(viewport, &|url| {
            donnatella_render::fetch_decoded_image(&client, url, false)
        })
        .unwrap();
    engine.eval(r#"
        const get = id => document.getElementById(id);
        const loaded = get('loaded'), missing = get('missing');
        const ctx = get('dest').getContext('2d');
        const pixel = x => String(ctx.getImageData(x, 0, 1, 1).data);
        const stateError = run => { try { run(); return false; }
                                    catch (error) { return error.name === 'InvalidStateError'; } };

        ctx.drawImage(loaded, 0, 0);
        const natural = pixel(3) === '0,255,0,255' && pixel(4) === '0,0,0,0';
        ctx.clearRect(0, 0, 8, 2);
        const empty = [get('zero'), get('empty')].every(image => {
            ctx.drawImage(image, 0, 0);
            return ctx.createPattern(image, 'repeat') === null && pixel(0) === '0,0,0,0';
        });
        const broken = stateError(() => ctx.createPattern(missing, 'repeat')) &&
                       stateError(() => ctx.drawImage(missing, 0, 0));
        ctx.fillStyle = ctx.createPattern(loaded, 'repeat');
        ctx.fillRect(0, 0, 8, 2);
        const repeated = pixel(7) === '0,255,0,255';

        var actual = false;
        Promise.all([createImageBitmap(loaded),
                     createImageBitmap(missing).catch(error => error.name),
                     createImageBitmap(get('zero')).catch(error => error.name)])
            .then(([bitmap, failed, zero]) => {
                actual = natural && empty && broken && repeated &&
                    bitmap.width === 4 && bitmap.height === 2 &&
                    failed === 'InvalidStateError' && zero === 'InvalidStateError';
            });
    "#).unwrap();
    engine.pump_timers_until_quiet(3).unwrap();
    assert_eq!(engine.eval("actual").unwrap().as_boolean(), Some(true));
}

#[test]
fn create_image_bitmap_rasterizes_svg_at_requested_size() {
    let doc = donnatella_html::parse(
        "<img id=sized><img id=unsized><img id=foreign><canvas id=dest width=20 height=20></canvas>",
    );
    let mut engine = JsEngine::new(doc).unwrap();
    let svg = |attributes: &str| {
        donnatella_render::decode_image(format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20' {attributes}>             <rect x='2' y='2' width='2' height='2' fill='lime'/></svg>"
        ).as_bytes()).unwrap()
    };
    let sized = svg("width='2' height='2'");
    let vector_without_dimensions = svg("");
    let requests = {
        let doc = engine.host.doc.borrow();
        [
            ("sized", sized.clone(), true),
            ("unsized", vector_without_dimensions, true),
            ("foreign", sized, false),
        ].map(|(id, image, origin_clean)| {
            (
                doc.get_element_by_id(id).unwrap(),
                donnatella_js::ImageRequest {
                    options: Default::default(),
                    url: format!("https://example.test/{id}.svg"),
                    natural_size: Some(image.natural_size()),
                    bitmap: Some(image),
                    origin_clean,
                },
            )
        })
    };
    engine.update_image_requests(requests).unwrap();
    engine.eval(r#"
        const get = id => document.getElementById(id);
        const ctx = get('dest').getContext('2d');
        const pixel = (x, y) => String(ctx.getImageData(x, y, 1, 1).data);
        const errorName = promise => promise.then(() => '', error => error.name);
        let okay = false;
        (async () => {
            const sized = await createImageBitmap(get('sized'), {resizeWidth: 20});
            ctx.drawImage(sized, 0, 0);
            const sharp = sized.width === 20 && sized.height === 20 &&
                pixel(2, 2) === '0,255,0,255' && pixel(1, 2) === '0,0,0,0';
            ctx.clearRect(0, 0, 20, 20);

            const unsized = await createImageBitmap(get('unsized'), -1, -1, 20, 20, {
                resizeWidth: 20, resizeHeight: 20, imageOrientation: 'flipY',
            });
            ctx.drawImage(unsized, 0, 0);
            const cropFlip = pixel(3, 15) === '0,255,0,255' && pixel(2, 15) === '0,0,0,0';
            const missingSize = await errorName(createImageBitmap(get('unsized'), {resizeWidth: 20}));
            const oversized = await errorName(createImageBitmap(get('sized'), {resizeWidth: 100000}));
            const foreign = await createImageBitmap(get('foreign'), {resizeWidth: 20, resizeHeight: 20});
            ctx.drawImage(foreign, 0, 0);
            let tainted = false;
            try { pixel(2, 2); } catch (error) { tainted = error.name === 'SecurityError'; }
            okay = sharp && cropFlip && missingSize === 'InvalidStateError' &&
                   oversized === 'InvalidStateError' && tainted;
        })();
    "#).unwrap();
    engine.pump_timers_until_quiet(8).unwrap();
    assert_eq!(engine.eval("okay").unwrap().as_boolean(), Some(true));
}

#[test]
fn offscreen_context_shares_canvas_operations_and_resets_with_stable_identity() {
    let mut engine = engine();
    engine.eval(r#"
        const canvas = new OffscreenCanvas(4, 2);
        const ctx = canvas.getContext('2d');
        const dest = document.getElementById('dest').getContext('2d');
        const pixel = (c, x, y) => String(c.getImageData(x, y, 1, 1).data);
        const matches = ctx === canvas.getContext('2d') && ctx.canvas === canvas &&
            ctx instanceof OffscreenCanvasRenderingContext2D;
        ctx.imageSmoothingEnabled = false;
        ctx.fillStyle = '#0f0';
        ctx.fillRect(0, 0, 2, 2);
        ctx.drawImage(canvas, 0, 0, 2, 2, 1, 0, 2, 2);
        const overlap = pixel(ctx, 2, 0) === '0,255,0,255' && pixel(ctx, 3, 0) === '0,0,0,0';
        const pattern = dest.createPattern(canvas, 'repeat');
        const capture = createImageBitmap(canvas);
        ctx.save();
        ctx.translate(2, 0);
        canvas.width = canvas.width;
        const reset = ctx === canvas.getContext('2d') && ctx.fillStyle === '#000000' &&
            pixel(ctx, 0, 0) === '0,0,0,0';
        ctx.fillRect(0, 0, 1, 1);
        const resetTransform = pixel(ctx, 0, 0) === '0,0,0,255' && pixel(ctx, 2, 0) === '0,0,0,0';
        dest.fillStyle = pattern;
        dest.fillRect(0, 0, 8, 2);
        const frozenPattern = pixel(dest, 6, 0) === '0,255,0,255' && pixel(dest, 7, 0) === '0,0,0,0';
        var result = false;
        capture.then(bitmap => {
            dest.drawImage(bitmap, 0, 2);
            result = matches && overlap && reset && resetTransform && frozenPattern &&
                      bitmap.width === 4 && bitmap.height === 2 && pixel(dest, 2, 2) === '0,255,0,255';
        });
    "#).unwrap();
    engine.pump_timers_until_quiet(4).unwrap();
    assert_eq!(engine.eval("result").unwrap().as_boolean(), Some(true));
}

#[test]
fn offscreen_backings_share_document_budget_and_release_it_after_collection() {
    let mut engine = engine();
    let result = engine.eval(r#"
        let owner = new OffscreenCanvas(4096, 4096);
        let retained = owner.getContext('2d');
        owner = null;
        const visible = document.getElementById('dest');
        visible.width = 4096;
        visible.height = 4096;
        const context = visible.getContext('2d');
        const another = new OffscreenCanvas(1, 1);
        retained.canvas.width === 4096 && !!context && another.getContext('2d') === null;
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
    engine.eval("retained = null").unwrap();
    boa_engine::gc::force_collect();
    assert_eq!(
        engine.eval("another.getContext('2d') instanceof OffscreenCanvasRenderingContext2D")
            .unwrap().as_boolean(),
        Some(true)
    );
}

#[test]
fn offscreen_exports_freeze_pixels_and_preserve_context_state() {
    let mut engine = engine();
    engine.eval(r#"
        const surface = new OffscreenCanvas(4, 4);
        const ctx = surface.getContext('2d', {alpha: false});
        const dest = document.getElementById('dest').getContext('2d');
        const pixel = (c, x, y) => String(c.getImageData(x, y, 1, 1).data);
        ctx.fillStyle = '#f00';
        ctx.fillRect(0, 0, 4, 4);
        const encoding = surface.convertToBlob();
        ctx.save();
        ctx.rect(0, 0, 3, 4);
        ctx.clip();
        ctx.translate(2, 0);
        ctx.lineWidth = 5;
        const bitmap = surface.transferToImageBitmap();
        const clear = pixel(ctx, 0, 0) === '0,0,0,255' && ctx.lineWidth === 5;
        ctx.fillStyle = '#0f0';
        ctx.fillRect(0, 0, 2, 1);
        const transformAndClip = pixel(ctx, 2, 0) === '0,255,0,255' && pixel(ctx, 3, 0) === '0,0,0,255';
        ctx.restore();
        dest.drawImage(bitmap, 0, 0);
        const original = pixel(dest, 3, 0) === '255,0,0,255';
        bitmap.close();
        var outcome = 'pending';
        (async () => {
            const blob = await encoding;
            const image = await createImageBitmap(blob);
            dest.drawImage(image, 0, 0);
            const png = blob.type === 'image/png' && pixel(dest, 3, 0) === '255,0,0,255';
            const jpeg = await surface.convertToBlob({type:'IMAGE/JPEG', quality: NaN});
            const isJpeg = jpeg.type === 'image/jpeg' && jpeg.size > 0;
            const blank = await new OffscreenCanvas(1, 1).convertToBlob({type:'text/plain'});
            const isFallback = blank.type === 'image/png';
            const zero = await new OffscreenCanvas(1, 0).convertToBlob().then(() => '', e => e.name);
            outcome = [clear, transformAndClip, original, png, isJpeg, isFallback, zero].join('/');
        })().catch(error => { outcome = String(error); });
    "#).unwrap();
    assert_eq!(engine.next_timer_delay(), Some(std::time::Duration::ZERO));
    assert_eq!(engine.eval("outcome").unwrap().as_string().unwrap().to_std_string_lossy(), "pending");
    engine.pump_timers_until_quiet(8).unwrap();
    assert_eq!(
        engine.eval("outcome").unwrap().as_string().unwrap().to_std_string_lossy(),
        "true/true/true/true/true/true/IndexSizeError",
    );
}

#[test]
fn offscreen_transfer_reserves_snapshot_storage_until_bitmap_close() {
    let mut engine = engine();
    let test = engine.eval(r#"
        const offscreen = new OffscreenCanvas(4096, 4096);
        const ctx = offscreen.getContext('2d');
        ctx.fillStyle = '#0f0';
        ctx.fillRect(0, 0, 1, 1);
        const visible = document.getElementById('dest');
        visible.width = 4096;
        visible.height = 4096;
        visible.getContext('2d');
        let failed = false;
        try { offscreen.transferToImageBitmap(); } catch (error) { failed = error.name === 'UnknownError'; }
        const preserved = String(ctx.getImageData(0, 0, 1, 1).data) === '0,255,0,255';
        visible.width = 1;
        const bitmap = offscreen.transferToImageBitmap();
        const blocked = new OffscreenCanvas(1, 1).getContext('2d') === null;
        bitmap.close();
        failed && preserved && blocked && new OffscreenCanvas(1, 1).getContext('2d') !== null;
    "#).unwrap();
    assert_eq!(test.as_boolean(), Some(true));
}

#[test]
fn canvas_blob_urls_load_in_img_and_picture_scoped_to_the_effective_origin() {
    let mut engine = engine();
    engine.eval(r#"
        var selected = null;
        let status = '';
        const make = document.getElementById('source').getContext('2d');
        make.fillStyle = '#0f0';
        make.fillRect(0, 0, 6, 4);
        make.canvas.toBlob(blob => {
            selected = URL.createObjectURL(blob);
            const picture = document.createElement('picture');
            const candidate = document.createElement('source');
            const img = new Image();
            img.onload = () => { status = 'loaded'; };
            img.onerror = () => { status = 'error'; };
            img.id = 'pictureImage';
            candidate.srcset = selected + ' 2x';
            img.src = 'data:,not-an-image';
            picture.append(candidate, img);
            document.body.append(picture);
        });
    "#).unwrap();
    let viewport = donnatella_render::ImageViewport {
        width: 800.0,
        height: None,
        device_pixel_ratio: 2.0,
    };
    let load = |url: &str| {
        assert!(!url.starts_with("blob:"), "Blob URLs must use the local loader");
        None
    };
    engine.pump_image_tasks(viewport, &load).unwrap();
    let selected = engine.eval("selected").unwrap().as_string().unwrap().to_std_string_lossy();
    assert!(selected.starts_with("blob:null/"));
    assert_eq!(
        engine.eval("status === 'loaded' && pictureImage.naturalWidth === 3")
            .unwrap().as_boolean(),
        Some(true)
    );
    let mut child_doc = donnatella_html::parse(&format!("<img id=foreign src='{selected}'>"));
    child_doc.set_url(Some("about:blank".into()));
    let mut child = engine.create_document_realm(child_doc, None, true, None).unwrap();
    engine.with_document(&mut child, |child| {
        child.pump_image_tasks(viewport, &load).unwrap();
        assert_eq!(
            child.eval("foreign.complete && foreign.naturalWidth === 0").unwrap().as_boolean(),
            Some(true)
        );
    });

    engine.eval(r#"
        URL.revokeObjectURL(selected);
        var failedNewLoad = false;
        const newImage = new Image();
        newImage.onload = () => { failedNewLoad = false; };
        newImage.onerror = () => { failedNewLoad = true; };
        newImage.src = selected;

        let canceled = '';
        const replaced = new Image();
        replaced.onload = () => { canceled += 'load'; };
        replaced.onerror = () => { canceled += 'error'; };
        replaced.src = selected;
        replaced.removeAttribute('src');
    "#).unwrap();
    engine.pump_image_tasks(viewport, &load).unwrap();
    assert_eq!(engine.eval(r#"
        const dst = document.getElementById('dest').getContext('2d');
        dst.drawImage(pictureImage, 0, 0);
        failedNewLoad && canceled === '' && status === 'loaded' &&
          String(dst.getImageData(0, 0, 1, 1).data) === '0,255,0,255';
    "#).unwrap().as_boolean(), Some(true));
}

#[test]
fn offscreen_placeholder_publishes_frames_without_following_canvas_content_attributes() {
    let mut engine = engine();
    let setup = engine.eval(r#"
        const element = document.getElementById('source');
        const destination = document.getElementById('dest');
        const after = destination.getContext('2d');
        const offscreen = element.transferControlToOffscreen();
        const ctx = offscreen.getContext('2d');
        const invalid = use => { try { use(); return false; } catch (e) { return e.name === 'InvalidStateError'; } };
        const blocked = invalid(() => element.getContext('2d')) &&
            invalid(() => element.transferControlToOffscreen()) &&
            invalid(() => destination.transferControlToOffscreen()) &&
            invalid(() => element.width = 8);
        element.setAttribute('width', '200');
        element.setAttribute('height', '100');
        element.style.width = '12px';
        const size = element.width === 200 && element.height === 100 &&
            element.clientWidth === 12 && element.clientHeight === 8 &&
            offscreen.width === 6 && offscreen.height === 4;
        requestAnimationFrame(() => {
            ctx.fillStyle = '#0f0';
            ctx.fillRect(0, 0, 6, 4);
        });
        ctx.fillStyle = '#f00';
        ctx.fillRect(0, 0, 6, 4);
        const pixel = () => String(after.getImageData(0, 0, 1, 1).data);
        after.drawImage(element, 0, 0);
        blocked && size && pixel() === '0,0,0,0';
    "#).unwrap();
    assert_eq!(setup.as_boolean(), Some(true));
    assert!(engine.has_animation_frames());
    engine.pump_animation_frame().unwrap();
    let published = engine.eval(r#"
        after.drawImage(element, 0, 0);
        const copied = pixel() === '0,255,0,255';
        const frozen = after.createPattern(element, 'no-repeat');
        let exported = false;
        element.toBlob(async blob => {
            const bitmap = await createImageBitmap(blob);
            exported = bitmap.width === 6 && bitmap.height === 4;
        });
        const pending = createImageBitmap(element);
        offscreen.width = 3;
        offscreen.height = 3;
        ctx.fillStyle = '#00f';
        ctx.fillRect(0, 0, 3, 3);
        copied && element.clientHeight === 8;
    "#).unwrap();
    assert_eq!(published.as_boolean(), Some(true));
    engine.pump_animation_frame().unwrap();
    engine.pump_timers_until_quiet(8).unwrap();
    let resized = engine.eval(r#"
        let captured = false;
        pending.then(bitmap => {
            captured = bitmap.width === 6 && bitmap.height === 4;
        });
        after.clearRect(0, 0, 8, 6);
        after.fillStyle = frozen;
        after.fillRect(0, 0, 8, 6);
        const patterned = pixel() === '0,255,0,255';
        after.drawImage(element, 0, 0);
        patterned && exported && element.clientHeight === 12 && element.width === 200 &&
            pixel() === '0,0,255,255';
    "#).unwrap();
    assert_eq!(resized.as_boolean(), Some(true));
    engine.pump_jobs().unwrap();
    assert_eq!(engine.eval("captured").unwrap().as_boolean(), Some(true));
}

#[test]
fn structured_clone_transfers_offscreen_placeholder_identity_and_pending_size() {
    let mut engine = engine();
    let moved = engine.eval(r#"
        const placeholder = document.getElementById('source');
        const original = placeholder.transferControlToOffscreen();
        const destination = document.getElementById('dest').getContext('2d');
        destination.drawImage(original, 0, 0);
        original.width = 5;
        original.height = 7;

        const data = new Uint8Array([4, 2]);
        const envelope = {a: original, b: original, data};
        envelope.self = envelope;
        const clone = structuredClone(envelope, {transfer: [data.buffer, original]});
        const failure = (name, call) => {try {call(); return false;} catch(e) {return e.name === name;}};
        const detached = original.width === 0 && original.height === 0 &&
            failure('InvalidStateError', () => original.getContext('2d')) &&
            failure('InvalidStateError', () => original.transferToImageBitmap()) &&
            failure('DataCloneError', () => structuredClone(original, {transfer: [original]}));
        const recipient = clone.a;
        detached && recipient instanceof OffscreenCanvas && recipient.width === 5 &&
            recipient.height === 7 && clone.b === recipient && clone.self === clone &&
            String(clone.data) === '4,2' && data.buffer.byteLength === 0 &&
            placeholder.clientWidth === 6 && placeholder.clientHeight === 4;
    "#).unwrap();
    assert_eq!(moved.as_boolean(), Some(true));
    engine.pump_animation_frame().unwrap();
    let shape = engine.eval(r#"
        const ctx = recipient.getContext('2d');
        ctx.fillStyle = '#0f0';
        ctx.fillRect(0, 0, 5, 7);
        placeholder.clientWidth === 5 && placeholder.clientHeight === 7;
    "#).unwrap();
    assert_eq!(shape.as_boolean(), Some(true));
    engine.pump_animation_frame().unwrap();
    let pixels = engine.eval(r#"
        destination.drawImage(placeholder, 0, 0);
        String(destination.getImageData(0, 0, 1, 1).data) === '0,255,0,255';
    "#).unwrap();
    assert_eq!(pixels.as_boolean(), Some(true));
}

#[test]
fn structured_clone_executes_transfers_in_order_after_serialization() {
    let result = engine().eval(r#"
        const first = new OffscreenCanvas(2, 3);
        const second = new OffscreenCanvas(4, 5);
        const buffer = new ArrayBuffer(3);
        const newName = (call) => {try {call(); return '';} catch(e) {return e.name;}};
        const missing = newName(() => structuredClone(first));
        const duplicate = newName(() => structuredClone(first, {transfer: [first, first]}));
        const badPayload = newName(() => structuredClone({ bad() {} }, {transfer: [buffer, first]}));
        const retained = buffer.byteLength === 3 && first.width === 2 && second.width === 4;
        const lateContext = newName(() => structuredClone({
            get data() { second.getContext('2d'); return first; }
        }, {transfer: [buffer, first, second]}));
        const committedEarlier = buffer.byteLength === 0 && first.width === 0 && second.width === 4;
        const third = new OffscreenCanvas(3, 1);
        Object.setPrototypeOf(third, null);
        const branded = newName(() => structuredClone(third));
        const value = structuredClone('discarded', {transfer: [third]});
        const detachedWidth = Object.getOwnPropertyDescriptor(OffscreenCanvas.prototype, 'width').get.call(third);
        missing === 'DataCloneError' && duplicate === 'DataCloneError' && badPayload === 'DataCloneError' &&
            lateContext === 'InvalidStateError' && retained && committedEarlier && branded === 'DataCloneError' &&
            value === 'discarded' && detachedWidth === 0;
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}

#[test]
fn structured_clone_copies_and_transfers_bitmap_identity_and_pixels() {
    let mut engine = engine();
    engine.eval(r#"
        const ctx = document.getElementById('source').getContext('2d');
        const dest = document.getElementById('dest').getContext('2d');
        const pixel = () => String(dest.getImageData(0, 0, 1, 1).data);
        const error = fn => { try { fn(); return ''; } catch(e) { return e.name; } };
        ctx.fillStyle = '#0f0';
        ctx.fillRect(0, 0, 6, 4);
        let passed = false;
        createImageBitmap(ctx.canvas).then(bitmap => {
            const original = {a: bitmap, b: bitmap};
            original.loop = original;
            const copy = structuredClone(original);
            const duplicate = error(() => structuredClone(bitmap, {transfer: [bitmap, bitmap]}));
            const badPayload = error(() => structuredClone({bad(){}}, {transfer: [bitmap]}));
            const retained = bitmap.width === 6 && bitmap.height === 4;
            const moved = structuredClone(original, {transfer: [bitmap]});
            const detached = bitmap.width === 0 && bitmap.height === 0 &&
                error(() => structuredClone(bitmap)) === 'DataCloneError' &&
                error(() => structuredClone(bitmap, {transfer: [bitmap]})) === 'DataCloneError' &&
                error(() => dest.drawImage(bitmap, 0, 0)) === 'InvalidStateError';

            copy.a.close();
            dest.drawImage(moved.a, 0, 0);
            const shared = moved.a === moved.b && moved.loop === moved && moved.a instanceof ImageBitmap &&
                moved.a.width === 6 && moved.a.height === 4 && copy.a === copy.b &&
                copy.loop === copy && copy.a.width === 0 && pixel() === '0,255,0,255';

            const later = structuredClone(moved.a);
            const buffer = new ArrayBuffer(8);
            const lateFailure = error(() => structuredClone({
                get entry() { later.close(); return moved.a; }
            }, {transfer: [buffer, moved.a, later]}));
            passed = duplicate === 'DataCloneError' && badPayload === 'DataCloneError' &&
                retained && detached && shared && lateFailure === 'DataCloneError' &&
                buffer.byteLength === 0 && moved.a.width === 0;
        });
    "#).unwrap();
    engine.pump_timers_until_quiet(5).unwrap();
    assert_eq!(engine.eval("passed").unwrap().as_boolean(), Some(true));
}

#[test]
fn structured_clone_shares_a_budgeted_bitmap_until_the_last_copy_closes() {
    let result = engine().eval(r#"
        const canvas = new OffscreenCanvas(4096, 4096);
        canvas.getContext('2d');
        const source = canvas.transferToImageBitmap();
        const copy = structuredClone(source);
        const moved = structuredClone(source, {transfer: [source]});
        const reserve = new OffscreenCanvas(1, 1);
        const full = reserve.getContext('2d') === null;
        moved.close();
        const retained = reserve.getContext('2d') === null && copy.width === 4096;
        copy.close();
        full && retained && source.width === 0 && reserve.getContext('2d') !== null;
    "#).unwrap();
    assert_eq!(result.as_boolean(), Some(true));
}
