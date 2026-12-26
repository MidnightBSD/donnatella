//! HTTP/3 client over QUIC, built on the `quinn` QUIC implementation and the
//! `h3` / `h3-quinn` protocol crates. A short-lived tokio runtime is created
//! per fetch because quinn's endpoint driver is tokio-based.

use std::net::ToSocketAddrs;
use std::sync::Arc;
use std::time::Duration;

use crate::client::FetchResponse;
use crate::error::{Error, Result};
use crate::url::Url;

/// Fetch `url` (must be `https://`) over HTTP/3 + QUIC.
pub fn fetch(url: &Url, user_agent: &str, timeout: Option<Duration>) -> Result<FetchResponse> {
    let url = url.clone();
    let ua = user_agent.to_string();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::H3(e.to_string()))?;
    rt.block_on(async move { fetch_async(&url, &ua, timeout).await })
}

async fn fetch_async(url: &Url, user_agent: &str, timeout: Option<Duration>) -> Result<FetchResponse> {
    let host = url.host_str().trim_start_matches('[').trim_end_matches(']');
    let port = url.port_or_default().unwrap_or(443);
    let server_name = host.to_string();

    // TLS config trusting webpki roots, ALPN "h3".
    let root_store = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    #[allow(deprecated)] // ring provider is deprecated upstream (no PQ), still fine for us
    let provider = rustls::crypto::ring::default_provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)
        .map_err(|e| Error::Tls(e.to_string()))?;
    let mut client_cfg = quinn::ClientConfig::new(Arc::new(crypto));
    if let Some(t) = timeout {
        client_cfg.transport_config(Arc::new({
            let mut tc = quinn::TransportConfig::default();
            tc.max_idle_timeout(Some(t.try_into().map_err(|_| Error::H3("bad timeout".into()))?));
            tc
        }));
    }

    let bind: std::net::SocketAddr = if host.contains(':') {
        "[::]:0".parse().unwrap()
    } else {
        "0.0.0.0:0".parse().unwrap()
    };
    let mut endpoint = quinn::Endpoint::client(bind).map_err(|e| Error::H3(e.to_string()))?;
    endpoint.set_default_client_config(client_cfg);

    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| Error::H3(format!("cannot resolve {}:{}", host, port)))?;

    let connecting = endpoint
        .connect(addr, &server_name)
        .map_err(|e| Error::H3(e.to_string()))?;
    let conn = connecting.await.map_err(|e| Error::H3(e.to_string()))?;

    let quinn_conn = h3_quinn::Connection::new(conn);
    let (mut driver, mut send_request) = h3::client::new(quinn_conn)
        .await
        .map_err(|e| Error::H3(e.to_string()))?;

    let drive = async move {
        let _ = futures::future::poll_fn(|cx| driver.poll_close(cx)).await;
    };

    let uri = format!(
        "{}://{}{}",
        url.scheme(),
        url.authority(),
        url.request_target()
    );
    let request = http::Request::builder()
        .method("GET")
        .uri(&uri)
        .header("host", url.authority())
        .header("user-agent", user_agent)
        .header("accept", "*/*")
        .body(())
        .map_err(|e| Error::H3(e.to_string()))?;

    let work = async move {
        let mut stream = send_request
            .send_request(request)
            .await
            .map_err(|e| Error::H3(e.to_string()))?;
        stream
            .finish()
            .await
            .map_err(|e| Error::H3(e.to_string()))?;
        let response = stream
            .recv_response()
            .await
            .map_err(|e| Error::H3(e.to_string()))?;
        let status = response.status().as_u16();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let mut body = Vec::new();
        while let Some(mut chunk) = stream.recv_data().await.map_err(|e| Error::H3(e.to_string()))? {
            let mut buf = vec![0u8; chunk.remaining()];
            use bytes::Buf;
            chunk.copy_to_slice(&mut buf);
            body.extend_from_slice(&buf);
        }
        Ok::<_, Error>((status, headers, body))
    };

    // Race: finish when the response body is done, not when the QUIC
    // connection closes.
    let work_res = tokio::select! {
        r = work => r,
        _ = drive => Err(Error::H3("connection closed before response".into())),
    };
    let (status, headers, body) = work_res?;

    Ok(FetchResponse {
        final_url: url.clone(),
        crossed_origin: false,
        status,
        reason: String::new(),
        version: "HTTP/3".into(),
        headers,
        body,
    })
}
