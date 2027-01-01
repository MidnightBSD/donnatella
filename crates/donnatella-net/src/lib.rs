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
