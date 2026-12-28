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
