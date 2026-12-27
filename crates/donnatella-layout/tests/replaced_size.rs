use donnatella_layout::{build_and_layout, BoxKind, BoxNode, MockMetrics};

/// Size of the image in `img` inside a 200px wide block. The image has no
/// natural size here, so its ratio comes from the attributes.
fn image_size(css: &str, img: &str) -> (f64, f64) {
    fn find(b: &BoxNode) -> Option<(f64, f64)> {
        if b.kind == BoxKind::Replaced {
            return Some((b.width, b.height));
        }
        b.children.iter().find_map(find)
    }
    let doc = donnatella_html::parse(&format!("<div>{img}</div>"));
    let css = format!("div {{ width: 200px }} {css}");
    find(&build_and_layout(&doc, &css, 600.0, &MockMetrics).root).unwrap()
}

#[test]
fn auto_height_follows_the_aspect_ratio() {
    let img = "<img width=100 height=60>";
    for (css, expected) in [
        ("", (100.0, 60.0)),
        ("img { height: auto }", (100.0, 60.0)),
        ("img { width: 50px; height: auto }", (50.0, 30.0)),
        ("img { width: auto; height: 30px }", (50.0, 30.0)),
        ("img { width: 50% ; height: auto }", (100.0, 60.0)),
    ] {
        assert_eq!(image_size(css, img), expected, "{css}");
    }
}

#[test]
fn max_and_min_sizes_apply_to_images() {
    let img = "<img width=400 height=100>";
    for (css, expected) in [
        ("img { max-width: 100%; height: auto }", (200.0, 50.0)),
        // the height attribute still applies without `height: auto`
        ("img { max-width: 100% }", (200.0, 100.0)),
        ("img { max-height: 50px; width: auto }", (200.0, 50.0)),
        ("img { max-width: 40px; height: auto }", (40.0, 10.0)),
    ] {
        assert_eq!(image_size(css, img), expected, "{css}");
    }
}

#[test]
fn percentage_heights_need_a_definite_containing_block() {
    let img = "<img width=100 height=50>";
    assert_eq!(image_size("div { height: 80px } img { height: 100%; width: auto }", img), (160.0, 80.0));
    // the containing height depends on content, so the percentage means `auto`
    assert_eq!(image_size("img { height: 100%; width: auto }", img), (100.0, 50.0));
}

#[test]
fn range_track_uses_the_live_snapped_value_and_direction() {
    let mut doc = donnatella_html::parse("<input id=r type=range min=-2 max=6 step=2 value=-2>");
    let node = doc.get_element_by_id("r").unwrap();
    assert!(doc.set_input_range_fraction(node, 0.66));
    assert_eq!(doc.numeric_input_value(node).as_deref(), Some("4"));
    assert_eq!(doc.get_attribute(node, "value"), Some("-2"));

    fn control(b: &BoxNode) -> Option<&BoxNode> {
        if b.range_track().is_some() {
            Some(b)
        } else {
            b.children.iter().find_map(control)
        }
    }
    let tree = build_and_layout(&doc, "input { direction: rtl; width: 160px }", 600.0, &MockMetrics);
    let range = control(&tree.root).unwrap();
    assert_eq!((range.width, range.height), (160.0, 16.0));
    assert_eq!(range.control_appearance.range_fraction, 0.75);
    let track = range.range_track().unwrap();
    assert_eq!(track.start, [range.x + 152.0, range.y + 8.0]);
    assert_eq!(track.end, [range.x + 8.0, range.y + 8.0]);

    for (mode, direction, reversed) in [
        ("vertical-rl", "ltr", false),
        ("vertical-rl", "rtl", true),
        ("vertical-lr", "ltr", false),
        ("sideways-rl", "ltr", false),
        ("sideways-lr", "ltr", true),
        ("sideways-lr", "rtl", false),
    ] {
        let css = format!("body {{ writing-mode: {mode}; direction: {direction} }}");
        let tree = build_and_layout(&doc, &css, 600.0, &MockMetrics);
        let range = control(&tree.root).unwrap();
        assert_eq!((range.width, range.height), (16.0, 129.0), "{mode} {direction}");
        let track = range.range_track().unwrap();
        let top = [range.x + 8.0, range.y + 8.0];
        let bottom = [range.x + 8.0, range.y + 121.0];
        assert_eq!((track.start, track.end), if reversed { (bottom, top) } else { (top, bottom) });
        assert_eq!(track.position(track.start).unwrap().0, 0.0);
        assert_eq!(track.position(track.end).unwrap().0, 1.0);
    }

    let tree = build_and_layout(&doc, "input { writing-mode: vertical-lr; inline-size: 90px;
        max-inline-size: 70px; block-size: 10px; max-block-size: 8px; min-block-size: 15px }",
        600.0, &MockMetrics);
    let range = control(&tree.root).unwrap();
    assert_eq!((range.width, range.height), (15.0, 70.0));
}

#[test]
fn selected_picture_source_supplies_a_single_set_of_dimension_hints() {
    let picture = "
        <picture>
            <source srcset=ignored.gif type=image/unsupported width=100 height=100>
            <source srcset=narrow.gif media='(max-width: 400px)' width=999 height=999>
            <source srcset=wide.gif width=60 height=30>
            <img src=fallback.gif width=200 height=100>
        </picture>";
    assert_eq!(image_size("", picture), (60.0, 30.0));
    assert_eq!(image_size("img { inline-size: 100px; height: auto }", picture), (100.0, 50.0));
    assert_eq!(image_size("img { width: 100px; height: auto; aspect-ratio: 4 / 1 }", picture), (100.0, 25.0));

    let picture = "<picture><source srcset=wide.gif width='75%' height='50%'>
        <img src=fallback.gif width=200 height=100></picture>";
    assert_eq!(image_size("img { contain: size }", picture), (150.0, 0.0));
    assert_eq!(image_size("div { height: 80px }", picture), (150.0, 40.0));

    let picture = "<picture><source srcset=wide.gif width=60><img width=200 height=40></picture>";
    assert_eq!(image_size("img { contain: size }", picture), (60.0, 0.0));
    let picture = "<picture><source srcset=wide.gif><img width=200 height=40></picture>";
    assert_eq!(image_size("", picture), (200.0, 40.0));
}
