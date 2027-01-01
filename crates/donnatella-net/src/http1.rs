//! HTTP/0.9, HTTP/1.0 and HTTP/1.1 wire protocol over any `Read + Write`
//! stream (TCP, TLS, or an in-memory pipe for tests).
//!
//! - 0.9: `GET <target>\r\n`, response body is everything until EOF, no
//!   status line or headers.
//! - 1.0: full request line + headers; body delimited by Content-Length or
//!   connection close.
//! - 1.1: same, plus `Transfer-Encoding: chunked` and `Connection: close`
//!   semantics. [`send`] asks for `Connection: close` and reads one response;
//!   `exchange` can instead keep the connection for another request.

use std::io::{self, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Http09,
    Http10,
    Http11,
}

impl Version {
    pub fn as_str(&self) -> &'static str {
        match self {
            Version::Http09 => "HTTP/0.9",
            Version::Http10 => "HTTP/1.0",
            Version::Http11 => "HTTP/1.1",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub version: Version,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn get(target: &str, version: Version) -> Request {
        Request {
            method: "GET".into(),
            target: target.into(),
            version,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(&mut self, name: &str, value: &str) -> &mut Request {
        self.headers.push((name.into(), value.into()));
        self
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub version: Version,
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }
}

/// Buffered reader over a stream that supports "unread" of bytes already
/// consumed into the buffer, so header parsing doesn't lose body bytes.
pub struct BufferedStream<S> {
    stream: S,
    buf: Vec<u8>,
    pos: usize,
    /// Whether the peer has sent anything at all.
    received: bool,
}

impl<S: Read> BufferedStream<S> {
    pub fn new(stream: S) -> Self {
        BufferedStream {
            stream,
            buf: Vec::new(),
            pos: 0,
            received: false,
        }
    }

    fn fill(&mut self) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
            let mut tmp = [0u8; 8192];
            let n = self.stream.read(&mut tmp)?;
            self.buf.extend_from_slice(&tmp[..n]);
            self.received |= n > 0;
            Ok(n)
        } else {
            Ok(self.buf.len() - self.pos)
        }
    }

    /// Read a CRLF- (or LF-) terminated line, without the terminator.
    pub fn read_line(&mut self) -> io::Result<String> {
        let mut line = Vec::new();
        loop {
            if self.fill()? == 0 {
                if line.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "EOF in line",
                    ));
                }
                break;
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            if b == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                break;
            }
            line.push(b);
        }
        Ok(String::from_utf8_lossy(&line).into_owned())
    }

    pub fn read_exact(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            if self.fill()? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF in body",
                ));
            }
            let avail = self.buf.len() - self.pos;
            let take = avail.min(n - out.len());
            out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
        }
        Ok(out)
    }

    pub fn read_to_end(&mut self) -> io::Result<Vec<u8>> {
        self.read_to_end_limited(None)
    }

    fn read_to_end_limited(&mut self, limit: Option<usize>) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            if self.fill()? == 0 {
                break;
            }
            check_body_size(out.len().saturating_add(self.buf.len() - self.pos), limit)?;
            out.extend_from_slice(&self.buf[self.pos..]);
            self.pos = self.buf.len();
        }
        Ok(out)
    }

    pub fn into_inner(self) -> S {
        self.stream
    }
}

impl<S: Read + Write> BufferedStream<S> {
    pub fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.stream.write_all(data)
    }
    pub fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Send one request and read one response on `stream`.
pub fn send<S: Read + Write>(stream: S, req: &Request, host: &str) -> io::Result<Response> {
    send_with_body(stream, req, host, &req.body, None, Default::default())
}

/// Send a request with a borrowed body to avoid copying large payloads.
pub(crate) fn send_with_body<S: Read + Write>(
    stream: S,
    req: &Request,
    host: &str,
    body: &[u8],
    limit: Option<usize>,
    dispatch: crate::client::hsts::Dispatch,
) -> io::Result<Response> {
    exchange(stream, req, host, body, limit, false, dispatch).map(|(response, _)| response).map_err(|failure| failure.error)
}

/// A request that got no usable response.
pub(crate) struct Failure {
    pub error: io::Error,
    /// The peer hung up without sending a single byte, as it does when it
    /// closes an idle connection just as we reuse it.
    pub closed_unanswered: bool,
}

/// Send one request and read its response. With `persistent`, also return the
/// stream if the server leaves it open and the response ended exactly where
/// its framing said, so that another request can follow.
pub(crate) fn exchange<S: Read + Write>(
    stream: S,
    req: &Request,
    host: &str,
    body: &[u8],
    limit: Option<usize>,
    persistent: bool,
    dispatch: crate::client::hsts::Dispatch,
) -> Result<(Response, Option<S>), Failure> {
    let mut bs = BufferedStream::new(stream);
    match exchange_buffered(&mut bs, req, host, body, limit, persistent, dispatch) {
        Ok(response) => {
            let reusable = persistent && bs.pos == bs.buf.len() && keeps_connection(req, &response);
            Ok((response, reusable.then(|| bs.into_inner())))
        }
        Err(error) => {
            let closed_unanswered = !bs.received && matches!(error.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected);
            Err(Failure { error, closed_unanswered })
        }
    }
}

/// Whether the connection can carry another request after `response`.
/// Anything ambiguous about where the body ended rules that out.
fn keeps_connection(req: &Request, response: &Response) -> bool {
    let values = |name: &'static str| {
        response.headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    };
    if response.version != Version::Http11
        || response.status == 101
        || values("connection").any(|v| v.split(',').any(|token| token.trim().eq_ignore_ascii_case("close")))
    {
        return false;
    }
    if req.method.eq_ignore_ascii_case("HEAD") || matches!(response.status, 204 | 304) {
        return true;
    }
    let (encodings, lengths) = (values("transfer-encoding").count(), values("content-length").count());
    match (encodings, lengths) {
        (1, 0) => values("transfer-encoding").all(|v| v.eq_ignore_ascii_case("chunked")),
        (0, 1) => true,
        _ => false,
    }
}

fn exchange_buffered<S: Read + Write>(
    bs: &mut BufferedStream<S>,
    req: &Request,
    host: &str,
    body: &[u8],
    limit: Option<usize>,
    persistent: bool,
    dispatch: crate::client::hsts::Dispatch,
) -> io::Result<Response> {
    let breaks_line = |s: &str| s.contains(['\r', '\n', '\0']);
    if breaks_line(&req.method)
        || breaks_line(&req.target)
        || breaks_line(host)
        || req.headers.iter().any(|(k, v)| breaks_line(k) || breaks_line(v))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "line break in request head"));
    }

    // --- write request line + headers ---
    let mut head = String::new();
    match req.version {
        Version::Http09 => {
            head.push_str(&format!("{} {}\r\n", req.method, req.target));
        }
        v => {
            head.push_str(&format!(
                "{} {} {}\r\n",
                req.method,
                req.target,
                v.as_str()
            ));
            let mut has_host = false;
            let mut has_conn = false;
            let mut has_cl = false;
            for (k, _) in &req.headers {
                let kl = k.to_ascii_lowercase();
                if kl == "host" {
                    has_host = true;
                }
                if kl == "connection" {
                    has_conn = true;
                }
                if kl == "content-length" {
                    has_cl = true;
                }
            }
            if !has_host {
                head.push_str(&format!("Host: {}\r\n", host));
            }
            if !has_conn && req.version == Version::Http11 {
                head.push_str(if persistent { "Connection: keep-alive\r\n" } else { "Connection: close\r\n" });
            }
            if !has_cl && (!body.is_empty() || req.method.eq_ignore_ascii_case("POST")) {
                head.push_str(&format!("Content-Length: {}\r\n", body.len()));
            }
            for (k, v) in &req.headers {
                head.push_str(&format!("{}: {}\r\n", k, v));
            }
            head.push_str("\r\n");
        }
    }
    {
        // Never hold the dispatch permit while waiting for a response.
        let _permit = dispatch.check()?;
        bs.write_all(head.as_bytes())?;
    }
    if !body.is_empty() {
        bs.write_all(body)?;
    }
    bs.flush()?;

    // --- read response ---
    if req.version == Version::Http09 {
        let body = bs.read_to_end_limited(limit)?;
        return Ok(Response {
            version: Version::Http09,
            status: 200,
            reason: "OK".into(),
            headers: Vec::new(),
            body,
        });
    }

    let (version, status, reason, headers) = loop {
        let status_line = bs.read_line()?;
        let mut parts = status_line.splitn(3, ' ');
        let version_str = parts.next().unwrap_or("");
        let version = if version_str.contains("1.1") {
            Version::Http11
        } else if version_str.contains("1.0") {
            Version::Http10
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad status line: {:?}", status_line),
            ));
        };
        let status: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad status code in {:?}", status_line),
                )
            })?;
        let reason = parts.next().unwrap_or("").to_string();

        let headers = read_headers(bs)?;

        if status == 101 || !(100..200).contains(&status) {
            break (version, status, reason, headers);
        }
    };

    let body = if req.method.eq_ignore_ascii_case("HEAD") || matches!(status, 101 | 204 | 304) {
        Vec::new()
    } else {
        read_body(bs, &headers, limit)?
    };
    Ok(Response {
        version,
        status,
        reason,
        headers,
        body,
    })
}

fn read_headers<S: Read>(bs: &mut BufferedStream<S>) -> io::Result<Vec<(String, String)>> {
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let line = bs.read_line()?;
        if line.is_empty() {
            break;
        }
        // obs-fold: continuation lines start with SP/HTAB
        if (line.starts_with(' ') || line.starts_with('\t')) && !headers.is_empty() {
            let (_k, v) = headers.last_mut().unwrap();
            v.push(' ');
            v.push_str(line.trim());
            continue;
        }
        match line.find(':') {
            Some(i) => {
                let name = line[..i].trim().to_string();
                let value = line[i + 1..].trim().to_string();
                headers.push((name, value));
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad header line: {:?}", line),
                ));
            }
        }
    }
    Ok(headers)
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let name = name.to_ascii_lowercase();
    headers
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase() == name)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn check_body_size(size: usize, limit: Option<usize>) -> io::Result<()> {
    if limit.is_some_and(|max| size > max) {
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, "response body exceeds the requested limit"));
    }
    Ok(())
}

fn read_body<S: Read>(
    bs: &mut BufferedStream<S>,
    headers: &[(String, String)],
    limit: Option<usize>,
) -> io::Result<Vec<u8>> {
    let te = header(headers, "transfer-encoding").unwrap_or("");
    if te.to_ascii_lowercase().contains("chunked") {
        return read_chunked(bs, limit);
    }
    if let Some(cl) = header(headers, "content-length") {
        let n: usize = cl.trim().parse().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, format!("bad content-length {:?}", cl))
        })?;
        check_body_size(n, limit)?;
        return bs.read_exact(n);
    }
    // No length: read until EOF. For 1.1 without length and without chunked,
    // the server must close.
    bs.read_to_end_limited(limit)
}

fn read_chunked<S: Read>(bs: &mut BufferedStream<S>, limit: Option<usize>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let size_line = bs.read_line()?;
        let size_str = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad chunk size {:?}", size_line),
            )
        })?;
        if size == 0 {
            // trailers until empty line
            loop {
                let line = bs.read_line()?;
                if line.is_empty() {
                    break;
                }
            }
            break;
        }
        check_body_size(out.len().saturating_add(size), limit)?;
        let chunk = bs.read_exact(size)?;
        out.extend_from_slice(&chunk);
        let crlf = bs.read_exact(2)?;
        if crlf != b"\r\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing CRLF after chunk",
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A duplex in-memory stream: writes go to `written`, reads come from
    /// `to_read`.
    struct Pipe {
        to_read: Cursor<Vec<u8>>,
        written: Vec<u8>,
    }
    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.to_read.read(buf)
        }
    }
    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn http11_content_length() {
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\n\r\nhelloEXTRA";
        let pipe = Pipe {
            to_read: Cursor::new(resp.to_vec()),
            written: Vec::new(),
        };
        let r = send(pipe, &Request::get("/x", Version::Http11), "example.com").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.reason, "OK");
        assert_eq!(r.body, b"hello");
        assert_eq!(r.header("content-type"), Some("text/plain"));
    }

    #[test]
    fn http11_request_line_and_headers() {
        let resp = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
        let pipe = Pipe {
            to_read: Cursor::new(resp.to_vec()),
            written: Vec::new(),
        };
        let mut req = Request::get("/a b", Version::Http11);
        req.header("User-Agent", "donnatella/0.1");
        let r = send(pipe, &req, "example.com").unwrap();
        assert_eq!(r.status, 404);
    }

    #[test]
    fn http10_reads_until_close() {
        let resp = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nbody-until-eof";
        let pipe = Pipe {
            to_read: Cursor::new(resp.to_vec()),
            written: Vec::new(),
        };
        let r = send(pipe, &Request::get("/", Version::Http10), "h").unwrap();
        assert_eq!(r.version, Version::Http10);
        assert_eq!(r.body, b"body-until-eof");
    }

    #[test]
    fn http09_body_only() {
        let pipe = Pipe {
            to_read: Cursor::new(b"just the body\n".to_vec()),
            written: Vec::new(),
        };
        let r = send(pipe, &Request::get("/doc", Version::Http09), "h").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"just the body\n");
    }

    #[test]
    fn chunked_decoding() {
        let resp = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\nD;ext=1\r\n in\r\n\r\nchunks\r\n0\r\nX-Trailer: t\r\n\r\n";
        let pipe = Pipe {
            to_read: Cursor::new(resp.to_vec()),
            written: Vec::new(),
        };
        let r = send(pipe, &Request::get("/", Version::Http11), "h").unwrap();
        assert_eq!(r.body, b"Wikipedia in\r\n\r\nchunks");
    }

    #[test]
    fn header_obs_fold_and_case() {
        let resp = b"HTTP/1.1 200 OK\r\nX-Long: part1\r\n\tpart2\r\ncontent-length: 0\r\n\r\n";
        let pipe = Pipe {
            to_read: Cursor::new(resp.to_vec()),
            written: Vec::new(),
        };
        let r = send(pipe, &Request::get("/", Version::Http11), "h").unwrap();
        assert_eq!(r.header("x-long"), Some("part1 part2"));
    }
}
