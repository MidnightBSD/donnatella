//! Headless replica of the browser page pipeline for a URL.
fn main() {
    let url = std::env::args().nth(1).unwrap_or_else(|| "https://justjournal.com/".into());
    let r = donnatella_net::fetch(&url).expect("fetch");
    println!("fetched {} bytes ({})", r.body.len(), r.version);
    let html = String::from_utf8_lossy(&r.body).into_owned();
    let mut doc = donnatella_html::parse(&html);
    doc.url = Some(r.final_url.to_string());

    let mut css = String::new();
    for &s in &doc.get_elements_by_tag_name("style") {
        css.push_str(&doc.text_content(s));
    }
    let mut links = Vec::new();
    for &l in &doc.get_elements_by_tag_name("link") {
        if doc.get_attribute(l, "rel").map(|r| r.eq_ignore_ascii_case("stylesheet")).unwrap_or(false) {
            if let Some(href) = doc.get_attribute(l, "href") {
                links.push(href.to_string());
            }
        }
    }
    println!("{} stylesheets", links.len());
    for href in &links {
        let abs = donnatella_net::Url::parse(&doc.url.clone().unwrap()).and_then(|b| b.join(href)).map(|u| u.to_string()).unwrap_or_else(|_| href.clone());
        match donnatella_net::fetch(&abs) {
            Ok(r) => { println!("css {} -> {} bytes", abs, r.body.len()); css.push_str(&String::from_utf8_lossy(&r.body)); }
            Err(e) => println!("css {} ERR {}", abs, e),
        }
    }
    println!("total css {} bytes", css.len());

    let script_srcs: Vec<String> = doc.get_elements_by_tag_name("script").iter()
        .filter_map(|&s| doc.get_attribute(s, "src").map(|x| x.to_string())).collect();
    println!("{} external scripts", script_srcs.len());

    let mut engine = donnatella_js::JsEngine::with_loader(doc, Some(std::rc::Rc::new(|u: &str| {
        match donnatella_net::fetch(u) { Ok(r) => Some(r.body), Err(_) => None }
    }))).expect("engine");
    println!("running scripts...");
    if let Err(e) = engine.run_document_scripts() { println!("script error: {}", e); }
    println!("scripts done, pumping timers");
    let _ = engine.pump_timers();
    let doc = std::mem::replace(&mut *engine.host.doc.borrow_mut(), donnatella_dom::Document::new());
    println!("layout...");
    let metrics = donnatella_render::PangoMetrics::new();
    let tree = donnatella_render::layout_with_pango(&doc, &css, 1024.0, &metrics);
    let h = (tree.root.height.ceil() as i32).max(8);
    println!("render {}x{}...", 1024, h);
    let _surf = donnatella_render::render_to_surface(1024, h, &tree).unwrap();
    println!("DONE");
}
