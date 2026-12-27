use donnatella_css::Length;
use donnatella_layout::box_tree::{parse_transform, transform_matrix, ResolvedProps, TransformFn};
use donnatella_layout::{build_and_layout, BoxKind, BoxNode, BoxTree, MockMetrics};

#[test]
fn parses_none_and_translate_forms() {
    assert_eq!(parse_transform("none"), Some(vec![]));
    assert_eq!(
        parse_transform("translate(10px, 20px)"),
        Some(vec![TransformFn::Translate(Length::Px(10.0), Length::Px(20.0))])
    );
    // One-argument translate defaults y to 0
    assert_eq!(
        parse_transform("translate(10px)"),
        Some(vec![TransformFn::Translate(Length::Px(10.0), Length::Px(0.0))])
    );
    assert_eq!(
        parse_transform("translateX(5%)"),
        Some(vec![TransformFn::Translate(Length::Percent(5.0), Length::Px(0.0))])
    );
    assert_eq!(
        parse_transform("translateY(-50%)"),
        Some(vec![TransformFn::Translate(Length::Px(0.0), Length::Percent(-50.0))])
    );
}

#[test]
fn parses_scale_rotate_skew_matrix() {
    assert_eq!(parse_transform("scale(2)"), Some(vec![TransformFn::Scale(2.0, 2.0)]));
    assert_eq!(parse_transform("scale(2, 3)"), Some(vec![TransformFn::Scale(2.0, 3.0)]));
    assert_eq!(parse_transform("scaleX(0.5)"), Some(vec![TransformFn::Scale(0.5, 1.0)]));
    let rotate = parse_transform("rotate(90deg)").unwrap();
    match rotate[0] {
        TransformFn::Rotate(a) => assert!((a - std::f64::consts::FRAC_PI_2).abs() < 1e-9),
        ref other => panic!("expected rotate, got {other:?}"),
    }
    let turn = parse_transform("rotate(0.5turn)").unwrap();
    match turn[0] {
        TransformFn::Rotate(a) => assert!((a - std::f64::consts::PI).abs() < 1e-9),
        ref other => panic!("expected rotate, got {other:?}"),
    }
    assert_eq!(
        parse_transform("matrix(1, 0, 0, 1, 7, 8)"),
        Some(vec![TransformFn::Matrix([1.0, 0.0, 0.0, 1.0, 7.0, 8.0])])
    );
}

#[test]
fn parses_function_lists_and_rejects_invalid() {
    let list = parse_transform("translate(20px, 10px) scale(0.5)").unwrap();
    assert_eq!(list.len(), 2);
    assert!(matches!(list[0], TransformFn::Translate(..)));
    assert!(matches!(list[1], TransformFn::Scale(0.5, 0.5)));
    // Unknown/3D functions and malformed values invalidate the declaration
    assert_eq!(parse_transform("translateZ(10px)"), None);
    assert_eq!(parse_transform("rotate(10)"), None); // unitless non-zero angle
    assert_eq!(parse_transform("matrix(1, 2, 3)"), None);
    assert_eq!(parse_transform("translate(1px"), None);
    assert_eq!(parse_transform("bogus"), None);
}

fn props_with(transform: &str) -> ResolvedProps {
    let mut p = ResolvedProps::default();
    p.transform = parse_transform(transform).unwrap();
    p
}

#[test]
fn translate_matrix_resolves_px_and_percent_against_border_box() {
    // Box at (100, 50), border box 200x80
    let m = transform_matrix(&props_with("translate(10px, 20px)"), 100.0, 50.0, 200.0, 80.0).unwrap();
    assert_eq!(m, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
    // Percentages: x against width, y against height; origin cancels for translate
    let m = transform_matrix(&props_with("translate(-50%, -50%)"), 100.0, 50.0, 200.0, 80.0).unwrap();
    assert_eq!(m, [1.0, 0.0, 0.0, 1.0, -100.0, -40.0]);
}

#[test]
fn rotate_uses_transform_origin_default_center() {
    // 90deg around the center of a 200x80 box at (100, 50): center (200, 90)
    let m = transform_matrix(&props_with("rotate(90deg)"), 100.0, 50.0, 200.0, 80.0).unwrap();
    // [cos, sin, -sin, cos, e, f] with cos=0, sin=1
    assert!((m[0] - 0.0).abs() < 1e-9);
    assert!((m[1] - 1.0).abs() < 1e-9);
    assert!((m[2] + 1.0).abs() < 1e-9);
    assert!((m[3] - 0.0).abs() < 1e-9);
    // A point at the center must map to itself: e/f satisfy
    // center = M * center
    let (cx, cy) = (200.0f64, 90.0f64);
    let px = m[0] * cx + m[2] * cy + m[4];
    let py = m[1] * cx + m[3] * cy + m[5];
    assert!((px - cx).abs() < 1e-6, "center x moved: {px}");
    assert!((py - cy).abs() < 1e-6, "center y moved: {py}");
}

#[test]
fn transform_origin_keyword_and_length_override() {
    let mut p = props_with("rotate(90deg)");
    p.transform_origin = [Length::Px(0.0), Length::Px(0.0)];
    // Origin at the box's top-left (100, 50): that point must stay fixed
    let m = transform_matrix(&p, 100.0, 50.0, 200.0, 80.0).unwrap();
    let px = m[0] * 100.0 + m[2] * 50.0 + m[4];
    let py = m[1] * 100.0 + m[3] * 50.0 + m[5];
    assert!((px - 100.0).abs() < 1e-6, "origin x moved: {px}");
    assert!((py - 50.0).abs() < 1e-6, "origin y moved: {py}");
}

#[test]
fn function_lists_compose_left_to_right() {
    // Zero origin isolates the list composition from origin translation.
    let mut p = props_with("translate(20px, 0px) scale(2)");
    p.transform_origin = [Length::Px(0.0), Length::Px(0.0)];
    // translate(20px) scale(2): scale applies first, then translate, so the
    // translation is NOT scaled (post-multiplication)
    let m = transform_matrix(&p, 0.0, 0.0, 100.0, 100.0).unwrap();
    assert_eq!(m[0], 2.0); // x scale
    assert_eq!(m[4], 20.0); // translation unscaled
    // scale(2) translate(20px): translation IS scaled
    let mut p = props_with("scale(2) translate(20px, 0px)");
    p.transform_origin = [Length::Px(0.0), Length::Px(0.0)];
    let m = transform_matrix(&p, 0.0, 0.0, 100.0, 100.0).unwrap();
    assert_eq!(m[0], 2.0);
    assert_eq!(m[4], 40.0);
}

#[test]
fn no_transform_returns_none() {
    assert_eq!(transform_matrix(&ResolvedProps::default(), 0.0, 0.0, 10.0, 10.0), None);
}

/// Lay out `body` with no built-in body margin in a viewport 600px wide.
fn layout(css: &str, body: &str) -> (donnatella_dom::Document, BoxTree) {
    let doc = donnatella_html::parse(body);
    let css = format!("body {{ margin: 0 }} {css}");
    let tree = build_and_layout(&doc, &css, 600.0, &MockMetrics);
    (doc, tree)
}

fn box_of(tree: &BoxTree, doc: &donnatella_dom::Document, id: &str) -> (f64, f64, f64, f64) {
    fn walk(b: &BoxNode, doc: &donnatella_dom::Document, id: &str) -> Option<(f64, f64, f64, f64)> {
        if b.element.is_some_and(|e| doc.get_attribute(e, "id") == Some(id))
            && !matches!(b.kind, BoxKind::TextRun | BoxKind::Line | BoxKind::AnonymousBlock)
        {
            return Some((b.x, b.y, b.width, b.height));
        }
        for child in &b.children {
            if let Some(found) = walk(child, doc, id) {
                return Some(found);
            }
        }
        None
    }
    walk(&tree.root, doc, id).expect("box not found")
}

#[test]
fn transforms_do_not_affect_layout_positions() {
    // Documented deviation: transforms are paint-time only, so the layout
    // box stays at its untransformed position.
    let body = "<div id='a' style='width: 100px; height: 50px'>x</div>\
                <div id='b' style='width: 100px; height: 50px; transform: translate(500px, 500px)'>y</div>";
    let (doc, tree) = layout("", body);
    let (ax, ay, _, _) = box_of(&tree, &doc, "a");
    let (bx, by, _, _) = box_of(&tree, &doc, "b");
    assert_eq!(ax, bx, "transform must not move the layout box horizontally");
    assert!(by > ay, "b stacks below a normally");
    assert!(by - ay < 200.0, "b must not be pushed 500px down by its transform");
}
