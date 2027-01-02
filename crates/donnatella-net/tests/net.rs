//! Integration tests for donnatella-net: in-process HTTP servers over TCP, TLS
//! (self-signed via rcgen), HTTP/2 (h2c and ALPN) and HTTP/3 (quinn).

#![allow(deprecated)] // rustls ring provider deprecation (no PQ) is fine here

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use donnatella_net::client::{fetch, fetch_with, fetch_with_version, Client};
use donnatella_net::http1::Version;
use donnatella_net::{post_with, Error};
use donnatella_net::sync_io::BlockingIo;
use donnatella_net::url::Url;

/// Spawn a one-shot HTTP/1.x server that replies with `response` to the
/// first request, then closes. Returns the base URL.
fn spawn_http1_server(response: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf); // read request (may be partial; fine)
        sock.write_all(response.as_bytes()).unwrap();
        sock.flush().unwrap();
    });
    format!("http://127.0.0.1:{}/", port)
}

#[test]
fn http11_over_tcp() {
    let base = spawn_http1_server(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 11\r\n\r\nhello world",
    );
    let resp = fetch_with(&Client::default(), &format!("{}page", base)).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.version, "HTTP/1.1");
    assert_eq!(resp.body, b"hello world");
    assert_eq!(resp.header("content-type"), Some("text/html"));
    assert_eq!(resp.final_url.path, "/page");
}

#[test]
fn http11_chunked_over_tcp() {
    let base = spawn_http1_server(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
    );
    let resp = fetch_with(&Client::default(), &base).unwrap();
    assert_eq!(resp.body, b"hello world");
}

#[test]
fn response_body_limit_applies_before_http1_allocation() {
    let client = Client { max_response_bytes: Some(5), ..Default::default() };
    for reply in [
        "HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n",
        "HTTP/1.0 200 OK\r\n\r\nabcdef",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3fffffff\r\n",
    ] {
        let url = spawn_http1_server(reply);
        assert!(matches!(fetch_with(&client, &url), Err(Error::ResponseTooLarge)), "{reply}");
    }
    let url = spawn_http1_server("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabcde");
    assert_eq!(fetch_with(&client, &url).unwrap().body, b"abcde");
    assert!(matches!(fetch_with(&client, "data:,abcdef"), Err(Error::ResponseTooLarge)));
}

#[test]
fn response_body_limit_applies_to_decompressed_bytes() {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&[b'x'; 4096]).unwrap();
    let body = gzip.finish().unwrap();
    assert!(body.len() < 256);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        capture_request(&mut stream);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
        stream.write_all(&body).unwrap();
    });
    let client = Client { max_response_bytes: Some(256), ..Default::default() };
    assert!(matches!(fetch_with(&client, &url), Err(Error::ResponseTooLarge)));
    server.join().unwrap();
}

#[test]
fn http10_over_tcp() {
    let base = spawn_http1_server("HTTP/1.0 200 OK\r\nContent-Length: 4\r\n\r\n1.0!");
    let resp = fetch_with_version(&base, Version::Http10).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.version, "HTTP/1.0");
    assert_eq!(resp.body, b"1.0!");
}

#[test]
fn http09_over_tcp() {
    let base = spawn_http1_server("raw 0.9 body\n");
    let resp = fetch_with_version(&base, Version::Http09).unwrap();
    assert_eq!(resp.version, "HTTP/0.9");
    assert_eq!(resp.body, b"raw 0.9 body\n");
}

struct CapturedRequest {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn capture_request(stream: &mut impl Read) -> CapturedRequest {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let line = line.trim_end().to_owned();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).unwrap(), 0, "incomplete request");
        if header == "\r\n" {
            break;
        }
        let (name, value) = header.split_once(':').expect("request header");
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    let mut captured = CapturedRequest { line, headers, body: Vec::new() };
    let length = captured.header("Content-Length").map_or(0, |v| v.parse().unwrap());
    captured.body.resize(length, 0);
    reader.read_exact(&mut captured.body).unwrap();
    captured
}

fn post_test_client() -> Client {
    Client {
        timeout: Some(Duration::from_secs(3)),
        ..Default::default()
    }
}

#[test]
fn post_sends_content_and_uses_the_cookie_jar() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/form?existing=1#fragment", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let request = capture_request(&mut stream);
        stream.write_all(
            b"HTTP/1.1 103 Early Hints\r\nLink: </style.css>; rel=preload\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\nSet-Cookie: SID=after; Path=/\r\n\r\nok",
        ).unwrap();
        request
    });
    let store = Arc::new(donnatella_storage::Store::in_memory().unwrap());
    store.store_set_cookie(&url, "SID=before; Path=/");
    let client = Client {
        cookies: Some(store.clone()),
        ..post_test_client()
    };
    let content_type = "multipart/form-data; boundary=demo";
    let body = b"--demo\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\n\x00\xff\r\n--demo--\r\n";
    let response = post_with(&client, &url, content_type, body).unwrap();
    let captured = server.join().unwrap();
    assert_eq!(captured.line, "POST /form?existing=1 HTTP/1.1");
    assert_eq!(captured.header("Content-Type"), Some(content_type));
    assert_eq!(captured.header("Content-Length").unwrap().parse::<usize>().unwrap(), body.len());
    assert_eq!(captured.header("Cookie"), Some("SID=before"));
    assert_eq!(captured.body, body);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"ok");
    assert_eq!(store.cookie_header(&url).as_deref(), Some("SID=after"));
}

#[test]
fn post_redirects_rewrite_or_preserve_the_body_according_to_status() {
    const BODY: &[u8] = b"query=example+term";
    const CONTENT_TYPE: &str = "application/x-www-form-urlencoded";
    for status in [301, 302, 303, 307, 308] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/form/start", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            first.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let first_request = capture_request(&mut first);
            write!(
                first,
                "HTTP/1.1 {status} Redirect\r\nLocation: finish\r\nSet-Cookie: sid=redirect; Path=/\r\nContent-Length: 0\r\n\r\n",
            ).unwrap();
            let (mut next, _) = listener.accept().unwrap();
            next.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let final_request = capture_request(&mut next);
            next.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
            (first_request, final_request)
        });
        let client = Client {
            cookies: Some(Arc::new(donnatella_storage::Store::in_memory().unwrap())),
            ..post_test_client()
        };
        let response = post_with(&client, &url, CONTENT_TYPE, BODY).unwrap();
        let (first, redirected) = server.join().unwrap();
        assert_eq!(first.line, "POST /form/start HTTP/1.1");
        assert_eq!(first.body, BODY);
        assert_eq!(redirected.header("Cookie"), Some("sid=redirect"));
        if matches!(status, 307 | 308) {
            assert_eq!(redirected.line, "POST /form/finish HTTP/1.1");
            assert_eq!(redirected.header("Content-Type"), Some(CONTENT_TYPE));
            assert_eq!(redirected.header("Content-Length").unwrap().parse::<usize>().unwrap(), BODY.len());
            assert_eq!(redirected.body, BODY);
        } else {
            assert_eq!(redirected.line, "GET /form/finish HTTP/1.1");
            assert_eq!(redirected.header("Content-Type"), None);
            assert_eq!(redirected.header("Content-Length"), None);
            assert!(redirected.body.is_empty());
        }
        assert_eq!(response.final_url.path, "/form/finish");
        assert_eq!(response.body, b"ok");
    }
}

#[test]
fn post_with_an_empty_body_gets_content_length_zero() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/empty", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let request = capture_request(&mut stream);
        stream.write_all(b"HTTP/1.0 204 No Content\r\n\r\n").unwrap();
        // A correctly framed 204 returns before the server closes the stream.
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        request
    });
    let client = Client { forced_version: Some(Version::Http10), ..post_test_client() };
    let response = post_with(&client, &url, "application/x-www-form-urlencoded", b"").unwrap();
    assert_eq!(response.status, 204);
    assert!(response.body.is_empty());
    let request = server.join().unwrap();
    assert_eq!(request.line, "POST /empty HTTP/1.0");
    assert_eq!(request.header("Content-Length"), Some("0"));
}

#[test]
fn post_protocol_failure_is_returned_without_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/fault", listener.local_addr().unwrap());
    let server_listener = listener.try_clone().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = server_listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let request = capture_request(&mut stream);
        stream.write_all(b"invalid response\r\n").unwrap();
        request
    });
    let error = post_with(&post_test_client(), &url, "text/plain", b"already-received").unwrap_err();
    assert!(matches!(error, Error::Io(ref e) if e.kind() == std::io::ErrorKind::InvalidData));
    let request = server.join().unwrap();
    assert_eq!(request.line, "POST /fault HTTP/1.1");
    assert_eq!(request.body, b"already-received");
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}

#[test]
fn post_rejects_invalid_content_type_and_non_http_redirects() {
    let error = post_with(
        &post_test_client(),
        "http://127.0.0.1:0/",
        "text/plain\n",
        b"invalid",
    ).unwrap_err();
    assert!(matches!(error, Error::Http(_)));
    let base = spawn_http1_server(
        "HTTP/1.1 303 See Other\r\nLocation: file:///tmp/form-redirect\r\nContent-Length: 0\r\n\r\n",
    );
    let error = post_with(&post_test_client(), &base, "text/plain", b"").unwrap_err();
    assert!(matches!(error, Error::UnsupportedScheme(scheme) if scheme == "file"));
}

#[test]
fn redirect_followed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.starts_with("GET /final") {
                sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nend")
                    .unwrap();
            } else {
                sock.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\n\r\n",
                )
                .unwrap();
            }
            sock.flush().unwrap();
        }
    });
    let resp = fetch_with(&Client::default(), &format!("http://127.0.0.1:{}/start", port)).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"end");
    assert_eq!(resp.final_url.path, "/final");
    assert!(!resp.crossed_origin);
}

#[test]
fn redirect_remembers_an_origin_change_even_when_the_final_origin_matches() {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let first_addr = first.local_addr().unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let other_addr = other.local_addr().unwrap();
    let first_server = thread::spawn(move || {
        let (mut start, _) = first.accept().unwrap();
        let request = capture_request(&mut start);
        assert_eq!(request.line, "GET /start HTTP/1.1");
        assert_eq!(request.header("Referer"), Some(format!("http://{first_addr}/source?q=1").as_str()));
        write!(start, "HTTP/1.1 302 Found\r\nLocation: http://{other_addr}/hop\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
        let (mut end, _) = first.accept().unwrap();
        let request = capture_request(&mut end);
        assert_eq!(request.line, "GET /end HTTP/1.1");
        assert_eq!(request.header("Referer"), Some(format!("http://{first_addr}/").as_str()));
        end.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
    });
    let other_server = thread::spawn(move || {
        let (mut hop, _) = other.accept().unwrap();
        let request = capture_request(&mut hop);
        assert_eq!(request.line, "GET /hop HTTP/1.1");
        assert_eq!(request.header("Referer"), Some(format!("http://{first_addr}/").as_str()));
        write!(hop, "HTTP/1.1 302 Found\r\nLocation: http://{first_addr}/end\r\nContent-Length: 0\r\n\r\n").unwrap();
    });
    let start = format!("http://{first_addr}/start");
    let client = Client {
        referer: Some(format!("http://{first_addr}/source?q=1#fragment")),
        ..post_test_client()
    };
    let response = donnatella_net::fetch_http_with(&client, &start).unwrap();
    assert!(response.final_url.same_http_origin(&Url::parse(&start).unwrap()));
    assert!(response.crossed_origin);
    assert_eq!(response.body, b"ok");
    first_server.join().unwrap();
    other_server.join().unwrap();
}

#[test]
fn redirect_policies_pick_the_last_token_and_keep_suppression_request_local() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let source = format!("http://{address}/source?q=1");
    let expected = source.clone();
    let server = thread::spawn(move || {
        for (path, referer, response) in [
            ("/start", Some(expected.as_str()),
                "HTTP/1.1 302 Found\r\nLocation: /continue\r\nReferrer-Policy: origin\r\nreferrer-policy: no-referrer, future-policy\r\n"),
            ("/continue", None,
                "HTTP/1.1 302 Found\r\nLocation: /end\r\nReferrer-Policy: unsafe-url\r\n"),
            ("/end", None, "HTTP/1.1 200 OK\r\n"),
            ("/independent", Some(expected.as_str()), "HTTP/1.1 200 OK\r\n"),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let request = capture_request(&mut stream);
            assert_eq!(request.line, format!("GET {path} HTTP/1.1"));
            assert_eq!(request.header("Referer"), referer, "{path}");
            write!(stream, "{response}Connection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
        }
    });
    let client = Client {
        referer: Some(format!("{source}#not-sent")),
        ..post_test_client()
    };
    let fetch = |path| donnatella_net::fetch_http_with(&client, &format!("http://{address}{path}"));
    assert_eq!(fetch("/start").unwrap().final_url.path, "/end");
    assert_eq!(fetch("/independent").unwrap().status, 200);
    server.join().unwrap();
}

#[test]
fn redirect_relative_location() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.starts_with("GET /a/b") {
                sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
            } else {
                // relative redirect: "b" resolves against /a/ -> /a/b
                sock.write_all(
                    b"HTTP/1.1 301 Moved\r\nLocation: b\r\nContent-Length: 0\r\n\r\n",
                )
                .unwrap();
            }
            sock.flush().unwrap();
        }
    });
    let resp =
        fetch_with(&Client::default(), &format!("http://127.0.0.1:{}/a/", port)).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.final_url.path, "/a/b");
}

#[test]
fn too_many_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || loop {
        if let Ok((mut sock, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf);
            let _ = sock.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n",
            );
        }
    });
    let client = Client {
        max_redirects: 3,
        ..Default::default()
    };
    let err = fetch_with(&client, &format!("http://127.0.0.1:{}/loop", port)).unwrap_err();
    assert!(matches!(err, donnatella_net::Error::TooManyRedirects));
}

#[test]
fn file_scheme() {
    std::fs::write("/tmp/donnatella-net-test.txt", b"file body").unwrap();
    let resp = fetch_with(&Client::default(), "file:///tmp/donnatella-net-test.txt").unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"file body");
}

#[test]
fn unsupported_scheme() {
    // non-special, non-file schemes are rejected at parse time
    let err = fetch_with(&Client::default(), "gopher://example.com/").unwrap_err();
    assert!(matches!(
        err,
        donnatella_net::Error::Url(donnatella_net::url::ParseError::InvalidScheme)
    ));
}

// ---- TLS + HTTP/2 (ALPN) + h2c -------------------------------------------

fn rcgen_cert() -> (rcgen::CertifiedKey, rustls::pki_types::CertificateDer<'static>) {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()])
        .unwrap();
    let der = ck.cert.der().clone();
    (ck, der)
}

fn server_tls_config(
    ck: &rcgen::CertifiedKey,
    alpn: Vec<Vec<u8>>,
) -> Arc<rustls::ServerConfig> {
    let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![ck.cert.der().clone()],
        rustls::pki_types::PrivateKeyDer::Pkcs8(ck.key_pair.serialize_der().into()),
    )
    .unwrap();
    cfg.alpn_protocols = alpn;
    Arc::new(cfg)
}

/// TLS client config that trusts our self-signed cert (test only).
fn test_client_config(
    cert_der: &rustls::pki_types::CertificateDer<'static>,
    alpn: Vec<Vec<u8>>,
) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der.clone()).unwrap();
    let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    cfg.alpn_protocols = alpn;
    Arc::new(cfg)
}

fn https11_exchange(
    request: &donnatella_net::http1::Request,
) -> (donnatella_net::http1::Response, CapturedRequest) {
    let (ck, der) = rcgen_cert();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_cfg = server_tls_config(&ck, vec![b"http/1.1".to_vec()]);
    let server = thread::spawn(move || {
        let (sock, _) = listener.accept().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let conn = rustls::ServerConnection::new(server_cfg).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, sock);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).unwrap();
        }
        let request = capture_request(&mut stream);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhttps")
            .unwrap();
        stream.flush().unwrap();
        request
    });

    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let server_name = rustls::pki_types::ServerName::try_from("localhost".to_string()).unwrap();
    let cfg = test_client_config(&der, vec![b"http/1.1".to_vec()]);
    let conn = rustls::ClientConnection::new(cfg, server_name).unwrap();
    let mut tls = rustls::StreamOwned::new(conn, stream);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).unwrap();
    }
    assert_eq!(tls.conn.alpn_protocol(), Some(b"http/1.1".as_slice()));
    let response = donnatella_net::http1::send(tls, request, "localhost").unwrap();
    (response, server.join().unwrap())
}

#[test]
fn https11_with_self_signed() {
    let req = donnatella_net::http1::Request::get("/secure", Version::Http11);
    let (response, request) = https11_exchange(&req);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"https");
    assert_eq!(request.line, "GET /secure HTTP/1.1");
}

#[test]
fn https11_writes_post_body_over_verified_tls() {
    let mut req = donnatella_net::http1::Request {
        method: "POST".into(),
        target: "/secure".into(),
        version: Version::Http11,
        headers: Vec::new(),
        body: b"query=example".to_vec(),
    };
    req.header("Content-Type", "application/x-www-form-urlencoded");
    let (response, request) = https11_exchange(&req);
    assert_eq!(response.status, 200);
    assert_eq!(request.line, "POST /secure HTTP/1.1");
    assert_eq!(request.header("Content-Type"), Some("application/x-www-form-urlencoded"));
    assert_eq!(request.body, req.body);
}

#[test]
fn h2c_prior_knowledge() {
    // h2c server: speak HTTP/2 cleartext directly.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (sock, _) = listener.accept().unwrap();
            let mut conn = h2::server::handshake(BlockingIo::new(sock)).await.unwrap();
            while let Some(request) = conn.accept().await {
                let (_request, mut respond) = request.unwrap();
                let response = http::Response::builder()
                    .status(200)
                    .header("content-type", "text/plain")
                    .body(())
                    .unwrap();
                let mut send = respond.send_response(response, false).unwrap();
                send.send_data(bytes::Bytes::from_static(b"h2 body"), true)
                    .unwrap();
            }
        });
    });
    let client = Client {
        h2c_prior_knowledge: true,
        ..Default::default()
    };
    let resp = fetch_with(&client, &format!("http://127.0.0.1:{}/h2", port)).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.version, "HTTP/2");
    assert_eq!(resp.body, b"h2 body");
}

#[test]
fn https_alpn_h2() {
    let (ck, der) = rcgen_cert();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_cfg = server_tls_config(&ck, vec![b"h2".to_vec(), b"http/1.1".to_vec()]);
    thread::spawn(move || {
        let (sock, _) = listener.accept().unwrap();
        let conn = rustls::ServerConnection::new(server_cfg).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, sock);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).unwrap();
        }
        assert_eq!(stream.conn.alpn_protocol(), Some(b"h2".as_slice()));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let io = BlockingIo::new(stream);
            let mut conn = h2::server::handshake(io).await.unwrap();
            while let Some(request) = conn.accept().await {
                let (_request, mut respond) = request.unwrap();
                let response = http::Response::builder().status(200).body(()).unwrap();
                let mut send = respond.send_response(response, false).unwrap();
                send.send_data(bytes::Bytes::from_static(b"over-h2-tls"), true)
                    .unwrap();
            }
        });
    });

    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let server_name = rustls::pki_types::ServerName::try_from("localhost".to_string()).unwrap();
    let cfg = test_client_config(&der, vec![b"h2".to_vec(), b"http/1.1".to_vec()]);
    let conn = rustls::ClientConnection::new(cfg, server_name).unwrap();
    let mut tls = rustls::StreamOwned::new(conn, stream);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).unwrap();
    }
    assert_eq!(tls.conn.alpn_protocol(), Some(b"h2".as_slice()));
    let url = Url::parse(&format!("https://localhost:{}/secure-h2", port)).unwrap();
    let client = donnatella_net::Client {
        user_agent: "donnatella-test".to_string(),
        ..Default::default()
    };
    let resp = donnatella_net::h2client::fetch(
        tls,
        &url.authority(),
        "GET",
        "/secure-h2",
        &client,
        None,
        url,
    )
    .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"over-h2-tls");
}

// ---- HTTP/3 over QUIC ------------------------------------------------------

#[test]
fn http3_over_quic() {
    let (ck, der) = rcgen_cert();

    let server_cfg = server_tls_config(&ck, vec![b"h3".to_vec()]);
    let quic_server_cfg = quinn::crypto::rustls::QuicServerConfig::try_from(server_cfg).unwrap();
    let server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_server_cfg));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // Single runtime drives both endpoints: a current_thread runtime only
    // runs spawned tasks while block_on is active, so server and client must
    // share it.
    let (status, body) = rt.block_on(async move {
        let server = quinn::Endpoint::server(server_cfg, "127.0.0.1:0".parse().unwrap()).unwrap();
        let server_port = server.local_addr().unwrap().port();
        let connect_addr: std::net::SocketAddr = format!("127.0.0.1:{}", server_port).parse().unwrap();

        tokio::spawn(async move {
            while let Some(incoming) = server.accept().await {
                tokio::spawn(async move {
                    let conn = incoming.await.unwrap();
                    let quinn_conn = h3_quinn::Connection::new(conn);
                    let mut h3_conn = h3::server::builder().build(quinn_conn).await.unwrap();
                    while let Ok(Some((_req, mut stream))) = h3_conn.accept().await {
                        tokio::spawn(async move {
                            let resp = http::Response::builder().status(200).body(()).unwrap();
                            stream.send_response(resp).await.unwrap();
                            stream
                                .send_data(bytes::Bytes::from_static(b"h3 body"))
                                .await
                                .unwrap();
                            stream.finish().await.unwrap();
                        });
                    }
                });
            }
        });

        // Client: trust our self-signed cert.
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der.clone()).unwrap();
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"h3".to_vec()];

        let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
        let client_cfg = quinn::ClientConfig::new(Arc::new(crypto));
        let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        endpoint.set_default_client_config(client_cfg);
        let conn = endpoint
            .connect(connect_addr, "localhost")
            .unwrap()
            .await
            .unwrap();
        let quinn_conn = h3_quinn::Connection::new(conn);
        let (mut driver, mut send_request) = h3::client::new(quinn_conn).await.unwrap();
        let drive = async move {
            let _ = futures::future::poll_fn(|cx| driver.poll_close(cx)).await;
        };
        let uri = format!("https://localhost:{}/h3", server_port);
        let req = http::Request::builder()
            .method("GET")
            .uri(uri)
            .body(())
            .unwrap();
        let work = async move {
            let mut stream = send_request.send_request(req).await.unwrap();
            stream.finish().await.unwrap();
            let resp = stream.recv_response().await.unwrap();
            let status = resp.status().as_u16();
            let mut body = Vec::new();
            while let Some(mut chunk) = stream.recv_data().await.unwrap() {
                use bytes::Buf;
                let n = chunk.remaining();
                let mut buf = vec![0u8; n];
                chunk.copy_to_slice(&mut buf);
                body.extend_from_slice(&buf);
            }
            (status, body)
        };
        tokio::select! {
            r = work => r,
            _ = drive => panic!("h3 connection closed before response"),
        }
    });

    assert_eq!(status, 200);
    assert_eq!(body, b"h3 body");

    rt.shutdown_timeout(Duration::from_secs(2));
}

#[test]
fn data_uri_plain() {
    let r = donnatella_net::fetch("data:text/plain,hello%20world").unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.text(), "hello world");
    assert_eq!(r.header("content-type"), Some("text/plain"));
    let binary = donnatella_net::fetch("data:application/octet-stream,%00%80%ff").unwrap();
    assert_eq!(binary.body, [0, 128, 255]);
}

#[test]
fn data_uri_base64() {
    // 1x1 red PNG
    let r = donnatella_net::fetch("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==").unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), 70);
    assert_eq!(&r.body[..4], b"\x89PNG");
    let escaped = donnatella_net::fetch("data:application/octet-stream;base64,%2F%2B4%3D").unwrap();
    assert_eq!(escaped.body, [255, 238]);
}

#[test]
fn data_uri_base64_decode_helper() {
    assert_eq!(donnatella_net::client::base64_decode("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(donnatella_net::client::base64_decode("aGVsbG8").unwrap(), b"hello");
    assert_eq!(donnatella_net::client::base64_decode("").unwrap(), b"");
}

/// Two-request server: first response sets a cookie, second echoes the
/// Cookie header it received. Returns (base_url, received cookie header).
#[test]
fn cookie_jar_roundtrip_over_http() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        // request 1: set cookie
        let (mut s1, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = s1.read(&mut buf);
        s1.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nSet-Cookie: SID=xyz789; Path=/\r\n\r\nok")
            .unwrap();
        s1.flush().unwrap();
        drop(s1);
        // request 2: capture Cookie header
        let (mut s2, _) = listener.accept().unwrap();
        let n = s2.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let cookie = req
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
            .unwrap_or("")
            .to_string();
        tx.send(cookie).unwrap();
        s2.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
        s2.flush().unwrap();
    });
    let base = format!("http://127.0.0.1:{}/", port);
    let store = Arc::new(donnatella_storage::Store::in_memory().unwrap());
    let client = Client {
        cookies: Some(store),
        ..Default::default()
    };
    let r1 = fetch_with(&client, &format!("{}set", base)).unwrap();
    assert_eq!(r1.header("set-cookie"), Some("SID=xyz789; Path=/"));
    let _ = fetch_with(&client, &format!("{}get", base)).unwrap();
    let cookie = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(cookie.trim(), "Cookie: SID=xyz789", "server saw: {}", cookie);
}

/// Spawn a one-shot server that captures the request head and replies 200.
/// Returns (base URL, receiver for the captured request text).
fn spawn_capture_server() -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(sock.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let _ = tx.send(head);
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
        sock.flush().unwrap();
    });
    (format!("http://127.0.0.1:{}/", port), rx)
}

#[test]
fn sends_browser_like_headers() {
    let (base, rx) = spawn_capture_server();
    donnatella_net::set_thread_referer(Some(format!("{base}page?q=1#fragment")));
    let client = Client {
        accept: Some("text/css,*/*;q=0.1".to_string()),
        ..Default::default()
    };
    let _ = fetch_with(&client, &format!("{}style.css", base)).unwrap();
    let head = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(head.contains("Accept-Language: en-US,en;q=0.9\r\n"), "{head}");
    assert!(head.contains("Accept: text/css,*/*;q=0.1\r\n"), "{head}");
    // The same origin gets the whole address, without the fragment.
    assert!(head.contains(&format!("Referer: {base}page?q=1\r\n")), "{head}");
    donnatella_net::set_thread_referer(None);
}

#[test]
fn referer_is_trimmed_for_other_origins_and_dropped_on_downgrade() {
    for (page, expected) in [
        ("http://user:pw@other.example/reset?token=secret", Some("http://other.example/")),
        ("https://other.example/reset?token=secret", None),
    ] {
        donnatella_net::set_thread_referer(Some(page.to_string()));
        let (base, rx) = spawn_capture_server();
        let _ = fetch_with(&Client::default(), &base).unwrap();
        let head = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!head.contains("secret"), "{head}");
        match expected {
            Some(referer) => assert!(head.contains(&format!("Referer: {referer}\r\n")), "{head}"),
            None => assert!(!head.contains("Referer:"), "{head}"),
        }
    }
    donnatella_net::set_thread_referer(None);
}

#[test]
fn explicit_referrer_policy_is_applied_per_origin() {
    use donnatella_net::ReferrerPolicy;
    for (policy, expected) in [
        (ReferrerPolicy::SameOrigin, None),
        (ReferrerPolicy::Origin, Some("https://example.test/")),
        (ReferrerPolicy::StrictOrigin, None),
        (ReferrerPolicy::UnsafeUrl, Some("https://example.test/dir/page?q=1")),
    ] {
        let (base, rx) = spawn_capture_server();
        let client = Client {
            referer: Some("https://user:password@example.test/dir/page?q=1#fragment".into()),
            referrer_policy: policy,
            ..Default::default()
        };
        fetch_with(&client, &base).unwrap();
        let head = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        match expected {
            Some(value) => assert!(head.contains(&format!("Referer: {value}\r\n")), "{head}"),
            None => assert!(!head.contains("Referer:"), "{head}"),
        }
    }
}

#[test]
fn refuses_to_send_a_header_containing_a_line_break() {
    let (base, rx) = spawn_capture_server();
    let client = Client {
        accept: Some("text/html\r\nX-Injected: 1".to_string()),
        ..Default::default()
    };
    assert!(fetch_with(&client, &base).is_err());
    assert!(!rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default().contains("X-Injected"));
}

#[test]
fn post_sends_origin_from_page_url() {
    donnatella_net::set_thread_referer(Some("https://example.com:8443/dir/page".to_string()));
    let (base, rx) = spawn_capture_server();
    let _ = post_with(
        &Client::default(),
        &format!("{}submit", base),
        "application/x-www-form-urlencoded",
        b"a=b",
    );
    let head = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(head.contains("Origin: https://example.com:8443\r\n"), "{head}");
    donnatella_net::set_thread_referer(None);
}

#[test]
fn decodes_gzip_and_deflate_responses() {
    use flate2::write::{GzEncoder, ZlibEncoder};
    use flate2::Compression;
    use std::io::Write as _;
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(b"hello gzip world").unwrap();
    let gz = gz.finish().unwrap();
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
        gz.len()
    )
    .into_bytes();
    response.extend_from_slice(&gz);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf);
        sock.write_all(&response).unwrap();
        sock.flush().unwrap();
    });
    let resp = fetch_with(&Client::default(), &format!("http://127.0.0.1:{}/", port)).unwrap();
    assert_eq!(resp.body, b"hello gzip world");

    // deflate with zlib wrapper
    let mut zl = ZlibEncoder::new(Vec::new(), Compression::default());
    zl.write_all(b"hello deflate").unwrap();
    let zl = zl.finish().unwrap();
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\n\r\n",
        zl.len()
    )
    .into_bytes();
    response.extend_from_slice(&zl);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf);
        sock.write_all(&response).unwrap();
        sock.flush().unwrap();
    });
    let resp = fetch_with(&Client::default(), &format!("http://127.0.0.1:{}/", port)).unwrap();
    assert_eq!(resp.body, b"hello deflate");
}

#[test]
fn anonymous_cors_redirect_checks_each_origin_and_drops_credentials_after_crossing() {
    use donnatella_net::{CorsMode, fetch_cors_with};
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let first_address = first.local_addr().unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    let second_address = second.local_addr().unwrap();

    let origin = format!("http://{first_address}");
    let first_server = thread::spawn(move || {
        let (mut start, _) = first.accept().unwrap();
        let request = capture_request(&mut start);
        assert_eq!(request.header("Origin"), None);
        assert_eq!(request.header("Cookie"), Some("seed=yes"));
        write!(start, "HTTP/1.1 302 Found\r\nLocation: http://{second_address}/hop\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
        let (mut end, _) = first.accept().unwrap();
        let request = capture_request(&mut end);
        assert_eq!(request.header("Origin"), Some("null"));
        assert_eq!(request.header("Cookie"), None);
        end.write_all(b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: null\r\nSet-Cookie: final=ignored; Path=/\r\nContent-Length: 2\r\n\r\nok").unwrap();
    });

    let expected_origin = origin.clone();
    let second_server = thread::spawn(move || {
        let (mut hop, _) = second.accept().unwrap();
        let request = capture_request(&mut hop);
        assert_eq!(request.header("Origin"), Some(expected_origin.as_str()));
        assert_eq!(request.header("Cookie"), None);
        write!(hop, "HTTP/1.1 302 Found\r\nAccess-Control-Allow-Origin: *\r\nSet-Cookie: hop=ignored; Path=/\r\nLocation: http://{first_address}/end\r\nContent-Length: 0\r\n\r\n").unwrap();
    });

    let cookies = Arc::new(donnatella_storage::Store::in_memory().unwrap());
    let start = Url::parse(&format!("{origin}/start")).unwrap();
    cookies.store_set_cookie(&start.to_string(), "seed=yes; Path=/");
    let client = Client { cookies: Some(cookies.clone()), ..post_test_client() };
    let result = fetch_cors_with(&client, &start, Some(&start), CorsMode::Anonymous, false).unwrap();
    assert!(result.crossed_origin);
    assert_eq!(result.body, b"ok");
    assert_eq!(cookies.cookie_header(&start.to_string()).as_deref(), Some("seed=yes"));
    first_server.join().unwrap();
    second_server.join().unwrap();
}

#[test]
fn same_origin_subresource_refuses_cross_origin_redirect_before_network_io() {
    use donnatella_net::{CorsMode, fetch_cors_with};
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let first_address = first.local_addr().unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    let second_address = second.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut start, _) = first.accept().unwrap();
        capture_request(&mut start);
        write!(start, "HTTP/1.1 302 Found\r\nLocation: http://{second_address}/blocked\r\nContent-Length: 0\r\n\r\n").unwrap();
    });

    let start = Url::parse(&format!("http://{first_address}/start")).unwrap();
    let result = fetch_cors_with(&post_test_client(), &start, Some(&start), CorsMode::SameOrigin, false);
    assert!(matches!(result, Err(Error::Http(message)) if message == "cross-origin subresource refused"));
    second.set_nonblocking(true).unwrap();
    assert!(matches!(second.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));
    server.join().unwrap();
}

#[test]
fn cancelling_an_http_fetch_closes_the_active_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (started, request) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        capture_request(&mut socket);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nx").unwrap();
        started.send(()).unwrap();
        assert_eq!(socket.read(&mut [0; 1]).unwrap(), 0);
    });

    let cancellation = donnatella_net::RequestCancellation::default();
    let client = Client { cancellation: Some(cancellation.clone()), ..post_test_client() };
    let worker = thread::spawn(move || fetch_with(&client, &format!("http://{address}/slow")));
    request.recv_timeout(Duration::from_secs(2)).unwrap();
    cancellation.cancel();
    assert!(worker.join().unwrap().is_err());
    server.join().unwrap();
}

// ---- connection reuse and caching -------------------------------------------

/// A server that keeps connections open. `answer` gets the connection number,
/// the request's number on it and the request head; `None` hangs up. Returns
/// the base URL and a log of (connection, head).
fn keep_alive_server(
    answer: impl Fn(usize, usize, &str) -> Option<String> + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<(usize, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let (seen, answer) = (log.clone(), Arc::new(answer));
    thread::spawn(move || {
        for (connection, stream) in listener.incoming().enumerate() {
            let (mut stream, seen, answer) = (stream.unwrap(), seen.clone(), answer.clone());
            thread::spawn(move || {
                for number in 0.. {
                    let mut head = Vec::new();
                    let mut byte = [0];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).unwrap_or(0) == 0 { return; }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
                    seen.lock().unwrap().push((connection, head.clone()));
                    let Some(response) = answer(connection, number, &head) else { return };
                    stream.write_all(response.as_bytes()).unwrap();
                }
            });
        }
    });
    (url, log)
}

fn ok(headers: &str, body: &str) -> Option<String> {
    Some(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len()))
}

fn connections(log: &Mutex<Vec<(usize, String)>>) -> Vec<usize> {
    log.lock().unwrap().iter().map(|(connection, _)| *connection).collect()
}

#[test]
fn http1_connections_are_reused() {
    let (url, log) = keep_alive_server(|_, number, _| match number {
        1 => Some("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n1\r\n0\r\n\r\n".into()),
        _ => ok("", &number.to_string()),
    });
    for expected in ["0", "1", "2"] {
        assert_eq!(fetch(&url).unwrap().body, expected.as_bytes());
    }
    assert_eq!(connections(&log), [0, 0, 0]);
    // A POST must not risk being lost on a connection that is going away.
    post_with(&Client::default(), &url, "text/plain", b"").unwrap();
    assert_eq!(connections(&log), [0, 0, 0, 1]);
    assert!(log.lock().unwrap()[3].1.contains("connection: close"));
}

#[test]
fn connections_with_an_unclear_end_are_not_reused() {
    for headers in ["Connection: close\r\n", "Connection: x, Close\r\n", "Content-Length: 1\r\n"] {
        let (url, log) = keep_alive_server(move |_, _, _| ok(headers, "a"));
        for _ in 0..2 {
            assert_eq!(fetch(&url).unwrap().body, b"a");
        }
        assert_eq!(connections(&log), [0, 1], "{headers}");
    }
    // Bytes after the response must not become the next one.
    let (url, log) = keep_alive_server(|_, _, _| ok("", "a").map(|response| response + "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nX"));
    for _ in 0..2 {
        assert_eq!(fetch(&url).unwrap().body, b"a");
    }
    assert_eq!(connections(&log), [0, 1]);
}

#[test]
fn a_connection_closed_while_idle_is_replaced() {
    // Hangs up on the second request without a word.
    let (url, log) = keep_alive_server(|_, number, _| if number == 0 { ok("", "a") } else { None });
    for _ in 0..2 {
        assert_eq!(fetch(&url).unwrap().body, b"a");
    }
    assert_eq!(connections(&log), [0, 0, 1]);
    // A new connection gets no second chance.
    let (url, log) = keep_alive_server(|_, _, _| None);
    assert!(fetch(&url).is_err());
    assert_eq!(connections(&log), [0]);
}

#[test]
fn concurrent_requests_share_one_http2_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = accepted.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            counter.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
                    let mut conn = h2::server::handshake(BlockingIo::new(stream.unwrap())).await.unwrap();
                    // Answer nothing until all six are waiting.
                    let mut waiting = Vec::new();
                    while let Some(request) = conn.accept().await {
                        let (request, respond) = request.unwrap();
                        waiting.push((request.uri().path().to_owned(), respond));
                        if waiting.len() == 6 {
                            for (path, mut respond) in waiting.drain(..) {
                                let mut send = respond.send_response(http::Response::new(()), false).unwrap();
                                send.send_data(path.into(), true).unwrap();
                            }
                        }
                    }
                });
            });
        }
    });
    let client = Client { h2c_prior_knowledge: true, timeout: Some(Duration::from_secs(10)), ..Default::default() };
    // Each profile needs its own socket-level dispatch check. Within a
    // profile, concurrent requests should still share one connection.
    for store in [None, Some(Arc::new(donnatella_storage::Store::in_memory().unwrap())),
                  Some(Arc::new(donnatella_storage::Store::in_memory().unwrap()))] {
        let client = Client { transport_store: store, ..client.clone() };
        for _ in 0..2 {
            thread::scope(|scope| {
                for n in 0..6 {
                    let (client, url) = (&client, &url);
                    scope.spawn(move || {
                        let response = fetch_with(client, &format!("{url}{n}")).unwrap();
                        assert_eq!(response.text(), format!("/{n}"));
                    });
                }
            });
        }
    }
    assert_eq!(accepted.load(Ordering::SeqCst), 3);
}

struct CacheDir(std::path::PathBuf);

impl CacheDir {
    fn new(name: &str) -> (CacheDir, Client) {
        let dir = std::env::temp_dir().join(format!("donnatella-net-{name}-{}", std::process::id()));
        let cache = Some(Arc::new(donnatella_net::HttpCache::new(dir.clone())));
        (CacheDir(dir), Client { cache, ..Default::default() })
    }
}

impl Drop for CacheDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cached_redirect_still_applies_its_referrer_policy() {
    let (_dir, client) = CacheDir::new("redirect-referrer");
    let (url, log) = keep_alive_server(|_, _, request| {
        if request.starts_with("get /start ") {
            Some("HTTP/1.1 301 Moved Permanently\r\nLocation: /end\r\nReferrer-Policy: no-referrer\r\nCache-Control: max-age=60\r\nContent-Length: 0\r\n\r\n".into())
        } else {
            ok("Cache-Control: no-store\r\n", "ok")
        }
    });
    let client = Client { referer: Some(format!("{url}/source")), ..client };
    for _ in 0..2 {
        assert_eq!(fetch_with(&client, &format!("{url}/start")).unwrap().text(), "ok");
    }
    let log = log.lock().unwrap();
    let requests: Vec<_> = log.iter().map(|(_, request)| request.as_str()).collect();
    assert_eq!(requests.len(), 3, "the second redirect should come from cache");
    assert!(requests[0].contains(&format!("referer: {url}/source\r\n")));
    for request in &requests[1..] {
        assert!(request.starts_with("get /end "));
        assert!(!request.contains("referer:"));
    }
}

#[test]
fn fresh_responses_come_from_the_cache_without_their_cookies() {
    let (_dir, client) = CacheDir::new("fresh");
    let store = Arc::new(donnatella_storage::Store::in_memory().unwrap());
    let client = Client { cookies: Some(store.clone()), ..client };
    let (url, log) = keep_alive_server(|_, number, _| ok("Cache-Control: max-age=60\r\nSet-Cookie: a=1\r\n", &number.to_string()));
    assert_eq!(fetch_with(&client, &format!("{url}/#x")).unwrap().body, b"0");
    store.store_set_cookie(&url, "a=2");
    let cached = fetch_with(&client, &format!("{url}/#y")).unwrap();
    assert_eq!((cached.status, cached.text()), (200, "0".into()));
    assert!(cached.final_url.to_string().ends_with("#y"));
    assert_eq!(store.cookie_header(&url).as_deref(), Some("a=2"));
    assert_eq!(log.lock().unwrap().len(), 1);
    // The size limit still applies, a reload asks, and so does no cache.
    let small = Client { max_response_bytes: Some(0), ..client.clone() };
    assert!(matches!(fetch_with(&small, &url), Err(Error::ResponseTooLarge)));
    assert_eq!(fetch_with(&Client { revalidate: true, ..client.clone() }, &url).unwrap().body, b"1");
    assert_eq!(fetch(&url).unwrap().body, b"2");
    // A POST may have changed the page.
    post_with(&client, &url, "text/plain", b"").unwrap();
    assert_ne!(fetch_with(&client, &url).unwrap().body, b"1");
}

#[test]
fn stale_responses_are_revalidated() {
    let (_dir, client) = CacheDir::new("stale");
    let (url, log) = keep_alive_server(|_, number, head| {
        if head.contains("if-none-match: \"v1\"") && number == 1 {
            Some("HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nX-New: yes\r\nCache-Control: max-age=60\r\n\r\n".into())
        } else {
            ok("ETag: \"v1\"\r\nContent-Type: text/css\r\nCache-Control: no-cache\r\n", "body")
        }
    });
    assert_eq!(fetch_with(&client, &url).unwrap().status, 200);
    for _ in 0..2 {
        let response = fetch_with(&client, &url).unwrap();
        assert_eq!((response.status, response.text()), (200, "body".into()));
        assert_eq!(response.header("content-type"), Some("text/css"));
        assert_eq!(response.header("x-new"), Some("yes"));
    }
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[test]
fn different_requests_do_not_share_cached_responses() {
    let (_dir, client) = CacheDir::new("keys");
    let (url, log) = keep_alive_server(|_, _, _| ok("Cache-Control: max-age=60\r\nVary: Accept\r\n", "a"));
    let images = Client { accept: Some("image/*".into()), ..client.clone() };
    let cors = Client { origin: Some("http://other.test".into()), ..client.clone() };
    let cookies = Client { cookies: Some(Arc::new(donnatella_storage::Store::in_memory().unwrap())), ..client.clone() };
    for (n, client) in [&client, &cors, &cookies, &images].into_iter().enumerate() {
        for _ in 0..2 {
            fetch_with(client, &url).unwrap();
        }
        assert_eq!(log.lock().unwrap().len(), n + 1);
    }
    let (url, log) = keep_alive_server(|_, _, _| ok("Cache-Control: no-store\r\nETag: \"1\"\r\n", "a"));
    for _ in 0..2 {
        fetch_with(&client, &url).unwrap();
    }
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[test]
fn mixed_content_is_refused_before_io_even_without_a_referrer() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let client = Client {
        policy: donnatella_net::ResourcePolicy::default().for_document("https://secure.example/"),
        referrer_policy: donnatella_net::ReferrerPolicy::NoReferrer,
        timeout: Some(Duration::from_millis(250)),
        ..Default::default()
    };
    assert!(matches!(fetch_with(&client, &url), Err(Error::Http(_))));
    assert!(matches!(post_with(&client, &url, "text/plain", b"x"), Err(Error::Http(_))));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(fetch_with(&client, "data:,ok").unwrap().body, b"ok");
}

#[test]
fn same_site_cookie_selection_uses_navigation_method_and_initiator() {
    use donnatella_net::ResourcePolicy;
    let jar = Arc::new(donnatella_storage::Store::in_memory().unwrap());
    jar.store_set_cookie("http://127.0.0.1/", "strict=1; SameSite=Strict");
    jar.store_set_cookie("http://127.0.0.1/", "default=1");
    let request = |policy, post| {
        let (url, captured) = spawn_capture_server();
        let client = Client { cookies: Some(jar.clone()), policy, ..post_test_client() };
        if post {
            post_with(&client, &url, "text/plain", b"").unwrap();
        } else {
            fetch_with(&client, &url).unwrap();
        }
        captured.recv().unwrap().to_lowercase()
    };
    let cross = ResourcePolicy::navigation(Some("http://elsewhere.example/"));
    assert!(request(cross.clone(), false).contains("cookie: default=1\r\n"));
    assert!(!request(cross, true).contains("cookie:"));
    assert!(!request(ResourcePolicy::default().for_document("http://elsewhere.example/"), false).contains("cookie:"));
    assert!(request(ResourcePolicy::default().for_document("http://127.0.0.1:80/"), false).contains("strict=1"));
}

#[test]
fn fresh_cache_entries_respect_same_site_cookie_context() {
    use donnatella_net::ResourcePolicy;
    let (_dir, client) = CacheDir::new("same-site");
    let (url, log) = keep_alive_server(|_, _, request| {
        let body = if request.contains("cookie: id=strict") { "signed-in" } else { "anonymous" };
        ok("Cache-Control: max-age=60\r\n", body)
    });
    let jar = Arc::new(donnatella_storage::Store::in_memory().unwrap());
    jar.store_set_cookie(&url, "id=strict; SameSite=Strict");
    let client = Client { cookies: Some(jar), ..client };
    let embedded = Client {
        policy: ResourcePolicy::default().for_document("http://elsewhere.example/"),
        ..client.clone()
    };
    for _ in 0..2 {
        assert_eq!(fetch_with(&client, &url).unwrap().text(), "signed-in");
        assert_eq!(fetch_with(&embedded, &url).unwrap().text(), "anonymous");
    }
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[test]
fn csp_rechecks_redirects_and_distinguishes_request_destinations() {
    let (url, log) = keep_alive_server(|_, _, request| {
        if request.starts_with("get /allowed ") {
            Some("HTTP/1.1 302 Found\r\nLocation: /blocked\r\nContent-Length: 0\r\n\r\n".into())
        } else {
            ok("", "ok")
        }
    });
    let policy = donnatella_net::Policy::response(&url, &[
        ("Content-Security-Policy".into(), format!("default-src 'none'; img-src {url}/allowed")),
    ]);
    let base = donnatella_net::ResourcePolicy::default().for_document(&url).with_csp(&policy);
    let client = Client { policy: base.clone().destination("script-src-elem"), ..post_test_client() };
    assert!(matches!(fetch_with(&client, &format!("{url}/allowed")), Err(Error::Http(_))));
    assert!(log.lock().unwrap().is_empty());
    let client = Client { policy: base.destination("img-src"), ..client };
    assert!(matches!(fetch_with(&client, &format!("{url}/allowed")), Err(Error::Http(_))));
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[test]
fn csp_blocks_connections_before_cors_preflight() {
    use donnatella_net::{request_for_script, Credentials, PageRequest, Policy, ResourcePolicy, Url};

    let (target, log) = keep_alive_server(|_, _, _| ok("", ""));
    let page = "http://other.example/";
    let policy = Policy::response(page, &[
        ("Content-Security-Policy".into(), "connect-src 'none'".into()),
    ]);
    let client = Client {
        policy: ResourcePolicy::default().with_csp(&policy),
        ..post_test_client()
    };
    let request = PageRequest {
        method: "PUT",
        url: &Url::parse(&target).unwrap(),
        headers: &[],
        body: b"test",
        page: &Url::parse(page).unwrap(),
        opaque_origin: false,
        credentials: Credentials::Omit,
        same_origin_only: false,
    };
    assert!(matches!(request_for_script(&client, &request),
        Err(Error::Http(message)) if message.contains("connect-src")));
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn form_action_redirects_preserve_the_submitter_policy_alongside_frame_src() {
    use donnatella_net::{Policy, ResourcePolicy};
    for status in [303, 307, 308] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/submit", listener.local_addr().unwrap());
        let blocked = TcpListener::bind("127.0.0.1:0").unwrap();
        let location = format!("http://{}/finish", blocked.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = capture_request(&mut stream);
            assert_eq!(request.body, b"data=test");
            write!(stream, "HTTP/1.1 {status} Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        let submitting = Policy::response(&url, &[("Content-Security-Policy".into(), "form-action 'self'".into())]);
        let parent = Policy::response(&url, &[("Content-Security-Policy".into(), "frame-src http:; form-action 'none'".into())]);
        let client = Client {
            policy: ResourcePolicy::default().for_document(&url).with_csp(&parent)
                .destination("frame-src").with_form_action(&submitting),
            ..post_test_client()
        };
        let result = post_with(&client, &url, "application/x-www-form-urlencoded", b"data=test");
        assert!(matches!(result, Err(Error::Http(e)) if e.contains("form-action")));
        server.join().unwrap();
        blocked.set_nonblocking(true).unwrap();
        assert_eq!(blocked.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}
