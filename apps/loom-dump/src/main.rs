//! loom-dump: parse a document and print its DOM.
//!
//! Usage:
//!   loom-dump [OPTIONS] <file>
//!   cat page.html | loom-dump -
//!
//! Options:
//!   --mode html5|html4|xhtml   parser mode (default: html5)
//!   --serialize                print serialized HTML instead of the tree
//!   --url <url>                set the document URL
//!   --no-scripting             parse with scripting disabled
//!   --render <out.png>         lay out and render the page to a PNG
//!   --css <file.css>           extra author stylesheet for --render
//!   --width <px>               viewport width for --render (default 800)
//!   --run-scripts              execute <script> elements (boa) before output

use loom_dom::{debug_tree, serialize_document, Document};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut mode = "html5".to_string();
    let mut serialize = false;
    let mut url: Option<String> = None;
    let mut scripting = true;
    let mut render: Option<String> = None;
    let mut css_file: Option<String> = None;
    let mut width: f64 = 800.0;
    let mut run_scripts = false;
    let mut file: Option<String> = None;

    while let Some(a) = args.next() {
        match a.as_str() {
            "--mode" => mode = args.next().unwrap_or_else(|| "html5".into()),
            "--serialize" => serialize = true,
            "--url" => url = args.next(),
            "--no-scripting" => scripting = false,
            "--render" => render = args.next(),
            "--css" => css_file = args.next(),
            "--width" => width = args.next().and_then(|s| s.parse().ok()).unwrap_or(800.0),
            "--run-scripts" => run_scripts = true,
            "-h" | "--help" => {
                eprintln!("usage: loom-dump [--mode html5|html4|xhtml] [--serialize] [--url URL] [--no-scripting] [--run-scripts] [--render out.png [--css file.css] [--width px]] <file|->");
                return ExitCode::from(2);
            }
            _ => file = Some(a),
        }
    }

    let Some(path) = file else {
        eprintln!("error: no input file (use - for stdin)");
        return ExitCode::from(2);
    };

    let input = if path == "-" {
        let mut buf = String::new();
        use std::io::Read;
        if std::io::stdin().read_to_string(&mut buf).is_err() {
            eprintln!("error: failed to read stdin");
            return ExitCode::from(1);
        }
        buf
    } else {
        match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {}: {}", path, e);
                return ExitCode::from(1);
            }
        }
    };

    let mut doc: Document = match mode.as_str() {
        "html5" => loom_html::parse(&input),
        "html4" => loom_html::parse_with_mode(&input, loom_html::ParserMode::Html4),
        "xhtml" | "xml" => match loom_xml::parse(&input) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("{}", e);
                return ExitCode::from(1);
            }
        },
        other => {
            eprintln!("error: unknown mode {:?}", other);
            return ExitCode::from(2);
        }
    };
    doc.url = url;
    doc.scripting_enabled = scripting;

    if run_scripts && scripting {
        // run inline <script> elements (no external loader in this CLI)
        let mut engine = match loom_js::JsEngine::new(doc) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("error: js engine init: {}", e);
                return ExitCode::from(1);
            }
        };
        if let Err(e) = engine.run_document_scripts() {
            eprintln!("[script error: {}]", e);
        }
        let _ = engine.pump_timers();
        doc = std::mem::replace(&mut engine.host.doc.borrow_mut(), Document::new());
    }

    if let Some(png) = render {
        // extract inline <style> contents as author CSS, plus --css file
        let mut css = String::new();
        for &style_el in &doc.get_elements_by_tag_name("style") {
            css.push_str(&doc.text_content(style_el));
            css.push('\n');
        }
        if let Some(f) = css_file {
            match std::fs::read_to_string(&f) {
                Ok(s) => css.push_str(&s),
                Err(e) => {
                    eprintln!("error: cannot read css {}: {}", f, e);
                    return ExitCode::from(1);
                }
            }
        }
        let metrics = loom_render::PangoMetrics::new();
        let tree = loom_layout::build_and_layout(&doc, &css, width, &metrics);
        let height = (tree.root.height.ceil() as i32).max(8);
        match loom_render::render_to_png(&png, width as i32, height, &tree) {
            Ok(()) => eprintln!(
                "[rendered {}x{} -> {} ({} bytes of layout, quirks {:?})]",
                width as i32,
                height,
                png,
                tree.root.height,
                doc.quirks_mode
            ),
            Err(e) => {
                eprintln!("error: render failed: {}", e);
                return ExitCode::from(1);
            }
        }
        return ExitCode::SUCCESS;
    }

    if serialize {
        print!("{}", serialize_document(&doc));
    } else {
        print!("{}", debug_tree(&doc));
        eprintln!(
            "[quirks: {:?}, nodes: {}]",
            doc.quirks_mode,
            doc.node_count()
        );
    }
    ExitCode::SUCCESS
}
