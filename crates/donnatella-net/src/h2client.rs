//! HTTP/2 client built on the `h2` protocol crate, driven synchronously over
//! any blocking `Read + Write` stream via [`crate::sync_io::BlockingIo`].
//! Used for TLS connections where ALPN negotiated `h2`, and for h2c
//! (cleartext prior knowledge).

use std::future::Future;
use std::time::Duration;

use futures::StreamExt;

use crate::client::FetchResponse;
use crate::error::{Error, Result};
use crate::sync_io::{BlockingIo, NonBlock};
use crate::url::Url;

/// Perform a single GET over an HTTP/2 connection on `stream`.
pub fn fetch<S: NonBlock + Send + 'static>(
    stream: S,
    authority: &str,
    method: &str,
    target: &str,
    client: &crate::client::Client,
    cookie: Option<&str>,
    url: Url,
) -> Result<FetchResponse> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::H2(e.to_string()))?;
    rt.block_on(fetch_async(stream, authority, method, target, client, cookie, url))
}

async fn fetch_async<S: NonBlock + Send + 'static>(
    stream: S,
    authority: &str,
    method: &str,
    target: &str,
    client: &crate::client::Client,
    cookie: Option<&str>,
    url: Url,
) -> Result<FetchResponse> {
    let (send_request, conn) = connection_settings()
        .handshake::<_, bytes::Bytes>(BlockingIo::new(stream))
        .await
        .map_err(h2_error)?;
    let request = request(authority, method, target, client, cookie, &url, &[])?;
    let work = exchange(send_request, request, client.max_response_bytes, None, client.dispatch(&url));

    // Race work against the connection driver: `work` finishes when the
    // response body is done; we then drop the driver (the peer may keep the
    // connection open, so awaiting it to completion would hang).
    let drive = async { conn.await.map_err(h2_error) };
    let raw = tokio::select! {
        r = work => r.map_err(|failure| failure.error)?,
        _ = drive => return Err(Error::H2("connection closed before response".into())),
    };
    raw.into_fetch(url, client.max_response_bytes)
}

fn h2_error(e: h2::Error) -> Error {
    Error::H2(e.to_string())
}

/// Large receive windows so big bodies (e.g. 500KB scripts) don't stall
/// waiting for WINDOW_UPDATE round trips.
pub(crate) fn connection_settings() -> h2::client::Builder {
    let mut builder = h2::client::Builder::new();
    builder
        .initial_window_size(16 * 1024 * 1024)
        .initial_connection_window_size(16 * 1024 * 1024);
    builder
}

/// Build a bodiless request. This reads the thread's referer, so it has to
/// run on the thread that wants the resource.
pub(crate) fn request(
    authority: &str,
    method: &str,
    target: &str,
    client: &crate::client::Client,
    cookie: Option<&str>,
    url: &Url,
    extra: &[(&'static str, String)],
) -> Result<http::Request<()>> {
    let uri = format!("{}://{}{}", url.scheme(), authority, target);
    let mut builder = http::Request::builder()
        .method(method)
        .uri(&uri)
        // NOTE: no `host` header — in HTTP/2 the authority is the `:authority`
        // pseudo-header derived from the URI; an explicit `host` header makes
        // some servers (e.g. Google frontends) reset the stream.
        .header("user-agent", &client.user_agent)
        .header("accept", client.accept.as_deref().unwrap_or("*/*"))
        .header("accept-language", &client.accept_language)
        .header("accept-encoding", crate::client::ACCEPT_ENCODING);
    if let Some(origin) = &client.origin {
        builder = builder.header("origin", origin);
    }
    if let Some(r) = crate::client::referer_for(client, url) {
        builder = builder.header("referer", r);
    }
    if let Some(c) = cookie {
        builder = builder.header("cookie", c);
    }
    for (name, value) in extra {
        builder = builder.header(*name, value);
    }
    builder.body(()).map_err(|e| Error::H2(e.to_string()))
}

/// A response as it came off the wire, still content-encoded.
pub(crate) struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawResponse {
    pub(crate) fn into_fetch(self, url: Url, limit: Option<usize>) -> Result<FetchResponse> {
        let body = crate::client::decode_content(&self.headers, self.body, limit)?;
        Ok(FetchResponse {
            final_url: url,
            crossed_origin: false,
            status: self.status,
            reason: String::new(),
            version: "HTTP/2".into(),
            headers: self.headers,
            body,
        })
    }
}

pub(crate) struct Failure {
    pub error: Error,
    /// The connection is unusable, not just this stream.
    pub connection: bool,
}

impl From<h2::Error> for Failure {
    fn from(e: h2::Error) -> Self {
        Failure { connection: !e.is_reset(), error: h2_error(e) }
    }
}

/// Send `request` on a connection somebody else is driving. `timeout` bounds
/// every wait for the peer, not the whole transfer.
pub(crate) async fn exchange(
    send_request: h2::client::SendRequest<bytes::Bytes>,
    request: http::Request<()>,
    limit: Option<usize>,
    timeout: Option<Duration>,
    dispatch: crate::client::hsts::Dispatch,
) -> std::result::Result<RawResponse, Failure> {
    let mut send_request = patient(timeout, send_request.ready()).await??;
    let (response, _) = {
        let _permit = dispatch.check().map_err(|error| Failure { connection: false, error: error.into() })?;
        send_request.send_request(request, true)?
    };
    let response = patient(timeout, response).await??;
    let status = response.status().as_u16();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut body_stream = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = patient(timeout, body_stream.next()).await? {
        let chunk = chunk?;
        crate::http1::check_body_size(body.len().saturating_add(chunk.len()), limit)
            .map_err(|e| Failure { error: e.into(), connection: false })?;
        body.extend_from_slice(&chunk);
        body_stream.flow_control().release_capacity(chunk.len())?;
    }
    Ok(RawResponse { status, headers, body })
}

async fn patient<T>(timeout: Option<Duration>, wait: impl Future<Output = T>) -> std::result::Result<T, Failure> {
    match timeout {
        Some(limit) => tokio::time::timeout(limit, wait).await
            .map_err(|_| Failure { error: Error::H2("timed out".into()), connection: true }),
        None => Ok(wait.await),
    }
}

/// Fetch raw bytes of a resource over HTTP/2 (helper used by tests).
pub fn get<S: NonBlock + Send + 'static>(stream: S, authority: &str, target: &str) -> Result<(u16, Vec<u8>)> {
    let url = Url::parse(&format!("http://{}{}", authority, target))?;
    let client = crate::client::Client {
        user_agent: "donnatella-test".to_string(),
        ..Default::default()
    };
    let resp = fetch(stream, authority, "GET", target, &client, None, url)?;
    Ok((resp.status, resp.body))
}
