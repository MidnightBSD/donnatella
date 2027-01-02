//! # donnatella-net (phase 4)
//!
//! Networking stack for donnatella: WHATWG-style URL parsing, and an HTTP client
//! supporting HTTP/0.9, HTTP/1.0, HTTP/1.1, HTTP/2 (h2c and over TLS via
//! ALPN) and HTTP/3 over QUIC, with rustls for TLS. No rendering-engine code
//! here — this crate only moves bytes.
//!
//! Modules:
//! - [`url`] — URL parsing / resolution (independently testable)
//! - [`http1`] — HTTP/0.9, 1.0, 1.1 wire protocol over any `Read + Write`
//! - [`h2client`] — HTTP/2 via the `h2` crate (protocol crate, not a browser)
//! - [`h3`] — HTTP/3 over QUIC via `quinn` + `h3` + `h3-quinn`
//! - [`proxy`] — HTTP and SOCKS5 proxy servers
//! - [`client`] — blocking high-level client: TCP, rustls TLS, redirects,
//!   `file://`

pub mod user_agent;
pub mod client;
pub mod error;
pub mod h2client;
pub mod h3;
pub mod http1;
pub mod proxy;
pub mod sync_io;
pub mod url;

pub use client::{
    fetch, fetch_cors_with, CorsMode, fetch_http_with, fetch_with, fetch_with_version, post_with, request_for_script, Credentials, PageRequest,
    set_thread_referer, Client, ResourcePolicy, FetchResponse, HttpCache, ReferrerPolicy, RequestCancellation,
};
pub use error::{Error, Result};
pub use proxy::{ProxyKind, ProxyServer, ProxySettings};
pub use url::Url;

/// Crate phase marker.
pub fn phase() -> u8 {
    4
}

pub use user_agent::{platform, user_agent};

pub use donnatella_policy::Policy;

/// Use the platform's trust decisions for all protocols, including QUIC.
/// Do not resurrect distrusted roots by merging a second, bundled list.
fn system_roots() -> Result<std::sync::Arc<rustls::RootCertStore>> {
    static ROOTS: std::sync::OnceLock<std::sync::Arc<rustls::RootCertStore>> = std::sync::OnceLock::new();
    if let Some(store) = ROOTS.get() {
        return Ok(store.clone());
    }
    let native = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(native.certs);
    if roots.is_empty() {
        return Err(Error::Tls(format!("No usable system CA certificates ({:?})", native.errors)));
    }
    Ok(ROOTS.get_or_init(|| std::sync::Arc::new(roots)).clone())
}

#[test]
fn trust_store_honors_explicit_bundle_and_fails_closed() {
    const CHILD: &str = "DONNATELLA_TEST_ROOTS";
    if let Ok(expected) = std::env::var(CHILD) {
        let result = system_roots();
        if expected == "empty" {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap().len(), 1);
        }
        return;
    }
    let dir = std::env::temp_dir().join(format!("donna-roots-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let bundle = dir.join("cert.pem");
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    for (name, contents) in [("one", cert.cert.pem()), ("empty", String::new())] {
        std::fs::write(&bundle, contents).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "trust_store_honors_explicit_bundle_and_fails_closed"])
            .env(CHILD, name)
            .env("SSL_CERT_FILE", &bundle)
            .env_remove("SSL_CERT_DIR")
            .status().unwrap();
        assert!(status.success());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

pub mod integrity;
pub mod reporting;
