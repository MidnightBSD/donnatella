//! Local document handling and subresource access.

use std::process::Command;

/// Render `html` as if it came from `page_url` (or from disk) and return stderr.
fn render(name: &str, page_url: Option<&str>) -> String {
    let dir = std::env::temp_dir().join(format!("donnatella-local-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |f: &str| format!("file://{}", dir.join(f).display());
    std::fs::write(dir.join("linked.css"), "#a { background-image: url(dot.svg) }").unwrap();
    std::fs::write(dir.join("imported.css"), "#b { background-image: url(dot.svg) }").unwrap();
    std::fs::write(
        dir.join("dot.svg"),
        "<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>",
    )
    .unwrap();
    // the url() in each sheet resolves against the page, so point it at disk
    for sheet in ["linked.css", "imported.css"] {
        let css = std::fs::read_to_string(dir.join(sheet)).unwrap().replace("dot.svg", &file("dot.svg"));
        std::fs::write(dir.join(sheet), css).unwrap();
    }
    let html = format!(
        "<link rel=stylesheet href='{}'><style>@import '{}';</style>\
         <style>#c {{ background-image: url({}) }}</style>\
         <div id=a>a</div><div id=b>b</div><div id=c>c</div>",
        file("linked.css"),
        file("imported.css"),
        file("dot.svg"),
    );
    std::fs::write(dir.join("page.html"), html).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"));
    command.env("HOME", &dir).env("XDG_DATA_HOME", &dir).env("XDG_CACHE_HOME", &dir);
    if let Some(url) = page_url {
        command.args(["--url", url]);
    }
    let output = command.arg("--render").arg(dir.join("out.png")).arg(dir.join("page.html")).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(output.status.success(), "{stderr}");
    stderr
}

#[test]
fn a_web_page_cannot_load_local_stylesheets_or_backgrounds() {
    let stderr = render("web", Some("https://example.invalid/"));
    assert!(stderr.contains("[0 images decoded]"), "{stderr}");
    assert!(stderr.contains("linked.css failed]"), "{stderr}");
}

#[test]
fn a_local_page_still_loads_local_stylesheets_and_backgrounds() {
    let stderr = render("disk", None);
    assert!(stderr.contains("[3 images decoded]"), "{stderr}");
}

#[test]
fn local_xhtml_extensions_select_xml_unless_mode_is_explicit() {
    let dir = std::env::temp_dir().join(format!("donnatella-local-xhtml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for extension in ["xhtml", "XHT"] {
        let path = dir.join(format!("page.{extension}"));
        std::fs::write(&path, "<html xmlns='http://www.w3.org/1999/xhtml'><body><P/></body></html>").unwrap();
        for (arguments, tag) in [(&[][..], "<P>"), (&["--mode", "html5"][..], "<p>")] {
            let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
                .args(arguments).arg("--serialize").arg(&path).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains(tag));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scripted_html_parsing_resumes_after_document_write() {
    let dir = std::env::temp_dir().join(format!("donnatella-scripted-html-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("page.html");
    std::fs::write(&path, r#"<!doctype html><body><section><script>
        const observed = [document.getElementById('later') === null];
        document.write('<b id=written>A &am');
        document.write('p; ');
        observed.push(document.getElementById('written').textContent === 'A & ');
        document.write('<scr');
        document.write('ipt>document.write("B"); observed.push(true);</scr' + 'ipt>');
        document.write('</b><');
    </script>i id=later>C</i></section>
    <script>
        document.write('<p>X\r');
        document.write('\nY\rZ</p>');
        console.log('PARSE_RESULT', observed.join(','));
    </script>
    <iframe id="child" srcdoc="<script>document.write('<b>child</b>')</script><i>after</i>"></iframe>
    <script>
        const child = document.getElementById('child');
        child.onload = () => console.log('CHILD_PARSE_RESULT', child.contentDocument.body.innerHTML);
    </script>
    <section id="moving"><script>
        const other = document.implementation.createHTMLDocument('Destination');
        other.body.appendChild(other.adoptNode(document.getElementById('moving')));
    </script></section><p id="continued">Continued</p>
    <select><button><selectedcontent></selectedcontent></button><option><span>choice</span></option></select>
    <script>
        const copy = document.querySelector('selectedcontent span');
        console.log('SELECTED_CONTENT_RESULT', copy.textContent);
    </script>
    <div>Unrelated content</div>
    <script>console.log('SELECTED_CONTENT_IDENTITY', copy === document.querySelector('selectedcontent span'));</script>
    <svg><script>
        document.write('\x3ccircle id="svg-written"/>');
        console.log('SVG_WRITE_PAUSED', document.getElementById('svg-written') === null);
    </script></svg>
    <script>console.log('SVG_WRITE_FINISHED', document.getElementById('svg-written').localName);</script>
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("HOME", &dir).env("XDG_DATA_HOME", &dir).env("XDG_CACHE_HOME", &dir)
        .args(["--run-scripts", "--serialize"]).arg(&path).output().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let html = String::from_utf8(output.stdout).unwrap();
    let console = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{console}");
    assert!(console.contains("PARSE_RESULT true,true,true"), "{console}");
    assert!(console.contains("CHILD_PARSE_RESULT <b>child</b><i>after</i>"), "{console}");
    assert!(console.contains("SELECTED_CONTENT_RESULT choice"), "{console}");
    assert!(console.contains("SELECTED_CONTENT_IDENTITY true"), "{console}");
    assert!(console.contains("SVG_WRITE_PAUSED true"), "{console}");
    assert!(console.contains("SVG_WRITE_FINISHED circle"), "{console}");
    assert!(html.contains("</script>B</b><i id=\"later\">C</i>"), "{html}");
    assert!(html.contains("<p>X\nY\nZ</p>"), "{html}");
    assert!(html.contains("<p id=\"continued\">Continued</p>"), "{html}");
}
