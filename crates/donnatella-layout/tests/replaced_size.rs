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
