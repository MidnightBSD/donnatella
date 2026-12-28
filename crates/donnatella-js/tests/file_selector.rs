use donnatella_js::JsEngine;

#[test]
fn file_selector_computed_style_is_live_and_supports_the_standard_selector() {
    let doc = donnatella_html::parse("<!doctype html><style id=s>#f::file-selector-button, #other::file-selector-button { color:green; width:80px }</style><input id=f type=file><div id=other></div>");
    let mut engine = JsEngine::new(doc).unwrap();
    let value = engine.eval(r#"
        const f = document.getElementById('f');
        const style = getComputedStyle(f, '::file-selector-button');
        const before = [CSS.supports('selector(::file-selector-button)'), style.color,
            getComputedStyle(document.getElementById('other'), '::file-selector-button').color,
            getComputedStyle(f, '::-webkit-file-upload-button').length];
        document.getElementById('s').textContent = '#f::file-selector-button { color:blue; width:90px }';
        JSON.stringify([before, style.color, style.width]);
    "#).unwrap();
    assert_eq!(value.to_string(&mut engine.ctx).unwrap().to_std_string_escaped(),
        "[[true,\"rgb(0, 128, 0)\",\"rgb(0, 128, 0)\",0],\"rgb(0, 0, 255)\",\"90px\"]");
}
