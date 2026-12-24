//! Integration tests for donnatella-net: in-process HTTP servers over TCP, TLS
//! (self-signed via rcgen), HTTP/2 (h2c and ALPN) and HTTP/3 (quinn).

#![allow(deprecated)] // rustls ring provider deprecation (no PQ) is fine here

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use donnatella_net::client::{fetch_with, fetch_with_version, Client};
use donnatella_net::http1::Version;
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

#[test]
fn https11_with_self_signed() {
    let (ck, der) = rcgen_cert();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_cfg = server_tls_config(&ck, vec![b"http/1.1".to_vec()]);
    thread::spawn(move || {
        let (sock, _) = listener.accept().unwrap();
        let conn = rustls::ServerConnection::new(server_cfg).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, sock);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock).unwrap();
        }
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhttps")
            .unwrap();
        stream.flush().unwrap();
    });

    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let server_name = rustls::pki_types::ServerName::try_from("localhost".to_string()).unwrap();
    let cfg = test_client_config(&der, vec![b"http/1.1".to_vec()]);
    let conn = rustls::ClientConnection::new(cfg, server_name).unwrap();
    let mut tls = rustls::StreamOwned::new(conn, stream);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).unwrap();
    }
    assert_eq!(tls.conn.alpn_protocol(), Some(b"http/1.1".as_slice()));
    let req = donnatella_net::http1::Request::get("/secure", Version::Http11);
    let resp = donnatella_net::http1::send(tls, &req, "localhost").unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"https");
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
    let resp = donnatella_net::h2client::fetch(
        tls,
        &url.authority(),
        "GET",
        "/secure-h2",
        "donnatella-test",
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
}

#[test]
fn data_uri_base64() {
    // 1x1 red PNG
    let r = donnatella_net::fetch("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==").unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), 70);
    assert_eq!(&r.body[..4], b"\x89PNG");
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
