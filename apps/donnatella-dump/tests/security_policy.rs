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

#[test]
fn frame_get_form_does_not_follow_a_blocked_redirect() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let allowed = format!("{url}submit");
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
            if path.starts_with("/submit?") {
                stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /denied\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            } else {
                let body = if path == "/" {
                    "<iframe name=result></iframe><form id=f target=result action=/submit><input name=q value=ok></form><script>document.getElementById('f').submit()</script>"
                } else {
                    "<script>console.log('redirect script executed')</script>"
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: form-action {allowed}; frame-src 'self'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        }
        paths
    });
    let dir = std::env::temp_dir().join(format!("donna-form-policy-{}", std::process::id()));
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
    assert_eq!(paths, ["/", "/submit?q=ok"]);
}
