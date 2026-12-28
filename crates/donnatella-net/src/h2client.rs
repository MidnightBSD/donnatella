//! HTTP/2 client built on the `h2` protocol crate, driven synchronously over
//! any blocking `Read + Write` stream via [`crate::sync_io::BlockingIo`].
//! Used for TLS connections where ALPN negotiated `h2`, and for h2c
//! (cleartext prior knowledge).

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
    let io = BlockingIo::new(stream);
    // Large receive windows so big bodies (e.g. 500KB scripts) don't stall
    // waiting for WINDOW_UPDATE round-trips through the sync IO bridge.
    let mut builder = h2::client::Builder::new();
    builder
        .initial_window_size(16 * 1024 * 1024)
        .initial_connection_window_size(16 * 1024 * 1024);
    let (mut send_request, conn) = builder
        .handshake::<_, bytes::Bytes>(io)
        .await
        .map_err(|e| Error::H2(e.to_string()))?;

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
    if let Some(r) = crate::client::referer_for(client, &url) {
        builder = builder.header("referer", r);
    }
    if let Some(c) = cookie {
        builder = builder.header("cookie", c);
    }
    let request = builder.body(()).map_err(|e| Error::H2(e.to_string()))?;

    let work = async {
        let (response, _send) = send_request
            .send_request(request, true)
            .map_err(|e| Error::H2(e.to_string()))?;
        let response = response.await.map_err(|e| Error::H2(e.to_string()))?;
        let status = response.status().as_u16();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let mut body_stream = response.into_body();
        let mut body = Vec::new();
        while let Some(chunk) = body_stream.next().await {
            let chunk = chunk.map_err(|e| Error::H2(e.to_string()))?;
            crate::http1::check_body_size(body.len().saturating_add(chunk.len()), client.max_response_bytes)?;
            body.extend_from_slice(&chunk);
            body_stream.flow_control().release_capacity(chunk.len()).map_err(|e| Error::H2(e.to_string()))?;
        }
        Ok::<_, Error>((status, headers, body))
    };

    // Race work against the connection driver: `work` finishes when the
    // response body is done; we then drop the driver (the peer may keep the
    // connection open, so awaiting it to completion would hang).
    let drive = async { conn.await.map_err(|e| Error::H2(e.to_string())) };
    let work_res = tokio::select! {
        r = work => r,
        _ = drive => Err(Error::H2("connection closed before response".into())),
    };
    let (status, headers, body) = work_res?;
    let body = crate::client::decode_content(&headers, body, client.max_response_bytes)?;

    Ok(FetchResponse {
        final_url: url,
        crossed_origin: false,
        status,
        reason: String::new(),
        version: "HTTP/2".into(),
        headers,
        body,
    })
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
