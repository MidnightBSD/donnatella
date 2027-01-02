//! Connections kept open between requests.
//!
//! HTTP/2 connections are shared: one per origin, driven by a background
//! thread, with any number of requests on it at a time. HTTP/1.1 connections
//! carry one request at a time and wait here in between.
//!
//! Only GET and HEAD go through the pool. A server may close an idle
//! connection at the very moment it is reused, and only a request without
//! side effects can then simply be sent again.

use std::collections::HashMap;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};

use super::{connect_http, tls_config, Client};
use crate::error::{Error, Result};
use crate::h2client::{self, RawResponse};
use crate::http1;
use crate::url::Url;

/// Shorter than the keep-alive timeout of common servers.
const IDLE_LIMIT: Duration = Duration::from_secs(30);
const IDLE_PER_ORIGIN: usize = 6;
const IDLE_TOTAL: usize = 48;

type SendRequest = h2::client::SendRequest<bytes::Bytes>;

pub(super) enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Stream {
    fn socket(&self) -> &TcpStream {
        match self {
            Stream::Plain(stream) => stream,
            Stream::Tls(stream) => &stream.sock,
        }
    }

    /// Whether the connection is open with nothing waiting to be read. Bytes
    /// nobody asked for could be mistaken for the next response.
    fn is_quiet(&mut self) -> bool {
        if let Stream::Tls(stream) = self {
            if !stream.conn.process_new_packets().is_ok_and(|state| state.plaintext_bytes_to_read() == 0) {
                return false;
            }
        }
        let socket = self.socket();
        if socket.set_nonblocking(true).is_err() {
            return false;
        }
        let peeked = socket.peek(&mut [0]);
        socket.set_nonblocking(false).is_ok()
            && peeked.is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
    }

    fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket().set_read_timeout(timeout)?;
        self.socket().set_write_timeout(timeout)
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(stream) => stream.read(buf),
            Stream::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(stream) => stream.write(buf),
            Stream::Tls(stream) => stream.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(stream) => stream.flush(),
            Stream::Tls(stream) => stream.flush(),
        }
    }
}

// ---- HTTP/1.1 --------------------------------------------------------------

struct Idle {
    origin: String,
    stream: Stream,
    since: Instant,
}

/// Oldest first.
static IDLE: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

/// Connections through a proxy are kept apart from direct ones.
fn origin_key(client: &Client, url: &Url) -> String {
    let origin = format!("{}://{}:{}", url.scheme(), url.host_str(), url.port_or_default().unwrap_or(0));
    match client.proxy.for_url(url) {
        Some(proxy) => format!("{origin} via {}", proxy.key()),
        None => origin,
    }
}

fn take_idle(origin: &str, timeout: Option<Duration>) -> Option<Stream> {
    loop {
        let mut candidate = {
            let mut idle = IDLE.lock().unwrap();
            idle.retain(|entry| entry.since.elapsed() < IDLE_LIMIT);
            let newest = idle.iter().rposition(|entry| entry.origin == origin)?;
            idle.remove(newest).stream
        };
        if candidate.is_quiet() && candidate.set_timeout(timeout).is_ok() {
            return Some(candidate);
        }
    }
}

fn keep_idle(origin: String, stream: Stream) {
    let mut idle = IDLE.lock().unwrap();
    idle.retain(|entry| entry.since.elapsed() < IDLE_LIMIT);
    if idle.iter().filter(|entry| entry.origin == origin).count() >= IDLE_PER_ORIGIN {
        return;
    }
    if idle.len() >= IDLE_TOTAL {
        idle.remove(0);
    }
    idle.push(Idle { origin, stream, since: Instant::now() });
}

/// Send a GET or HEAD over HTTP/1.1, on an idle connection if there is one
/// and otherwise on the one `connect` opens.
pub(super) fn send_http1(
    client: &Client,
    url: &Url,
    request: &http1::Request,
    connect: impl FnOnce() -> Result<Stream>,
) -> Result<http1::Response> {
    debug_assert!(matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS"));
    let origin = origin_key(client, url);
    let authority = url.authority();
    let send = |stream| http1::exchange(stream, request, &authority, &[], client.max_response_bytes, true, client.dispatch(url));
    let mut outcome = None;
    while let Some(stream) = take_idle(&origin, client.timeout) {
        match send(stream) {
            Err(failure) if failure.closed_unanswered => continue,
            other => {
                outcome = Some(other);
                break;
            }
        }
    }
    let outcome = match outcome {
        Some(outcome) => outcome,
        None => send(connect()?),
    };
    finish(origin, outcome)
}

/// Like [`send_http1`], on a connection that was just opened.
pub(super) fn send_http1_on(client: &Client, url: &Url, request: &http1::Request, stream: Stream) -> Result<http1::Response> {
    stream.set_timeout(client.timeout)?;
    let outcome = http1::exchange(stream, request, &url.authority(), &[], client.max_response_bytes, true, client.dispatch(url));
    finish(origin_key(client, url), outcome)
}

fn finish(
    origin: String,
    outcome: std::result::Result<(http1::Response, Option<Stream>), http1::Failure>,
) -> Result<http1::Response> {
    let (response, stream) = outcome.map_err(|failure| failure.error)?;
    if let Some(stream) = stream {
        keep_idle(origin, stream);
    }
    Ok(response)
}

// ---- HTTP/2 ----------------------------------------------------------------

/// The thread that drives every shared connection.
fn runtime() -> Result<&'static tokio::runtime::Handle> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Handle>> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        let handle = runtime.handle().clone();
        std::thread::Builder::new().name("http2".into())
            .spawn(move || runtime.block_on(std::future::pending::<()>())).ok()?;
        Some(handle)
    }).as_ref().ok_or_else(|| Error::H2("cannot start the connection thread".into()))
}

/// Run `work` on the connection thread and wait for it here.
fn run<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> Result<T> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    runtime()?.spawn(async move { let _ = sender.send(work.await); });
    receiver.recv().map_err(|_| Error::H2("connection task failed".into()))
}

#[derive(Clone)]
struct Shared {
    id: u64,
    sender: SendRequest,
    used: Instant,
}

enum Origin {
    /// Someone is opening the first connection; wait to see what it speaks.
    Connecting,
    Http2(Shared),
    /// Connections are not shared, so there is nothing to wait for.
    Http1,
}

static ORIGINS: Mutex<Option<HashMap<String, Origin>>> = Mutex::new(None);
static CONNECTED: Condvar = Condvar::new();

fn with_origins<T>(action: impl FnOnce(&mut HashMap<String, Origin>) -> T) -> T {
    action(ORIGINS.lock().unwrap().get_or_insert_default())
}

/// The connection to use for `origin`, or `None` to open one. If `None`, the
/// second value tells whether others are waiting for the outcome.
fn shared_connection(origin: &str) -> (Option<Shared>, bool) {
    let mut guard = ORIGINS.lock().unwrap();
    let mut waited = false;
    loop {
        let origins = guard.get_or_insert_default();
        match origins.get_mut(origin) {
            Some(Origin::Connecting) => {
                waited = true;
                guard = CONNECTED.wait(guard).unwrap();
            }
            Some(Origin::Http2(shared)) if shared.used.elapsed() < IDLE_LIMIT => {
                shared.used = Instant::now();
                return (Some(shared.clone()), false);
            }
            Some(Origin::Http1) => return (None, false),
            // The connection we waited for failed. Do not queue up behind
            // one more attempt after another.
            None if waited => return (None, false),
            _ => {
                // Dropping the last sender closes a connection once its
                // streams have ended.
                origins.retain(|_, entry| !matches!(entry, Origin::Http2(shared) if shared.used.elapsed() >= IDLE_LIMIT));
                origins.insert(origin.to_owned(), Origin::Connecting);
                return (None, true);
            }
        }
    }
}

/// Lets the waiting threads go on, whatever became of the connection.
struct Announce<'a>(&'a str);

impl Drop for Announce<'_> {
    fn drop(&mut self) {
        with_origins(|origins| {
            if matches!(origins.get(self.0), Some(Origin::Connecting)) {
                origins.remove(self.0);
            }
        });
        CONNECTED.notify_all();
    }
}

fn forget(origin: &str, id: u64) {
    with_origins(|origins| {
        if matches!(origins.get(origin), Some(Origin::Http2(shared)) if shared.id == id) {
            origins.remove(origin);
        }
    });
}

enum Opened {
    Http2(SendRequest),
    Http1(Stream),
}

async fn handshake<S>(stream: S) -> Result<SendRequest>
where S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static {
    let (sender, connection) = h2client::connection_settings().handshake::<_, bytes::Bytes>(stream).await
        .map_err(|e| Error::H2(e.to_string()))?;
    tokio::spawn(async move { let _ = connection.await; });
    Ok(sender)
}

/// Connect to `url`; over TLS, let the server choose the protocol.
fn open(client: &Client, url: &Url) -> Result<Opened> {
    let tls = if url.scheme() == "https" {
        let host = url.host_str().trim_start_matches('[').trim_end_matches(']').to_string();
        let name = ServerName::try_from(host).map_err(|e| Error::Tls(format!("bad server name: {}", e)))?;
        Some((name, tls_config(&[b"h2", b"http/1.1"])?))
    } else {
        None
    };
    let socket = connect_http(url, client)?;
    let dispatch = (tls.is_none() && client.hsts_store().is_some()).then(|| client.dispatch(url));
    socket.set_nonblocking(true)?;
    let timeout = client.timeout;
    run(async move {
        let connect = async move {
            if let Some(dispatch) = dispatch {
                // Keep blocking profile I/O off the shared async runtime.
                let io = crate::sync_io::BlockingIo::with_dispatch(socket, dispatch);
                return Ok(Opened::Http2(handshake(io).await?));
            }
            let socket = tokio::net::TcpStream::from_std(socket)?;
            let Some((name, config)) = tls else {
                return Ok(Opened::Http2(handshake(socket).await?));
            };
            let stream = tokio_rustls::TlsConnector::from(config).connect(name, socket).await?;
            if stream.get_ref().1.alpn_protocol() == Some(b"h2") {
                return Ok(Opened::Http2(handshake(stream).await?));
            }
            let (socket, connection) = stream.into_inner();
            let socket = socket.into_std()?;
            socket.set_nonblocking(false)?;
            Ok(Opened::Http1(Stream::Tls(Box::new(StreamOwned::new(connection, socket)))))
        };
        match timeout {
            Some(limit) => tokio::time::timeout(limit, connect).await
                .unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut).into())),
            None => connect.await,
        }
    })?
}

pub(super) enum Sent {
    Http2(RawResponse),
    /// The server does not speak HTTP/2; here is a connection to it, unless
    /// that was known before opening one.
    Http1(Option<Stream>),
}

/// Send `request` over the origin's shared HTTP/2 connection, opening it if
/// necessary.
pub(super) fn send_http2(client: &Client, url: &Url, request: &http::Request<()>) -> Result<Sent> {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut origin = origin_key(client, url);
    // A plaintext driver retains its profile for every write. Never share
    // that connection with another profile or an unguarded client.
    if url.scheme() == "http" {
        if let Some(store) = client.hsts_store() {
            origin.push_str(&format!(" profile={:p}", std::sync::Arc::as_ptr(store)));
        }
    }
    let mut retried = false;
    loop {
        let (existing, announce) = shared_connection(&origin);
        let reused = existing.is_some();
        let shared = match existing {
            Some(shared) => shared,
            None => {
                let _announce = announce.then(|| Announce(&origin));
                if with_origins(|origins| matches!(origins.get(&origin), Some(Origin::Http1))) {
                    return Ok(Sent::Http1(None));
                }
                match open(client, url)? {
                    Opened::Http1(stream) => {
                        with_origins(|origins| origins.insert(origin.clone(), Origin::Http1));
                        return Ok(Sent::Http1(Some(stream)));
                    }
                    Opened::Http2(sender) => {
                        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let shared = Shared { id, sender, used: Instant::now() };
                        with_origins(|origins| origins.insert(origin.clone(), Origin::Http2(shared.clone())));
                        shared
                    }
                }
            }
        };
        match run(h2client::exchange(shared.sender, request.clone(), client.max_response_bytes, client.timeout))? {
            Ok(response) => return Ok(Sent::Http2(response)),
            Err(failure) => {
                if failure.connection {
                    forget(&origin, shared.id);
                    if reused && !retried {
                        retried = true;
                        continue;
                    }
                }
                return Err(failure.error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Trust a made-up certificate for `localhost` in this test process.
    fn server_config() -> rustls::ServerConfig {
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "proxied.test".to_string()]).unwrap();
        let certificate = certified.cert.der().clone();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate.clone()).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut client = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots).with_no_client_auth();
        client.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        super::super::TLS_CONFIGS.lock().unwrap().insert(0, (client.alpn_protocols.clone(), Arc::new(client)));
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
            .with_single_cert(vec![certificate], rustls::pki_types::PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der()).into())
            .unwrap()
    }

    /// One server of each kind, in one test because they share the roots.
    #[test]
    fn tls_connections_are_reused_with_either_protocol() {
        let base = server_config();
        for protocol in ["h2", "http/1.1"] {
            let mut config = base.clone();
            config.alpn_protocols = vec![protocol.into()];
            let config = Arc::new(config);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let accepted = Arc::new(AtomicUsize::new(0));
            let counter = accepted.clone();
            std::thread::spawn(move || {
                for socket in listener.incoming() {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let connection = rustls::ServerConnection::new(config.clone()).unwrap();
                    let mut stream = StreamOwned::new(connection, socket.unwrap());
                    while stream.conn.is_handshaking() {
                        stream.conn.complete_io(&mut stream.sock).unwrap();
                    }
                    std::thread::spawn(move || if protocol == "h2" { serve_http2(stream) } else { serve_http1(stream) });
                }
            });
            let client = Client::default();
            let mut versions = Vec::new();
            for n in 0..3 {
                let response = super::super::fetch_with(&client, &format!("https://localhost:{port}/{n}")).unwrap();
                assert_eq!(response.text(), "x".repeat(100_000));
                versions.push(response.version);
            }
            assert_eq!(versions, [if protocol == "h2" { "HTTP/2" } else { "HTTP/1.1" }; 3]);
            assert_eq!(accepted.load(Ordering::SeqCst), 1, "{protocol}");

            // The same server through a proxy's tunnel, under a name that
            // only the proxy can resolve.
            let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy_port = proxy.local_addr().unwrap().port();
            let tunnels = Arc::new(AtomicUsize::new(0));
            let counter = tunnels.clone();
            std::thread::spawn(move || {
                for socket in proxy.incoming() {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let mut socket = socket.unwrap();
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        if socket.read(&mut byte).unwrap_or(0) == 0 { return; }
                        head.push(byte[0]);
                    }
                    assert!(head.starts_with(format!("CONNECT proxied.test:{port} HTTP/1.1\r\n").as_bytes()));
                    let server = TcpStream::connect(("127.0.0.1", port)).unwrap();
                    socket.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
                    for (mut from, mut to) in [
                        (socket.try_clone().unwrap(), server.try_clone().unwrap()),
                        (server, socket),
                    ] {
                        std::thread::spawn(move || {
                            let _ = io::copy(&mut from, &mut to);
                            let _ = to.shutdown(std::net::Shutdown::Write);
                        });
                    }
                }
            });
            let server = crate::proxy::ProxyServer::parse(&format!("127.0.0.1:{proxy_port}")).unwrap();
            let client = Client { proxy: Arc::new(crate::proxy::ProxySettings::all(server, "")), ..Default::default() };
            for n in 0..2 {
                let response = super::super::fetch_with(&client, &format!("https://proxied.test:{port}/{n}")).unwrap();
                assert_eq!(response.text(), "x".repeat(100_000));
                assert_eq!(response.version, if protocol == "h2" { "HTTP/2" } else { "HTTP/1.1" });
            }
            assert_eq!(tunnels.load(Ordering::SeqCst), 1, "{protocol}: the tunnel is reused");
            assert_eq!(accepted.load(Ordering::SeqCst), 2, "{protocol}");
        }
    }

    fn serve_http1(mut stream: impl Read + Write) {
        loop {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if stream.read(&mut byte).unwrap_or(0) == 0 { return; }
                head.push(byte[0]);
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n{}", "x".repeat(100_000)).unwrap();
            stream.flush().unwrap();
        }
    }

    fn serve_http2(stream: StreamOwned<rustls::ServerConnection, TcpStream>) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let io = crate::sync_io::BlockingIo::new(stream);
            let mut connection = h2::server::handshake(io).await.unwrap();
            while let Some(Ok((_, mut respond))) = connection.accept().await {
                let mut send = respond.send_response(http::Response::new(()), false).unwrap();
                send.send_data("x".repeat(100_000).into(), true).unwrap();
            }
        });
    }
}
