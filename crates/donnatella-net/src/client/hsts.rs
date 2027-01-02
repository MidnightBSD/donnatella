//! RFC 6797. Consult the profile before dispatch and never refresh max-age on a cache hit.
use super::{Client, FetchResponse, Url};

// Sorted by hostname, ignoring the leading flag. '+' includes descendants,
// '=' covers the exact host. Consult the immutable list even without a profile.
fn preloaded(host: &str) -> bool {
    static HOSTS: std::sync::OnceLock<Vec<&str>> = std::sync::OnceLock::new();
    let Ok(url::Host::Domain(name)) = url::Host::parse(host) else { return false };
    let host = name.strip_suffix('.').unwrap_or(&name);
    let entries = HOSTS.get_or_init(|| include_str!("../../preload/hosts").lines().collect());
    let mut suffix = host;
    loop {
        if let Ok(i) = entries.binary_search_by(|entry| entry[1..].cmp(suffix)) {
            if suffix == host || entries[i].starts_with('+') {
                return true;
            }
        }
        let Some((_, rest)) = suffix.split_once('.') else { return false };
        suffix = rest;
    }
}

fn parse(header: &str) -> Option<(i64, bool)> {
    let mut age = None;
    let mut subdomains = false;
    let mut seen = std::collections::HashSet::new();
    for field in header.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, value) = field
            .split_once('=')
            .map_or((field, None), |(k, v)| (k.trim(), Some(v.trim())));
        let name = name.to_ascii_lowercase();
        if http::HeaderName::from_bytes(name.as_bytes()).is_err() || !seen.insert(name.clone()) {
            return None;
        }
        match name.as_str() {
            "max-age" => {
                let v = value?;
                let digits = v
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(v);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                age = Some(digits.parse::<i64>().unwrap_or(i64::MAX));
            }
            "includesubdomains" if value.is_none() => subdomains = true,
            "includesubdomains" => return None,
            _ => {}
        }
    }
    Some((age?, subdomains))
}

/// Carried to the actual write, including retries on pooled connections.
#[derive(Default)]
pub(crate) struct Dispatch(Option<(std::sync::Arc<donnatella_storage::Store>, String)>);

impl Dispatch {
    pub(crate) fn check(&self) -> std::io::Result<Option<donnatella_storage::HttpDispatch<'_>>> {
        let Some((store, host)) = &self.0 else {
            return Ok(None);
        };
        store
            .http_dispatch(host)
            .map_err(|e| std::io::Error::other(format!("HSTS lookup failed: {e}")))?
            .map(Some)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "HSTS changed before HTTP dispatch, refusing plaintext request",
                )
            })
    }
}

impl Client {
    pub(super) fn hsts_store(&self) -> Option<&std::sync::Arc<donnatella_storage::Store>> {
        self.transport_store.as_ref().or(self.cookies.as_ref())
    }

    pub(crate) fn dispatch(&self, url: &Url) -> Dispatch {
        Dispatch(
            self.hsts_store()
                .filter(|_| url.scheme() == "http")
                .map(|store| (store.clone(), url.host_str().to_owned())),
        )
    }

    pub(super) fn upgrade(&self, url: &mut Url) -> super::Result<()> {
        if url.scheme() == "http"
            && (preloaded(url.host_str()) || self.policy.upgrades(url)
                || self
                    .hsts_store()
                    .map(|store| store.requires_https(url.host_str()))
                    .transpose()
                    .map_err(|e| super::Error::Http(format!("HSTS lookup failed: {e}")))?
                    .unwrap_or(false))
        {
            url.scheme = "https".into();
            if url.port == Some(80) || url.port == Some(443) {
                url.port = None;
            }
        }
        Ok(())
    }

    /// A server may already have committed a submission. A local storage
    /// failure must not turn its response into a retryable network error.
    pub(super) fn received(&self, response: FetchResponse) -> FetchResponse {
        if let Err(error) = self.learn_hsts(&response) {
            eprintln!("[donnatella-net] {error}");
        }
        response
    }

    fn learn_hsts(&self, response: &FetchResponse) -> super::Result<()> {
        if response.final_url.scheme() != "https" {
            return Ok(());
        }
        let Some(store) = self.hsts_store() else {
            return Ok(());
        };
        if let Some((age, subdomains)) =
            response.header("strict-transport-security").and_then(parse)
        {
            store
                .set_hsts(response.final_url.host_str(), age, subdomains)
                .map_err(|e| super::Error::Http(format!("HSTS update failed: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preload_without_profile_includes_descendants_and_preserves_ports() {
        for (input, expected) in [
            ("http://GitHub.COM.:80/", "https://github.com./"),
            ("http://sub.github.com:8080/", "https://sub.github.com:8080/"),
            ("http://foo.dev/", "https://foo.dev/"),
            ("http://notgithub.com/", "http://notgithub.com/"),
        ] {
            let mut url = Url::parse(input).unwrap();
            Client::default().upgrade(&mut url).unwrap();
            assert_eq!(url.to_string(), expected);
        }
        let exact = include_str!("../../preload/hosts").lines()
            .filter_map(|entry| entry.strip_prefix('='))
            .filter(|name| name.parse::<std::net::IpAddr>().is_err())
            .find(|name| !preloaded(&format!("probe.{name}"))).unwrap();
        assert!(preloaded(exact));
    }

    #[test]
    fn only_https_responses_set_or_clear_transport_state() {
        let store = std::sync::Arc::new(donnatella_storage::Store::in_memory().unwrap());
        let client = Client {
            cookies: Some(store.clone()),
            ..Default::default()
        };
        let mut response = super::super::fetch("data:,test").unwrap();
        response.headers = vec![("Strict-Transport-Security".into(), "max-age=120".into())];
        response.final_url = Url::parse("http://example.org/").unwrap();
        client.learn_hsts(&response).unwrap();
        assert!(!store.requires_https("example.org").unwrap());
        response.final_url = Url::parse("https://example.org/").unwrap();
        client.learn_hsts(&response).unwrap();
        assert!(store.requires_https("example.org").unwrap());
        response.headers[0].1 = "max-age=0".into();
        client.learn_hsts(&response).unwrap();
        assert!(!store.requires_https("example.org").unwrap());
    }

    #[test]
    fn stale_plaintext_dispatch_is_refused_even_without_cookies() {
        let store = std::sync::Arc::new(donnatella_storage::Store::in_memory().unwrap());
        let client = Client {
            transport_store: Some(store.clone()),
            ..Default::default()
        };
        let mut url = Url::parse("http://a.example.org/data").unwrap();
        client.upgrade(&mut url).unwrap();
        let dispatch = client.dispatch(&url);
        std::thread::spawn(move || store.set_hsts("example.org", 60, true).unwrap())
            .join()
            .unwrap();
        assert_eq!(
            dispatch.check().unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        let mut wire = std::io::Cursor::new(Vec::new());
        let req = crate::http1::Request::get("/data", crate::http1::Version::Http11);
        let result =
            crate::http1::send_with_body(&mut wire, &req, "a.example.org", &[], None, dispatch);
        assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied));
        assert!(wire.into_inner().is_empty());
        client.upgrade(&mut url).unwrap();
        assert_eq!(url.scheme(), "https");
        assert!(client.dispatch(&url).check().unwrap().is_none());
    }

    #[test]
    fn completed_submission_survives_hsts_persistence_failure() {
        let dir = std::env::temp_dir().join(format!("donna-post-hsts-{}", std::process::id()));
        let store = donnatella_storage::Store::open(&dir.join("profile.sqlite")).unwrap();
        let client = Client {
            transport_store: Some(std::sync::Arc::new(store)),
            ..Default::default()
        };
        // Force a lock file error independently of the test user's privileges.
        std::fs::create_dir(dir.join("profile.sqlite.hsts-lock")).unwrap();
        let mut response = super::super::fetch("data:,receipt").unwrap();
        response.final_url = Url::parse("https://example.org/submit").unwrap();
        response.status = 201;
        response.headers = vec![("Strict-Transport-Security".into(), "max-age=600".into())];
        assert!(client.learn_hsts(&response).is_err());
        let receipt = client.received(response);
        assert_eq!(receipt.status, 201);
        assert_eq!(receipt.body, b"receipt");
        drop(client);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hsts_directives_and_ports() {
        assert_eq!(
            parse("preload; Max-Age=\"3600\"; includeSubDomains"),
            Some((3600, true))
        );
        for invalid in [
            "max-age=-1",
            "includeSubDomains",
            "max-age=1; MAX-AGE=0",
            "max-age=1; includeSubDomains=1",
        ] {
            assert_eq!(parse(invalid), None);
        }
        let store = std::sync::Arc::new(donnatella_storage::Store::in_memory().unwrap());
        let client = Client {
            transport_store: Some(store.clone()),
            ..Default::default()
        };
        store.set_hsts("example.org", 60, true).unwrap();
        let upgrade = |input| {
            let mut u = Url::parse(input).unwrap();
            client.upgrade(&mut u).unwrap();
            u.to_string()
        };
        assert_eq!(
            upgrade("http://a.example.org:80/path?q=1"),
            "https://a.example.org/path?q=1"
        );
        assert_eq!(
            upgrade("http://example.org:8888/"),
            "https://example.org:8888/"
        );
        assert_eq!(upgrade("http://notexample.org/"), "http://notexample.org/");
        store.set_hsts("example.org", 0, false).unwrap();
        assert_eq!(upgrade("http://a.example.org/"), "http://a.example.org/");
    }
}
