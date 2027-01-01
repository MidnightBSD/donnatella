//! A private HTTP cache on disk (RFC 9111).
//!
//! Each response is one file, named after a hash of what identifies it and
//! replaced atomically, so several browser processes can share a directory.
//! Entries hold single hops: redirects, CORS checks and cookies are handled
//! by the callers just as for a response from the network.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::FetchResponse;
use crate::url::Url;

/// Changes whenever the file format does; other files are ignored.
const MAGIC: &[u8] = b"donnatella-http-1\n";
const MAX_ENTRY: usize = 16 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
pub struct HttpCache {
    dir: PathBuf,
    max_total: u64,
    /// Bytes written since the directory was last measured.
    unmeasured: AtomicU64,
}

/// What a response is stored under. A response to an anonymous or CORS
/// request may differ from the one to a plain request for the same URL.
pub(super) struct Key(String);

impl Key {
    pub(super) fn new(
        url: &Url, origin: Option<&str>, credentials: bool, context: donnatella_storage::CookieContext,
    ) -> Key {
        let url = url.to_string();
        let url = url.split('#').next().unwrap_or(&url);
        // A fresh response produced with Strict cookies must not satisfy
        // a request where only Lax or None cookies are eligible.
        let scope = if credentials {
            match context {
                donnatella_storage::CookieContext::SameSite => "same",
                donnatella_storage::CookieContext::CrossSiteSafeNavigation => "lax",
                _ => "cross",
            }
        } else {
            "anonymous"
        };
        Key(format!("{}\n{}\n{}", url, origin.unwrap_or(""), scope))
    }
}

pub(super) struct Entry {
    status: u16,
    reason: String,
    version: String,
    headers: Vec<(String, String)>,
    /// The request's values of the headers named by `Vary`.
    vary: Vec<(String, Option<String>)>,
    /// Seconds since the epoch until which the response needs no check.
    fresh_until: u64,
    stored: u64,
    body: Vec<u8>,
}

impl HttpCache {
    /// Use `dir`, which is created when the first response is stored.
    pub fn new(dir: PathBuf) -> HttpCache {
        // Start as if full, to measure what earlier runs left behind.
        HttpCache { dir, max_total: MAX_TOTAL, unmeasured: AtomicU64::new(MAX_TOTAL) }
    }

    /// The current user's cache in `$XDG_CACHE_HOME/donnatella/http`.
    pub fn for_user() -> Option<HttpCache> {
        Some(HttpCache::new(donnatella_storage::dirs::cache_dir()?.join("http")))
    }

    fn path(&self, key: &Key) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        key.0.hash(&mut hasher);
        self.dir.join(format!("{:016x}", hasher.finish()))
    }

    pub(super) fn load(&self, key: &Key) -> Option<Entry> {
        let file = std::fs::File::open(self.path(key)).ok()?;
        let mut bytes = Vec::new();
        (&file).take(2 * MAX_ENTRY as u64).read_to_end(&mut bytes).ok()?;
        let entry = Entry::decode(&bytes, key)?;
        // The modification time orders entries by last use.
        let _ = file.set_modified(SystemTime::now());
        Some(entry)
    }

    /// Failing to store something only costs a request later on.
    pub(super) fn store(&self, key: &Key, entry: &Entry) {
        if entry.body.len() > MAX_ENTRY {
            return self.remove(key);
        }
        let bytes = entry.encode(key);
        if self.write(&self.path(key), &bytes).is_err() {
            return self.remove(key);
        }
        let written = bytes.len() as u64;
        if self.unmeasured.fetch_add(written, Ordering::Relaxed) + written > self.max_total / 8 {
            self.unmeasured.store(0, Ordering::Relaxed);
            self.trim();
        }
    }

    pub(super) fn remove(&self, key: &Key) {
        let _ = std::fs::remove_file(self.path(key));
    }

    /// Drop what is stored for a URL that a request may have changed.
    pub(super) fn invalidate(&self, url: &Url) {
        use donnatella_storage::CookieContext::*;
        self.remove(&Key::new(url, None, false, SameSite));
        for context in [SameSite, CrossSiteSafeNavigation, CrossSiteResource] {
            self.remove(&Key::new(url, None, true, context));
        }
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        donnatella_storage::dirs::create(&self.dir)?;
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = self.dir.join(format!("tmp-{}-{}", std::process::id(), unique));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options.open(&temporary)
            .and_then(|mut file| file.write_all(bytes))
            .and_then(|()| std::fs::rename(&temporary, path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        written
    }

    /// Delete the least recently used entries if there is too much.
    fn trim(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<_> = entries.flatten().filter_map(|entry| {
            let metadata = entry.metadata().ok().filter(|metadata| metadata.is_file())?;
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        }).collect();
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        if total <= self.max_total {
            return;
        }
        files.sort_unstable();
        for (_, size, path) in files {
            if total <= self.max_total / 4 * 3 {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }
}

pub(super) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs())
}

impl Entry {
    /// An entry for `response`, or `None` if it may not be stored or could
    /// never be used. `requested` is when the request was sent.
    pub(super) fn new(
        response: &FetchResponse,
        requested: u64,
        request_header: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Entry> {
        if !matches!(response.status, 200 | 301 | 308) {
            return None;
        }
        let cache_control = Directives::new(&response.headers);
        if cache_control.has("no-store") {
            return None;
        }
        let vary: Vec<_> = values(&response.headers, "vary").flat_map(|value| value.split(','))
            .map(|name| name.trim().to_ascii_lowercase()).filter(|name| !name.is_empty()).collect();
        if vary.iter().any(|name| name == "*") {
            return None;
        }
        let fresh_until = requested.saturating_add(cache_control.lifetime(&response.headers, requested));
        let entry = Entry {
            status: response.status,
            reason: response.reason.clone(),
            version: response.version.clone(),
            // Storing these would set old cookies again on every use.
            headers: response.headers.iter()
                .filter(|(name, _)| !name.eq_ignore_ascii_case("set-cookie")).cloned().collect(),
            vary: vary.into_iter().map(|name| { let value = request_header(&name); (name, value) }).collect(),
            fresh_until,
            stored: requested,
            body: response.body.clone(),
        };
        (fresh_until > requested || !entry.validators().is_empty()).then_some(entry)
    }

    /// Whether this answers a request with the given headers.
    pub(super) fn matches(&self, request_header: &dyn Fn(&str) -> Option<String>) -> bool {
        self.vary.iter().all(|(name, value)| request_header(name) == *value)
    }

    pub(super) fn is_fresh(&self) -> bool {
        // A clock that went backwards says nothing about the age.
        (self.stored..self.fresh_until).contains(&now())
    }

    /// Request headers that ask whether this response is still current.
    pub(super) fn validators(&self) -> Vec<(&'static str, String)> {
        [("etag", "if-none-match"), ("last-modified", "if-modified-since")].into_iter()
            .filter_map(|(from, to)| Some((to, values(&self.headers, from).next()?.to_owned())))
            .collect()
    }

    /// The stored response with the newer headers of a 304 response.
    pub(super) fn updated_by(self, not_modified: &FetchResponse) -> FetchResponse {
        // These describe the empty message, not the stored body.
        let kept = |name: &str| ["content-length", "content-encoding", "transfer-encoding", "content-type", "connection"]
            .iter().any(|kept| name.eq_ignore_ascii_case(kept));
        let mut headers = self.headers;
        headers.retain(|(name, _)| kept(name)
            || !not_modified.headers.iter().any(|(newer, _)| newer.eq_ignore_ascii_case(name)));
        headers.extend(not_modified.headers.iter().filter(|(name, _)| !kept(name)).cloned());
        FetchResponse {
            final_url: not_modified.final_url.clone(),
            crossed_origin: false,
            status: self.status,
            reason: self.reason,
            version: self.version,
            headers,
            body: self.body,
        }
    }

    pub(super) fn into_response(self, url: Url) -> FetchResponse {
        FetchResponse {
            final_url: url,
            crossed_origin: false,
            status: self.status,
            reason: self.reason,
            version: self.version,
            headers: self.headers,
            body: self.body,
        }
    }

    fn encode(&self, key: &Key) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let number = |out: &mut Vec<u8>, n: u64| out.extend_from_slice(&n.to_le_bytes());
        let bytes = |out: &mut Vec<u8>, data: &[u8]| {
            out.extend_from_slice(&(data.len() as u64).to_le_bytes());
            out.extend_from_slice(data);
        };
        bytes(&mut out, key.0.as_bytes());
        number(&mut out, self.status.into());
        number(&mut out, self.stored);
        number(&mut out, self.fresh_until);
        bytes(&mut out, self.reason.as_bytes());
        bytes(&mut out, self.version.as_bytes());
        number(&mut out, self.headers.len() as u64);
        for (name, value) in &self.headers {
            bytes(&mut out, name.as_bytes());
            bytes(&mut out, value.as_bytes());
        }
        number(&mut out, self.vary.len() as u64);
        for (name, value) in &self.vary {
            bytes(&mut out, name.as_bytes());
            number(&mut out, value.is_some().into());
            bytes(&mut out, value.as_deref().unwrap_or("").as_bytes());
        }
        bytes(&mut out, &self.body);
        out
    }

    /// `None` for a damaged file or one that belongs to another key.
    fn decode(data: &[u8], key: &Key) -> Option<Entry> {
        let mut reader = Reader(data.strip_prefix(MAGIC)?);
        if reader.bytes()? != key.0.as_bytes() {
            return None;
        }
        let entry = Entry {
            status: reader.number()?.try_into().ok()?,
            stored: reader.number()?,
            fresh_until: reader.number()?,
            reason: reader.text()?,
            version: reader.text()?,
            headers: (0..reader.number()?).map(|_| Some((reader.text()?, reader.text()?))).collect::<Option<_>>()?,
            vary: (0..reader.number()?).map(|_| {
                let (name, present, value) = (reader.text()?, reader.number()? != 0, reader.text()?);
                Some((name, present.then_some(value)))
            }).collect::<Option<_>>()?,
            body: reader.bytes()?.to_vec(),
        };
        reader.0.is_empty().then_some(entry)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn number(&mut self) -> Option<u64> {
        let (head, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(u64::from_le_bytes(*head))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let length = usize::try_from(self.number()?).ok()?;
        let (head, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(head)
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
}

fn values<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

pub(super) fn disallows_unvalidated_reuse(headers: &[(String, String)]) -> bool {
    let directives = Directives::new(headers);
    directives.has("no-store") || directives.has("no-cache")
}

/// The parsed `Cache-Control` header.
struct Directives(Vec<(String, String)>);

impl Directives {
    fn new(headers: &[(String, String)]) -> Self {
        Directives(values(headers, "cache-control").flat_map(|value| value.split(',')).map(|directive| {
            let (name, value) = directive.split_once('=').unwrap_or((directive, ""));
            (name.trim().to_ascii_lowercase(), value.trim().trim_matches('"').to_owned())
        }).collect())
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(directive, _)| directive == name)
    }

    /// Seconds from now for which the response is fresh. Without explicit
    /// information it is not: guessing risks showing outdated pages.
    fn lifetime(&self, headers: &[(String, String)], now: u64) -> u64 {
        if self.has("no-cache") {
            return 0;
        }
        let date = |name| values(headers, name).next()
            .and_then(donnatella_storage::parse_http_date).and_then(|date| u64::try_from(date).ok());
        let lifetime = match self.0.iter().find(|(name, _)| name == "max-age") {
            Some((_, seconds)) => seconds.parse().unwrap_or(0),
            None => date("expires").map_or(0, |expires| expires.saturating_sub(date("date").unwrap_or(now))),
        };
        let age = values(headers, "age").next().and_then(|age| age.parse().ok()).unwrap_or(0);
        // A year is as good as forever, and cannot overflow.
        lifetime.min(365 * 24 * 3600).saturating_sub(age)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(headers: &[(&str, &str)]) -> FetchResponse {
        FetchResponse {
            final_url: Url::parse("http://example.test/a").unwrap(),
            crossed_origin: false,
            status: 200,
            reason: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: vec![7; 1000],
        }
    }

    fn lifetime(headers: &[(&str, &str)]) -> Option<u64> {
        Entry::new(&response(headers), 1000, &|_| None).map(|entry| entry.fresh_until - 1000)
    }

    #[test]
    fn freshness_follows_the_response_headers() {
        assert_eq!(lifetime(&[("Cache-Control", "public, max-age=60")]), Some(60));
        assert_eq!(lifetime(&[("cache-control", "max-age=\"60\""), ("age", "20")]), Some(40));
        assert_eq!(lifetime(&[
            ("Date", "Sun, 06 Nov 1994 08:49:37 GMT"), ("Expires", "Sun, 06 Nov 1994 08:50:37 GMT"),
        ]), Some(60));
        // max-age wins over Expires
        assert_eq!(lifetime(&[
            ("Cache-Control", "max-age=5"), ("Date", "Sun, 06 Nov 1994 08:49:37 GMT"),
            ("Expires", "Sun, 06 Nov 1994 08:50:37 GMT"),
        ]), Some(5));
        // only useful with a validator
        assert_eq!(lifetime(&[("Expires", "0")]), None);
        assert_eq!(lifetime(&[("Expires", "0"), ("ETag", "\"1\"")]), Some(0));
        assert_eq!(lifetime(&[("Cache-Control", "no-cache, max-age=60"), ("ETag", "\"1\"")]), Some(0));
        assert_eq!(lifetime(&[("Cache-Control", "max-age=60, no-store"), ("ETag", "\"1\"")]), None);
        assert_eq!(lifetime(&[("Cache-Control", "max-age=60"), ("Vary", "Accept, *")]), None);
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("donnatella-cache-{}-{}", name, std::process::id()))
    }

    #[test]
    fn damaged_and_foreign_files_are_misses() {
        let cache = HttpCache::new(scratch("damaged"));
        let key = Key("a".into());
        let entry = Entry::new(&response(&[("Cache-Control", "max-age=60"), ("Vary", "Accept")]), now(), &|name| {
            (name == "accept").then(|| "x".into())
        }).unwrap();
        cache.store(&key, &entry);
        let loaded = cache.load(&key).unwrap();
        assert!(loaded.is_fresh());
        assert!(loaded.matches(&|_| Some("x".into())) && !loaded.matches(&|_| None));
        assert_eq!(loaded.body, entry.body);
        let bytes = std::fs::read(cache.path(&key)).unwrap();
        assert!(Entry::decode(&bytes, &Key("b".into())).is_none());
        for length in 0..bytes.len() {
            assert!(Entry::decode(&bytes[..length], &key).is_none());
        }
        std::fs::remove_dir_all(&cache.dir).unwrap();
    }

    #[test]
    fn the_least_recently_used_entries_are_dropped_first() {
        let mut cache = HttpCache::new(scratch("trim"));
        cache.max_total = 5000;
        let entry = Entry::new(&response(&[("Cache-Control", "max-age=60")]), now(), &|_| None).unwrap();
        let key = |n: usize| Key(n.to_string());
        let mut age = 100;
        for n in 0..4 {
            cache.store(&key(n), &entry);
            let file = std::fs::File::options().write(true).open(cache.path(&key(n))).unwrap();
            file.set_modified(SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
            age -= 10;
        }
        cache.load(&key(0)).unwrap();
        cache.store(&key(4), &entry);
        assert!(cache.load(&key(0)).is_some() && cache.load(&key(4)).is_some());
        assert!(cache.load(&key(1)).is_none());
        std::fs::remove_dir_all(&cache.dir).unwrap();
    }
}
