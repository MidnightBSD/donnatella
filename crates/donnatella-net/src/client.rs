//! High-level blocking HTTP client: URL -> bytes.
//!
//! - `http://`  — HTTP/1.1 (or HTTP/2 cleartext if `h2c_prior_knowledge`)
//! - `https://` — TLS via rustls with ALPN; HTTP/2 if negotiated, else HTTP/1.1
//! - `file://`  — local file read
//! - HTTP/0.9 and HTTP/1.0 are available via [`fetch_with_version`]
//! - [`post_with`] submits a request body over HTTP/1.x
//! - redirects (301/302/303/307/308) are followed up to `max_redirects`

mod cache;
mod cancellation;
mod cors;
mod pool;
mod policy;
pub(crate) mod hsts;
pub use policy::ResourcePolicy;
pub use cache::HttpCache;
pub use cancellation::RequestCancellation;
pub use cors::{CorsMode, Credentials, PageRequest, fetch_cors_with, request_for_script};

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::ServerName;

use crate::error::{Error, Result};
use crate::http1::{self, Version};
use crate::url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    pub fn from_attribute(value: &str) -> Self {
        Self::parse(value).unwrap_or_default()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoReferrer => "no-referrer",
            Self::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Self::SameOrigin => "same-origin",
            Self::Origin => "origin",
            Self::StrictOrigin => "strict-origin",
            Self::OriginWhenCrossOrigin => "origin-when-cross-origin",
            Self::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            Self::UnsafeUrl => "unsafe-url",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.to_ascii_lowercase().as_str() {
            "no-referrer" => Self::NoReferrer,
            "no-referrer-when-downgrade" => Self::NoReferrerWhenDowngrade,
            "same-origin" => Self::SameOrigin,
            "origin" => Self::Origin,
            "strict-origin" => Self::StrictOrigin,
            "origin-when-cross-origin" => Self::OriginWhenCrossOrigin,
            "unsafe-url" => Self::UnsafeUrl,
            "strict-origin-when-cross-origin" => Self::StrictOriginWhenCrossOrigin,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Client {
    pub policy: ResourcePolicy,
    /// Transport state remains available when the credentials mode omits cookies.
    pub transport_store: Option<Arc<donnatella_storage::Store>>,
    pub max_redirects: usize,
    /// For script requests: return a redirect response rather than follow it.
    pub manual_redirect: bool,
    /// Optional cap on both transferred and decoded response body bytes.
    pub max_response_bytes: Option<usize>,
    pub user_agent: String,
    pub timeout: Option<Duration>,
    /// For plain http://, attempt HTTP/2 cleartext with prior knowledge.
    pub h2c_prior_knowledge: bool,
    /// Force a specific HTTP version (used by tests and for HTTP/0.9/1.0).
    pub forced_version: Option<Version>,
    /// Cookie jar: `Set-Cookie` response headers are stored here and a
    /// `Cookie` request header is attached to matching requests.
    pub cookies: Option<Arc<donnatella_storage::Store>>,
    /// Explicit `Referer` for requests made with this client. When None,
    /// the thread referer set with [`set_thread_referer`] is used.
    pub referer: Option<String>,
    pub referrer_policy: ReferrerPolicy,
    /// Serialized request origin for CORS requests.
    pub origin: Option<String>,
    /// Optional cancellation shared by the requests in one fetch.
    pub cancellation: Option<RequestCancellation>,
    /// `Accept` header value; None sends `*/*`. Front ends set the
    /// resource-appropriate value (e.g. `text/css,*/*;q=0.1` for
    /// stylesheets, an image list for images) like browsers do.
    pub accept: Option<String>,
    /// `Accept-Language` header value. Sites negotiate localized content
    /// on it, so a browser-like default is sent.
    pub accept_language: String,
    /// Where to keep responses to GET requests, if anywhere.
    pub cache: Option<Arc<HttpCache>>,
    /// Check with the server before using anything from the cache, as for a
    /// page the user reloads.
    pub revalidate: bool,
    /// The proxies requests go through. New clients start with
    /// [`proxy::default_settings`](crate::proxy::default_settings).
    pub proxy: Arc<crate::proxy::ProxySettings>,
}

impl Default for Client {
    fn default() -> Self {
        Client {
            policy: ResourcePolicy::default(),
            transport_store: None,
            max_redirects: 10,
            manual_redirect: false,
            max_response_bytes: None,
            user_agent: crate::user_agent(),
            timeout: Some(Duration::from_secs(30)),
            h2c_prior_knowledge: false,
            forced_version: None,
            cookies: None,
            referer: None,
            referrer_policy: ReferrerPolicy::default(),
            origin: None,
            cancellation: None,
            accept: None,
            accept_language: "en-US,en;q=0.9".to_string(),
            cache: None,
            revalidate: false,
            proxy: crate::proxy::default_settings(),
        }
    }
}

thread_local! {
    static THREAD_REFERER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Set the `Referer` header sent with requests on this thread when the
/// client does not set [`Client::referer`] explicitly. Front ends set this
/// to the page URL at the start of each page's worker thread (the browser
/// runs one thread per page), so subresource fetches — stylesheets, fonts,
/// images, scripts — carry a Referer the way CDNs expect (several, including
/// apple.com's font endpoint, refuse requests without one). The fragment is
/// stripped; `None` clears it. Navigation requests should clear or replace
/// it with the previous page's URL.
pub fn set_thread_referer(referer: Option<String>) {
    THREAD_REFERER.with(|r| {
        *r.borrow_mut() = referer.map(|u| u.split('#').next().unwrap_or(&u).to_string())
    });
}

/// The referring page: the client's explicit value, else the thread's.
pub(crate) fn effective_referer(client: &Client) -> Option<String> {
    client
        .referer
        .clone()
        .or_else(|| THREAD_REFERER.with(|r| r.borrow().clone()))
}

/// Apply the request's referrer policy separately to every destination.
pub(crate) fn referer_for(client: &Client, dest: &Url) -> Option<String> {
    use ReferrerPolicy::*;
    let page = Url::parse(&effective_referer(client)?).ok()?;
    if !matches!(page.scheme(), "http" | "https") {
        return None;
    }
    let same_origin = page.same_http_origin(dest);
    let downgrade = page.scheme() == "https" && dest.scheme() != "https";
    let origin_only = match client.referrer_policy {
        NoReferrer => return None,
        SameOrigin if !same_origin => return None,
        NoReferrerWhenDowngrade | StrictOrigin | StrictOriginWhenCrossOrigin if downgrade => return None,
        Origin | StrictOrigin => true,
        OriginWhenCrossOrigin | StrictOriginWhenCrossOrigin => !same_origin,
        _ => false,
    };
    let path = if origin_only { "/".to_owned() } else { page.request_target() };
    Some(format!("{}://{}{}", page.scheme(), page.authority(), path))
}

#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub final_url: Url,
    /// At least one redirect crossed or left an HTTP(S) tuple origin.
    pub crossed_origin: bool,
    pub status: u16,
    pub reason: String,
    /// e.g. "HTTP/1.1", "HTTP/2", "HTTP/3", "HTTP/0.9"
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl FetchResponse {
    /// Check for an explicit `no-store` or `no-cache` response directive.
    pub fn disallows_unvalidated_reuse(&self) -> bool {
        cache::disallows_unvalidated_reuse(&self.headers)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == name)
            .map(|(_, v)| v.as_str())
    }
    pub fn document_policy(&self) -> crate::Policy {
        crate::Policy::response(&self.final_url.to_string(), &self.headers)
    }

    /// Return the last recognized token across all Referrer-Policy fields.
    pub fn referrer_policy(&self) -> Option<ReferrerPolicy> {
        let mut policy = None;
        for token in self.headers.iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
            .flat_map(|(_, value)| value.split(','))
            .map(|token| token.trim_matches([' ', '\t']))
        {
            // Policy and extension tokens contain only ASCII letters and
            // hyphens. In particular, quoted strings cannot supply a policy.
            if !token.bytes().all(|byte| byte.is_ascii_alphabetic() || byte == b'-') {
                return None;
            }
            if let Some(recognized) = ReferrerPolicy::parse(token) {
                policy = Some(recognized);
            }
        }
        policy
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }
}

/// Fetch `url` with default client settings.
pub fn fetch(url: &str) -> Result<FetchResponse> {
    fetch_with(&Client::default(), url)
}

pub fn fetch_with(client: &Client, url: &str) -> Result<FetchResponse> {
    request_with(client, url, None, false)
}

/// Fetch an HTTP(S) resource while restricting every redirect to HTTP(S).
pub fn fetch_http_with(client: &Client, url: &str) -> Result<FetchResponse> {
    request_with(client, url, None, true)
}

/// Submit a POST body over HTTP/1.1 or an explicitly selected HTTP/1.0.
///
/// Follows 301, 302 and 303 as GET, and preserves the method and body for
/// 307 and 308. A transport or protocol error is returned without retrying
/// the POST. Both the initial URL and its redirects must use HTTP or HTTPS.
pub fn post_with(
    client: &Client,
    url: &str,
    content_type: &str,
    body: &[u8],
) -> Result<FetchResponse> {
    http::HeaderValue::from_str(content_type)
        .map_err(|_| Error::Http("invalid POST Content-Type".into()))?;
    request_with(client, url, Some(PostBody { content_type, body }), true)
}

/// Send one request for a page script, without following a redirect. `headers`
/// replace the ones the client would send itself.
fn send_script_hop(
    client: &Client,
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<FetchResponse> {
    let cookie = client.cookies.as_ref().and_then(|store| store.request_cookie_header(&url.to_string(), client.policy.context(url, false)));
    let version = client.forced_version.unwrap_or(Version::Http11);
    let mut req = http1_req(method, url, &url.request_target(), version, client, cookie.as_deref());
    for (name, value) in headers {
        http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| Error::Http("invalid request header".into()))?;
        http::HeaderValue::from_str(value)
            .map_err(|_| Error::Http("invalid request header".into()))?;
        req.headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
        req.header(name, value);
    }
    let authority = url.authority();
    let safe = matches!(method, "GET" | "HEAD" | "OPTIONS");
    if let Some(cache) = client.cache.as_ref().filter(|_| !safe) {
        cache.invalidate(url);
    }
    let response = if safe && may_pool(client) {
        pool::send_http1(client, url, &req, || connect_http1(url, client))?
    } else if url.scheme() == "https" {
        let stream = tls_connect(url, client, &[b"http/1.1"])?;
        http1::send_with_body(stream, &req, &authority, body, client.max_response_bytes, client.dispatch(url))?
    } else {
        let stream = connect_http(url, client)?;
        http1::send_with_body(stream, &req, &authority, body, client.max_response_bytes, client.dispatch(url))?
    };
    let response = into_fetch(response, url.clone(), client.max_response_bytes)?;
    client.learn_hsts(&response)?;
    if let Some(store) = &client.cookies {
        for (name, value) in &response.headers {
            if name.eq_ignore_ascii_case("set-cookie") {
                store.store_response_cookie(&url.to_string(), value, client.policy.context(url, false));
            }
        }
    }
    Ok(response)
}

#[derive(Clone, Copy)]
struct PostBody<'a> {
    content_type: &'a str,
    body: &'a [u8],
}

fn request_with(
    client: &Client,
    url: &str,
    mut post: Option<PostBody<'_>>,
    http_only: bool,
) -> Result<FetchResponse> {
    let mut current = Url::parse(url)?;
    let mut crossed_origin = false;
    let mut hop = client.clone();
    hop.upgrade(&mut current)?;
    hop.policy.start(&current);
    for _ in 0..=client.max_redirects {
        if http_only && !matches!(current.scheme(), "http" | "https") {
            return Err(Error::UnsupportedScheme(current.scheme().into()));
        }
        hop.policy.check(&current)?;
        let mut resp = match post {
            Some(post) => post_http(&hop, &current, post)?,
            None => fetch_once(&hop, &current)?,
        };
        // persist any cookies from this hop (including redirect hops)
        if matches!(current.scheme(), "http" | "https") {
            if let Some(store) = &client.cookies {
                for (k, v) in &resp.headers {
                    if k.eq_ignore_ascii_case("set-cookie") {
                        store.store_response_cookie(&current.to_string(), v, hop.policy.context(&current, post.is_none()));
                    }
                }
            }
        }
        if resp.is_redirect() {
            if let Some(loc) = resp.header("location") {
                let mut next = current.join(loc)?;
                hop.upgrade(&mut next)?;
                // a server must not be able to point a request at local data
                if matches!(current.scheme(), "http" | "https") && next.scheme() == "file" {
                    return Err(Error::UnsupportedScheme(next.scheme().into()));
                }
                crossed_origin |= !current.same_http_origin(&next);
                // Main fetch stores the calculated referrer before following a
                // redirect. A subsequent hop can further restrict this value.
                let referer = referer_for(&hop, &current);
                let referrer_policy = if referer.is_none() {
                    // Keep the omission explicit, including on workers with a
                    // thread-local referrer and after a policy changes.
                    ReferrerPolicy::NoReferrer
                } else {
                    resp.referrer_policy().unwrap_or(hop.referrer_policy)
                };
                hop.referer = referer;
                hop.referrer_policy = referrer_policy;
                hop.policy.redirect(&current);
                current = next;
                if matches!(resp.status, 301 | 302 | 303) {
                    post = None;
                }
                continue;
            }
        }
        resp.crossed_origin = crossed_origin;
        return Ok(resp);
    }
    Err(Error::TooManyRedirects)
}

fn fetch_once(client: &Client, url: &Url) -> Result<FetchResponse> {
    match url.scheme() {
        "file" => fetch_file(url, client.max_response_bytes),
        "data" => fetch_data(url, client.max_response_bytes),
        "http" | "https" => fetch_http(client, url),
        other => Err(Error::UnsupportedScheme(other.to_string())),
    }
}

/// `data:[<mediatype>][;base64],<payload>` (RFC 2397).
fn fetch_data(url: &Url, limit: Option<usize>) -> Result<FetchResponse> {
    // Reconstruct the raw data: URL from the parsed Url: scheme + path holds
    // everything after "data:" (the parser keeps the opaque part in `path`
    // for non-special schemes).
    let raw = format!("data:{}", url.path);
    let comma = raw.find(',').ok_or_else(|| Error::UnsupportedScheme("data: without comma".into()))?;
    let meta = &raw[5..comma]; // after "data:"
    let payload = &raw[comma + 1..];
    let (is_base64, mediatype) = match meta.rsplit_once(';') {
        Some((m, flag)) if flag.eq_ignore_ascii_case("base64") => (true, m),
        _ => (meta.eq_ignore_ascii_case("base64"), if meta.eq_ignore_ascii_case("base64") { "" } else { meta }),
    };
    let wire_limit = if is_base64 { limit.map(|n| n.div_ceil(3).saturating_mul(4)) } else { limit };
    let payload = percent_decode(payload, wire_limit)?;
    let body = if is_base64 {
        std::str::from_utf8(&payload).ok()
            .and_then(base64_decode)
            .ok_or_else(|| Error::UnsupportedScheme("data: bad base64".into()))?
    } else {
        payload
    };
    http1::check_body_size(body.len(), limit)?;
    Ok(FetchResponse {
        final_url: url.clone(),
        crossed_origin: false,
        status: 200,
        reason: "OK".into(),
        version: "DATA".into(),
        headers: vec![(
            "content-type".into(),
            mediatype.split(';').next().unwrap_or("text/plain").to_string(),
        )],
        body,
    })
}

/// Minimal base64 decoder (standard alphabet, padding optional).
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut nbits = 0;
    for &c in input.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        let v = val(c)?;
        acc = (acc << 6) | v;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    Some(out)
}

fn fetch_file(url: &Url, limit: Option<usize>) -> Result<FetchResponse> {
    let bytes = percent_decode(&url.path, None)?;
    let path = String::from_utf8_lossy(&bytes);
    let file = std::fs::File::open(path.as_ref()).map_err(|e| {
        Error::Io(std::io::Error::new(
            e.kind(),
            format!("{}: {}", path, e),
        ))
    })?;
    let body = read_limited(file, limit)?;
    Ok(FetchResponse {
        final_url: url.clone(),
        crossed_origin: false,
        status: 200,
        reason: "OK".into(),
        version: "FILE".into(),
        headers: vec![("content-length".into(), body.len().to_string())],
        body,
    })
}

fn percent_decode(s: &str, limit: Option<usize>) -> Result<Vec<u8>> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().min(limit.unwrap_or(usize::MAX)));
    let mut i = 0;
    while i < bytes.len() {
        http1::check_body_size(out.len().saturating_add(1), limit)?;
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok(out)
}

/// The HTTP proxy that requests for `url` are handed to as they are. Any
/// other proxy opens a tunnel, and the request is then sent as if directly.
fn forwarding_proxy<'a>(client: &'a Client, url: &Url) -> Option<&'a crate::proxy::ProxyServer> {
    client.proxy.for_url(url)
        .filter(|proxy| proxy.kind == crate::proxy::ProxyKind::Http && url.scheme() == "http")
}

/// Whether to speak HTTP/2 without TLS to the server of `url`. A proxy that
/// forwards requests is spoken to in HTTP/1.1.
fn h2c(client: &Client, url: &Url) -> bool {
    client.h2c_prior_knowledge && forwarding_proxy(client, url).is_none()
}

/// A connection on which a request for `url` can be sent: to its server,
/// directly or through a proxy's tunnel, or to the proxy that forwards it.
fn connect_http(url: &Url, client: &Client) -> Result<TcpStream> {
    if let Some(cancellation) = &client.cancellation {
        cancellation.check()?;
    }
    let port = url.port_or_default().ok_or_else(|| {
        Error::UnsupportedScheme(format!("no default port for {}", url.scheme()))
    })?;
    let Some(proxy) = client.proxy.for_url(url) else {
        let stream = connect_tcp(url.host_str(), port, client.timeout)?;
        if let Some(cancellation) = &client.cancellation {
            cancellation.attach(&stream)?;
        }
        return Ok(stream);
    };
    let mut stream = connect_tcp(&proxy.host, proxy.port, client.timeout).map_err(|error| {
        Error::Proxy(format!("cannot reach the proxy at {}:{} ({error})", proxy.host, proxy.port))
    })?;
    if let Some(cancellation) = &client.cancellation {
        cancellation.attach(&stream)?;
    }
    if forwarding_proxy(client, url).is_none() {
        proxy.tunnel(&mut stream, url.host_str(), port, &client.user_agent)?;
    }
    Ok(stream)
}

fn connect_tcp(host: &str, port: u16, timeout: Option<Duration>) -> Result<TcpStream> {
    // Strip brackets from IPv6 literal for to_socket_addrs.
    let host_clean = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<_> = (host_clean, port)
        .to_socket_addrs()?
        .collect();
    if addrs.is_empty() {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("cannot resolve {}:{}", host, port),
        )));
    }
    let mut last_err = None;
    for addr in addrs {
        let res = match timeout {
            Some(t) => TcpStream::connect_timeout(&addr, t),
            None => TcpStream::connect(addr),
        };
        match res {
            Ok(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)?;
                s.set_nodelay(true).ok();
                return Ok(s);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(Error::Io(last_err.unwrap()))
}

/// Session tickets live in the config, so sharing one per ALPN list is what
/// allows later connections to a host to resume.
static TLS_CONFIGS: Mutex<Vec<(Vec<Vec<u8>>, Arc<rustls::ClientConfig>)>> = Mutex::new(Vec::new());

#[allow(deprecated)] // ring provider is deprecated upstream (no PQ), still fine for us
fn tls_config(alpn: &[&[u8]]) -> Result<Arc<rustls::ClientConfig>> {
    let mut configs = TLS_CONFIGS.lock().unwrap();
    if let Some((_, cfg)) = configs.iter().find(|(protocols, _)| protocols == alpn) {
        return Ok(cfg.clone());
    }
    let root_store = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = rustls::crypto::ring::default_provider();
    let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    let protocols = cfg.alpn_protocols.clone();
    let cfg = Arc::new(cfg);
    configs.push((protocols, cfg.clone()));
    Ok(cfg)
}

/// Open a TCP connection to `url` and complete a TLS handshake offering
/// `alpn`. Returns the established TLS stream.
fn tls_connect(
    url: &Url,
    client: &Client,
    alpn: &[&[u8]],
) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    let stream = connect_http(url, client)?;
    let server_name = ServerName::try_from(url.host_str().trim_start_matches('[').trim_end_matches(']').to_string())
        .map_err(|e| Error::Tls(format!("bad server name: {}", e)))?;
    let cfg = tls_config(alpn)?;
    let tls = rustls::ClientConnection::new(cfg, server_name)
        .map_err(|e| Error::Tls(e.to_string()))?;
    let mut tls_stream = rustls::StreamOwned::new(tls, stream);
    while tls_stream.conn.is_handshaking() {
        tls_stream.conn.complete_io(&mut tls_stream.sock)?;
    }
    Ok(tls_stream)
}

/// GET one hop, from the cache if the client has one.
fn fetch_http(client: &Client, url: &Url) -> Result<FetchResponse> {
    let context = client.policy.context(url, true);
    let cookie = client
        .cookies
        .as_ref()
        .and_then(|store| store.request_cookie_header(&url.to_string(), context));
    let Some(cache) = client.cache.as_ref().filter(|_| client.forced_version.is_none()) else {
        return fetch_network(client, url, cookie.as_deref(), &[]);
    };
    let request_header = |name: &str| match name {
        "accept" => Some(client.accept.clone().unwrap_or_else(|| "*/*".into())),
        "accept-encoding" => Some(ACCEPT_ENCODING.into()),
        "accept-language" => Some(client.accept_language.clone()),
        "cookie" => cookie.clone(),
        "origin" => client.origin.clone(),
        "referer" => referer_for(client, url),
        "user-agent" => Some(client.user_agent.clone()),
        _ => None,
    };
    let key = cache::Key::new(url, client.origin.as_deref(), client.cookies.is_some(), context);
    let stored = cache.load(&key).filter(|entry| entry.matches(&request_header));
    let response = match stored {
        Some(entry) if entry.is_fresh() && !client.revalidate => entry.into_response(url.clone()),
        stored => {
            let requested = cache::now();
            let conditions = stored.as_ref().map(|entry| entry.validators()).unwrap_or_default();
            let mut response = fetch_network(client, url, cookie.as_deref(), &conditions)?;
            if response.status == 304 {
                if let Some(entry) = stored {
                    response = entry.updated_by(&response);
                }
            }
            match cache::Entry::new(&response, requested, &request_header) {
                Some(entry) => cache.store(&key, &entry),
                // What was stored is outdated, unless the server just failed.
                None if response.status < 500 => cache.remove(&key),
                None => {}
            }
            response
        }
    };
    http1::check_body_size(response.body.len(), client.max_response_bytes)?;
    Ok(response)
}

/// A request that can be cancelled or uses a protocol of its own needs a
/// connection of its own.
fn may_pool(client: &Client) -> bool {
    client.cancellation.is_none() && client.forced_version.is_none()
}

fn connect_http1(url: &Url, client: &Client) -> Result<pool::Stream> {
    Ok(if url.scheme() == "https" {
        pool::Stream::Tls(Box::new(tls_connect(url, client, &[b"http/1.1"])?))
    } else {
        pool::Stream::Plain(connect_http(url, client)?)
    })
}

/// GET one hop over a pooled connection.
fn fetch_pooled(client: &Client, url: &Url, cookie: Option<&str>, extra: &[(&'static str, String)]) -> Result<FetchResponse> {
    let target = url.request_target();
    let limit = client.max_response_bytes;
    let mut opened = None;
    if url.scheme() == "https" || h2c(client, url) {
        let request = crate::h2client::request(&url.authority(), "GET", &target, client, cookie, url, extra)?;
        match pool::send_http2(client, url, &request) {
            Ok(pool::Sent::Http2(response)) => return response.into_fetch(url.clone(), limit),
            Ok(pool::Sent::Http1(stream)) => opened = stream,
            Err(Error::H2(e)) if url.scheme() == "https" => {
                // Some servers reset h2 streams (or our h2 use trips them);
                // retry the request once over HTTP/1.1.
                eprintln!("[donnatella-net] h2 fetch failed ({}), retrying over HTTP/1.1", e);
            }
            Err(e) => return Err(e),
        }
    }
    let mut request = http1_req("GET", url, &target, Version::Http11, client, cookie);
    for (name, value) in extra {
        request.header(name, value);
    }
    let response = match opened {
        Some(stream) => pool::send_http1_on(client, url, &request, stream),
        None => pool::send_http1(client, url, &request, || connect_http1(url, client)),
    }?;
    into_fetch(response, url.clone(), limit)
}

fn fetch_network(client: &Client, url: &Url, cookie: Option<&str>, extra: &[(&'static str, String)]) -> Result<FetchResponse> {
    let response = fetch_network_inner(client, url, cookie, extra)?;
    client.learn_hsts(&response)?;
    Ok(response)
}

fn fetch_network_inner(client: &Client, url: &Url, cookie: Option<&str>, extra: &[(&'static str, String)]) -> Result<FetchResponse> {
    if may_pool(client) {
        return fetch_pooled(client, url, cookie, extra);
    }
    let authority = url.authority();
    let target = url.request_target();

    let version = client.forced_version.unwrap_or(Version::Http11);
    let http1_request = || {
        let mut request = http1_req("GET", url, &target, version, client, cookie);
        if version != Version::Http09 {
            for (name, value) in extra {
                request.header(name, value);
            }
        }
        request
    };

    if url.scheme() == "https" {
        let tls_stream = tls_connect(url, client, &[b"h2", b"http/1.1"])?;
        let negotiated = tls_stream.conn.alpn_protocol().map(|p| p.to_vec());
        if negotiated.as_deref() == Some(b"h2") {
            match crate::h2client::fetch(
                tls_stream,
                &authority,
                "GET",
                &target,
                client,
                cookie,
                url.clone(),
            ) {
                Ok(resp) => return Ok(resp),
                Err(Error::ResponseTooLarge) => return Err(Error::ResponseTooLarge),
                Err(e) => {
                    // Some servers reset h2 streams (or our h2 use trips them);
                    // retry the request once over HTTP/1.1 on a fresh connection.
                    eprintln!("[donnatella-net] h2 fetch failed ({}), retrying over HTTP/1.1", e);
                    let fallback = tls_connect(url, client, &[b"http/1.1"])?;
                    let resp = http1::send_with_body(fallback, &http1_request(), &authority, &[], client.max_response_bytes, client.dispatch(url))?;
                    return into_fetch(resp, url.clone(), client.max_response_bytes);
                }
            }
        }
        let resp = http1::send_with_body(tls_stream, &http1_request(), &authority, &[], client.max_response_bytes, client.dispatch(url))?;
        return into_fetch(resp, url.clone(), client.max_response_bytes);
    }

    let stream = connect_http(url, client)?;

    // plain http
    if h2c(client, url) && client.forced_version.is_none() {
        return crate::h2client::fetch(
            stream,
            &authority,
            "GET",
            &target,
            client,
            cookie,
            url.clone(),
        );
    }
    let resp = http1::send_with_body(stream, &http1_request(), &authority, &[], client.max_response_bytes, client.dispatch(url))?;
    into_fetch(resp, url.clone(), client.max_response_bytes)
}

fn post_http(client: &Client, url: &Url, post: PostBody<'_>) -> Result<FetchResponse> {
    let version = client.forced_version.unwrap_or(Version::Http11);
    if version == Version::Http09 {
        return Err(Error::Http("POST requires HTTP/1.0 or later".into()));
    }
    if url.scheme() == "http" && h2c(client, url) && client.forced_version.is_none() {
        return Err(Error::Http("POST over HTTP/2 cleartext is unsupported".into()));
    }
    if let Some(cache) = &client.cache {
        cache.invalidate(url);
    }
    let cookie = client
        .cookies
        .as_ref()
        .and_then(|store| store.request_cookie_header(&url.to_string(), client.policy.context(url, false)));
    let mut req = http1_req("POST", url, &url.request_target(), version, client, cookie.as_deref());
    req.header("Content-Type", post.content_type);
    // Browsers send the initiator's origin on POST; derive it from the
    // page URL (the thread referer).
    if let Some(referer) = effective_referer(client) {
        if let Ok(page) = Url::parse(&referer) {
            if matches!(page.scheme(), "http" | "https") {
                req.header("Origin", &format!("{}://{}", page.scheme(), page.authority()));
            }
        }
    }
    let authority = url.authority();
    let resp = if url.scheme() == "https" {
        // Select HTTP/1.1 before sending anything so we can transmit the
        // body once through the existing HTTP/1.x path.
        let stream = tls_connect(url, client, &[b"http/1.1"])?;
        http1::send_with_body(stream, &req, &authority, post.body, client.max_response_bytes, client.dispatch(url))?
    } else {
        let stream = connect_http(url, client)?;
        http1::send_with_body(stream, &req, &authority, post.body, client.max_response_bytes, client.dispatch(url))?
    };
    let response = into_fetch(resp, url.clone(), client.max_response_bytes)?;
    client.learn_hsts(&response)?;
    Ok(response)
}

fn http1_req(method: &str, url: &Url, target: &str, version: Version, client: &Client, cookie: Option<&str>) -> http1::Request {
    // A proxy that forwards the request needs to be told where to.
    let proxy = forwarding_proxy(client, url).filter(|_| version != Version::Http09 && target.starts_with('/'));
    let mut req = http1::Request {
        method: method.into(),
        target: match proxy {
            Some(_) => format!("http://{}{target}", url.authority()),
            None => target.into(),
        },
        version,
        headers: Vec::new(),
        body: Vec::new(),
    };
    if version != Version::Http09 {
        if let Some(authorization) = proxy.and_then(|proxy| proxy.authorization()) {
            req.header("Proxy-Authorization", &authorization);
        }
        req.header("User-Agent", &client.user_agent);
        req.header(
            "Accept",
            client.accept.as_deref().unwrap_or("*/*"),
        );
        req.header("Accept-Language", &client.accept_language);
        req.header("Accept-Encoding", ACCEPT_ENCODING);
        if let Some(origin) = &client.origin {
            req.header("Origin", origin);
        }
        if let Some(referer) = referer_for(client, url) {
            req.header("Referer", &referer);
        }
        if let Some(c) = cookie {
            req.header("Cookie", c);
        }
    }
    req
}

/// The encodings [`decode_content`] can undo.
pub(crate) const ACCEPT_ENCODING: &str = "gzip, deflate";

/// Decode a response body per its `Content-Encoding` header. Servers
/// occasionally send gzip even when it was not requested; handing the
/// compressed bytes to callers would corrupt CSS, fonts and images.
/// Unknown encodings are passed through unchanged.
pub(crate) fn decode_content(
    headers: &[(String, String)],
    body: Vec<u8>,
    limit: Option<usize>,
) -> Result<Vec<u8>> {
    let encoding = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
        .map(|(_, v)| v.trim().to_ascii_lowercase());
    let decoded = match encoding.as_deref() {
        Some("gzip") | Some("x-gzip") => read_limited(flate2::read::GzDecoder::new(body.as_slice()), limit),
        Some("deflate") => {
            // Deflate is ambiguous: zlib wrapper (RFC 1950) or raw (RFC 1951).
            match read_limited(flate2::read::ZlibDecoder::new(body.as_slice()), limit) {
                Err(Error::Io(_)) => read_limited(flate2::read::DeflateDecoder::new(body.as_slice()), limit),
                other => other,
            }
        }
        _ => return Ok(body),
    };
    match decoded {
        Err(Error::Io(_)) => Ok(body),
        other => other,
    }
}

fn into_fetch(r: http1::Response, url: Url, limit: Option<usize>) -> Result<FetchResponse> {
    let body = decode_content(&r.headers, r.body, limit)?;
    Ok(FetchResponse {
        final_url: url,
        crossed_origin: false,
        status: r.status,
        reason: r.reason,
        version: r.version.as_str().to_string(),
        headers: r.headers,
        body,
    })
}

fn read_limited(reader: impl Read, limit: Option<usize>) -> Result<Vec<u8>> {
    match limit {
        Some(max) => {
            let body = read_all(reader.take((max as u64).saturating_add(1)))?;
            http1::check_body_size(body.len(), limit)?;
            Ok(body)
        }
        None => Ok(read_all(reader)?),
    }
}

/// Fetch with an explicit HTTP version (0.9 / 1.0 / 1.1) over plain TCP.
pub fn fetch_with_version(url: &str, version: Version) -> Result<FetchResponse> {
    let client = Client {
        forced_version: Some(version),
        ..Default::default()
    };
    fetch_with(&client, url)
}

/// Read all bytes from a reader (helper for tests and file URLs).
pub fn read_all(mut r: impl Read) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    r.read_to_end(&mut v)?;
    Ok(v)
}

/// Minimal base64 encoder (standard alphabet with padding).
pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}
