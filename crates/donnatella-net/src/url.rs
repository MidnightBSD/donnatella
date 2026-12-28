//! WHATWG-style URL parsing and resolution (RFC 3986 §5 as the base, with
//! the "special scheme" rules for http/https/ws/wss/ftp/file).
//!
//! Deviations from the WHATWG URL spec: no IDNA/Unicode host mapping (hosts
//! are lowercased ASCII/punycode only), no URL-encoded host parsing, and the
//! path is stored as-is (percent-encoding of unsafe characters happens when
//! building a request target).

use encoding_rs::{Encoding, EncoderResult, UTF_8};
use std::{borrow::Cow, fmt};

/// Schemes we treat as "special" (hierarchical, default ports, slash paths).
const SPECIAL_SCHEMES: [&str; 6] = ["http", "https", "ws", "wss", "ftp", "file"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub username: String,
    pub password: Option<String>,
    /// Host without brackets for IPv6 is *with* brackets; lowercased.
    pub host: Option<String>,
    pub port: Option<u16>,
    /// Always starts with '/' for special schemes (except file, may be empty).
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    InvalidScheme,
    InvalidPort,
    InvalidHost,
    MissingHost,
    RelativeWithoutBase,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            ParseError::Empty => "empty URL",
            ParseError::InvalidScheme => "invalid scheme",
            ParseError::InvalidPort => "invalid port",
            ParseError::InvalidHost => "invalid host",
            ParseError::MissingHost => "missing host",
            ParseError::RelativeWithoutBase => "relative URL without a base",
        };
        f.write_str(s)
    }
}

impl std::error::Error for ParseError {}

pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

pub fn is_special(scheme: &str) -> bool {
    SPECIAL_SCHEMES.contains(&scheme)
}

/// Encode a query in a document's character set, writing what it cannot hold
/// as a percent-encoded numeric character reference.
fn encode_query(encoding: &'static Encoding, query: &str) -> Vec<u8> {
    let mut encoder = encoding.new_encoder();
    let (mut out, mut rest) = (Vec::with_capacity(query.len() + 16), query);
    loop {
        out.reserve(rest.len() + 16);
        let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(rest, &mut out, true);
        rest = &rest[read..];
        match result {
            EncoderResult::InputEmpty => return out,
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(c) => out.extend(format!("%26%23{}%3B", u32::from(c)).bytes()),
        }
    }
}

/// Legacy document encodings affect URL query bytes, while paths and
/// fragments continue to use UTF-8.
pub fn query_encoding_override(label: &str) -> Option<impl Fn(&str) -> Cow<'_, [u8]> + use<>> {
    let encoding = Encoding::for_label(label.as_bytes())?.output_encoding();
    (encoding != UTF_8).then_some(query_encoder(move |query: &str| Cow::Owned(encode_query(encoding, query))))
}

// Supply the higher-ranked closure signature required by the URL parser.
fn query_encoder<F: Fn(&str) -> Cow<'_, [u8]>>(encode: F) -> F {
    encode
}

impl Url {
    pub fn parse(input: &str) -> Result<Url, ParseError> {
        Self::parse_with_base(input, None)
    }

    /// Parse `input`, resolving relative references against `base`.
    ///
    /// Web addresses are first put in the canonical form of the WHATWG URL
    /// standard, which is what scripts see, so that the host a script reads
    /// from a URL is the host that gets fetched.
    pub fn parse_with_base(input: &str, base: Option<&Url>) -> Result<Url, ParseError> {
        Self::parse_address(input, base, None)
    }

    /// Parse a web resource address with its document's query encoding.
    pub fn parse_with_base_and_encoding(input: &str, base: Option<&Url>, encoding: &str) -> Result<Url, ParseError> {
        Self::parse_address(input, base, Some(encoding))
    }

    fn parse_address(input: &str, base: Option<&Url>, encoding: Option<&str>) -> Result<Url, ParseError> {
        let web = |scheme: &str| matches!(scheme, "http" | "https" | "ws" | "wss");
        let written = Self::parse_written(input, base);
        let base = base.and_then(|base| url::Url::parse(&base.to_string()).ok());
        let encode = encoding.and_then(query_encoding_override);
        let encode = encode.as_ref().map(|encode| encode as &dyn Fn(&str) -> Cow<'_, [u8]>);
        match url::Url::options().base_url(base.as_ref()).encoding_override(encode).parse(input) {
            Ok(standard) if web(standard.scheme()) || standard.scheme() == "blob" => {
                Self::parse_written(standard.as_str(), None)
            }
            Err(_) if written.as_ref().is_ok_and(|url| web(&url.scheme) || url.scheme == "blob") => {
                Err(ParseError::InvalidHost)
            }
            _ => written,
        }
    }

    fn parse_written(input: &str, base: Option<&Url>) -> Result<Url, ParseError> {
        // Strip leading/trailing C0 controls and spaces; remove all tabs and
        // newlines (WHATWG URL parser step 1-2).
        let mut s: String = input
            .chars()
            .filter(|c| *c != '\t' && *c != '\n' && *c != '\r')
            .collect();
        while s.starts_with(|c: char| c <= ' ') {
            s.remove(0);
        }
        while s.ends_with(|c: char| c <= ' ') {
            s.pop();
        }
        if s.is_empty() {
            return match base {
                Some(b) => {
                    let mut u = b.clone();
                    u.fragment = None;
                    Ok(u)
                }
                None => Err(ParseError::Empty),
            };
        }

        // Scheme?
        let scheme_end = match s.find(':') {
            Some(i) if i > 0 && s[..i].chars().next().unwrap().is_ascii_alphabetic()
                && s[..i]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') =>
            {
                Some(i)
            }
            _ => None,
        };
        let (scheme, rest) = match scheme_end {
            Some(i) => (s[..i].to_ascii_lowercase(), &s[i + 1..]),
            None => {
                return match base {
                    Some(b) => resolve_relative(b, &s),
                    None => Err(ParseError::RelativeWithoutBase),
                };
            }
        };
        if !is_special(&scheme) && !matches!(scheme.as_str(), "file" | "data" | "about" | "blob") {
            return Err(ParseError::InvalidScheme);
        }

        let mut url = Url {
            scheme,
            username: String::new(),
            password: None,
            host: None,
            port: None,
            path: String::new(),
            query: None,
            fragment: None,
        };

        let mut rest = rest;
        if rest.starts_with("//") {
            rest = &rest[2..];
            // authority = up to next '/', '?' or '#'
            let end = rest
                .find(|c| c == '/' || c == '?' || c == '#')
                .unwrap_or(rest.len());
            let authority = &rest[..end];
            rest = &rest[end..];
            parse_authority(authority, &mut url)?;
        }

        // Split fragment, then query, from the path. `data:` payloads are
        // opaque: keep everything after the scheme (minus fragment) in path.
        if let Some(i) = rest.find('#') {
            url.fragment = Some(decode_or_raw(&rest[i + 1..]));
            rest = &rest[..i];
        }
        if url.scheme != "data" {
            if let Some(i) = rest.find('?') {
                url.query = Some(decode_or_raw(&rest[i + 1..]));
                rest = &rest[..i];
            }
        }
        url.path = rest.to_string();

        if url.scheme == "file" {
            if url.host.as_deref().map_or(false, |h| h != "localhost" && !h.is_empty()) {
                // keep remote-looking file hosts; client layer rejects them
            }
        } else if matches!(url.scheme.as_str(), "data" | "about" | "blob") {
            // opaque path, no host
        } else if url.host.is_none() {
            return Err(ParseError::MissingHost);
        }

        // Normalize: empty path on special scheme becomes "/".
        if is_special(&url.scheme) && url.path.is_empty() && url.host.is_some() {
            url.path = "/".into();
        }
        // Default port normalization.
        if url.port == default_port(&url.scheme) {
            url.port = None;
        }
        // Dot-segment removal for special schemes.
        if is_special(&url.scheme) {
            url.path = remove_dot_segments(&url.path);
        }
        Ok(url)
    }

    /// Resolve `input` (possibly relative) against this URL.
    pub fn join(&self, input: &str) -> Result<Url, ParseError> {
        Self::parse_with_base(input, Some(self))
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    pub fn host_str(&self) -> &str {
        self.host.as_deref().unwrap_or("")
    }

    pub fn port_or_default(&self) -> Option<u16> {
        self.port.or_else(|| default_port(&self.scheme))
    }

    /// Compare the tuple origins of two HTTP(S) URLs.
    pub fn same_http_origin(&self, other: &Self) -> bool {
        matches!(self.scheme(), "http" | "https")
            && self.scheme() == other.scheme()
            && self.host == other.host
            && self.port_or_default() == other.port_or_default()
    }

    /// Authority for Host header / TLS SNI: host[:port] with explicit port.
    pub fn authority(&self) -> String {
        let host = self.host_str();
        match self.port {
            Some(p) => format!("{}:{}", host, p),
            None => host.to_string(),
        }
    }

    /// The request target for origin-form requests.
    pub fn request_target(&self) -> String {
        let mut t = String::new();
        let path = if self.path.is_empty() { "/" } else { &self.path };
        for c in path.chars() {
            if c == ' ' {
                t.push_str("%20");
            } else if (c as u32) < 0x20 || c == '"' || c == '<' || c == '>' || c == '`' {
                t.push_str(&format!("%{:02X}", c as u32));
            } else {
                t.push(c);
            }
        }
        if let Some(q) = &self.query {
            t.push('?');
            for c in q.chars() {
                if c == ' ' {
                    t.push_str("%20");
                } else {
                    t.push(c);
                }
            }
        }
        t
    }

    pub fn is_secure(&self) -> bool {
        matches!(self.scheme.as_str(), "https" | "wss")
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.scheme)?;
        if let Some(h) = &self.host {
            write!(f, "//")?;
            if !self.username.is_empty() {
                write!(f, "{}", self.username)?;
                if let Some(p) = &self.password {
                    write!(f, ":{}", p)?;
                }
                write!(f, "@")?;
            }
            write!(f, "{}", h)?;
            if let Some(p) = self.port {
                write!(f, ":{}", p)?;
            }
        }
        write!(f, "{}", self.path)?;
        if let Some(q) = &self.query {
            write!(f, "?{}", q)?;
        }
        if let Some(fr) = &self.fragment {
            write!(f, "#{}", fr)?;
        }
        Ok(())
    }
}

/// RFC 3986 §5.2.2: resolve relative reference `input` against `base`.
fn resolve_relative(base: &Url, input: &str) -> Result<Url, ParseError> {
    if base.scheme == "about" && !input.starts_with('#') {
        return Err(ParseError::RelativeWithoutBase);
    }
    let mut s = input.to_string();
    // protocol-relative: "//host/path"
    if s.starts_with("//") {
        return Url::parse(&format!("{}:{}", base.scheme, s));
    }
    let mut url = base.clone();
    url.fragment = None;

    // split fragment, then query
    if let Some(i) = s.find('#') {
        url.fragment = Some(s[i + 1..].to_string());
        s.truncate(i);
    }
    let mut query: Option<String> = None;
    if let Some(i) = s.find('?') {
        query = Some(s[i + 1..].to_string());
        s.truncate(i);
    }

    if s.is_empty() {
        // keep base path; query only if provided
        if query.is_some() {
            url.query = query;
        }
        return Ok(url);
    }

    if s.starts_with('/') {
        url.path = remove_dot_segments(&s);
    } else {
        // merge: base path up to last '/', then append
        let base_path = &base.path;
        let merged = match base_path.rfind('/') {
            Some(i) => format!("{}{}", &base_path[..=i], s),
            None => s.clone(),
        };
        url.path = remove_dot_segments(&merged);
    }
    // non-empty reference: query is replaced (None if no '?')
    url.query = query;
    if is_special(&url.scheme) && url.path.is_empty() {
        url.path = "/".into();
    }
    Ok(url)
}

fn decode_or_raw(s: &str) -> String {
    // We keep query/fragment mostly raw; decode nothing (client-side use).
    s.to_string()
}

fn parse_authority(authority: &str, url: &mut Url) -> Result<(), ParseError> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(i) => (&authority[..i], &authority[i + 1..]),
        None => ("", authority),
    };
    if !userinfo.is_empty() {
        match userinfo.find(':') {
            Some(i) => {
                url.username = userinfo[..i].to_string();
                url.password = Some(userinfo[i + 1..].to_string());
            }
            None => url.username = userinfo.to_string(),
        }
    }
    if hostport.is_empty() {
        if url.scheme == "file" {
            url.host = Some(String::new());
            return Ok(());
        }
        return Err(ParseError::MissingHost);
    }
    // IPv6 literal
    if let Some(rest) = hostport.strip_prefix('[') {
        match rest.find(']') {
            Some(i) => {
                let host = &rest[..i];
                if host.is_empty() {
                    return Err(ParseError::InvalidHost);
                }
                url.host = Some(format!("[{}]", host.to_ascii_lowercase()));
                let after = &rest[i + 1..];
                if let Some(p) = after.strip_prefix(':') {
                    url.port = Some(parse_port(p)?);
                } else if !after.is_empty() {
                    return Err(ParseError::InvalidHost);
                }
            }
            None => return Err(ParseError::InvalidHost),
        }
    } else {
        match hostport.rfind(':') {
            Some(i) => {
                let (h, p) = (&hostport[..i], &hostport[i + 1..]);
                if h.is_empty() {
                    return Err(ParseError::MissingHost);
                }
                url.host = Some(h.to_ascii_lowercase());
                if !p.is_empty() {
                    url.port = Some(parse_port(p)?);
                }
            }
            None => {
                if hostport.is_empty() {
                    return Err(ParseError::MissingHost);
                }
                url.host = Some(hostport.to_ascii_lowercase());
            }
        }
    }
    Ok(())
}

fn parse_port(p: &str) -> Result<u16, ParseError> {
    if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
        return Err(ParseError::InvalidPort);
    }
    p.parse::<u32>()
        .ok()
        .filter(|&n| n <= 65535)
        .map(|n| n as u16)
        .ok_or(ParseError::InvalidPort)
}

/// RFC 3986 §5.2.4 remove_dot_segments (simplified for absolute paths).
pub fn remove_dot_segments(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    for seg in path.split('/') {
        match seg {
            "." => {}
            ".." => {
                // never pop the root "" segment
                if out.len() > 1 || (out.len() == 1 && out[0] != "") {
                    out.pop();
                }
            }
            _ => out.push(seg),
        }
    }
    let mut s = out.join("/");
    if trailing_slash && !s.ends_with('/') {
        s.push('/');
    }
    if s.is_empty() {
        s.push('/');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_absolute() {
        let u = Url::parse("https://Example.COM:8443/a/b/c?x=1&y=2#frag").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host_str(), "example.com");
        assert_eq!(u.port, Some(8443));
        assert_eq!(u.path, "/a/b/c");
        assert_eq!(u.query.as_deref(), Some("x=1&y=2"));
        assert_eq!(u.fragment.as_deref(), Some("frag"));
        assert_eq!(u.port_or_default(), Some(8443));
        assert_eq!(u.to_string(), "https://example.com:8443/a/b/c?x=1&y=2#frag");
    }

    #[test]
    fn default_port_normalized() {
        let u = Url::parse("http://example.com:80/").unwrap();
        assert_eq!(u.port, None);
        assert_eq!(u.port_or_default(), Some(80));
        let u = Url::parse("https://example.com:443/").unwrap();
        assert_eq!(u.port_or_default(), Some(443));
    }

    #[test]
    fn empty_path_becomes_slash() {
        let u = Url::parse("http://example.com").unwrap();
        assert_eq!(u.path, "/");
        assert_eq!(u.request_target(), "/");
    }

    #[test]
    fn ipv6_and_userinfo() {
        let u = Url::parse("http://user:pw@[::1]:8080/x").unwrap();
        assert_eq!(u.host_str(), "[::1]");
        assert_eq!(u.port, Some(8080));
        assert_eq!(u.username, "user");
        assert_eq!(u.password.as_deref(), Some("pw"));
    }

    #[test]
    fn join_absolute() {
        let base = Url::parse("http://a.com/d/e/f?q").unwrap();
        let u = base.join("https://b.org/x").unwrap();
        assert_eq!(u.host_str(), "b.org");
        assert_eq!(u.path, "/x");
    }

    #[test]
    fn join_absolute_path() {
        let base = Url::parse("http://a.com/d/e/f?q").unwrap();
        assert_eq!(base.join("/g").unwrap().path, "/g");
        assert_eq!(base.join("/g").unwrap().query, None);
    }

    #[test]
    fn join_relative_path() {
        let base = Url::parse("http://a.com/d/e/f").unwrap();
        assert_eq!(base.join("g").unwrap().path, "/d/e/g");
        let base = Url::parse("http://a.com/d/e/").unwrap();
        assert_eq!(base.join("g").unwrap().path, "/d/e/g");
    }

    #[test]
    fn join_dot_segments() {
        let base = Url::parse("http://a.com/d/e/f").unwrap();
        assert_eq!(base.join("../g").unwrap().path, "/d/g");
        assert_eq!(base.join("./g").unwrap().path, "/d/e/g");
        assert_eq!(base.join("../../g").unwrap().path, "/g");
    }

    #[test]
    fn join_query_and_fragment_only() {
        let base = Url::parse("http://a.com/p?x=1#f").unwrap();
        assert_eq!(base.join("?y=2").unwrap().query.as_deref(), Some("y=2"));
        assert_eq!(base.join("#z").unwrap().fragment.as_deref(), Some("z"));
        let empty = base.join("").unwrap();
        assert_eq!(empty.path, "/p");
        assert_eq!(empty.query.as_deref(), Some("x=1"));
        assert_eq!(empty.fragment, None);
    }

    #[test]
    fn join_protocol_relative() {
        let base = Url::parse("http://a.com/p").unwrap();
        let u = base.join("//b.com/q").unwrap();
        assert_eq!(u.scheme, "http");
        assert_eq!(u.host_str(), "b.com");
        assert_eq!(u.path, "/q");
    }

    #[test]
    fn file_scheme() {
        let u = Url::parse("file:///tmp/x.html").unwrap();
        assert_eq!(u.scheme, "file");
        assert_eq!(u.path, "/tmp/x.html");
    }

    #[test]
    fn errors() {
        assert_eq!(Url::parse(""), Err(ParseError::Empty));
        assert_eq!(Url::parse("/rel/path"), Err(ParseError::RelativeWithoutBase));
        assert_eq!(
            Url::parse("http://host:99999/").unwrap_err(),
            ParseError::InvalidPort
        );
        assert_eq!(
            Url::parse("http://:8080/").unwrap_err(),
            ParseError::MissingHost
        );
    }

    #[test]
    fn about_urls_have_an_opaque_path_and_support_fragments() {
        let blank = Url::parse("about:blank?test#start").unwrap();
        assert_eq!(blank.host, None);
        assert_eq!(blank.path, "blank");
        assert_eq!(blank.join("#target").unwrap().to_string(), "about:blank?test#target");
        let srcdoc = Url::parse("about:srcdoc").unwrap();
        assert_eq!(srcdoc.join("child.html"), Err(ParseError::RelativeWithoutBase));
    }

    #[test]
    fn request_target_encodes_space() {
        let u = Url::parse("http://a.com/a b?q=1 2").unwrap();
        assert_eq!(u.request_target(), "/a%20b?q=1%202");
    }

    #[test]
    fn remove_dots() {
        assert_eq!(remove_dot_segments("/a/b/../c"), "/a/c");
        assert_eq!(remove_dot_segments("/a/./b/"), "/a/b/");
        assert_eq!(remove_dot_segments("/../x"), "/x");
    }

    #[test]
    fn web_hosts_match_the_url_standard() {
        let url = Url::parse(r"https://a.example\@b.example/").unwrap();
        assert_eq!((url.host_str(), url.path.as_str()), ("a.example", "/@b.example/"));
        let base = Url::parse("https://base.example/x").unwrap();
        assert_eq!(base.join(r"\\other.example\y").unwrap().host_str(), "other.example");
        assert!(Url::parse("http://a b/").is_err());
    }
}
