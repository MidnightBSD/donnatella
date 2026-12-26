use donnatella_js::JsEngine;

fn engine() -> JsEngine {
    JsEngine::new(donnatella_html::parse(
        "<canvas id=source width=6 height=4></canvas><canvas id=dest width=8 height=6></canvas>",
    ))
    .unwrap()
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
