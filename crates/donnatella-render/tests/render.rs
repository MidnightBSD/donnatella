//! Render tests: lay out with real pango metrics, paint to PNG, verify
//! pixels.

use donnatella_layout::{BoxNode, FontMetrics};
use donnatella_render::{render_to_png, PangoMetrics};

#[test]
fn inline_kerning_keeps_paint_and_hit_targets_at_the_joined_positions() {
    use donnatella_layout::box_tree::BoxKind;
    use donnatella_css::FontSpec;

    fn runs(node: &BoxNode) -> impl Iterator<Item = &BoxNode> {
        let mut pending = vec![node];
        std::iter::from_fn(move || loop {
            let next = pending.pop()?;
            pending.extend(next.children.iter().rev());
            if next.kind == BoxKind::TextRun && !next.text.is_empty() {
                return Some(next);
            }
        })
    }

    let metrics = PangoMetrics::new();
    let font = FontSpec { family: "DejaVu Serif".into(), size_px: 64.0, ..FontSpec::default() };
    for (first, second) in [("A", "V"), ("T", "o")] {
        let literal = format!("{first}{second}");
        let separate = metrics.text_width(first, &font) + metrics.text_width(second, &font);
        let joined = metrics.text_width(&literal, &font);
        assert!(joined < separate, "{literal} must exercise kerning");
        let build = |content: &str, extra: &str| {
            let doc = donnatella_html::parse(&format!("<!doctype html><p><i>{content}</i></p>"));
            let css = format!("body,p {{ margin:0; font:64px/1 'DejaVu Serif' }}
                i {{ display:inline-block; font-style:normal; }} a {{ color:black; text-decoration:none }} {extra}");
            donnatella_layout::build_and_layout(&doc, &css, 360.0, &metrics)
        };
        let split = format!("<a href=a>{first}</a><a href=b>{second}</a>");
        for extra in ["", "i {width:min-content}", "i {width:max-content}"] {
            let actual = build(&split, extra);
            let expected = build(&literal, extra);
            let expected_run = runs(&expected.root).next().unwrap();
            let parts: Vec<_> = runs(&actual.root).collect();
            assert_eq!(parts.len(), 2);
            assert_eq!(parts[0].x, expected_run.x);
            assert_eq!(parts[0].x + parts[0].width, parts[1].x);
            assert_eq!(parts[1].x + parts[1].width, expected_run.x + joined);
            assert_ne!(parts[0].element, parts[1].element);
            for part in parts {
                assert_eq!(donnatella_layout::hit_test(
                    &actual.root, part.x + part.width / 2.0, part.y + part.height / 2.0,
                ), part.element);
            }
            let mut expected = donnatella_render::render_to_surface(360, 100, &expected).unwrap();
            let mut actual = donnatella_render::render_to_surface(360, 100, &actual).unwrap();
            assert!(actual.data().unwrap().as_ref() == expected.data().unwrap().as_ref());
        }
        let extra = format!("i {{width:{}px}} a:first-child {{color:red}}", 2.0 * joined + metrics.text_width(" ", &font));
        let result = build(&format!("{split} {split}"), &extra);
        let parts: Vec<_> = runs(&result.root).collect();
        assert_eq!(parts[0].y, parts.last().unwrap().y, "{literal} must fit at its joined width");
        assert_ne!(parts[0].props.color, parts[1].props.color);
        let result = build(&format!("<a href=a>{first}</a><wbr><a href=b>{second}</a>"), "");
        let parts: Vec<_> = runs(&result.root).collect();
        assert_eq!(parts[0].width + parts[1].width, separate);
        for extra in ["a:first-child {vertical-align:super}", "a:first-child {margin-right:2px}",
            "a:first-child {padding-right:2px}", "a:first-child {unicode-bidi:isolate}"] {
            let result = build(&split, extra);
            let parts: Vec<_> = runs(&result.root).collect();
            assert_eq!(parts[0].width + parts[1].width, separate, "{extra}");
        }
    }
    assert!(metrics.joined_text_advances(&["f", "i"], &font).is_none());
    assert!(metrics.joined_text_advances(&["e", "\u{301}"], &font).is_none());
}

#[test]
fn first_letter_color_preserves_shaping_and_wrap_boundaries() {
    fn runs(node: &BoxNode, out: &mut Vec<(String, [f64; 4])>) {
        if node.kind == donnatella_layout::box_tree::BoxKind::TextRun {
            out.push((node.text.clone(), [node.x, node.y, node.width, node.height]));
        }
        for child in &node.children {
            runs(child, out);
        }
    }

    let metrics = PangoMetrics::new();
    for word in ["AV", "To"] {
        let doc = donnatella_html::parse(&format!("<!doctype html><p>{word} {word}</p>"));
        let build = |width: f64, first_letter: &str| {
            let css = format!("body,p {{ margin:0; font:64px/1 'DejaVu Serif' }}
                               p {{ width:{width}px }} {first_letter}");
            donnatella_layout::build_and_layout(&doc, &css, 240.0, &metrics)
        };
        let mut natural = Vec::new();
        runs(&build(240.0, "").root, &mut natural);
        let width: f64 = natural.iter().map(|(_, rect)| rect[2]).sum();
        for delta in [-1.0, 1.0] {
            let plain = build(width + delta, "");
            let colored = build(width + delta, "p::first-letter { color:red }");
            let (mut expected, mut actual) = (Vec::new(), Vec::new());
            runs(&plain.root, &mut expected);
            runs(&colored.root, &mut actual);
            assert_eq!(actual, expected, "{word} at {width} + {delta}");
            let mut plain = donnatella_render::render_to_surface(240, 160, &plain).unwrap();
            let mut colored = donnatella_render::render_to_surface(240, 160, &colored).unwrap();
            let plain = plain.data().unwrap();
            let colored = colored.data().unwrap();
            let is_ink = |pixel: &[u8]| pixel[..3].iter().any(|&channel| channel < 255);
            assert!(colored.chunks_exact(4).any(|pixel| pixel[2] > pixel[1]));
            assert!(plain.chunks_exact(4).zip(colored.chunks_exact(4))
                .all(|(plain, colored)| is_ink(plain) == is_ink(colored)));
        }
    }
}

#[test]
fn transparent_first_letter_does_not_paint() {
    let css = "p { font: 64px monospace; } p::first-letter, span { color: transparent; }";
    let metrics = PangoMetrics::new();
    let render = |html| {
        let doc = donnatella_html::parse(html);
        let tree = donnatella_layout::build_and_layout(&doc, css, 300.0, &metrics);
        donnatella_render::render_to_surface(300, 240, &tree).unwrap()
    };
    let mut colored = render("<!doctype html><p>XX</p>");
    let mut reference = render("<!doctype html><p><span>X</span>X</p>");
    assert!(colored.data().unwrap().as_ref() == reference.data().unwrap().as_ref());
}

#[test]
fn simple_vertical_table_text_rotates_glyph_ink() {
    let doc = donnatella_html::parse("<!doctype html><table><tr><td>LLLL</td></tr></table>");
    let mut extents = Vec::new();
    let mut horizontal_ink_bias = Vec::new();
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        let css = format!("body {{margin:0}}
            table {{writing-mode:{mode};border-spacing:0}}
            td {{padding:0;font:24px monospace;line-height:28px;color:red}}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 150.0, &PangoMetrics::new());
        let mut surface = donnatella_render::render_to_surface(150, 150, &tree).unwrap();
        let stride = surface.stride() as usize;
        let pixels = surface.data().unwrap();
        let (mut left, mut right, mut top, mut bottom) = (150, 0, 150, 0);
        let (mut total_x, mut ink_pixels) = (0, 0);
        for y in 0..150 {
            for x in 0..150 {
                let pixel = &pixels[y * stride + x * 4..][..4];
                if pixel == [0, 0, 255, 255] {
                    left = left.min(x);
                    right = right.max(x);
                    top = top.min(y);
                    bottom = bottom.max(y);
                    total_x += x;
                    ink_pixels += 1;
                }
            }
        }
        assert!(right > left && bottom > top, "missing ink for {mode}");
        extents.push((right - left, bottom - top));
        horizontal_ink_bias.push(2.0 * total_x as f64 / ink_pixels as f64 - (left + right) as f64);
    }
    assert!(extents[0].0 > extents[0].1 * 2);
    for &(width, height) in &extents[1..] {
        assert!(width.abs_diff(extents[0].1) <= 2 && height.abs_diff(extents[0].0) <= 2);
    }
    assert!(horizontal_ink_bias[3] * horizontal_ink_bias[1] > 0.0);
    assert!(horizontal_ink_bias[4] * horizontal_ink_bias[1] < 0.0);
}

#[test]
fn vertical_inline_background_excludes_half_leading() {
    let doc = donnatella_html::parse("<!doctype html><table><tr><td><mark>XYZ</mark></td></tr></table>");
    for mode in ["vertical-rl", "sideways-lr"] {
        let css = format!("body {{margin:0}} table {{writing-mode:{mode};border-spacing:0}}
            td {{padding:0;font:24px monospace;line-height:60px}}
            mark {{background-color:red;color:white}}");
        let metrics = PangoMetrics::new();
        let tree = donnatella_layout::build_and_layout(&doc, &css, 100.0, &metrics);
        fn find_run(node: &BoxNode) -> Option<&BoxNode> {
            if node.vertical_text { Some(node) } else { node.children.iter().find_map(find_run) }
        }
        let run = find_run(&tree.root).unwrap();
        let expected = metrics.natural_line_height(&run.props.font);
        let mut surface = donnatella_render::render_to_surface(100, 100, &tree).unwrap();
        let stride = surface.stride() as usize;
        let pixels = surface.data().unwrap();
        let (mut left, mut right) = (100, 0);
        for y in 0..100 {
            for x in 0..100 {
                let pixel = &pixels[y * stride + x * 4..][..4];
                if pixel == [0, 0, 255, 255] {
                    left = left.min(x);
                    right = right.max(x);
                }
            }
        }
        assert_eq!(run.width, 60.0);
        assert!(left > 0 && right < 60 && left < right, "{mode}: {left}..{right}");
        assert!(((right + 1 - left) as f64 - expected).abs() <= 2.0);
    }
}

#[test]
fn outline_offsets_follow_rounded_border_corners() {
    let doc = donnatella_html::parse("<!doctype html><div></div>");
    let purple = [128, 0, 128, 255];
    let white = [255; 4];
    for (radius, offset, corner, top) in [
        (100, -2, (21, 21, white), (70, 21)),
        (100, 0, (19, 19, white), (70, 19)),
        (100, 3, (16, 16, white), (70, 16)),
        (0, -2, (21, 21, purple), (70, 21)),
    ] {
        let css = format!("body {{ margin: 20px }} div {{
            width: 100px; height: 40px; background: yellow; border-radius: {radius}px;
            outline: 2px solid purple; outline-offset: {offset}px;
        }}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 150.0, &PangoMetrics::new());
        let mut surface = donnatella_render::render_to_surface(150, 100, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let pixel = |x: usize, y: usize| {
            let start = y * stride + x * 4;
            &data[start..start + 4]
        };
        assert_eq!(pixel(corner.0, corner.1), corner.2, "radius {radius}, offset {offset}");
        assert_eq!(pixel(top.0, top.1), purple, "radius {radius}, offset {offset}");
    }
}

#[test]
fn range_datalist_ticks_filter_values_follow_the_track_and_respect_clipping() {
    fn range_box(node: &BoxNode) -> Option<&BoxNode> {
        if node.range_track().is_some() {
            return Some(node);
        }
        node.children.iter().find_map(range_box)
    }

    fn paint(doc: &donnatella_dom::Document, css: &str) -> ([f64; 2], Vec<f64>, Vec<u8>) {
        let tree = donnatella_layout::build_and_layout(doc, css, 180.0, &PangoMetrics::new());
        let control = range_box(&tree.root).unwrap();
        let location = control.range_track().unwrap().point(0.25);
        let fractions = control.range_tick_fractions().to_vec();
        let mut surface = donnatella_render::render_to_surface(180, 180, &tree).unwrap();
        let pixels = surface.data().unwrap().to_vec();
        (location, fractions, pixels)
    }

    let markup = "<!doctype html><div id=clip>
        <input id=range type=range min=0 max=100 step=5 value=0 list=values>
        </div><datalist id=values><option value=25><option value=75>
        <option>25</option><option value=50 disabled><option value=33>
        <option value=-5><option value=105><option value='n/a'></datalist>";
    let mut doc = donnatella_html::parse(markup);
    let range = doc.get_element_by_id("range").unwrap();
    for (mode, direction, offset) in [
        ("horizontal-tb", "ltr", [0.0, 4.0]),
        ("horizontal-tb", "rtl", [0.0, 4.0]),
        ("vertical-rl", "ltr", [4.0, 0.0]),
        ("vertical-lr", "rtl", [4.0, 0.0]),
    ] {
        let (width, height) = if mode == "horizontal-tb" { (128, 16) } else { (16, 128) };
        let css = format!("body {{ margin: 0 }} input {{ width:{width}px; height:{height}px;
                          writing-mode:{mode}; direction:{direction} }}");
        let (point, fractions, with_ticks) = paint(&doc, &css);
        assert_eq!(fractions, [0.25, 0.75]);
        doc.remove_attribute(range, "list");
        let (_, fractions, without_ticks) = paint(&doc, &css);
        assert!(fractions.is_empty());
        let x = (point[0] + offset[0]).floor() as usize;
        let y = (point[1] + offset[1]).floor() as usize;
        let index = (y * 180 + x) * 4;
        assert_ne!(&with_ticks[index..index + 4], &without_ticks[index..index + 4], "{mode} {direction}");
        doc.set_attribute(range, "list", "values");
    }

    let css = "body { margin: 0 } #clip { width: 56px; overflow: hidden }
               input { width: 128px; height: 16px }";
    let (_, _, with_ticks) = paint(&doc, css);
    let list = doc.get_element_by_id("values").unwrap();
    let first = doc.datalist_options(list)[0];
    doc.set_attribute(first, "value", "80");
    let duplicates = doc.datalist_options(list)[2];
    doc.detach(duplicates);
    let (_, fractions, clipped_ticks) = paint(&doc, css);
    assert_eq!(fractions, [0.75, 0.8]);
    doc.remove_attribute(range, "list");
    let (_, _, without_ticks) = paint(&doc, css);
    assert!(with_ticks != without_ticks, "the visible tick affects the rendering");
    assert!(clipped_ticks == without_ticks, "ticks beyond the ancestor clip do not paint");
}

#[test]
fn gauges_follow_the_inline_axis_and_keep_their_native_dimensions() {
    let cases = [
        ("horizontal-tb", "ltr", false, false),
        ("horizontal-tb", "rtl", false, true),
        ("vertical-rl", "ltr", true, false),
        ("vertical-lr", "rtl", true, true),
        ("sideways-rl", "rtl", true, true),
        ("sideways-lr", "ltr", true, true),
        ("sideways-lr", "rtl", true, false),
    ];
    let markup = "<!doctype html><div><meter value=.25></meter></div>
        <div><progress value=.25></progress></div>";
    fn collect_gauges<'a>(node: &'a BoxNode, gauges: &mut Vec<&'a BoxNode>) {
        if node.gauge.is_some() {
            gauges.push(node);
        }
        for child in &node.children {
            collect_gauges(child, gauges);
        }
    }
    for (writing_mode, direction, vertical, reverse) in cases {
        let css = format!(
            "meter, progress {{ writing-mode:{writing_mode}; direction:{direction}; font-size:16px }}"
        );
        let (tree, image) = render("gauge-inline-axis", markup, &css, 320.0);
        let colors = [(40, 128, 65), (26, 115, 232)];
        let mut gauges = Vec::new();
        collect_gauges(&tree.root, &mut gauges);
        assert_eq!(gauges.len(), 2, "{writing_mode} {direction}");
        for ((node, length), (r, g, b)) in gauges.into_iter().zip([80.0, 160.0]).zip(colors) {
            let expected = if vertical { (16.0, length) } else { (length, 16.0) };
            assert_eq!((node.width, node.height), expected, "{writing_mode} {direction}");
            let sample = |fraction: f64| {
                let position = if reverse { 1.0 - fraction } else { fraction };
                let (x, y) = if vertical {
                    (node.x + node.width * 0.5, node.y + node.height * position)
                } else {
                    (node.x + node.width * position, node.y + node.height * 0.5)
                };
                has_color_in_rect(&image, r, g, b, [x, y, 1.0, 1.0])
            };
            assert!(sample(0.125), "{writing_mode} {direction} fill");
            assert!(!sample(0.875), "{writing_mode} {direction} track");
        }
        std::fs::remove_file(image).unwrap();
    }
}

#[test]
fn css_images_use_the_document_base_without_adopting_a_remote_file_base() {
    let mut doc = donnatella_html::parse("<base id='base' href='assets/'><div id='img'></div>");
    doc.url = Some("https://example.test/docs/page.html".into());
    let requested = std::cell::RefCell::new(Vec::new());
    let loader = |url: &str| {
        requested.borrow_mut().push(url.to_owned());
        None
    };
    let css = "#img { background-image: url(relative.svg) }";
    donnatella_render::collect_background_images(&doc, css, 800.0, &loader);
    let base = doc.get_element_by_id("base").unwrap();
    doc.set_attribute(base, "href", "file:///unused/");
    donnatella_render::collect_background_images(&doc, css, 800.0, &loader);
    assert_eq!(
        *requested.borrow(),
        [
            "https://example.test/docs/assets/relative.svg",
            "https://example.test/docs/relative.svg",
        ]
    );
}

fn render(name: &str, html: &str, css: &str, width: f64) -> (donnatella_layout::BoxTree, String) {
    let doc = donnatella_html::parse(html);
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, css, width, &metrics);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "donnatella-render-{}-{}-{}.png",
        name,
        std::process::id(),
        nanos
    ));
    let height = (tree.root.height.ceil() as i32).max(8);
    render_to_png(&path, width as i32, height, &tree).unwrap();
    (tree, path.to_string_lossy().to_string())
}

fn load(path: &str) -> cairo::ImageSurface {
    let mut f = std::fs::File::open(path).unwrap();
    cairo::ImageSurface::create_from_png(&mut f).unwrap()
}

fn count_non_white(path: &str) -> usize {
    let mut surface = load(path);
    let data = surface.data().unwrap();
    let mut n = 0;
    for px in data.chunks_exact(4) {
        // ARgb32 premultiplied: b,g,r,a
        if !(px[0] > 240 && px[1] > 240 && px[2] > 240) {
            n += 1;
        }
    }
    n
}

fn has_color(path: &str, r: u8, g: u8, b: u8) -> bool {
    let mut surface = load(path);
    let data = surface.data().unwrap();
    data.chunks_exact(4).any(|px| {
        let (pr, pg, pb) = (px[2], px[1], px[0]);
        pr.abs_diff(r) < 30 && pg.abs_diff(g) < 30 && pb.abs_diff(b) < 30
    })
}

fn has_color_in_rect(path: &str, r: u8, g: u8, b: u8, rect: [f64; 4]) -> bool {
    let mut surface = load(path);
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = (rect[0] + rect[2]).ceil().min(f64::from(surface.width())) as usize;
    let y1 = (rect[1] + rect[3]).ceil().min(f64::from(surface.height())) as usize;
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    (y0..y1).any(|y| (x0..x1).any(|x| {
        let px = &data[y * stride + x * 4..y * stride + x * 4 + 4];
        px[2].abs_diff(r) < 30 && px[1].abs_diff(g) < 30 && px[0].abs_diff(b) < 30
    }))
}

fn text_run<'a>(node: &'a BoxNode, text: &str) -> Option<&'a BoxNode> {
    if node.kind == donnatella_layout::BoxKind::TextRun && node.text == text {
        return Some(node);
    }
    node.children.iter().find_map(|child| text_run(child, text))
}

#[test]
fn renders_text_to_png() {
    let (tree, path) = render(
        "text",
        "<body><p>hello donnatella</p></body>",
        "",
        400.0,
    );
    assert!(tree.root.height > 10.0);
    let non_white = count_non_white(&path);
    assert!(non_white > 50, "expected painted text pixels, got {}", non_white);
}

#[test]
fn renders_background_color() {
    let (_tree, path) = render(
        "bg",
        "<body><div>box</div></body>",
        "div { background-color: #ff0000; width: 100px; height: 40px }",
        400.0,
    );
    assert!(has_color(&path, 255, 0, 0), "no red pixels found");
}

#[test]
fn solid_background_clips_to_the_cascaded_geometry_box() {
    let white = 0xffffff;
    let green = 0x00ff00;
    for (declarations, expected) in [
        ("background:lime", [green, green, green]),
        ("background:lime; background-clip:padding-box", [white, green, green]),
        ("background:lime content-box", [white, white, green]),
        ("background:lime border-box content-box", [white, white, green]),
        ("background-clip:content-box; background:lime", [green, green, green]),
        ("background-clip:content-box !important; background:lime padding-box", [white, white, green]),
        ("--paint:lime content-box; background:var(--paint); background-clip:invalid", [white, white, green]),
    ] {
        let doc = donnatella_html::parse("<!doctype html><div></div>");
        let css = format!("body {{ margin:0 }} div {{ width:20px; height:20px;
            border:4px solid transparent; padding:5px; {declarations} }}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 80.0, &donnatella_layout::MockMetrics);
        let mut surface = donnatella_render::render_to_surface(80, 40, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let actual = [1, 6, 12].map(|x| {
            let start = 12 * stride + x * 4;
            u32::from_ne_bytes(data[start..start + 4].try_into().unwrap()) & 0x00ff_ffff
        });
        assert_eq!(actual, expected, "{declarations}");
    }
}

#[test]
fn box_shadows_paint_in_order_and_respect_the_box_edges() {
    let doc = donnatella_html::parse("<!doctype html><div id=pill></div><div id=inset></div><div id=blur></div>");
    let css = "body { margin:0 } div { position:absolute }
        #pill { left:15px; top:15px; width:30px; height:16px; border-radius:8px;
                color:red; overflow:hidden; --shadows:0 0 0 3px, 2px 2px 0 5px blue;
                box-shadow:var(--shadows); box-shadow:none, 0 0 0 6px yellow }
        #inset { left:62px; top:15px; width:28px; height:16px; border:2px solid black;
                 background:white; box-shadow:inset 3px 0 red }
        #blur { left:20px; top:45px; width:20px; height:12px; box-shadow:0 0 8px blue }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 100.0, &donnatella_layout::MockMetrics);
    let mut surface = donnatella_render::render_to_surface(100, 72, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let pixel = |x: usize, y: usize| {
        let start = y * stride + x * 4;
        u32::from_ne_bytes(data[start..start + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(pixel(13, 23), 0xff0000, "first shadow is on top and escapes own overflow clip");
    assert_eq!(pixel(49, 23), 0x0000ff, "second shadow extends farther right");
    assert_eq!(pixel(12, 12), 0xffffff, "the shadows round the outside corner");
    assert_eq!(pixel(25, 23), 0xffffff, "the transparent border box knocks the shadow out");
    assert_eq!(pixel(63, 23), 0x000000, "inset shadow stays inside the border");
    assert_eq!(pixel(65, 23), 0xff0000);
    assert_eq!(pixel(72, 23), 0xffffff);
    assert_ne!(pixel(17, 50), 0xffffff, "blur extends beyond the unblurred box");
    assert_ne!(pixel(17, 50), 0x0000ff, "the blur edge is translucent");
    assert_eq!(pixel(8, 50), 0xffffff);
    assert_eq!(pixel(23, 50), 0xffffff, "blur cannot leak into the transparent box");
}

#[test]
fn mark_uses_its_default_yellow_text_highlight() {
    let (tree, path) = render(
        "mark-highlight",
        "<body><mark>important <em style='background-color: transparent'>nested</em> text</mark></body>",
        "body { color: red }",
        400.0,
    );
    assert!(has_color(&path, 255, 255, 0), "no yellow mark highlight pixels found");
    assert!(has_color(&path, 0, 0, 0), "mark did not use its default black text color");
    let nested = text_run(&tree.root, "nested").unwrap();
    assert!(has_color_in_rect(&path, 255, 255, 0, [nested.x, nested.y, nested.width, nested.height]),
        "transparent nested inline background hid the mark highlight");
    assert!(has_color_in_rect(&path, 0, 0, 0, [nested.x, nested.y, nested.width, nested.height]),
        "mark's default text color did not reach the nested run");
}

#[test]
fn renders_named_color_text() {
    let (_tree, path) = render(
        "blue",
        "<body><p>blue text</p></body>",
        "p { color: blue }",
        400.0,
    );
    assert!(has_color(&path, 0, 0, 255), "no blue pixels found");
}

#[test]
fn pango_metrics_measure_text() {
    let m = PangoMetrics::new();
    let font = donnatella_css::FontSpec {
        size_px: 20.0,
        ..Default::default()
    };
    let w1 = m.text_width("a", &font);
    let w3 = m.text_width("aaa", &font);
    assert!(w3 > w1, "wider text should measure wider: {} vs {}", w3, w1);
    let lh = m.natural_line_height(&font);
    assert!(lh >= 20.0, "line height {} should be >= font size", lh);
}

// ---- image decoding / painting ----------------------------------------------

/// Encode a solid-color 4x3 image in the given format to bytes.
fn make_image_bytes(format: &str) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(4, 3, |_x, y| {
        if format == "png" || format == "gif" {
            image::Rgba([255, 0, 0, 255]) // red
        } else if y == 0 {
            image::Rgba([0, 200, 0, 255]) // green top row
        } else {
            image::Rgba([0, 0, 255, 255]) // blue rest
        }
    });
    let mut out = Vec::new();
    match format {
        "png" => image::write_buffer_with_format(&mut std::io::Cursor::new(&mut out), img.as_raw(), 4, 3, image::ColorType::Rgba8, image::ImageFormat::Png).unwrap(),
        "jpg" | "jpeg" => {
            use image::ImageEncoder;
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            image::codecs::jpeg::JpegEncoder::new(&mut out)
                .write_image(rgb.as_raw(), 4, 3, image::ExtendedColorType::Rgb8)
                .unwrap();
        }
        "gif" => {
            use image::ImageEncoder;
            image::codecs::gif::GifEncoder::new(&mut out)
                .write_image(img.as_raw(), 4, 3, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        _ => unreachable!(),
    }
    out
}

#[test]
fn decode_png_jpeg_gif() {
    for f in ["png", "jpg", "gif"] {
        let bytes = make_image_bytes(f);
        let img = donnatella_render::decode_image(&bytes).unwrap_or_else(|| panic!("decode {}", f));
        assert_eq!((img.width, img.height), (4, 3), "{}", f);
        assert_eq!(img.rgba.len(), 4 * 3 * 4);
    }
}

#[test]
fn decode_color_table_less_gif_falls_back_to_transparent() {
    // Apple's lazy-load placeholder (data:image/gif;base64,R0lGODlhAQABAHAA…):
    // a 1x1 GIF89a with no global or local color table, which the `image`
    // crate rejects. We fall back to a transparent bitmap of the logical
    // screen size instead of dropping the image.
    let bytes: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x70, 0x00, 0x00, 0x21, 0xf9,
        0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
        0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
    ];
    let img = donnatella_render::decode_image(bytes).expect("lenient gif decode");
    assert_eq!((img.width, img.height), (1, 1));
    assert_eq!(img.rgba.len(), 4);
    assert!(img.rgba.iter().all(|&b| b == 0), "placeholder must be transparent");
}

#[test]
fn decode_svg_rasterizes_shapes() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="0" y="0" width="10" height="10" fill="#00ff00"/></svg>"##;
    let img = donnatella_render::decode_image(svg.as_bytes()).unwrap();
    assert_eq!((img.width, img.height), (10, 10));
    // center pixel should be green
    let i = (5 * 10 + 5) * 4;
    assert!(img.rgba[i] < 30 && img.rgba[i + 1] > 200 && img.rgba[i + 2] < 30, "pixel = {:?}", &img.rgba[i..i + 4]);

    // viewBox scaling + circle
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 10 10"><circle cx="5" cy="5" r="5" fill="red"/></svg>"##;
    let img = donnatella_render::decode_image(svg.as_bytes()).unwrap();
    assert_eq!((img.width, img.height), (20, 20));
    let i = (10 * 20 + 10) * 4;
    assert!(img.rgba[i] > 200 && img.rgba[i + 1] < 60, "center = {:?}", &img.rgba[i..i + 4]);
    // corner stays transparent
    let c = 0 * 4;
    assert_eq!(img.rgba[c + 3], 0);
}

#[test]
fn collect_images_src_href_and_data() {
    let png = make_image_bytes("png");
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="6"><rect width="6" height="6" fill="blue"/></svg>"##;
    let b64 = donnatella_net::client::base64_encode(svg.as_bytes());
    let data_uri = format!("data:image/svg+xml;base64,{}", b64);

    let html = format!(
        "<body><img src=\"/a.png\"><img src=\"{}\"><image href=\"/b.svg\"/></body>",
        data_uri
    );
    let mut doc = donnatella_html::parse(&html);
    doc.url = Some("https://example.test/page".to_string());
    let images = donnatella_render::collect_images(&doc, &|u: &str| {
        match u {
            "https://example.test/a.png" => Some(png.clone()),
            u if u.starts_with("data:image/svg+xml;base64,") => donnatella_net::fetch(u).ok().map(|r| r.body),
            "https://example.test/b.svg" => Some(svg.as_bytes().to_vec()),
            _ => None,
        }
    });
    assert_eq!(images.len(), 3, "expected 3 images, got {}", images.len());
    let els = doc.get_elements_by_tag_name("img");
    let img0 = &images[&els[0]];
    assert_eq!((img0.width, img0.height), (4, 3));
    let img1 = &images[&els[1]];
    assert_eq!((img1.width, img1.height), (6, 6));
    let svg_img = &images[&els[2]]; // <image> is aliased to <img> by the HTML parser
    assert_eq!((svg_img.width, svg_img.height), (6, 6));
}

#[test]
fn renders_img_pixels() {
    let png = make_image_bytes("png"); // 4x3 red
    let html = "<body><img src=\"/red.png\" width=\"40\" height=\"30\"></body>";
    let mut doc = donnatella_html::parse(html);
    doc.url = Some("https://example.test/".to_string());
    let images = donnatella_render::collect_images(&doc, &|u: &str| {
        if u == "https://example.test/red.png" { Some(png.clone()) } else { None }
    });
    assert_eq!(images.len(), 1);
    let natural: std::collections::HashMap<donnatella_dom::NodeId, (u32, u32)> =
        images.iter().map(|(k, v)| (*k, (v.width, v.height))).collect();
    let metrics = PangoMetrics::new();
    let tree = donnatella_render::layout_with_pango_and_images(&doc, "", 200.0, &metrics, &natural);
    let height = (tree.root.height.ceil() as i32).max(8);
    let path = std::env::temp_dir().join(format!("donnatella-img-{}.png", std::process::id()));
    donnatella_render::render_to_png_with(&path, 200, height, &tree, &images).unwrap();
    assert!(has_color(&path.to_string_lossy(), 255, 0, 0), "no red image pixels");
}

#[test]
fn renders_alt_text_when_image_missing() {
    let html = "<body><img src=\"/nope.png\" alt=\"REDALT\"></body>";
    let mut doc = donnatella_html::parse(html);
    doc.url = Some("https://example.test/".to_string());
    let images = donnatella_render::collect_images(&doc, &|_| None);
    assert!(images.is_empty());
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "", 200.0, &metrics);
    let height = (tree.root.height.ceil() as i32).max(8);
    let path = std::env::temp_dir().join(format!("donnatella-alt-{}.png", std::process::id()));
    donnatella_render::render_to_png(&path, 200, height, &tree).unwrap();
    // alt text painted -> non-white pixels present
    assert!(count_non_white(&path.to_string_lossy()) > 5);
}

#[test]
fn content_width_detects_horizontal_overflow() {
    // a 2000px-wide fixed div in a 400px viewport: layout stays at 400px
    // (viewport), but content_width reports the overflowing right edge
    let doc = donnatella_html::parse("<body><div style=\"width:2000px;height:50px;background:red\">x</div></body>");
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &metrics);
    assert_eq!(tree.root.width, 400.0, "layout width is the viewport");
    let cw = donnatella_render::content_width(&tree);
    assert!(cw >= 2000.0, "content_width must include the overflow, got {}", cw);
    let ch = donnatella_render::content_height(&tree);
    assert!(ch.is_finite() && ch >= 50.0);
}

#[test]
fn list_marker_images_use_distinct_resources_and_fall_back() {
    use donnatella_layout::{BoxKind, BoxNode};
    use donnatella_render::{Image, ImageResources};
    use std::{cell::Cell, collections::HashMap};

    fn find<'a>(node: &'a BoxNode, predicate: &dyn Fn(&BoxNode) -> bool) -> Option<&'a BoxNode> {
        if predicate(node) {
            Some(node)
        } else {
            node.children.iter().find_map(|child| find(child, predicate))
        }
    }

    let mut doc = donnatella_html::parse(
        "<ul><li class=inside>inside</li><li class=outside>outside</li>\
        <li class=broken>broken</li><li class=override>override</li></ul>",
    );
    doc.url = Some("https://example.test/pages/lists.html".into());
    let css = r#"
        ul { margin: 0; list-style-type: none }
        @media (height: 100px) { ul { list-style-image: url(stamp.svg) } }
        .inside, .broken, .override { list-style-position: inside }
        .outside { background-image: url(background.png); background-repeat: no-repeat }
        .broken { list-style-image: url(missing.png); list-style-type: "fallback " }
        .override::marker { content: "literal " }
    "#;
    let items = doc.get_elements_by_tag_name("li");
    let element_images = HashMap::from([(items[1], Image::from_rgba(1, 1, vec![255, 0, 0, 255]))]);
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="7"><rect width="12" height="7" fill="blue"/></svg>"#;
    let good_loads = Cell::new(0);
    let bad_loads = Cell::new(0);
    let metrics = PangoMetrics::new();
    let (tree, markers) = donnatella_render::layout_with_pango_and_marker_images_vh(
        &doc, css, 240.0, Some(100.0), &metrics, &element_images,
        &|url| match url {
            "https://example.test/pages/stamp.svg" => {
                good_loads.set(good_loads.get() + 1);
                Some(svg.to_vec())
            }
            "https://example.test/pages/missing.png" => {
                bad_loads.set(bad_loads.get() + 1);
                Some(b"not an image".to_vec())
            }
            _ => panic!("unexpected image URL {url}"),
        },
    );
    assert_eq!(good_loads.get(), 1);
    assert_eq!(bad_loads.get(), 1);
    let inside_marker = find(&tree.root, &|b| b.kind == BoxKind::Marker && b.element == Some(items[0])).unwrap();
    let inside_text = find(&tree.root, &|b| b.kind == BoxKind::TextRun && b.text == "inside").unwrap();
    let outside_item = find(&tree.root, &|b| b.element == Some(items[1])).unwrap();
    let outside_marker = outside_item.outside_marker.as_ref().unwrap();
    assert_eq!((inside_marker.width, inside_marker.height), (12.0, 7.0));
    assert_eq!((outside_marker.width, outside_marker.height), (12.0, 7.0));
    assert_eq!(inside_marker.y, inside_text.y);
    assert!(inside_text.x > inside_marker.x + inside_marker.width);
    assert!(outside_marker.x + outside_marker.width <= outside_item.x);
    for text in ["fallback ", "literal "] {
        assert!(find(&tree.root, &|b| b.kind == BoxKind::Marker && b.text == text).is_some());
    }

    let resources = ImageResources { elements: &element_images, markers: &markers, posters: &std::collections::HashMap::new(), text_ink: None, progress_position: None };
    let mut surface = donnatella_render::render_to_surface_with_resources(
        240, 100, &tree, resources, &metrics,
    ).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let pixel = |x: f64, y: f64| {
        let index = y.round() as usize * stride + x.round() as usize * 4;
        &data[index..index + 4]
    };
    assert_eq!(pixel(inside_marker.x + 5.0, inside_marker.y + 3.0), [255, 0, 0, 255]);
    assert_eq!(pixel(outside_marker.x + 5.0, outside_marker.y + 3.0), [255, 0, 0, 255]);
    assert_eq!(pixel(outside_item.x, outside_item.y), [0, 0, 255, 255]);
}

#[test]
fn size_less_gradient_and_svg_markers_use_marker_font_size() {
    use donnatella_render::ImageResources;
    use std::collections::HashMap;

    let doc = donnatella_html::parse("<ul><li class=gradient>gradient</li><li class=svg>svg</li><li class=ratio>ratio</li></ul>");
    let css = r#"
        li { font-size: 20px; list-style-type: none }
        .gradient { list-style-image: radial-gradient(blue, blue) }
        .svg { list-style-image: url(background.svg) }
        .ratio { list-style-image: url(ratio.svg) }
        .gradient::marker, .svg::marker { font-size: 1.5em }
    "#;
    let metrics = PangoMetrics::new();
    let elements = HashMap::new();
    let (tree, markers) = donnatella_render::layout_with_pango_and_marker_images_vh(
        &doc, css, 240.0, None, &metrics, &elements, &|url| {
            let source = match url {
                "background.svg" => r#"<svg xmlns="http://www.w3.org/2000/svg" style="background: blue"/>"#,
                "ratio.svg" => r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20" style="background: blue"/>"#,
                _ => return None,
            };
            Some(source.as_bytes().to_vec())
        },
    );
    fn collect_markers<'a>(node: &'a donnatella_layout::BoxNode, markers: &mut Vec<&'a donnatella_layout::BoxNode>) {
        if let Some(marker) = &node.outside_marker {
            markers.push(marker);
        }
        for child in &node.children {
            collect_markers(child, markers);
        }
    }
    let mut boxes = Vec::new();
    collect_markers(&tree.root, &mut boxes);
    assert_eq!(boxes.iter().map(|b| (b.width, b.height)).collect::<Vec<_>>(),
               [(30.0, 30.0), (30.0, 30.0), (20.0, 10.0)]);
    let resources = ImageResources { elements: &elements, markers: &markers, posters: &std::collections::HashMap::new(), text_ink: None, progress_position: None };
    let mut surface = donnatella_render::render_to_surface_with_resources(
        240, 160, &tree, resources, &metrics,
    ).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    for marker in boxes {
        let x = (marker.x + marker.width / 2.0) as usize;
        let y = (marker.y + marker.height / 2.0) as usize;
        let offset = y * stride + x * 4;
        assert_eq!(&data[offset..offset + 4], [255, 0, 0, 255]);
    }
}

fn control_pixels(html: &str) -> Vec<u8> {
    let doc = donnatella_html::parse(html);
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "", 340.0, &metrics);
    let height = donnatella_render::content_height(&tree).ceil() as i32;
    let mut surface = donnatella_render::render_to_surface(340, height, &tree).unwrap();
    let pixels = surface.data().unwrap().to_vec();
    pixels
}

#[test]
fn passwords_mask_pixels_without_changing_the_dom_value() {
    let first = control_pixels(r#"<input type="password" value="aaaaaa">"#);
    let second = control_pixels(r#"<input type="PASSWORD" value="ZZZZZZ">"#);
    let empty = control_pixels(r#"<input type="password" value="">"#);
    assert_eq!(first, second);
    assert_ne!(first, empty, "the password is visible as masking glyphs");

    let text_first = control_pixels(r#"<input type="text" value="aaaaaa">"#);
    let text_second = control_pixels(r#"<input type="text" value="ZZZZZZ">"#);
    assert_ne!(text_first, text_second);
    assert_ne!(first, text_first);

    let doc = donnatella_html::parse(r#"<input type="password" value="a😊c">"#);
    let input = doc.get_elements_by_tag_name("input")[0];
    let tree = donnatella_layout::build_and_layout(&doc, "", 340.0, &PangoMetrics::new());
    let control = find_control(&tree.root, input).unwrap();
    assert_eq!(control.control_label.as_deref(), Some("•••"));
    assert_eq!(doc.get_attribute(input, "value"), Some("a😊c"));
}

fn find_control(
    node: &donnatella_layout::BoxNode,
    element: donnatella_dom::NodeId,
) -> Option<&donnatella_layout::BoxNode> {
    if node.control_label.is_some() && node.element == Some(element) {
        Some(node)
    } else {
        node.children.iter().find_map(|child| find_control(child, element))
    }
}

#[test]
fn toggles_paint_checked_radio_and_disabled_states() {
    let unchecked = control_pixels(r#"<input type="checkbox" value="private">"#);
    let other_value = control_pixels(r#"<input type="checkbox" value="other">"#);
    let checked = control_pixels(r#"<input type="checkbox" checked>"#);
    let disabled = control_pixels(r#"<input type="checkbox" checked disabled>"#);
    let radio = control_pixels(r#"<input type="radio" checked>"#);
    let empty_radio = control_pixels(r#"<input type="radio">"#);
    assert_eq!(unchecked, other_value);
    assert_ne!(unchecked, checked);
    assert_ne!(checked, disabled);
    assert_ne!(checked, radio);
    assert_ne!(radio, empty_radio);
}

#[test]
fn selects_and_textareas_paint_current_values() {
    let doc = donnatella_html::parse(
        r#"<select><option disabled>Disabled</option><optgroup disabled><option>Group disabled</option></optgroup><option label="Choice">Underlying value</option></select>
           <select><option selected>Earlier</option><option selected>Final</option></select>
           <select multiple><option selected>One</option><option>Ignored</option><option selected>Two</option></select>
           <select multiple><option>Not selected</option></select>
           <textarea rows=3 cols=10>  one
two</textarea>"#,
    );
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "", 340.0, &metrics);
    let selects = doc.get_elements_by_tag_name("select");
    for (select, expected) in selects.into_iter().zip(["Choice", "Final", "One\nTwo", ""]) {
        assert_eq!(find_control(&tree.root, select).unwrap().control_label.as_deref(), Some(expected));
    }
    let textarea = doc.get_elements_by_tag_name("textarea")[0];
    let control = find_control(&tree.root, textarea).unwrap();
    assert_eq!(control.control_label.as_deref(), Some("  one\ntwo"));
    assert!(control.height >= 3.0 * metrics.natural_line_height(&control.props.font));

    let multiple = control_pixels("<textarea>One\nTwo</textarea>");
    let one_line = control_pixels("<textarea>One Two</textarea>");
    assert_ne!(multiple, one_line);
    assert_eq!(
        control_pixels("<select><option selected>Current</option><option>Ignored</option></select>"),
        control_pixels("<select><option selected>Current</option><option>Different</option></select>"),
    );
}

#[test]
fn paragraph_break_rule_and_headings_render_in_all_three_modes() {
    use donnatella_html::{parse_with_mode, ParserMode};
    use donnatella_layout::{BorderStyle, BoxKind, BoxNode};

    fn find(node: &BoxNode, id: donnatella_dom::NodeId) -> Option<&BoxNode> {
        if node.element == Some(id) {
            Some(node)
        } else {
            node.children.iter().find_map(|child| find(child, id))
        }
    }

    let flow = "<p>First<br>Second</p><hr><h1>First level</h1><h2>Second level</h2>\
                <h3>Third level</h3><h4>Fourth level</h4><h5>Fifth level</h5><h6>Sixth level</h6><p>Last</p>";
    let body = format!("<head><title>Flow</title></head><body>{flow}</body>");
    let html4 = format!(
        r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd"><html>{body}</html>"#,
    );
    let html5 = format!("<!DOCTYPE html><html>{body}</html>");
    let xhtml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="http://www.w3.org/1999/xhtml">{}</html>"#,
        body.replace("<br>", "<br/>").replace("<hr>", "<hr/>"),
    );
    let documents = [
        ("HTML4", parse_with_mode(&html4, ParserMode::Html4)),
        ("HTML5", parse_with_mode(&html5, ParserMode::Html5)),
        ("XHTML", donnatella_xml::parse(&xhtml).unwrap()),
    ];
    let metrics = PangoMetrics::new();
    let mut reference = None;
    for (mode, doc) in documents {
        let tree = donnatella_layout::build_and_layout(&doc, "", 440.0, &metrics);
        let paragraph = doc.get_elements_by_tag_name("p")[0];
        let line_break = doc.get_elements_by_tag_name("br")[0];
        let rule = doc.get_elements_by_tag_name("hr")[0];
        assert_eq!(doc.parent(line_break), Some(paragraph), "{mode}");
        assert_eq!(doc.parent(rule), doc.body(), "{mode}");

        let paragraph_box = find(&tree.root, paragraph).unwrap();
        let lines = &paragraph_box.children[0].children;
        assert_eq!(lines.len(), 2, "{mode}");
        assert_eq!(lines[0].kind, BoxKind::Line, "{mode}");
        assert_eq!(lines[0].children[0].text, "First", "{mode}");
        assert_eq!(lines[1].children[0].text, "Second", "{mode}");
        assert!(lines[1].y > lines[0].y, "{mode}");

        for (level, size) in [32.0, 24.0, 18.72, 16.0, 13.28, 10.72].into_iter().enumerate() {
            let name = format!("h{}", level + 1);
            let heading = doc.get_elements_by_tag_name(&name)[0];
            let heading_box = find(&tree.root, heading).unwrap();
            assert_eq!(heading_box.kind, BoxKind::Block, "{mode} {name}");
            assert!((heading_box.props.font.size_px - size).abs() < 0.01, "{mode} {name}");
            assert_eq!(heading_box.props.font.weight, 700, "{mode} {name}");
        }

        let rule_box = find(&tree.root, rule).unwrap();
        assert_eq!(rule_box.kind, BoxKind::Block, "{mode}");
        assert_eq!(rule_box.props.border_style, [BorderStyle::Inset; 4], "{mode}");
        assert_eq!(rule_box.height, 2.0, "{mode}");
        let mut surface = donnatella_render::render_to_surface(440, 640, &tree).unwrap();
        let stride = surface.stride() as usize;
        let pixels = surface.data().unwrap();
        let offset = (rule_box.y + 0.5) as usize * stride + 220 * 4;
        assert!(pixels[offset..offset + 3].iter().any(|&component| component < 240), "{mode}");
        if let Some(reference) = &reference {
            assert_eq!(&pixels[..], reference, "{mode}");
        } else {
            reference = Some(pixels.to_vec());
        }
    }
}

#[test]
fn fieldset_border_has_a_static_cutout_without_erasing_background() {
    let doc = donnatella_html::parse("<fieldset><legend></legend><div>Body</div></fieldset>");
    let tree = donnatella_layout::build_and_layout(
        &doc,
        "body { margin: 0; }
         fieldset { margin: 20px; padding: 0; width: 100px; height: 48px; border: 8px solid red; background: lime; }
         legend { width: 30px; height: 24px; padding: 0; position: relative; left: 35px; background: blue; }",
        180.0,
        &donnatella_layout::MockMetrics,
    );
    let mut surface = donnatella_render::render_to_surface(180, 112, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let rgb = |x: usize, y: usize| {
        let i = y * stride + x * 4;
        let pixel = u32::from_ne_bytes(data[i..i + 4].try_into().unwrap());
        pixel & 0x00ff_ffff
    };
    assert_eq!(rgb(24, 24), 0xffffff, "border starts at the legend midpoint");
    assert_eq!(rgb(24, 30), 0xff0000, "top and side outside the gap remain painted");
    assert_eq!(rgb(38, 30), 0x00ff00, "gap is at the static position and background shows through");
    assert_eq!(rgb(70, 30), 0x0000ff, "relatively positioned legend still paints in its visual position");
    assert_eq!(rgb(70, 82), 0xff0000, "bottom border is intact");
}

#[test]
fn positioned_fieldset_covers_an_earlier_positioned_sibling() {
    let doc = donnatella_html::parse(
        "<!doctype html><div id=behind></div><fieldset><legend></legend><div id=content></div></fieldset>",
    );
    let tree = donnatella_layout::build_and_layout(&doc,
        "body, fieldset { margin: 0; padding: 0; border: 0 }
         fieldset { position: relative }
         legend { width: 100px; height: 50px; background: lime; padding: 0 }
         div { position: absolute; top: 0; width: 100px; height: 50px; background: lime }
         #behind { height: 100px; background: red }",
        200.0, &donnatella_layout::MockMetrics,
    );
    let mut surface = donnatella_render::render_to_surface(200, 120, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    for y in [25, 75] {
        let offset = y * stride + 4;
        assert_eq!(u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap()), 0xff00ff00);
    }
    assert_eq!(donnatella_layout::hit_test_visible_overflow(&tree.root, 1.0, 75.0), doc.get_element_by_id("content"));
}

#[test]
fn paint_containment_clips_a_fixed_descendant_to_the_padding_edge() {
    let doc = donnatella_html::parse("<!doctype html><div id=container><span id=child></span></div>");
    let tree = donnatella_layout::build_and_layout(&doc,
        "body { margin:0 }
         div { contain:paint; margin:20px; border:4px solid lime; width:100px; height:70px }
         span { position:fixed; top:-10px; left:-10px; width:40px; height:40px; background:red }",
        200.0, &donnatella_layout::MockMetrics,
    );
    let mut surface = donnatella_render::render_to_surface(200, 120, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let pixel = |x: usize, y: usize| {
        let offset = y * stride + x * 4;
        u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap())
    };
    assert_eq!(pixel(19, 19), 0xffffffff);
    assert_eq!(pixel(21, 21), 0xff00ff00);
    assert_eq!(pixel(25, 25), 0xffff0000);
    assert_eq!(donnatella_layout::hit_test_visible_overflow(&tree.root, 21.0, 21.0), doc.get_element_by_id("container"));
    assert_eq!(donnatella_layout::hit_test_visible_overflow(&tree.root, 25.0, 25.0), doc.get_element_by_id("child"));
}

#[test]
fn rtl_legacy_character_offset_uses_shaped_run_metrics() {
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    fn text<'a>(node: &'a donnatella_layout::BoxNode, value: &str) -> Option<&'a donnatella_layout::BoxNode> {
        if node.kind == donnatella_layout::BoxKind::TextRun && node.text == value { return Some(node); }
        node.children.iter().find_map(|child| text(child, value))
    }
    let doc = donnatella_html::parse_with_mode("<table dir=rtl><col align=char char='.' charoff=30><tr><td id=c>12.3</td></tr></table>", donnatella_html::ParserMode::Html4);
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body {margin:0} table {width:160px;border-spacing:0} td {padding:0}", 300.0, &metrics);
    let cell = find(&tree.root, doc.get_element_by_id("c").unwrap()).unwrap();
    let run = text(cell, "12.3").unwrap();
    let wrapped = run.props.resolved_bidi_level.map(|level| {
        let control = if level % 2 == 0 { '\u{202d}' } else { '\u{202e}' };
        format!("{control}{}\u{202c}", run.text)
    });
    let layout = pango::Layout::new(metrics.context());
    layout.set_font_description(Some(&donnatella_render::font_description(&run.props.font)));
    layout.set_text(wrapped.as_deref().unwrap_or(&run.text));
    let marker = run.x + f64::from(layout.index_to_pos((if wrapped.is_some() { 3 } else { 0 } + run.text.find('.').unwrap()) as i32).x()) / f64::from(pango::SCALE);
    assert!((marker - (cell.x + cell.width - 30.0)).abs() < 0.1, "RTL offset is measured from the right edge");
}

#[test]
fn legacy_side_caption_keeps_table_grid_paint_in_its_wrapper() {
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    for side in ["left", "right"] {
        for collapse in ["separate", "collapse"] {
            let markup = format!("<table id=t><caption id=cap align={side}></caption><tr><td></td></tr></table>");
            let doc = donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4);
            let css = format!("body,table {{ margin:0 }} table {{ width:100px; border:4px solid red; border-spacing:0; border-collapse:{collapse}; background:lime }} caption {{ width:40px; height:30px; padding:0; background:blue }} td {{ height:30px; padding:0; background:lime }}");
            let tree = donnatella_layout::build_and_layout(&doc, &css, 200.0, &donnatella_layout::MockMetrics);
            let table = find(&tree.root, doc.get_element_by_id("t").unwrap()).unwrap();
            let cap = find(&tree.root, doc.get_element_by_id("cap").unwrap()).unwrap();
            let [gx, gy, gw, _] = table.table_grid_rect.unwrap();
            let (grid_x, grid_y) = (table.x + gx, table.y + gy);
            let mut surface = donnatella_render::render_to_surface(200, 100, &tree).unwrap();
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let rgb = |x: f64, y: f64| {
                let i = y as usize * stride + x as usize * 4;
                u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
            };
            assert_eq!(rgb(cap.x + cap.width / 2.0, cap.y + 10.0), 0x0000ff, "{side} {collapse}: caption");
            assert_eq!(rgb(grid_x + gw / 2.0, grid_y + 1.0), 0xff0000, "{side} {collapse}: grid border");
            assert_eq!(rgb(grid_x + gw / 2.0, grid_y + 10.0), 0x00ff00, "{side} {collapse}: grid background");
        }
    }
}

#[test]
fn legacy_side_caption_does_not_receive_grid_overflow() {
    let markup = "<table id=t><caption id=cap align=right></caption><tr><td><div></div></td></tr></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let css = "body,table { margin:0 } table { width:100px; table-layout:fixed; border-spacing:0; overflow:hidden } caption { width:40px; height:30px; padding:0 } td { height:30px; padding:0 } td div { width:200px; height:30px; background:red }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 300.0, &donnatella_layout::MockMetrics);
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    let cap = find(&tree.root, doc.get_element_by_id("cap").unwrap()).unwrap();
    let (x, y) = (cap.x as usize + 5, cap.y as usize + 10);
    let mut surface = donnatella_render::render_to_surface(300, 80, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let i = y * stride + x * 4;
    let pixel = u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff;
    assert_eq!(pixel, 0xffffff, "the grid's overflowing child must not paint through a transparent caption");
}

#[test]
fn legacy_side_caption_keeps_column_gradient_origin_on_grid() {
    let markup = "<table id=t><caption align=left></caption><col style='background:linear-gradient(to right, red, blue)'><tr><td></td></tr></table>";
    let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let css = "body,table { margin:0 } table { width:100px; border-spacing:0 } caption { width:40px; height:30px; padding:0; background:gray } td { height:30px; padding:0 }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 200.0, &donnatella_layout::MockMetrics);
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    let table = find(&tree.root, doc.get_element_by_id("t").unwrap()).unwrap();
    let [gx, gy, gw, _] = table.table_grid_rect.unwrap();
    let (grid_x, grid_y) = (table.x + gx, table.y + gy);
    let mut surface = donnatella_render::render_to_surface(200, 80, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let rgb = |x: f64, y: f64| {
        let i = y as usize * stride + x as usize * 4;
        u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    let left = rgb(grid_x + gw / 4.0, grid_y + 10.0);
    let right = rgb(grid_x + gw * 3.0 / 4.0, grid_y + 10.0);
    assert!((left >> 16) > (left & 255), "left grid sample is red-biased: {left:06x}");
    assert!((right & 255) > (right >> 16), "right grid sample is blue-biased: {right:06x}");
}

#[test]
fn table_grid_border_and_background_do_not_enclose_caption() {
    for side in ["top", "bottom"] {
        let doc = donnatella_html::parse("<table><caption></caption><tr><td></td></tr></table>");
        let css = format!("body, table {{ margin:0 }} table {{ width:80px; border:4px solid red; border-spacing:0; background:lime }} caption {{ caption-side:{side}; height:20px; padding:0; background:blue }} td {{ height:30px; padding:0 }}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 120.0, &donnatella_layout::MockMetrics);
        let mut surface = donnatella_render::render_to_surface(120, 90, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rgb = |x: usize, y: usize| {
            let i = y * stride + x * 4;
            u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
        };
        if side == "top" {
            assert_eq!(rgb(1, 5), 0x0000ff, "caption reaches wrapper edge");
            assert_eq!(rgb(1, 21), 0xff0000, "grid starts after the caption");
            assert_eq!(rgb(6, 25), 0x00ff00);
        } else {
            assert_eq!(rgb(1, 1), 0xff0000, "grid border starts at wrapper top");
            assert_eq!(rgb(6, 5), 0x00ff00);
            assert_eq!(rgb(1, 40), 0x0000ff, "caption follows the grid border");
        }
    }
}

#[test]
fn vertical_spanning_cells_clip_overflow_after_column_collapse() {
    let doc = donnatella_html::parse("<!doctype html><table>
        <col><col style='visibility:collapse'><col>
        <tr><td colspan=3><div></div><tr><td><td><td>
        </table>");
    for (mode, direction, visible_x) in [
        ("vertical-rl", "ltr", 30),
        ("vertical-lr", "rtl", 10),
        ("sideways-lr", "ltr", 10),
    ] {
        let css = format!("body {{margin:0}} table {{writing-mode:{mode};direction:{direction};border-spacing:0}}
            td {{width:20px;height:28px;padding:0;background:lime}}
            div {{width:10px;height:84px;background:blue}}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 120.0, &donnatella_layout::MockMetrics);
        let mut surface = donnatella_render::render_to_surface(120, 120, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rgb = |x: usize, y: usize| {
            let index = y * stride + x * 4;
            u32::from_ne_bytes(data[index..index + 4].try_into().unwrap()) & 0x00ff_ffff
        };
        assert_eq!(rgb(visible_x, 28), 0x0000ff, "{mode} {direction}");
        assert_eq!(rgb(visible_x, 60), 0xffffff, "{mode} {direction}");
    }
}

#[test]
fn vertical_table_paints_the_grid_independently_of_its_caption() {
    let doc = donnatella_html::parse(
        "<!doctype html><table><caption></caption><tr><td></td></tr></table>",
    );
    for (mode, side, caption_x) in [
        ("vertical-rl", "top", 40),
        ("vertical-lr", "top", 0),
        ("sideways-rl", "bottom", 0),
        ("sideways-lr", "bottom", 40),
    ] {
        let css = format!("body {{margin:0}} table {{writing-mode:{mode};width:40px;
            height:40px;border:4px solid red;border-spacing:0;background:lime}}
            caption {{caption-side:{side};width:16px;height:12px;background:blue}}
            td {{padding:0}}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 80.0, &donnatella_layout::MockMetrics);
        let mut surface = donnatella_render::render_to_surface(80, 80, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rgb = |x: usize, y: usize| {
            let index = y * stride + x * 4;
            u32::from_ne_bytes(data[index..index + 4].try_into().unwrap()) & 0x00ff_ffff
        };
        let grid_x = if caption_x == 0 { 16 } else { 0 };
        let caption_y = if mode == "sideways-lr" { 32 } else { 4 };
        assert_eq!(rgb(caption_x + 8, caption_y), 0x0000ff, "{mode} {side}");
        assert_eq!(rgb(caption_x + 8, 20), 0xffffff, "{mode} {side}");
        assert_eq!(rgb(grid_x + 1, 20), 0xff0000, "{mode} {side}");
        assert_eq!(rgb(grid_x + 10, 20), 0x00ff00, "{mode} {side}");
    }
}

#[test]
fn vertical_caption_visible_overflow_paints_above_the_grid() {
    let doc = donnatella_html::parse(
        "<!doctype html><table><caption><mark>A</mark><br><mark>B</mark></caption><tr><td></td></tr></table>",
    );
    let css = "body {margin:0}
        table {writing-mode:vertical-lr;width:40px;height:40px;border-spacing:0;
            font-size:20px;line-height:20px}
        caption {width:4px}
        mark {background-color:blue;color:blue}
        td {padding:0;background-color:red}";
    let tree = donnatella_layout::build_and_layout(&doc, css, 80.0, &donnatella_layout::MockMetrics);
    let mut surface = donnatella_render::render_to_surface(80, 80, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let rgb = |x: usize, y: usize| {
        let index = y * stride + x * 4;
        u32::from_ne_bytes(data[index..index + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(rgb(25, 20), 0x0000ff);
    assert_eq!(rgb(25, 35), 0xff0000);
}

#[test]
fn transparent_caption_does_not_show_the_table_background() {
    let doc = donnatella_html::parse("<table><caption></caption><tr><td></td></tr></table>");
    let tree = donnatella_layout::build_and_layout(&doc,
        "body,table { margin:0 } table { width:80px; border:4px solid red; border-spacing:0; background:lime } caption { height:20px; padding:0 } td { height:30px; padding:0 }",
        120.0, &donnatella_layout::MockMetrics);
    let mut surface = donnatella_render::render_to_surface(120, 90, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let rgb = |x: usize, y: usize| {
        let i = y * stride + x * 4;
        u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(rgb(6, 5), 0xffffff, "transparent caption leaves the canvas visible");
    assert_eq!(rgb(6, 25), 0x00ff00, "table background begins at the grid");
}

#[test]
fn legacy_bottom_legend_cuts_the_bottom_border() {
    let doc = donnatella_html::parse_with_mode("<fieldset><legend align=bottom></legend><div></div></fieldset>", donnatella_html::ParserMode::Html4);
    let tree = donnatella_layout::build_and_layout(&doc,
        "body, fieldset { margin:0 } fieldset { width:100px; padding:0; border:4px solid red; background:lime } legend { width:20px; height:20px; padding:0; position:relative; left:35px; background:blue } div { height:30px }",
        150.0, &donnatella_layout::MockMetrics);
    let mut surface = donnatella_render::render_to_surface(150, 80, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let rgb = |x: usize, y: usize| {
        let i = y * stride + x * 4;
        u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(rgb(50, 1), 0xff0000, "top border remains intact");
    assert_eq!(rgb(10, 43), 0x00ff00, "the static bottom cutout exposes the background");
    assert_eq!(rgb(50, 43), 0x0000ff, "the relative legend paints at its visual position");
    assert_eq!(rgb(80, 43), 0xff0000, "bottom border remains visible outside the legend");
    assert_eq!(rgb(80, 50), 0xffffff, "space below the border stays clear");
}

#[test]
fn legacy_side_legend_cuts_only_the_static_side_border() {
    for (side, shift, side_x, legend_x) in [("left", 20, 9, 29), ("right", -20, 98, 75)] {
        let markup = format!("<fieldset><legend align={side}></legend><div></div></fieldset>");
        let doc = donnatella_html::parse_with_mode(&markup, donnatella_html::ParserMode::Html4);
        let css = format!("body,fieldset {{ margin:0 }} fieldset {{ width:100px; padding:0; border:4px solid red; background:lime }} legend {{ width:20px; height:20px; padding:0; position:relative; left:{shift}px; top:8px; background:blue }} div {{ height:40px }}");
        let tree = donnatella_layout::build_and_layout(&doc, &css, 150.0, &donnatella_layout::MockMetrics);
        let mut surface = donnatella_render::render_to_surface(150, 80, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rgb = |x: usize, y: usize| {
            let i = y * stride + x * 4;
            u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
        };
        assert_eq!(rgb(50, 1), 0xff0000, "{side}: top border remains intact");
        assert_eq!(rgb(side_x, 10), 0x00ff00, "{side}: static cutout exposes the background");
        assert_eq!(rgb(legend_x, 16), 0x0000ff, "{side}: relative legend paints at its visual position");
        assert_eq!(rgb(side_x, 30), 0xff0000, "{side}: border remains below the legend");
    }
}

#[test]
fn unstyled_fieldset_draws_the_default_groove() {
    let doc = donnatella_html::parse("<fieldset></fieldset>");
    let tree = donnatella_layout::build_and_layout(
        &doc,
        "body { margin: 0 }",
        100.0,
        &donnatella_layout::MockMetrics,
    );
    let mut surface = donnatella_render::render_to_surface(100, 32, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let above = u32::from_ne_bytes(data[200..204].try_into().unwrap());
    let below = u32::from_ne_bytes(data[stride + 200..stride + 204].try_into().unwrap());
    assert_ne!(above, below);
    assert_ne!(above & 0x00ff_ffff, 0x00ff_ffff);
    assert_ne!(below & 0x00ff_ffff, 0x00ff_ffff);
}

#[test]
fn bdo_rtl_shapes_words_and_nested_styles_in_visual_order() {
    fn pixels_doc(doc: donnatella_dom::Document) -> Vec<u8> {
        let metrics = PangoMetrics::new();
        let tree = donnatella_layout::build_and_layout(&doc, "body { margin:0; font-family:monospace; font-size:24px }", 500.0, &metrics);
        let mut surface = donnatella_render::render_to_surface_with_metrics(500, 80, &tree, &std::collections::HashMap::new(), &metrics).unwrap();
        surface.flush();
        let pixels = surface.data().unwrap().to_vec();
        pixels
    }
    fn pixels(html: &str) -> Vec<u8> { pixels_doc(donnatella_html::parse(html)) }
    let actual = pixels("<body>before <bdo dir=rtl>one <b>two</b> three</bdo> after</body>");
    let expected = pixels("<body>before eerht <b>owt</b> eno after</body>");
    assert!(actual == expected, "multi-word bidi pixels differ");
    let xhtml = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body>before <bdo dir='rtl'>one <b>two</b> three</bdo> after</body></html>").unwrap();
    assert!(pixels_doc(xhtml) == expected, "XHTML bidi pixels differ");
    // The accent stays attached to its base under Pango's bidi shaping.
    assert!(pixels("<body><bdo dir=rtl>a\u{301}b</bdo></body>") == pixels("<body>ba\u{301}</body>"), "combining mark moved");
    assert!(pixels("<body><bdo dir=ltr>אב</bdo></body>") == pixels("<body>בא</body>"), "LTR override differs");
    assert!(pixels("<body><bdo dir=rtl>a(b)</bdo></body>") == pixels("<body>(b)a</body>"), "RTL mirrored punctuation differs");
    assert!(pixels("<body><u><bdo dir=rtl>abc</bdo></u></body>") == pixels("<body><u>cba</u></body>"), "underlined override differs");
    let metrics = PangoMetrics::new();
    let font = donnatella_css::FontSpec::default();
    let rtl = Some(donnatella_layout::box_tree::Direction::Rtl);
    let base_override = metrics.text_width_override("abc", &font, 0.0, 0.0, rtl);
    let base_plain = metrics.text_width_spacing("cba", &font, 0.0, 0.0);
    let spaced_override = metrics.text_width_override("abc", &font, 2.0, 0.0, rtl);
    let spaced_plain = metrics.text_width_spacing("cba", &font, 2.0, 0.0);
    assert_eq!((base_override, spaced_override), (base_plain, spaced_plain));
    assert_eq!(metrics.text_width_override("abc", &font, -2.0, 0.0, rtl), metrics.text_width_spacing("cba", &font, -2.0, 0.0));
    fn spaced_pixels(html: &str) -> Vec<u8> {
        let doc = donnatella_html::parse(html);
        let metrics = PangoMetrics::new();
        let tree = donnatella_layout::build_and_layout(&doc, "body { margin:0; font-family:monospace; font-size:24px; letter-spacing:2px }", 500.0, &metrics);
        let mut surface = donnatella_render::render_to_surface_with_metrics(500, 80, &tree, &std::collections::HashMap::new(), &metrics).unwrap();
        surface.flush();
        let bytes = surface.data().unwrap().to_vec();
        bytes
    }
    assert!(spaced_pixels("<body><bdo dir=rtl>abc</bdo></body>") == spaced_pixels("<body>cba</body>"), "letter-spaced override pixels differ");
    assert!(spaced_pixels("<body><bdo dir=ltr>אב</bdo></body>") == spaced_pixels("<body>בא</body>"), "letter-spaced LTR override pixels differ");
}

#[test]
fn bdi_isolation_resolves_styled_rtl_fragments_without_losing_elements() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let doc = donnatella_html::parse("<p>left <bdi dir=rtl>א <b>ב</b></bdi> right</p>");
    let tree = build_and_layout(&doc, "", 600.0, &PangoMetrics::new());
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    runs.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(runs.iter().map(|run| run.text.as_str()).collect::<Vec<_>>(), ["left", "ב", "א", "right"]);
    for run in &runs { assert!(run.element.is_some()); }
}

#[test]
fn quotation_marks_and_nested_text_follow_paragraph_bidi_order() {
    use donnatella_layout::{BoxKind, BoxNode, build_and_layout};

    fn collect<'a>(node: &'a BoxNode, runs: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() {
            runs.push(node);
        }
        for child in &node.children {
            collect(child, runs);
        }
    }

    for (markup, expected) in [
        ("<p dir=rtl lang=ar><q>أ <b>ب</b> ج</q></p>", vec!["“", "ج", "ب", "أ", "”"]),
        ("<p lang=en>Left <q>א <b>ב</b></q> right</p>", vec!["Left", "“", "ב", "א", "”", "right"]),
    ] {
        let doc = donnatella_html::parse(markup);
        let tree = build_and_layout(&doc, "", 600.0, &PangoMetrics::new());
        let mut runs = Vec::new();
        collect(&tree.root, &mut runs);
        runs.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(runs.iter().map(|run| run.text.as_str()).collect::<Vec<_>>(), expected);
        let bold_text = doc.children(doc.get_elements_by_tag_name("b")[0])[0];
        assert!(runs.iter().any(|run| run.element == Some(bold_text)));
    }
}

#[test]
fn nested_bdi_visual_order_matches_pango_paragraph() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let metrics = PangoMetrics::new();
    let doc = donnatella_html::parse("<p>AA <bdi dir=rtl>א <bdi dir=ltr>BB</bdi> ב</bdi> ZZ</p>");
    let tree = build_and_layout(&doc, "body,p {margin:0}", 800.0, &metrics);
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    let actual: Vec<_> = runs.iter().map(|run| run.text.as_str()).collect();
    let paragraph = "AA \u{2067}א \u{2066}BB\u{2069} ב\u{2069} ZZ";
    let layout = pango::Layout::new(metrics.context());
    layout.set_text(paragraph);
    let mut expected = vec!["AA", "א", "BB", "ב", "ZZ"];
    expected.sort_by_key(|word| {
        let rect = layout.index_to_pos(paragraph.find(word).unwrap() as i32);
        rect.x().min(rect.x() + rect.width())
    });
    assert_eq!(actual, expected);
}

#[test]
fn bdi_inside_bdo_isolates_from_the_ancestor_override() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let metrics = PangoMetrics::new();
    let doc = donnatella_html::parse("<p><bdo dir=rtl>AA <bdi dir=ltr>BB CC</bdi> ZZ</bdo></p>");
    let tree = build_and_layout(&doc, "body,p {margin:0}", 800.0, &metrics);
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    let actual: Vec<_> = runs.iter().map(|run| run.text.as_str()).collect();
    let paragraph = "\u{202e}AA \u{2066}BB CC\u{2069} ZZ\u{202c}";
    let layout = pango::Layout::new(metrics.context()); layout.set_text(paragraph);
    let mut expected = vec!["AA", "BB", "CC", "ZZ"];
    expected.sort_by_key(|word| { let rect = layout.index_to_pos(paragraph.find(word).unwrap() as i32); rect.x().min(rect.x() + rect.width()) });
    assert_eq!(actual, expected);
    let inner = runs.iter().find(|run| run.text == "BB").unwrap();
    assert!(inner.props.bidi_overrides.is_empty());
}

#[test]
fn bdi_splits_mixed_direction_text_without_losing_source_or_content() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>, source: u32) {
        if node.kind == BoxKind::TextRun && node.element == Some(source) && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out, source); }
    }
    let doc = donnatella_html::parse("<p>left <bdi id=i>אבABCגד</bdi> right</p>");
    let id = doc.get_element_by_id("i").unwrap();
    let source = doc.children(id)[0];
    let tree = build_and_layout(&doc, "", 600.0, &PangoMetrics::new());
    let mut runs = Vec::new(); collect(&tree.root, &mut runs, source);
    assert!(runs.len() >= 3, "mixed levels should produce distinct runs");
    assert!(runs.iter().all(|run| run.width > 0.0 && run.height > 0.0));
    let mut actual: Vec<_> = runs.iter().flat_map(|run| run.text.chars()).collect();
    let mut expected: Vec<_> = "אבABCגד".chars().collect();
    actual.sort(); expected.sort();
    assert_eq!(actual, expected);
}

#[test]
fn block_bdi_uses_its_direction_for_styled_child_runs() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let doc = donnatella_html::parse("<bdi dir=rtl>א <b>ב</b></bdi>");
    let tree = build_and_layout(&doc, "bdi {display:block}", 600.0, &PangoMetrics::new());
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    assert_eq!(runs.iter().map(|run| run.text.as_str()).collect::<Vec<_>>(), ["ב", "א"]);
}

#[test]
fn simple_bdi_isolation_paints_the_expected_visual_order() {
    let (_, isolated) = render("bdi-isolated", "<p>left <bdi dir=rtl>א <span>ב</span></bdi> right</p>", "", 600.0);
    let (_, expected) = render("bdi-reference", "<p>left <bdo dir=ltr>ב א</bdo> right</p>", "", 600.0);
    let mut actual = load(&isolated);
    let mut reference = load(&expected);
    assert!(actual.data().unwrap().as_ref() == reference.data().unwrap().as_ref());
}

#[test]
fn bidi_paragraph_context_survives_soft_wraps_inside_isolate() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let doc = donnatella_html::parse("<div dir=ltr>א &gt; <bdi>b WWWWWWWWWWWW c</bdi> &gt; ד</div>");
    let metrics = PangoMetrics::new();
    let tree = build_and_layout(&doc, "body {margin:0} div {width:100px;font-family:monospace;font-size:16px}", 400.0, &metrics);
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    let find = |text: &str| *runs.iter().find(|run| run.text == text).unwrap();
    let (start, first, last, end) = (find("א"), find("b"), find("c"), find("ד"));
    let baseline = |run: &BoxNode| run.y + metrics.text_baseline(&run.text, &run.props.font);
    assert!((baseline(start) - baseline(first)).abs() < 0.01 && first.x < start.x, "first line: {:?}", runs.iter().map(|run| (&run.text,run.x,run.y)).collect::<Vec<_>>());
    assert!((baseline(last) - baseline(end)).abs() < 0.01 && end.x < last.x, "last line: {:?}", runs.iter().map(|run| (&run.text,run.x,run.y)).collect::<Vec<_>>());
    assert!(last.y > first.y);
}

#[test]
fn trailing_collapsible_space_in_bdi_does_not_change_alignment() {
    let css = "p {text-align:right}";
    let (_, with_space) = render("bdi-trailing-space", "<p>A <bdi dir=ltr>B </bdi></p>", css, 300.0);
    let (_, without_space) = render("bdi-no-trailing-space", "<p>A <bdi dir=ltr>B</bdi></p>", css, 300.0);
    let mut a = load(&with_space);
    let mut b = load(&without_space);
    assert_eq!(a.data().unwrap().as_ref(), b.data().unwrap().as_ref());
}

#[test]
fn bdi_markers_do_not_change_break_all_word_wrapping() {
    let css = "div {width:40px;word-break:break-all;font-family:monospace}";
    let (_, isolated) = render("bdi-break-all", "<div>AB<bdi dir=ltr>CDEFGHIJ</bdi>KL</div>", css, 300.0);
    let (_, plain) = render("plain-break-all", "<div>ABCDEFGHIJKL</div>", css, 300.0);
    let mut a = load(&isolated);
    let mut b = load(&plain);
    assert_eq!(a.data().unwrap().as_ref(), b.data().unwrap().as_ref());
}

#[test]
fn forced_break_restarts_bidi_paragraph_context_inside_isolate() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let doc = donnatella_html::parse("<div dir=ltr>א &gt; <bdi>b<br>c</bdi> &gt; ד</div>");
    let metrics = PangoMetrics::new();
    let tree = build_and_layout(&doc, "body {margin:0} div {font-family:monospace}", 400.0, &metrics);
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    let find = |text: &str| *runs.iter().find(|run| run.text == text).unwrap();
    let (start, first, last, end) = (find("א"), find("b"), find("c"), find("ד"));
    let baseline = |run: &BoxNode| run.y + metrics.text_baseline(&run.text, &run.props.font);
    assert!((baseline(start) - baseline(first)).abs() < 0.01 && start.x < first.x);
    assert!((baseline(last) - baseline(end)).abs() < 0.01 && last.x < end.x);
    assert!(last.y > first.y);
}

#[test]
fn unicode_override_controls_span_styled_runs_and_match_bdo() {
    let css = "div {font-family:monospace;font-size:20px}";
    for (dir, control) in [("ltr", '\u{202d}'), ("rtl", '\u{202e}')] {
        let raw = format!("<div><span>{control}</span>AB אב <b>CD גד</b> EF<span>\u{202c}</span></div>");
        let explicit = format!("<div><bdo dir='{dir}'>AB אב <b>CD גד</b> EF</bdo></div>");
        let (_, raw_path) = render("unicode-override", &raw, css, 500.0);
        let (_, explicit_path) = render("bdo-override", &explicit, css, 500.0);
        let mut raw_img = load(&raw_path); let mut explicit_img = load(&explicit_path);
        assert_eq!(raw_img.data().unwrap().as_ref(), explicit_img.data().unwrap().as_ref(), "direction {dir}");
    }
}

#[test]
fn unicode_isolate_controls_match_equivalent_bdi() {
    let css = "p {font-family:monospace}";
    let (_, raw) = render("unicode-isolate", "<p>left \u{2067}A <b>B</b>\u{2069} right</p>", css, 500.0);
    let (_, tagged) = render("tagged-isolate", "<p>left <bdi dir=rtl>A <b>B</b></bdi> right</p>", css, 500.0);
    let mut a = load(&raw); let mut b = load(&tagged);
    assert_eq!(a.data().unwrap().as_ref(), b.data().unwrap().as_ref());
}

#[test]
fn unclosed_unicode_override_does_not_escape_bdi_isolate() {
    let css = "p {font-family:monospace}";
    let (_, unclosed) = render("bdi-unclosed-override", "<p>left <bdi dir=ltr>X\u{202e}AB</bdi> right</p>", css, 500.0);
    let (_, closed) = render("bdi-closed-override", "<p>left <bdi dir=ltr>X\u{202e}AB\u{202c}</bdi> right</p>", css, 500.0);
    let mut a = load(&unclosed); let mut b = load(&closed);
    assert_eq!(a.data().unwrap().as_ref(), b.data().unwrap().as_ref());
}

#[test]
fn unicode_override_run_order_matches_pango_paragraph() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let metrics = PangoMetrics::new();
    let paragraph = "AA \u{202e}BB CC DD\u{202c} ZZ";
    let doc = donnatella_html::parse("<p>AA \u{202e}BB <b>CC</b> DD\u{202c} ZZ</p>");
    let tree = build_and_layout(&doc, "", 800.0, &metrics);
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    runs.sort_by(|a,b| a.x.total_cmp(&b.x));
    let actual: Vec<_> = runs.iter().map(|run| run.text.as_str()).collect();
    let layout = pango::Layout::new(metrics.context()); layout.set_text(paragraph);
    let mut expected = vec!["AA", "BB", "CC", "DD", "ZZ"];
    expected.sort_by_key(|word| { let rect = layout.index_to_pos(paragraph.find(word).unwrap() as i32); rect.x().min(rect.x() + rect.width()) });
    assert_eq!(actual, expected);
}

#[test]
fn fallback_font_runs_share_the_line_baseline() {
    let css = "p {font-size:32px}";
    let (_, separate) = render("fallback-baseline", "<p><bdo dir=ltr><span>א</span><span>ב</span>...</bdo></p>", css, 500.0);
    let (_, combined) = render("fallback-reference", "<p><bdo dir=ltr>אב...</bdo></p>", css, 500.0);
    let mut a = load(&separate); let mut b = load(&combined);
    assert_eq!(a.data().unwrap().as_ref(), b.data().unwrap().as_ref());
}

#[test]
fn isolated_fallback_font_runs_share_the_line_baseline() {
    let css = "p {font-size:32px}";
    let (_, isolated) = render("bdi-fallback-baseline", "<p><bdi dir=rtl>א</bdi><bdi dir=rtl>ב</bdi>...</p>", css, 500.0);
    let (_, reference) = render("bdi-fallback-reference", "<p><bdo dir=ltr>אב...</bdo></p>", css, 500.0);
    let mut a = load(&isolated); let mut b = load(&reference);
    assert_eq!(a.data().unwrap().as_ref(), b.data().unwrap().as_ref());
}

#[test]
fn text_of_different_font_sizes_uses_a_shared_baseline() {
    use donnatella_layout::{build_and_layout, BoxKind, BoxNode};
    fn collect<'a>(node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() { out.push(node); }
        for child in &node.children { collect(child, out); }
    }
    let metrics = PangoMetrics::new();
    let doc = donnatella_html::parse("<p>large <span style='font-size:10px'>small</span></p>");
    let tree = build_and_layout(&doc, "p {font-size:32px}", 400.0, &metrics);
    let mut runs = Vec::new(); collect(&tree.root, &mut runs);
    let large = runs.iter().find(|run| run.text == "large").unwrap();
    let small = runs.iter().find(|run| run.text == "small").unwrap();
    let large_baseline = large.y + metrics.text_baseline(&large.text, &large.props.font);
    let small_baseline = small.y + metrics.text_baseline(&small.text, &small.props.font);
    assert!((large_baseline - small_baseline).abs() < 0.01);
}

#[test]
fn inline_svg_paints_in_flow_and_as_a_block_with_css_colors() {
    let svg = "<svg width=20 height=20 viewBox='0 0 2 2'><path d='M0 0h2v2H0z'/></svg>";
    let (_, path) = render(
        "inline-svg",
        &format!("<span>{svg}</span><div id=b>{svg}</div>"),
        "svg { color: red } path { fill: currentColor } #b svg { display: block; color: lime }",
        100.0,
    );
    assert!(has_color(&path, 255, 0, 0) && has_color(&path, 0, 255, 0));
    // nothing paints over the picture, such as a form control face
    assert!(!has_color(&path, 217, 217, 217));
    std::fs::remove_file(path).ok();
}

#[test]
fn hostile_svg_transforms_and_sizes_do_not_break_the_page() {
    let shape = "<rect width=2 height=2 />";
    let mut html = String::new();
    for transform in ["scale(2)", "scale()", "scale(0)", "translate(1e308) translate(1e308)",
        "matrix(0 0 0 0 0 0)", "scale(1e-320)", "matrix(nan 1 1 1 1 1)"]
    {
        html.push_str(&format!("<svg width=10 height=10><g transform='{transform}'>{shape}</g></svg>"));
    }
    html.push_str("<svg width=10 height=10 viewBox='0 0 1e-320 1e-320'><rect width=2 height=2 /></svg>");
    html.push_str("<svg width=10 height=10><ellipse rx=1e-320 ry=1e-320 /><circle r=inf />
        <path d='M0 0A1e-320 1e-320 0 0 1 5 5'/></svg><div>after</div>");
    let (_, path) = render("hostile-svg", &html, "div { color: red }", 200.0);
    // what follows the pictures is still painted
    assert!(has_color(&path, 255, 0, 0));
    std::fs::remove_file(path).ok();
}

#[test]
fn legacy_character_alignment_uses_shaped_positions_in_mixed_direction_text() {
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    fn run(node: &donnatella_layout::BoxNode) -> Option<&donnatella_layout::BoxNode> {
        if node.kind == donnatella_layout::BoxKind::TextRun && node.text.contains('ل') { return Some(node); }
        node.children.iter().find_map(run)
    }
    let doc = donnatella_html::parse_with_mode("<table><col align=char char='ل' charoff=90><tr><td id=a>abc سلام</td></tr><tr><td id=b>xyz قلم</td></tr></table>", donnatella_html::ParserMode::Html4);
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body {margin:0} table {width:240px;border-spacing:0} td {padding:0;font: 32px sans-serif}", 300.0, &metrics);
    for id in ["a", "b"] {
        let cell = find(&tree.root, doc.get_element_by_id(id).unwrap()).unwrap();
        let run = run(cell).unwrap();
        let index = run.text.find('ل').unwrap();
        let wrapped = run.props.resolved_bidi_level.map(|level| {
            let control = if level % 2 == 0 { '\u{202d}' } else { '\u{202e}' };
            format!("{control}{}\u{202c}", run.text)
        });
        let layout = pango::Layout::new(metrics.context());
        layout.set_font_description(Some(&donnatella_render::font_description(&run.props.font)));
        layout.set_text(wrapped.as_deref().unwrap_or(&run.text));
        let expected = run.x + f64::from(layout.index_to_pos((index + if wrapped.is_some() { 3 } else { 0 }) as i32).x()) / f64::from(pango::SCALE);
        assert!((expected - (cell.x + 90.0)).abs() < 0.01, "{id}: marker {expected}, target {}", cell.x + 90.0);
        let old = run.x + metrics.text_width(&run.text[..index], &run.props.font);
        if id == "b" { assert!((old - expected).abs() > 1.0, "prefix-only measurement misses the shaped position"); }
    }
}

#[test]
fn legacy_character_intrinsic_width_contains_shaped_prefix_and_suffix() {
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    fn run(node: &donnatella_layout::BoxNode) -> Option<&donnatella_layout::BoxNode> {
        if node.kind == donnatella_layout::BoxKind::TextRun && node.text.contains('.') { return Some(node); }
        node.children.iter().find_map(run)
    }
    let doc = donnatella_html::parse_with_mode("<table align=char><tr><td id=a>111111.1</td></tr><tr><td id=b>1.WWWWWW</td></tr></table>", donnatella_html::ParserMode::Html4);
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body {margin:0} table {width:max-content;border-spacing:0} td {padding:0;font:32px sans-serif}", 700.0, &metrics);
    let mut markers = Vec::new();
    for id in ["a", "b"] {
        let cell = find(&tree.root, doc.get_element_by_id(id).unwrap()).unwrap();
        let text = run(cell).unwrap();
        let marker = metrics.character_position(&text.text, text.text.find('.').unwrap(), &text.props.font,
            0.0, 0.0, text.props.resolved_bidi_level, None, false);
        markers.push(text.x + marker);
        assert!(text.x >= cell.x - 0.01 && text.x + text.width <= cell.x + cell.width + 0.01,
            "{id} painted run must fit its intrinsic cell width");
    }
    assert!((markers[0] - markers[1]).abs() < 0.01);
}

#[test]
fn legacy_character_intrinsic_spans_contain_shaped_prefix_and_suffix() {
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    fn run(node: &donnatella_layout::BoxNode) -> Option<&donnatella_layout::BoxNode> {
        if node.kind == donnatella_layout::BoxKind::TextRun && node.text.contains('.') { return Some(node); }
        node.children.iter().find_map(run)
    }
    let doc = donnatella_html::parse_with_mode("<table><col align=char><col><tr><td id=a>111111.1</td><td>X</td></tr><tr><td id=b colspan=2>1.WWWWWW</td></tr></table>", donnatella_html::ParserMode::Html4);
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body {margin:0} table {width:max-content;border-spacing:0} td {padding:0;font:32px sans-serif}", 700.0, &metrics);
    let mut markers = Vec::new();
    for id in ["a", "b"] {
        let cell = find(&tree.root, doc.get_element_by_id(id).unwrap()).unwrap();
        let text = run(cell).unwrap();
        let marker = metrics.character_position(&text.text, text.text.find('.').unwrap(), &text.props.font,
            0.0, 0.0, text.props.resolved_bidi_level, None, false);
        markers.push(text.x + marker);
        assert!(text.x >= cell.x - 0.01 && text.x + text.width <= cell.x + cell.width + 0.01,
            "{id} painted run must fit its intrinsic cell width");
    }
    assert!((markers[0] - markers[1]).abs() < 0.01);
}

#[test]
fn relative_legacy_side_caption_paints_at_wrapper_percentage_offset() {
    let doc = donnatella_html::parse_with_mode("<table><caption align=right></caption><tr><td></td></tr></table>", donnatella_html::ParserMode::Html4);
    let css = "body,table {margin:0} table {width:100px;border-spacing:0} caption {width:40px;height:30px;padding:0;background:blue;position:relative;left:10%} td {height:30px;padding:0}";
    let tree = donnatella_layout::build_and_layout(&doc, css, 250.0, &PangoMetrics::new());
    let mut surface = donnatella_render::render_to_surface(250, 60, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let pixel = |x: usize| {
        let i = 10 * stride + x * 4;
        u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(pixel(150), 0x0000ff, "caption shifts 14px using the 140px wrapper");
    assert_eq!(pixel(108), 0xffffff, "its old position is uncovered");
}

#[test]
fn inline_table_first_row_shares_pango_baseline_with_surrounding_text() {
    fn find<'a>(node: &'a donnatella_layout::BoxNode, text: &str) -> Option<&'a donnatella_layout::BoxNode> {
        if node.kind == donnatella_layout::BoxKind::TextRun && node.text == text { return Some(node); }
        node.children.iter().find_map(|child| find(child, text))
    }
    let doc = donnatella_html::parse("<div>OUTER<table><caption>CAPTION</caption><tr><td>FIRST</td></tr><tr><td>SECOND</td></tr></table></div>");
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body,div {margin:0} div {font:24px sans-serif} table {display:inline-table;border-spacing:0;border:2px solid} caption {font-size:12px} td {vertical-align:baseline;padding:2px;font-size:36px}", 500.0, &metrics);
    let outer = find(&tree.root, "OUTER").unwrap();
    let first = find(&tree.root, "FIRST").unwrap();
    let second = find(&tree.root, "SECOND").unwrap();
    let baseline = |text: &donnatella_layout::BoxNode| text.y + metrics.text_baseline(&text.text, &text.props.font);
    assert!((baseline(outer) - baseline(first)).abs() < 0.01);
    assert!(baseline(second) > baseline(first));
}

#[test]
fn inline_table_and_mixed_neighbors_share_pango_baseline() {
    fn find<'a>(node: &'a donnatella_layout::BoxNode, pred: &impl Fn(&donnatella_layout::BoxNode) -> bool) -> Option<&'a donnatella_layout::BoxNode> {
        if pred(node) { return Some(node); }
        node.children.iter().find_map(|child| find(child, pred))
    }
    let doc = donnatella_html::parse("<div>OUTER<table><tr><td style='vertical-align:baseline'>TABLE</td></tr></table><img id=i width=20 height=32><span id=b>FIRST<br>LAST</span></div>");
    let css = "body,div {margin:0} div {font:24px sans-serif} table {display:inline-table;border-spacing:0} td {padding:2px;font-size:36px} img {margin:4px 0 6px} #b {display:inline-block;font-size:18px;margin:3px 0 5px;height:65px}";
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, css, 900.0, &metrics);
    let run = |text| find(&tree.root, &|b| b.kind == donnatella_layout::BoxKind::TextRun && b.text == text).unwrap();
    let image = find(&tree.root, &|b| b.element == doc.get_element_by_id("i")).unwrap();
    let baseline = |run: &donnatella_layout::BoxNode| run.y + metrics.text_baseline(&run.text, &run.props.font);
    let shared = baseline(run("OUTER"));
    for text in ["TABLE", "LAST"] { assert!((baseline(run(text)) - shared).abs() < 0.01, "{text}"); }
    assert!((image.y + image.height + 6.0 - shared).abs() < 0.01);
}

#[test]
fn fit_content_table_preserves_pango_min_content_in_a_narrow_container() {
    fn find(node: &donnatella_layout::BoxNode, id: donnatella_dom::NodeId) -> Option<&donnatella_layout::BoxNode> {
        if node.element == Some(id) { return Some(node); }
        node.children.iter().find_map(|child| find(child, id))
    }
    let doc = donnatella_html::parse("<div><table id=t><tr><td>WIDEWORD</td></tr></table></div>");
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body,div,table {margin:0} div {width:20px} table {width:fit-content;border-spacing:0;font:28px sans-serif} td {padding:0}", 300.0, &metrics);
    let table = find(&tree.root, doc.get_element_by_id("t").unwrap()).unwrap();
    let content = metrics.text_width("WIDEWORD", &table.props.font);
    assert!(table.width >= content - 0.1, "table {} must fit shaped word {content}", table.width);
    assert!(table.width > 20.0);
}

#[test]
fn rowspan_growth_paints_proportional_row_boundary() {
    let html = "<table><tr><td class=a><div style='height:45px;width:30px'></div></td><td rowspan=2><div style='height:100px;width:20px'></div></td></tr><tr><td class=b><div style='height:15px;width:30px'></div></td></tr></table>";
    let doc = donnatella_html::parse(html);
    let css = "body,table {margin:0} table {border-collapse:collapse} td {padding:0} .a {background:red} .b {background:blue}";
    let tree = donnatella_layout::build_and_layout(&doc, css, 200.0, &PangoMetrics::new());
    let mut surface = donnatella_render::render_to_surface(200, 120, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let pixel = |y: usize| {
        let offset = y * stride + 5 * 4;
        u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(pixel(74), 0xff0000, "first row remains red up to the 75px boundary");
    assert_eq!(pixel(75), 0x0000ff, "second row begins at the 75px boundary");
}

#[test]
fn placeholder_rules_style_the_hint_without_affecting_the_control_value() {
    let css = "body { margin: 0 } textarea { color: blue; font-size: 18px }
               textarea::placeholder { color: red; opacity: 0.5; font-size: 24px }";
    let doc = donnatella_html::parse("<textarea placeholder='Hint'>Value</textarea>
                                    <textarea placeholder='Hint'></textarea>");
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &PangoMetrics::new());
    let mut surface = donnatella_render::render_to_surface(800, 100, &tree).unwrap();
    let data = surface.data().unwrap();
    let mut colors = data.chunks_exact(4)
        .map(|pixel| u32::from_ne_bytes(pixel.try_into().unwrap()) & 0x00ff_ffff);
    assert!(colors.clone().any(|pixel| pixel == 0x0000ff), "value text uses the originating color");
    assert!(colors.clone().any(|pixel| {
        let g = (pixel >> 8) & 0xff;
        pixel >> 16 == 0xff && (126..135).contains(&g) && (pixel & 0xff) == g
    }), "placeholder text uses the translucent pseudo-element color");
    assert!(!colors.any(|pixel| pixel == 0xff0000), "the placeholder opacity applies to the text");
}

#[test]
fn placeholder_background_color_paints_behind_the_hint_text() {
    let css = "body { margin: 0 } textarea { color: blue }
               textarea::placeholder { color: white; background-color: lime }";
    let doc = donnatella_html::parse("<textarea placeholder='Hint'></textarea>");
    let tree = donnatella_layout::build_and_layout(&doc, css, 240.0, &PangoMetrics::new());
    let mut surface = donnatella_render::render_to_surface(240, 48, &tree).unwrap();
    let data = surface.data().unwrap();
    let colors = data.chunks_exact(4)
        .map(|pixel| u32::from_ne_bytes(pixel.try_into().unwrap()) & 0x00ff_ffff);
    assert!(colors.into_iter().any(|pixel| pixel == 0x00ff00),
        "opaque ::placeholder background paints its Pango text cell");
}

#[test]
fn select_text_transform_matches_transformed_option_text() {
    let actual = donnatella_html::parse(concat!(
        "<select><option>x x x x x</option></select><br><br>",
        "<select class=appearance-none><option>x x x x x</option></select>",
    ));
    let reference = donnatella_html::parse(concat!(
        "<select><option>X X X X X</option></select><br><br>",
        "<select class=appearance-none><option>X X X X X</option></select>",
    ));
    let metrics = PangoMetrics::new();
    let css = "body { margin: 0 } select { text-transform: capitalize }
               .appearance-none { appearance: none; padding: 0; border: 1px solid }";
    let actual_tree = donnatella_layout::build_and_layout(&actual, css, 360.0, &metrics);
    let reference_tree = donnatella_layout::build_and_layout(&reference,
        "body { margin: 0 } .appearance-none { appearance: none; padding: 0; border: 1px solid }",
        360.0, &metrics);
    let mut actual_surface = donnatella_render::render_to_surface(360, 100, &actual_tree).unwrap();
    let mut reference_surface = donnatella_render::render_to_surface(360, 100, &reference_tree).unwrap();
    let actual_pixels = actual_surface.data().unwrap();
    let reference_pixels = reference_surface.data().unwrap();
    let differences = actual_pixels.iter().zip(reference_pixels.iter())
        .filter(|(actual, expected)| actual != expected).count();
    assert_eq!(differences, 0,
        "select text-transform should transform each displayed selected option");
}

#[test]
fn rtl_file_selector_stays_at_inline_start_with_pango_bidi() {
    use donnatella_css::PseudoElement;
    fn find<'a>(node: &'a donnatella_layout::BoxNode, pred: &impl Fn(&donnatella_layout::BoxNode) -> bool) -> Option<&'a donnatella_layout::BoxNode> {
        if pred(node) { return Some(node); }
        node.children.iter().find_map(|child| find(child, pred))
    }

    let doc = donnatella_html::parse("<input id=f type=file dir=rtl>");
    let input = doc.get_element_by_id("f").unwrap();
    let css = "body { margin: 0 } input { width: 220px } input::file-selector-button { width: 80px; height: 30px; background: red }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &PangoMetrics::new());
    let control = find(&tree.root, &|b| b.element == Some(input) && b.kind == donnatella_layout::BoxKind::InlineBlock).unwrap();
    let button = find(control, &|b| b.generated_pseudo() == Some((input, &PseudoElement::FileSelectorButton))).unwrap();
    let summary = find(control, &|b| b.kind == donnatella_layout::BoxKind::TextRun && b.text == "No").unwrap();
    assert!(button.x >= summary.x + summary.width,
        "RTL file selector must be after the summary: button {}..{}, summary {}..{}",
        button.x, button.x + button.width, summary.x, summary.x + summary.width);
}

#[test]
fn file_selector_button_paints_its_own_background_and_focus_ring() {
    use donnatella_css::PseudoElement;
    fn find<'a>(node: &'a donnatella_layout::BoxNode, pred: &impl Fn(&donnatella_layout::BoxNode) -> bool) -> Option<&'a donnatella_layout::BoxNode> {
        if pred(node) { return Some(node); }
        node.children.iter().find_map(|child| find(child, pred))
    }
    for focused in [false, true] {
        let doc = donnatella_html::parse(&format!("<input id=f type=file {}>", if focused { "focused" } else { "" }));
        let input = doc.get_element_by_id("f").unwrap();
        let css = "body {margin:0} input::file-selector-button {width:140px;height:30px;background:red;color:white;border:0}";
        let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &PangoMetrics::new());
        let button = find(&tree.root, &|b| b.generated_pseudo() == Some((input, &PseudoElement::FileSelectorButton))).unwrap();
        let (x,y) = (button.x as usize, button.y as usize);
        let mut surface = donnatella_render::render_to_surface(400, 80, &tree).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let rgb = |px: usize, py: usize| {
            let i = py * stride + px * 4;
            u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
        };
        assert_eq!(rgb(x + 130, y + 15), 0xff0000, "button owns red background");
        if focused { assert_ne!(rgb(x + 1, y + 15), 0xff0000, "focused selector paints a ring"); }
    }
}

#[test]
fn trailing_definite_table_columns_extend_painted_table_background() {
    let doc = donnatella_html::parse("<table><col span=4 style='width:100px'><tr><td>1</td><td>2</td></tr></table>");
    let css = "body,table {margin:0} table {background:red;border-spacing:10px} td {padding:0}";
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &PangoMetrics::new());
    let mut surface = donnatella_render::render_to_surface(800, 60, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let pixel = |x: usize| {
        let i = 5 * stride + x * 4;
        u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()) & 0x00ff_ffff
    };
    assert_eq!(pixel(440), 0xff0000, "table background reaches the trailing definite columns");
    assert_eq!(pixel(460), 0xffffff, "the table still ends after its fourth column");
}

#[test]
fn visited_text_paint_reuses_unvisited_alpha_and_background() {
    use std::collections::HashMap;

    let doc = donnatella_html::parse("<a id=link href='/visited'>████</a>");
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc,
        "html,body{margin:0;background:white}a{font:32px monospace;color:rgba(0,0,255,.5)}",
        160.0, &metrics);
    let link = doc.get_element_by_id("link").unwrap();
    let text = doc.children(link)[0];
    let colors = HashMap::from([(text, donnatella_css::Color { r: 0, g: 255, b: 0, a: 0.0 })]);
    let raster = |text_ink| {
        let images = HashMap::new();
        let resources = donnatella_render::ImageResources {
            elements: &images, markers: &HashMap::new(), posters: &images, text_ink, progress_position: None,
        };
        let mut surface = donnatella_render::render_to_surface_with_resources(160, 40, &tree, resources, &metrics).unwrap();
        let pixels = surface.data().unwrap().to_vec();
        pixels
    };
    let normal = raster(None);
    let visited = raster(Some(&colors));
    assert!(normal.chunks_exact(4).zip(visited.chunks_exact(4)).any(|(base, ink)| {
        // Cairo ARGB32 is native-endian: read a pixel as 0xAARRGGBB.
        let base = u32::from_ne_bytes(base.try_into().unwrap());
        let ink = u32::from_ne_bytes(ink.try_into().unwrap());
        base & 0xff == 0xff && (base >> 16) & 0xff < 0x90
            && (ink >> 8) & 0xff == 0xff && (ink >> 16) & 0xff == (base >> 16) & 0xff
    }));
    assert_eq!(&normal[159 * 4..160 * 4], &visited[159 * 4..160 * 4]);
}

#[test]
fn scrolled_fieldset_clips_its_contents_while_painting_legend_overflow() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset id=field><legend><span></span></legend><div></div></fieldset>",
    );
    let mut tree = donnatella_layout::build_and_layout(&doc, "
        body { margin: 0; background-color: white }
        fieldset { position: relative; margin: 0; width: 100px; height: 60px;
                   padding: 0; border: 10px solid blue; overflow: auto }
        legend { width: 30px; height: 30px; padding: 0; background-color: red }
        legend span { position: absolute; left: 5px; top: 0; width: 15px; height: 15px;
                      background-color: orange }
        fieldset div { height: 150px; background-color: lime }",
        160.0, &PangoMetrics::new());
    let field = doc.get_element_by_id("field").unwrap();
    let ports = donnatella_layout::apply_scroll_offsets(
        &mut tree, &std::collections::HashMap::from([(field, [0.0, 50.0])]),
    );
    assert_eq!(ports[&field].offset, [0.0, 50.0]);
    let mut surface = donnatella_render::render_to_surface(160, 100, &tree).unwrap();
    let stride = surface.stride() as usize;
    let pixels = surface.data().unwrap();
    let pixel = |x: usize, y: usize| &pixels[y * stride + x * 4..][..4];
    assert_eq!(pixel(15, 4), [0, 0, 255, 255]);
    assert_eq!(pixel(20, 12), [0, 165, 255, 255]);
    assert_eq!(pixel(60, 25), [255, 255, 255, 255]);
    assert_eq!(pixel(60, 16), [255, 0, 0, 255]);
    assert_eq!(pixel(60, 35), [0, 255, 0, 255]);
    assert_eq!(pixel(60, 76), [255, 0, 0, 255]);
}

#[test]
fn fieldset_paints_positioned_legend_descendants_above_in_flow_content() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset><legend id=legend><div class=wrapper><span id=positioned></span>
         <span id=edge></span></div></legend><div id=flow></div></fieldset>",
    );
    let (legend, positioned, edge, flow) = ("legend", "positioned", "edge", "flow");
    for (container_style, kind) in [("position:relative", "absolute"), ("contain:paint", "fixed")] {
        let css = format!(
            "body {{ margin:0; background-color:white }}
             fieldset {{ {container_style}; margin:0; border:0; padding:0; width:100px }}
             legend {{ padding:0; width:70px; height:20px; background-color:blue }}
             #flow {{ margin-top:-14px; width:80px; height:25px; background-color:red }}
             #positioned, #edge {{ display:block; position:{kind}; top:5px; width:15px;
                                   height:15px; background-color:lime }}
             #positioned {{ left:20px }} #edge {{ left:95px }}"
        );
        let tree = donnatella_layout::build_and_layout(&doc, &css, 140.0, &PangoMetrics::new());
        let hit = |x, y| donnatella_layout::hit_test_visible_overflow(&tree.root, x, y);
        assert_eq!(hit(2.0, 2.0), doc.get_element_by_id(legend), "{kind}");
        assert_eq!(hit(2.0, 9.0), doc.get_element_by_id(flow), "{kind}");
        assert_eq!(hit(22.0, 9.0), doc.get_element_by_id(positioned), "{kind}");
        assert_eq!(hit(97.0, 9.0), doc.get_element_by_id(edge), "{kind}");

        let mut surface = donnatella_render::render_to_surface(140, 35, &tree).unwrap();
        let stride = surface.stride() as usize;
        let pixels = surface.data().unwrap();
        let pixel = |x: usize, y: usize| &pixels[y * stride + x * 4..][..4];
        assert_eq!(pixel(2, 2), [255, 0, 0, 255], "{kind}");
        assert_eq!(pixel(2, 9), [0, 0, 255, 255], "{kind}");
        assert_eq!(pixel(22, 9), [0, 255, 0, 255], "{kind}");
        assert_eq!(pixel(97, 9), [0, 255, 0, 255], "{kind}");
        if kind == "fixed" {
            assert_ne!(hit(105.0, 9.0), doc.get_element_by_id(edge));
            assert_eq!(pixel(105, 9), [255, 255, 255, 255]);
        }
    }
}

#[test]
fn invert_filter_composites_a_positioned_subtree_with_its_alpha() {
    let doc = donnatella_html::parse(
        "<!doctype html><fieldset><legend></legend><div></div></fieldset>",
    );
    let css = "body { margin:0 }
        fieldset { margin:10px; padding:0; border:0; width:16px; height:16px;
                   overflow:hidden; filter:invert(25%) invert(100%); opacity:.5 }
        legend { padding:0 }
        div { position:fixed; left:4px; top:2px; width:20px; height:5px;
              background:rgb(255 0 0 / .5) }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 40.0, &PangoMetrics::new());
    for scale in [1, 2] {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 40 * scale, 40 * scale).unwrap();
        surface.set_device_scale(f64::from(scale), f64::from(scale));
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            donnatella_render::render_tree(&cr, &tree);
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let pixel = |x: usize, y: usize| {
            let offset = (y * stride + x * 4) * scale as usize;
            u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap()).to_be_bytes()
        };
        // The composed 75% inversion maps red to (64, 191, 191). Source
        // alpha and group opacity each contribute half, over a white canvas.
        let [alpha, red, green, blue] = pixel(15, 14);
        assert_eq!(alpha, 255);
        assert!(red.abs_diff(207) <= 1 && green.abs_diff(239) <= 1 && blue.abs_diff(239) <= 1,
            "unexpected filtered pixel at scale {scale}: {red}, {green}, {blue}");
        assert_eq!(pixel(13, 14), [255; 4]);
        assert_eq!(pixel(26, 14), [255; 4]);
        assert_eq!(pixel(5, 3), [255; 4]);
    }
}

#[test]
fn root_invert_filters_the_canvas_beyond_the_document_boxes() {
    let doc = donnatella_html::parse("<!doctype html><body></body>");
    let css = "html { background:red; filter:invert() } body { margin:0 }";
    let tree = donnatella_layout::build_and_layout(&doc, css, 40.0, &PangoMetrics::new());
    let surface = donnatella_render::render_to_surface(40, 40, &tree).unwrap();
    surface.with_data(|pixels| {
        assert!(pixels.chunks_exact(4).all(|pixel|
            u32::from_ne_bytes(pixel.try_into().unwrap()) == 0xff00ffff
        ));
    }).unwrap();
}

#[test]
fn legacy_font_color_leaves_its_ancestors_underline_color_intact() {
    let doc = donnatella_html::parse(
        "<!doctype html><u style='color:green'>AA<font color=red style='text-decoration:none'>BBBB</font>AA</u>",
    );
    let metrics = PangoMetrics::new();
    let tree = donnatella_layout::build_and_layout(&doc, "body{margin:0;font:40px monospace}", 300.0, &metrics);
    let mut surface = donnatella_render::render_to_surface(300, 90, &tree).unwrap();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let rgb = |pixel: &[u8]| u32::from_ne_bytes(pixel.try_into().unwrap());

    // This band is inside the red word, clear of the green text on either side.
    let mut widest_green = 0;
    let mut red_ink = 0;
    for row in data.chunks_exact(stride) {
        let band = row[55 * 4..135 * 4].chunks_exact(4);
        widest_green = widest_green.max(band.clone().filter(|pixel| rgb(pixel) == 0xff008000).count());
        red_ink += band.filter(|pixel| rgb(pixel) == 0xffff0000).count();
    }
    assert!(red_ink > 0, "the font element should still paint red glyphs");
    assert!(widest_green >= 72, "the green underline should continue through the red word");
}
