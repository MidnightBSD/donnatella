//! Verify HTTP response policies through the real parser and script engine.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

fn run(name: &str, headers: &str, html: &str) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len());
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        stream.write_all(response.as_bytes()).unwrap();
    });
    let dir = std::env::temp_dir().join(format!("donna-policy-{name}-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("XDG_DATA_HOME", &dir)
        .env("XDG_CACHE_HOME", &dir)
        .args(["--run-scripts", "--fetch", &url])
        .output()
        .unwrap();
    worker.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let console = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{console}");
    console
}

#[test]
fn response_and_meta_policies_both_apply_to_parser_scripts() {
    let output = run(
        "meta",
        "Content-Security-Policy: script-src 'nonce-abc' 'nonce-def'\r\n",
        r#"<head><meta http-equiv="Content-Security-Policy" content="script-src 'nonce-abc' 'nonce-ghi'">
        <script nonce=abc>console.log('both')</script>
        <script nonce=def>console.log('header-only')</script>
        <script nonce=ghi>console.log('meta-only')</script>
        <script>console.log('neither')</script></head>"#,
    );
    assert!(output.contains("[console.log] both"), "{output}");
    for denied in ["header-only", "meta-only", "neither"] {
        assert!(
            !output.contains(&format!("[console.log] {denied}")),
            "{output}"
        );
    }
}

#[test]
fn report_only_does_not_disable_scripts() {
    let output = run(
        "report",
        "Content-Security-Policy-Report-Only: default-src 'none'\r\n",
        "<script>console.log('running')</script>",
    );
    assert!(output.contains("[console.log] running"), "{output}");
}

#[test]
fn frame_response_policy_is_checked_before_child_script_runs() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        server.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut paths = Vec::new();
        while paths.len() < 4 && std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = server.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
            }
            let request = String::from_utf8(bytes).unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            paths.push(path.to_owned());
            let header = match path {
                "/" => "",
                "/deny" => "X-Frame-Options: DENY\r\n",
                "/ancestors" => "Content-Security-Policy: frame-ancestors 'none'\r\n",
                "/allow" => "X-Frame-Options: SAMEORIGIN\r\n",
                _ => panic!("unexpected path {path}"),
            };
            let body = if path == "/" {
                "<iframe src=/deny></iframe><iframe src=/ancestors></iframe><iframe src=/allow></iframe>".to_owned()
            } else {
                format!(
                    "<script>parent.document.body.setAttribute('data-{}','loaded')</script>",
                    &path[1..]
                )
            };
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        paths
    });
    let dir = std::env::temp_dir().join(format!("donna-frame-policy-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("XDG_DATA_HOME", &dir)
        .env("XDG_CACHE_HOME", &dir)
        .args(["--run-scripts", "--serialize", "--fetch", &url])
        .output()
        .unwrap();
    let paths = worker.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(paths, ["/", "/deny", "/ancestors", "/allow"]);
    let document = String::from_utf8_lossy(&output.stdout);
    assert!(document.contains("data-allow=\"loaded\""), "{document}");
    assert!(
        !document.contains("data-deny") && !document.contains("data-ancestors"),
        "{document}"
    );
}

#[test]
fn nonce_allows_inline_code_without_enabling_handlers_or_eval() {
    let output = run(
        "eval",
        "Content-Security-Policy: default-src 'none'; script-src 'nonce-test'\r\n",
        r#"<button id=b onclick="console.log('handler')">Click</button>
        <script nonce=test>
          document.getElementById('b').click();
          try { eval("console.log('eval')") } catch (e) { console.log('direct:'+e.name) }
          try { new Function("console.log('constructor')")() } catch (e) { console.log('function:'+e.name) }
          console.log('done');
        </script>"#,
    );
    assert!(output.contains("[console.log] done"), "{output}");
    assert!(
        output.contains("[console.log] direct:EvalError"),
        "{output}"
    );
    assert!(
        output.contains("[console.log] function:EvalError"),
        "{output}"
    );
    for denied in ["eval", "constructor", "handler"] {
        assert!(
            !output.contains(&format!("[console.log] {denied}")),
            "{output}"
        );
    }
}

#[test]
fn style_and_base_use_document_policy() {
    let output = run(
        "style",
        "Content-Security-Policy: base-uri 'none'; style-src 'nonce-css'\r\n",
        r#"<base href="https://other.example/"><style nonce=css>#b { width: 42px }</style>
        <style>#b { width: 100px }</style><div id=b style="width:200px"></div>
        <script>console.log(getComputedStyle(document.getElementById('b')).width);
        console.log(document.baseURI.includes('other.example'))</script>"#,
    );
    assert!(output.contains("[console.log] 42px"), "{output}");
    assert!(output.contains("[console.log] false"), "{output}");
}

#[test]
fn response_sandbox_controls_parser_scripts_and_request_submit() {
    let html = r#"<form id=f></form><script>
      console.log('script-active');
      const form = document.getElementById('f');
      form.addEventListener('submit', e => { e.preventDefault(); console.log('submit-active') });
      form.requestSubmit();
    </script>"#;
    for (name, tokens, scripts, forms) in [
        ("denied", "", false, false),
        ("scripts", "allow-scripts", true, false),
        ("both", "allow-scripts allow-forms", true, true),
    ] {
        let output = run(
            name,
            &format!("Content-Security-Policy: sandbox {tokens}\r\n"),
            html,
        );
        assert_eq!(
            output.contains("[console.log] script-active"),
            scripts,
            "{output}"
        );
        assert_eq!(
            output.contains("[console.log] submit-active"),
            forms,
            "{output}"
        );
    }
}

#[test]
fn response_sandbox_isolates_origin_and_site_storage() {
    let html = r#"<script>
      document.cookie = 'test=1';
      localStorage.setItem('test', 'yes');
      console.log('opaque=' + (window.origin === 'null'));
      console.log('cookie=' + document.cookie.includes('test=1'));
      console.log('storage=' + (localStorage.getItem('test') === 'yes'));
    </script>"#;
    for (name, tokens, opaque) in [
        ("opaque", "allow-scripts", true),
        ("tuple", "allow-scripts allow-same-origin", false),
    ] {
        let output = run(
            name,
            &format!("Content-Security-Policy: sandbox {tokens}\r\n"),
            html,
        );
        for (key, expected) in [
            ("opaque", opaque),
            ("cookie", !opaque),
            ("storage", !opaque),
        ] {
            assert!(
                output.contains(&format!("[console.log] {key}={expected}")),
                "{output}"
            );
        }
    }
}

fn run_with_resources(
    name: &str,
    respond: impl Fn(&str, &str, &mut std::net::TcpStream) + Send + 'static,
) -> (Vec<String>, String) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let base = url.clone();
    let (done, stop) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        server.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut paths = Vec::new();
        while std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = server.accept() else {
                if stop.try_recv().is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            paths.push(path.to_owned());
            respond(&base, path, &mut stream);
        }
        paths
    });
    let dir = std::env::temp_dir().join(format!("donna-{name}-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("XDG_DATA_HOME", &dir)
        .env("XDG_CACHE_HOME", &dir)
        .args(["--run-scripts", "--fetch", &url])
        .output()
        .unwrap();
    let _ = done.send(());
    let paths = worker.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (paths, String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn frame_get_form_does_not_follow_a_blocked_redirect() {
    let (paths, _) = run_with_resources("form-policy", |base, path, stream| {
        if path.starts_with("/submit?") {
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /denied\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        } else {
            let body = if path == "/" {
                "<iframe name=result></iframe><form id=f target=result action=/submit><input name=q value=ok></form><script>document.getElementById('f').submit()</script>"
            } else {
                "<script>console.log('redirect script executed')</script>"
            };
            let allowed = format!("{base}submit");
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: form-action {allowed}; frame-src 'self'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    assert_eq!(paths, ["/", "/submit?q=ok"]);
}

fn script_page(name: &str, policy: &'static str, html: &'static str) -> (Vec<String>, String) {
    run_with_resources(name, move |_, path, stream| {
        if path == "/redirect" {
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /final.js\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            return;
        }
        let (kind, body) = match path {
            "/" => ("text/html", html.to_string()),
            "/module.js" => (
                "text/javascript",
                "import './dependency.js';console.log('module-ok')".into(),
            ),
            _ => ("text/javascript", format!("console.log('loaded {path}')")),
        };
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Security-Policy: {policy}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    })
}

#[test]
fn strict_dynamic_distinguishes_parser_scripts_and_dependencies() {
    let (mut paths, console) = script_page(
        "strict",
        "script-src 'nonce-Yes' 'strict-dynamic' 'unsafe-inline' 'self'",
        r#"
        <body><script src=/untrusted.js></script>
        <script nonce=yes src=/wrong.js></script>
        <script>console.log('untrusted inline')</script>
        <script nonce=Yes src=/redirect></script>
        <script nonce=Yes type=module src=/module.js></script>
        <script nonce=Yes>
          document.write('<script src=/written.js><' + '/script>');
          const child = document.createElement('script');
          child.src = '/dynamic.js';
          document.body.appendChild(child);
        </script>"#,
    );
    paths.sort();
    assert_eq!(
        paths,
        [
            "/",
            "/dependency.js",
            "/dynamic.js",
            "/final.js",
            "/module.js",
            "/redirect"
        ],
        "{console}"
    );
    for marker in [
        "loaded /final.js",
        "loaded /dynamic.js",
        "loaded /dependency.js",
        "module-ok",
    ] {
        assert!(console.contains(marker), "{console}");
    }
    assert!(!console.contains("untrusted inline"), "{console}");
}

#[test]
fn external_nonce_is_request_local_and_cannot_override_other_policies() {
    let (paths, console) = script_page(
        "external-nonce",
        "script-src 'nonce-a', script-src 'nonce-b' 'self'",
        r#"
        <script nonce=a crossorigin src=/redirect></script>
        <script nonce=b src=/denied.js></script>
        <script src=/redirect></script>"#,
    );
    assert_eq!(paths, ["/", "/redirect", "/final.js"], "{console}");
    assert!(console.contains("loaded /final.js"), "{console}");
}

#[test]
fn nonce_property_authorizes_only_the_prepared_dynamic_script() {
    let (paths, console) = script_page(
        "property-nonce",
        "script-src 'nonce-ok'",
        r#"
        <body><script nonce=ok>
          const template = document.createElement('script');
          template.nonce = 'ok';
          if (template.getAttribute('nonce') === null) console.log('private-property');
          const good = template.cloneNode(false);
          good.src = '/allowed.js';
          document.body.appendChild(good);
          good.nonce = 'wrong';
          const bad = document.createElement('script');
          bad.src = '/denied.js';
          document.body.appendChild(bad);
          bad.nonce = 'ok';
        </script>"#,
    );
    assert_eq!(paths, ["/", "/allowed.js"], "{console}");
    assert!(console.contains("private-property"), "{console}");
    assert!(console.contains("loaded /allowed.js"), "{console}");
}

#[test]
fn header_nonces_authorize_scripts_and_styles_without_matching_value_selectors() {
    let output = run(
        "hidden-nonce",
        "Content-Security-Policy: script-src 'nonce-secret'; style-src 'nonce-secret'\r\n",
        r#"<style id=sheet nonce=secret>
          #probe { width: 10px }
          #probe[nonce] { width: 42px }
          #probe[nonce^="sec"] { width: 100px }
        </style>
        <div id=probe nonce=secret></div>
        <script id=run nonce=secret>
          for (const id of ['sheet', 'probe', 'run']) {
            const node = document.getElementById(id);
            if (node.nonce !== 'secret' || node.getAttribute('nonce') !== '') throw Error(id);
          }
          if (document.querySelector('[nonce^="sec"]')) throw Error('selector leak');
          console.log('hidden-width=' + getComputedStyle(document.getElementById('probe')).width);
        </script>"#,
    );
    assert!(
        output.contains("[console.log] hidden-width=42px"),
        "{output}"
    );
}

#[test]
fn only_header_policies_hide_nonces_on_connection() {
    let page = r#"<meta http-equiv="Content-Security-Policy" content="script-src 'nonce-ok'">
        <body><script nonce=ok>
          const div = document.createElement('div');
          div.setAttribute('nonce', 'markup');
          div.nonce = 'property';
          if (div.getAttribute('nonce') !== 'markup') throw Error('detached');
          document.body.appendChild(div);
          if (div.nonce !== 'property') throw Error('lost property');
          console.log('connected=[' + div.getAttribute('nonce') + ']');
          div.removeAttribute('nonce');
          if (div.nonce === '') console.log('cleared');
        </script>"#;
    for (name, header, expected) in [
        ("meta-only", "", "connected=[markup]"),
        (
            "report-nonce",
            "Content-Security-Policy-Report-Only: script-src 'none'\r\n",
            "connected=[]",
        ),
    ] {
        let output = run(name, header, page);
        assert!(output.contains(expected), "{output}");
        assert!(output.contains("[console.log] cleared"), "{output}");
    }
}

#[test]
fn image_cors_modes_stay_separate_for_events_and_canvas() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let image_origin = format!("http://{}", server.local_addr().unwrap());
    let page_origin = "http://127.0.0.1:1";
    let (done, stop) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        server.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut requests = Vec::new();
        while std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = server.accept() else {
                if stop.try_recv().is_ok() { break; }
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            let origin = request.lines().find_map(|header| {
                let (name, value) = header.split_once(':')?;
                name.eq_ignore_ascii_case("origin").then(|| value.trim())
            });
            requests.push((path.to_owned(), origin.map(str::to_owned)));
            let cors = match path {
                "/plain.svg" => String::new(),
                "/shared.svg" => "Access-Control-Allow-Origin: *\r\n".to_owned(),
                "/credentialed.svg" => format!("Access-Control-Allow-Origin: {page_origin}\r\nAccess-Control-Allow-Credentials: true\r\n"),
                _ => panic!("unexpected image path {path}"),
            };
            let body = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1" fill="red"/></svg>"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nCache-Control: no-store\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        requests
    });

    let directory = std::env::temp_dir().join(format!("donna-image-cors-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let markup_path = directory.join("images.html");
    std::fs::write(&markup_path, format!(r#"<body><script>
        function image(label, path, mode) {{
            const img = new Image();
            if (mode !== null) img.crossOrigin = mode;
            img.onload = () => {{
                const canvas = document.createElement("canvas");
                const context = canvas.getContext("2d");
                context.drawImage(img, 0, 0);
                try {{
                    console.log(label + "-" + context.getImageData(0, 0, 1, 1).data[0]);
                }} catch (e) {{
                    console.log(label + "-" + e.name);
                }}
            }};
            img.onerror = () => console.log(label + "-error");
            img.src = "{image_origin}" + path;
            document.body.appendChild(img);
        }}
        image("plain", "/plain.svg", null);
        image("missing", "/plain.svg", "anonymous");
        image("anonymous", "/shared.svg", "anonymous");
        image("bad-credentials", "/shared.svg", "use-credentials");
        image("credentials", "/credentialed.svg", "use-credentials");
        </script>"#)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("XDG_DATA_HOME", &directory)
        .env("XDG_CACHE_HOME", &directory)
        .args(["--run-scripts", "--url", page_origin])
        .arg(&markup_path)
        .output()
        .unwrap();
    let _ = done.send(());
    let requests = worker.join().unwrap();
    let _ = std::fs::remove_dir_all(directory);

    let console = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{console}");
    for message in [
        "plain-SecurityError",
        "missing-error",
        "anonymous-255",
        "bad-credentials-error",
        "credentials-255",
    ] {
        assert!(console.contains(&format!("[console.log] {message}")), "{console}");
    }
    assert!(requests.contains(&("/plain.svg".to_owned(), None)));
    assert!(requests.contains(&("/plain.svg".to_owned(), Some(page_origin.to_owned()))));
    assert_eq!(requests.iter().filter(|(path, _)| path == "/shared.svg").count(), 2);
}

#[test]
fn stylesheet_cors_controls_cssom_and_cross_origin_integrity() {
    const CSS: &str = ".target { color: red }";
    const INTEGRITY: &str = "sha384-f4IJY1/A5QwLyEOPWFL8LGhiCwGVNa6SFmeBoown24QRW1YG5Rohm12f74WQ57eJ";
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let style_origin = format!("http://{}", server.local_addr().unwrap());
    let page_origin = "http://127.0.0.1:1";
    let (done, stop) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        server.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut requests = Vec::new();
        while std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = server.accept() else {
                if stop.try_recv().is_ok() { break; }
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            let origin = request.lines().find_map(|header| {
                let (name, value) = header.split_once(':')?;
                name.eq_ignore_ascii_case("origin").then(|| value.trim())
            });
            requests.push((path.to_owned(), origin.map(str::to_owned)));
            let cors = match path {
                "/shared.css" | "/wrong-integrity.css" => "Access-Control-Allow-Origin: *\r\n",
                "/denied.css" => "",
                _ => panic!("unexpected stylesheet request {path}"),
            };
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nCache-Control: no-store\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n{CSS}", CSS.len()).unwrap();
        }
        requests
    });

    let directory = std::env::temp_dir().join(format!("donna-style-cors-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let markup_path = directory.join("styles.html");
    std::fs::write(&markup_path, format!(r#"
        <link id=plain rel=stylesheet href={style_origin}/shared.css>
        <link id=opaqueSRI rel=stylesheet href={style_origin}/shared.css integrity="{INTEGRITY}">
        <link id=valid rel=stylesheet href={style_origin}/shared.css crossorigin integrity="{INTEGRITY}">
        <link id=denied rel=stylesheet href={style_origin}/denied.css crossorigin integrity="{INTEGRITY}">
        <link id=mismatch rel=stylesheet href={style_origin}/wrong-integrity.css crossorigin integrity="sha384-{mismatch}">
        <p class=target>styled</p>
        <script>
            function check(id) {{
                const sheet = document.getElementById(id).sheet;
                if (!sheet) {{ console.log(id + "-missing"); return; }}
                try {{ console.log(id + "-" + sheet.cssRules.length); }}
                catch (e) {{ console.log(id + "-" + e.name); }}
            }}
            for (const id of ["plain", "opaqueSRI", "valid", "denied", "mismatch"]) check(id);
        </script>
    "#, mismatch = "A".repeat(64))).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("XDG_DATA_HOME", &directory)
        .env("XDG_CACHE_HOME", &directory)
        .args(["--run-scripts", "--url", page_origin])
        .arg(&markup_path)
        .output()
        .unwrap();
    let _ = done.send(());
    let requests = worker.join().unwrap();
    let _ = std::fs::remove_dir_all(directory);

    let console = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{console}");
    for expected in [
        "plain-SecurityError",
        "opaqueSRI-missing",
        "valid-1",
        "denied-missing",
        "mismatch-missing",
    ] {
        assert!(console.contains(&format!("[console.log] {expected}")), "{console}");
    }
    assert!(requests.contains(&("/shared.css".to_owned(), None)));
    assert!(requests.contains(&("/shared.css".to_owned(), Some(page_origin.to_owned()))));
    assert_eq!(requests.iter().filter(|(path, _)| path == "/shared.css").count(), 2);
}

#[test]
fn report_only_delivers_an_event_and_a_credentialless_post() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        server.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        while std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = server.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
            let mut request = vec![];
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let headers = String::from_utf8(request).unwrap().to_ascii_lowercase();
            if headers.starts_with("post /report ") {
                let length = headers.lines().find_map(|line| line.strip_prefix("content-length: ")).unwrap();
                let mut body = vec![0; length.parse().unwrap()];
                stream.read_exact(&mut body).unwrap();
                write!(stream, "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").unwrap();
                assert!(headers.contains("content-type: application/csp-report"));
                assert!(!headers.contains("\r\ncookie:"));
                return String::from_utf8(body).unwrap();
            }
            let html = r#"<script>document.addEventListener("securitypolicyviolation", e => console.log("observed:" + e.disposition + ":" + e.blockedURI)); console.log("ran");</script>"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy-Report-Only: script-src 'none'; report-uri /report\r\nSet-Cookie: private=1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len()).unwrap();
        }
        panic!("no report received");
    });
    let dir = std::env::temp_dir().join(format!("donna-report-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_donnatella-dump"))
        .env("XDG_DATA_HOME", &dir)
        .env("XDG_CACHE_HOME", &dir)
        .args(["--run-scripts", "--fetch", &url])
        .output().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let console = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && console.contains("[console.log] ran"), "{console}");
    assert!(console.contains("observed:report:inline"), "{console}");
    let body = worker.join().unwrap();
    assert!(body.contains("\"blocked-uri\":\"inline\"") && body.contains("\"disposition\":\"report\""), "{body}");
}
