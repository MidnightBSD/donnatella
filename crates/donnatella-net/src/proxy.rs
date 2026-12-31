//! Proxy servers: which one a request goes through, and how to reach a host
//! through it.
//!
//! - an HTTP proxy receives `http://` requests in absolute form and opens a
//!   `CONNECT` tunnel for `https://`
//! - a SOCKS5 proxy (RFC 1928) opens a tunnel for both, and resolves the
//!   host name itself
//!
//! Hosts on this machine never go through a proxy. Neither does QUIC.

use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use crate::error::{Error, Result};
use crate::url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    Http,
    Socks5,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProxyServer {
    pub kind: ProxyKind,
    /// Without brackets when it is an IPv6 address.
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// The password stays out of logs.
impl fmt::Debug for ProxyServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyServer")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "…"))
            .finish()
    }
}

impl ProxyServer {
    /// Parse `[scheme://][user[:password]@]host[:port]`. The scheme is
    /// `http` (the default), `socks5`, `socks5h` or `socks`; the port
    /// defaults to 8080 for HTTP and 1080 for SOCKS.
    pub fn parse(text: &str) -> std::result::Result<ProxyServer, String> {
        let text = text.trim();
        let (scheme, rest) = match text.split_once("://") {
            Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
            None => ("http".to_owned(), text),
        };
        let kind = match scheme.as_str() {
            "http" => ProxyKind::Http,
            "socks5" | "socks5h" | "socks" => ProxyKind::Socks5,
            "https" => return Err("proxies reached over TLS are not supported".into()),
            other => return Err(format!("unsupported proxy type: {other}")),
        };
        let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
        let (credentials, address) = match rest.rsplit_once('@') {
            Some((credentials, address)) => (Some(credentials), address),
            None => (None, rest),
        };
        let (username, password) = match credentials {
            Some(credentials) => {
                let (username, password) = match credentials.split_once(':') {
                    Some((username, password)) => (username, Some(percent_decode(password))),
                    None => (credentials, None),
                };
                (Some(percent_decode(username)), password)
            }
            None => (None, None),
        };
        let (host, port) = if let Some(bracketed) = address.strip_prefix('[') {
            let (host, after) = bracketed.split_once(']').ok_or("unclosed [ in the proxy address")?;
            (host, after.strip_prefix(':'))
        } else {
            match address.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (address, None),
            }
        };
        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err("the proxy needs a host name".into());
        }
        let port = match port {
            Some(port) => port.parse::<u16>().ok().filter(|port| *port != 0)
                .ok_or_else(|| format!("bad proxy port: {port}"))?,
            None if kind == ProxyKind::Http => 8080,
            None => 1080,
        };
        Ok(ProxyServer { kind, host: host.to_owned(), port, username, password })
    }

    /// Tells connections through this proxy from other connections.
    pub(crate) fn key(&self) -> String {
        format!("{:?}|{}|{}|{}", self.kind, self.host, self.port, self.username.as_deref().unwrap_or(""))
    }

    /// The `Proxy-Authorization` value for an HTTP proxy that wants one.
    pub(crate) fn authorization(&self) -> Option<String> {
        let username = self.username.as_deref()?;
        let credentials = format!("{username}:{}", self.password.as_deref().unwrap_or(""));
        Some(format!("Basic {}", base64_encode(credentials.as_bytes())))
    }

    /// Ask the proxy, already connected on `stream`, for a tunnel to
    /// `host:port`. Afterwards the stream is a connection to that host.
    pub(crate) fn tunnel<S: Read + Write>(&self, stream: &mut S, host: &str, port: u16, user_agent: &str) -> Result<()> {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let opened = match self.kind {
            ProxyKind::Http => self.connect_tunnel(stream, host, port, user_agent),
            ProxyKind::Socks5 => self.socks5_tunnel(stream, host, port),
        };
        opened.map_err(|error| match error {
            // Say who was slow: nothing has been sent to the host yet.
            Error::Io(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                Error::Proxy("the proxy did not answer in time".into())
            }
            Error::Io(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                Error::Proxy("the proxy closed the connection".into())
            }
            other => other,
        })
    }

    fn connect_tunnel<S: Read + Write>(&self, stream: &mut S, host: &str, port: u16, user_agent: &str) -> Result<()> {
        let authority = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
        let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: {user_agent}\r\n");
        if let Some(authorization) = self.authorization() {
            request.push_str(&format!("Proxy-Authorization: {authorization}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes())?;
        stream.flush()?;
        // One byte at a time: what follows the head belongs to the tunnel.
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > 16 * 1024 {
                return Err(Error::Proxy("the proxy's answer is too long".into()));
            }
            let mut byte = [0];
            if stream.read(&mut byte)? == 0 {
                return Err(Error::Proxy("the proxy closed the connection".into()));
            }
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head);
        let status_line = head.lines().next().unwrap_or("");
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or("");
        let status = parts.next().and_then(|status| status.parse::<u16>().ok());
        match status {
            Some(200..=299) if version.starts_with("HTTP/") => Ok(()),
            Some(407) => Err(Error::Proxy("the proxy wants a user name and password (407)".into())),
            Some(_) => Err(Error::Proxy(format!("the proxy refused the connection: {}", status_line.trim()))),
            None => Err(Error::Proxy("the proxy did not answer in HTTP".into())),
        }
    }

    fn socks5_tunnel<S: Read + Write>(&self, stream: &mut S, host: &str, port: u16) -> Result<()> {
        const NO_AUTHENTICATION: u8 = 0;
        const PASSWORD: u8 = 2;
        let refused = |what: &str| Error::Proxy(format!("the SOCKS proxy {what}"));
        let offered: &[u8] = if self.username.is_some() { &[NO_AUTHENTICATION, PASSWORD] } else { &[NO_AUTHENTICATION] };
        let mut greeting = vec![5, offered.len() as u8];
        greeting.extend_from_slice(offered);
        stream.write_all(&greeting)?;
        stream.flush()?;
        let mut chosen = [0; 2];
        stream.read_exact(&mut chosen)?;
        if chosen[0] != 5 {
            return Err(refused("did not answer in SOCKS5"));
        }
        match chosen[1] {
            NO_AUTHENTICATION => {}
            PASSWORD if self.username.is_some() => {
                let username = self.username.as_deref().unwrap_or("").as_bytes();
                let password = self.password.as_deref().unwrap_or("").as_bytes();
                if username.len() > 255 || password.len() > 255 {
                    return Err(refused("cannot take a name or password that long"));
                }
                let mut login = vec![1, username.len() as u8];
                login.extend_from_slice(username);
                login.push(password.len() as u8);
                login.extend_from_slice(password);
                stream.write_all(&login)?;
                stream.flush()?;
                let mut answer = [0; 2];
                stream.read_exact(&mut answer)?;
                if answer[1] != 0 {
                    return Err(refused("rejected the user name or password"));
                }
            }
            _ => return Err(refused("wants a user name and password")),
        }
        let mut request = vec![5, 1, 0];
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(address)) => {
                request.push(1);
                request.extend_from_slice(&address.octets());
            }
            Ok(IpAddr::V6(address)) => {
                request.push(4);
                request.extend_from_slice(&address.octets());
            }
            // the proxy resolves names
            Err(_) => {
                if host.len() > 255 {
                    return Err(refused("cannot take a host name that long"));
                }
                request.push(3);
                request.push(host.len() as u8);
                request.extend_from_slice(host.as_bytes());
            }
        }
        request.extend_from_slice(&port.to_be_bytes());
        stream.write_all(&request)?;
        stream.flush()?;
        let mut reply = [0; 4];
        stream.read_exact(&mut reply)?;
        if reply[0] != 5 {
            return Err(refused("did not answer in SOCKS5"));
        }
        if reply[1] != 0 {
            return Err(refused(match reply[1] {
                2 => "does not allow this connection",
                3 => "cannot reach the network",
                4 => "cannot reach the host",
                5 => "was refused by the host",
                6 => "timed out",
                _ => "could not connect",
            }));
        }
        // the address it connected from, which nobody needs
        let bound = match reply[3] {
            1 => 4,
            4 => 16,
            3 => {
                let mut length = [0];
                stream.read_exact(&mut length)?;
                length[0] as usize
            }
            _ => return Err(refused("sent an address of an unknown kind")),
        };
        let mut rest = vec![0; bound + 2];
        stream.read_exact(&mut rest)?;
        Ok(())
    }
}

/// Which proxy the requests of each scheme use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxySettings {
    /// For `http://` addresses.
    pub http: Option<ProxyServer>,
    /// For `https://` addresses.
    pub https: Option<ProxyServer>,
    /// Hosts reached directly: `example.com` (and what is under it),
    /// `host:port`, an address, `10.0.0.0/8`, or `*` for every host.
    pub no_proxy: Vec<String>,
}

impl ProxySettings {
    /// No proxy at all.
    pub fn direct() -> ProxySettings {
        ProxySettings::default()
    }

    /// One proxy for everything but the hosts in `no_proxy`.
    pub fn all(server: ProxyServer, no_proxy: &str) -> ProxySettings {
        ProxySettings { http: Some(server.clone()), https: Some(server), no_proxy: split_no_proxy(no_proxy) }
    }

    /// What the environment asks for: `http_proxy`, `https_proxy`,
    /// `all_proxy` and `no_proxy`, as other programs read them.
    pub fn from_env() -> ProxySettings {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    fn from_vars(var: impl Fn(&str) -> Option<String>) -> ProxySettings {
        let either = |lower: &str| {
            var(lower).or_else(|| var(&lower.to_ascii_uppercase())).filter(|value| !value.trim().is_empty())
        };
        let server = |name: &str, value: Option<String>| {
            let value = value?;
            match ProxyServer::parse(&value) {
                Ok(server) => Some(server),
                Err(error) => {
                    eprintln!("[donnatella-net] ignoring {name}: {error}");
                    None
                }
            }
        };
        let all = server("all_proxy", either("all_proxy"));
        ProxySettings {
            // Only lower case: a web server passes a request's `Proxy`
            // header to its programs as HTTP_PROXY.
            http: server("http_proxy", var("http_proxy").filter(|value| !value.trim().is_empty())).or_else(|| all.clone()),
            https: server("https_proxy", either("https_proxy")).or(all),
            no_proxy: split_no_proxy(&either("no_proxy").unwrap_or_default()),
        }
    }

    /// The proxy for a request to `url`, if it goes through one.
    pub fn for_url(&self, url: &Url) -> Option<&ProxyServer> {
        let server = match url.scheme() {
            "http" => self.http.as_ref(),
            "https" => self.https.as_ref(),
            _ => None,
        }?;
        let host = url.host_str().trim_start_matches('[').trim_end_matches(']');
        let direct = is_local(host)
            || self.no_proxy.iter().any(|rule| rule_matches(rule, host, url.port_or_default()));
        (!direct).then_some(server)
    }
}

fn split_no_proxy(text: &str) -> Vec<String> {
    text.split([',', ';', ' ', '\n'])
        .map(str::trim)
        .filter(|rule| !rule.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// This machine, whatever it is called.
fn is_local(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
}

fn rule_matches(rule: &str, host: &str, port: Option<u16>) -> bool {
    if rule == "*" {
        return true;
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if let Some((network, bits)) = rule.split_once('/') {
        let (Ok(network), Ok(bits), Ok(address)) = (network.parse::<Ipv4Addr>(), bits.parse::<u32>(), host.parse::<Ipv4Addr>()) else {
            return false;
        };
        let mask = if bits >= 32 { u32::MAX } else { !(u32::MAX >> bits) };
        return u32::from(network) & mask == u32::from(address) & mask;
    }
    // [v6]:port, host:port or a bare IPv6 address
    let (name, rule_port) = if let Some(bracketed) = rule.strip_prefix('[') {
        match bracketed.split_once(']') {
            Some((name, after)) => (name, after.strip_prefix(':')),
            None => (bracketed, None),
        }
    } else {
        match rule.rsplit_once(':') {
            Some((name, digits)) if !name.contains(':') => (name, Some(digits)),
            _ => (rule, None),
        }
    };
    if let Some(rule_port) = rule_port {
        if rule_port.parse::<u16>().ok() != port {
            return false;
        }
    }
    let name = name.trim_start_matches("*.").trim_start_matches('.').trim_end_matches('.');
    !name.is_empty() && (host == name || host.ends_with(&format!(".{name}")))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%' && i + 2 < bytes.len())
            .then(|| text.get(i + 1..i + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok()))
            .flatten();
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(ALPHABET[(group >> (18 - 6 * index) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// What a [`Client`](crate::Client) uses unless it is given other settings.
static DEFAULT: Mutex<Option<Arc<ProxySettings>>> = Mutex::new(None);

/// The settings new clients start with: the environment's, until
/// [`set_default`] replaces them.
pub fn default_settings() -> Arc<ProxySettings> {
    DEFAULT.lock().unwrap().get_or_insert_with(|| Arc::new(ProxySettings::from_env())).clone()
}

/// Replace the settings new clients start with.
pub fn set_default(settings: ProxySettings) {
    *DEFAULT.lock().unwrap() = Some(Arc::new(settings));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn proxy_addresses_parse() {
        let server = ProxyServer::parse("proxy.example:3128").unwrap();
        assert_eq!((server.kind, server.host.as_str(), server.port), (ProxyKind::Http, "proxy.example", 3128));
        assert_eq!((server.username, server.password), (None, None));

        let server = ProxyServer::parse(" http://us%40er:p%3Ass@proxy.example/ ").unwrap();
        assert_eq!((server.host.as_str(), server.port), ("proxy.example", 8080));
        assert_eq!((server.username.as_deref(), server.password.as_deref()), (Some("us@er"), Some("p:ss")));

        for scheme in ["socks5", "socks5h", "SOCKS"] {
            let server = ProxyServer::parse(&format!("{scheme}://[::1]")).unwrap();
            assert_eq!((server.kind, server.host.as_str(), server.port), (ProxyKind::Socks5, "::1", 1080));
        }
        let server = ProxyServer::parse("socks5://user@[2001:db8::1]:9050").unwrap();
        assert_eq!((server.host.as_str(), server.port, server.username.as_deref(), server.password), ("2001:db8::1", 9050, Some("user"), None));

        for bad in ["", "http://", "https://proxy.example", "socks4://proxy.example", "proxy.example:0", "proxy.example:http", "[::1", "a b:80"] {
            assert!(ProxyServer::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn passwords_are_not_printed() {
        let server = ProxyServer::parse("http://user:secret@proxy.example").unwrap();
        assert!(!format!("{server:?}").contains("secret"));
        assert_eq!(server.authorization().as_deref(), Some("Basic dXNlcjpzZWNyZXQ="));
        assert_eq!(ProxyServer::parse("proxy.example").unwrap().authorization(), None);
    }

    #[test]
    fn base64_pads() {
        for (text, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64_encode(text.as_bytes()), encoded);
        }
    }

    #[test]
    fn each_scheme_has_its_proxy() {
        let http = ProxyServer::parse("http-proxy.example:3128").unwrap();
        let https = ProxyServer::parse("socks5://tls-proxy.example").unwrap();
        let settings = ProxySettings { http: Some(http.clone()), https: Some(https.clone()), no_proxy: Vec::new() };
        assert_eq!(settings.for_url(&url("http://example.com/")), Some(&http));
        assert_eq!(settings.for_url(&url("https://example.com/")), Some(&https));
        assert_eq!(settings.for_url(&url("file:///etc/motd")), None);
        assert_eq!(ProxySettings::direct().for_url(&url("http://example.com/")), None);
    }

    #[test]
    fn this_machine_is_reached_directly() {
        let settings = ProxySettings::all(ProxyServer::parse("proxy.example").unwrap(), "");
        for local in ["http://localhost/", "http://LOCALHOST:8080/", "https://app.localhost/", "http://127.0.0.1:3000/", "http://127.8.9.10/", "http://[::1]:8080/"] {
            assert_eq!(settings.for_url(&url(local)), None, "{local}");
        }
        assert!(settings.for_url(&url("http://localhost.example/")).is_some());
        assert!(settings.for_url(&url("http://192.168.1.1/")).is_some());
    }

    #[test]
    fn no_proxy_rules_match_hosts_and_what_is_under_them() {
        let settings = ProxySettings::all(
            ProxyServer::parse("proxy.example").unwrap(),
            "Example.com, .internal.test;*.corp.test intranet:8080 10.0.0.0/8,192.168.1.7 [2001:db8::1]:443",
        );
        let direct = [
            "http://example.com/", "https://www.example.com/", "http://a.b.EXAMPLE.com./",
            "http://internal.test/", "http://wiki.internal.test/", "http://build.corp.test/",
            "http://intranet:8080/", "http://10.1.2.3/", "http://192.168.1.7:81/", "https://[2001:db8::1]/",
        ];
        for address in direct {
            assert_eq!(settings.for_url(&url(address)), None, "{address}");
        }
        let proxied = [
            "http://notexample.com/", "http://example.com.evil.test/", "http://intranet/", "http://intranet:8081/",
            "http://11.0.0.1/", "http://192.168.1.70/", "https://[2001:db8::1]:8443/", "http://[2001:db8::2]/",
        ];
        for address in proxied {
            assert!(settings.for_url(&url(address)).is_some(), "{address}");
        }
        let everything = ProxySettings::all(ProxyServer::parse("proxy.example").unwrap(), "*");
        assert_eq!(everything.for_url(&url("https://example.org/")), None);
    }

    #[test]
    fn the_environment_names_proxies() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
        };
        let settings = ProxySettings::from_vars(vars(&[
            ("http_proxy", "http://plain.example:3128"),
            ("HTTPS_PROXY", "socks5://secure.example"),
            ("NO_PROXY", "example.com,.test"),
        ]));
        assert_eq!(settings.http.as_ref().map(|server| server.host.as_str()), Some("plain.example"));
        assert_eq!(settings.https.as_ref().map(|server| (server.kind, server.port)), Some((ProxyKind::Socks5, 1080)));
        assert_eq!(settings.no_proxy, ["example.com", ".test"]);

        // all_proxy fills in; an upper-case HTTP_PROXY is not trusted
        let settings = ProxySettings::from_vars(vars(&[("HTTP_PROXY", "attacker.example:1"), ("all_proxy", "socks5://all.example:9050")]));
        assert_eq!(settings.http.as_ref().map(|server| server.host.as_str()), Some("all.example"));
        assert_eq!(settings.https.as_ref().map(|server| server.host.as_str()), Some("all.example"));

        // values that cannot be used are ignored
        let settings = ProxySettings::from_vars(vars(&[("http_proxy", "https://tls.example"), ("https_proxy", " ")]));
        assert_eq!(settings, ProxySettings::direct());
        assert_eq!(ProxySettings::from_vars(|_| None), ProxySettings::direct());
    }

    /// Accept one connection and hand it to `serve`.
    fn one_connection(serve: impl FnOnce(TcpStream) + Send + 'static) -> (u16, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        (port, std::thread::spawn(move || serve(listener.accept().unwrap().0)))
    }

    fn read_head(stream: &mut TcpStream) -> String {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 1, "head so far: {:?}", String::from_utf8_lossy(&head));
            head.push(byte[0]);
        }
        String::from_utf8(head).unwrap()
    }

    fn client_through(server: ProxyServer) -> crate::Client {
        crate::Client { proxy: Arc::new(ProxySettings::all(server, "")), cache: None, ..Default::default() }
    }

    #[test]
    fn an_http_proxy_gets_the_whole_address() {
        let (port, proxy) = one_connection(|mut stream| {
            let head = read_head(&mut stream);
            assert!(head.starts_with("GET http://origin.test:8080/a%20b?q=1 HTTP/1.1\r\n"), "{head}");
            assert!(head.contains("\r\nHost: origin.test:8080\r\n"), "{head}");
            assert!(head.contains("\r\nProxy-Authorization: Basic dXNlcjpzZWNyZXQ=\r\n"), "{head}");
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nproxied").unwrap();
        });
        let client = client_through(ProxyServer::parse(&format!("http://user:secret@127.0.0.1:{port}")).unwrap());
        let response = crate::fetch_with(&client, "http://origin.test:8080/a b?q=1#fragment").unwrap();
        assert_eq!((response.status, response.text().as_str()), (200, "proxied"));
        proxy.join().unwrap();
    }

    #[test]
    fn a_post_goes_through_an_http_proxy() {
        let (port, proxy) = one_connection(|mut stream| {
            let head = read_head(&mut stream);
            assert!(head.starts_with("POST http://origin.test/submit HTTP/1.1\r\n"), "{head}");
            assert!(!head.contains("Proxy-Authorization"), "{head}");
            let mut body = [0; 3];
            stream.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"a=1");
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
        });
        let client = client_through(ProxyServer::parse(&format!("127.0.0.1:{port}")).unwrap());
        let response = crate::post_with(&client, "http://origin.test/submit", "application/x-www-form-urlencoded", b"a=1").unwrap();
        assert_eq!(response.text(), "ok");
        proxy.join().unwrap();
    }

    #[test]
    fn a_connect_tunnel_carries_what_follows() {
        let (port, proxy) = one_connection(|mut stream| {
            let head = read_head(&mut stream);
            assert!(head.starts_with("CONNECT [2001:db8::1]:443 HTTP/1.1\r\nHost: [2001:db8::1]:443\r\n"), "{head}");
            assert!(head.contains("\r\nUser-Agent: test-agent\r\n"), "{head}");
            assert!(head.contains("\r\nProxy-Authorization: Basic dXNlcjo=\r\n"), "{head}");
            stream.write_all(b"HTTP/1.1 200 Connection established\r\nVia: test\r\n\r\npong").unwrap();
            let mut ping = [0; 4];
            stream.read_exact(&mut ping).unwrap();
            assert_eq!(&ping, b"ping");
        });
        let server = ProxyServer::parse("http://user@proxy.example").unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        server.tunnel(&mut stream, "[2001:db8::1]", 443, "test-agent").unwrap();
        stream.write_all(b"ping").unwrap();
        let mut pong = [0; 4];
        stream.read_exact(&mut pong).unwrap();
        assert_eq!(&pong, b"pong");
        proxy.join().unwrap();
    }

    #[test]
    fn a_refused_tunnel_is_an_error() {
        for (answer, expected) in [
            ("HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\n\r\n", "user name and password"),
            ("HTTP/1.1 403 Forbidden\r\n\r\n", "403 Forbidden"),
            ("SSH-2.0-OpenSSH\r\n\r\n", "did not answer in HTTP"),
            ("HTTP/1.1 200", "closed the connection"),
        ] {
            let (port, proxy) = one_connection(move |mut stream| {
                read_head(&mut stream);
                stream.write_all(answer.as_bytes()).unwrap();
            });
            let server = ProxyServer::parse("proxy.example").unwrap();
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            match server.tunnel(&mut stream, "example.com", 443, "test-agent") {
                Err(Error::Proxy(message)) => assert!(message.contains(expected), "{message}"),
                other => panic!("{answer:?}: {other:?}"),
            }
            proxy.join().unwrap();
        }
    }

    #[test]
    fn a_request_goes_through_a_socks5_proxy_that_resolves_the_name() {
        let (port, proxy) = one_connection(|mut stream| {
            let mut greeting = [0; 4];
            stream.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 2, 0, 2]);
            stream.write_all(&[5, 2]).unwrap();
            let mut login = [0; 13];
            stream.read_exact(&mut login).unwrap();
            assert_eq!(&login, b"\x01\x04user\x06secret");
            stream.write_all(&[1, 0]).unwrap();
            let mut request = [0; 18];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"\x05\x01\x00\x03\x0borigin.test\x1f\x90");
            // bound to a host name, to check that it is skipped
            stream.write_all(b"\x05\x00\x00\x03\x04host\x00\x50").unwrap();
            let head = read_head(&mut stream);
            assert!(head.starts_with("GET /page HTTP/1.1\r\n"), "{head}");
            assert!(!head.contains("Proxy-Authorization"), "{head}");
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nsocks").unwrap();
        });
        let client = client_through(ProxyServer::parse(&format!("socks5://user:secret@127.0.0.1:{port}")).unwrap());
        let response = crate::fetch_with(&client, "http://origin.test:8080/page").unwrap();
        assert_eq!(response.text(), "socks");
        proxy.join().unwrap();
    }

    #[test]
    fn socks5_addresses_and_refusals() {
        // an IPv4 address is sent as one; the proxy then refuses
        let (port, proxy) = one_connection(|mut stream| {
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            stream.write_all(&[5, 0]).unwrap();
            let mut request = [0; 10];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request, [5, 1, 0, 1, 192, 0, 2, 7, 0x01, 0xbb]);
            stream.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        });
        let server = ProxyServer::parse("socks5://proxy.example").unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        match server.tunnel(&mut stream, "192.0.2.7", 443, "") {
            Err(Error::Proxy(message)) => assert!(message.contains("refused by the host"), "{message}"),
            other => panic!("{other:?}"),
        }
        proxy.join().unwrap();

        // a proxy that insists on a password we do not have
        let (port, proxy) = one_connection(|mut stream| {
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[5, 0xff]).unwrap();
        });
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        match server.tunnel(&mut stream, "example.com", 443, "") {
            Err(Error::Proxy(message)) => assert!(message.contains("user name and password"), "{message}"),
            other => panic!("{other:?}"),
        }
        proxy.join().unwrap();
    }

    #[test]
    fn a_silent_or_vanishing_proxy_is_blamed() {
        for kind in ["http", "socks5"] {
            let server = ProxyServer::parse(&format!("{kind}://proxy.example")).unwrap();
            // accepts and then says nothing
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let _held = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_millis(100))).unwrap();
            match server.tunnel(&mut stream, "example.com", 443, "") {
                Err(Error::Proxy(message)) => assert!(message.contains("did not answer in time"), "{kind}: {message}"),
                other => panic!("{kind}: {other:?}"),
            }
            // accepts, reads the request and hangs up
            let (port, proxy) = one_connection(|mut stream| {
                let _ = stream.read(&mut [0; 64]);
            });
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            match server.tunnel(&mut stream, "example.com", 443, "") {
                Err(Error::Proxy(message)) => assert!(message.contains("closed the connection"), "{kind}: {message}"),
                other => panic!("{kind}: {other:?}"),
            }
            proxy.join().unwrap();
        }
    }

    #[test]
    fn a_proxy_that_is_down_is_named_in_the_error() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let client = client_through(ProxyServer::parse(&format!("127.0.0.1:{port}")).unwrap());
        match crate::fetch_with(&client, "http://origin.test/") {
            Err(Error::Proxy(message)) => assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}"),
            other => panic!("{other:?}"),
        }
    }
}
