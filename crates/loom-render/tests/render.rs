//! Render tests: lay out with real pango metrics, paint to PNG, verify
//! pixels.

use loom_layout::FontMetrics;
use loom_render::{render_to_png, PangoMetrics};

fn render(name: &str, html: &str, css: &str, width: f64) -> (loom_layout::BoxTree, String) {
    let doc = loom_html::parse(html);
    let metrics = PangoMetrics::new();
    let tree = loom_layout::build_and_layout(&doc, css, width, &metrics);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "loom-render-{}-{}-{}.png",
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

#[test]
fn renders_text_to_png() {
    let (tree, path) = render(
        "text",
        "<body><p>hello loom</p></body>",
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
    let font = loom_css::FontSpec {
        size_px: 20.0,
        ..Default::default()
    };
    let w1 = m.text_width("a", &font);
    let w3 = m.text_width("aaa", &font);
    assert!(w3 > w1, "wider text should measure wider: {} vs {}", w3, w1);
    let lh = m.natural_line_height(&font);
    assert!(lh >= 20.0, "line height {} should be >= font size", lh);
}
