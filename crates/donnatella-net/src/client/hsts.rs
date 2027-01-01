//! RFC 6797. Consult the profile before dispatch and never refresh max-age on a cache hit.
use super::{Client, FetchResponse, Url};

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

impl Client {
    pub(super) fn upgrade(&self, url: &mut Url) {
        if url.scheme() == "http"
            && (self.policy.upgrades()
                || self
                    .transport_store
                    .as_ref()
                    .or(self.cookies.as_ref())
                    .is_some_and(|store| store.requires_https(url.host_str())))
        {
            url.scheme = "https".into();
            if url.port == Some(80) || url.port == Some(443) {
                url.port = None;
            }
        }
    }

    pub(super) fn learn_hsts(&self, response: &FetchResponse) {
        if response.final_url.scheme() != "https" {
            return;
        }
        let Some(store) = self.transport_store.as_ref().or(self.cookies.as_ref()) else {
            return;
        };
        if let Some((age, subdomains)) =
            response.header("strict-transport-security").and_then(parse)
        {
            store.set_hsts(response.final_url.host_str(), age, subdomains);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        client.learn_hsts(&response);
        assert!(!store.requires_https("example.org"));
        response.final_url = Url::parse("https://example.org/").unwrap();
        client.learn_hsts(&response);
        assert!(store.requires_https("example.org"));
        response.headers[0].1 = "max-age=0".into();
        client.learn_hsts(&response);
        assert!(!store.requires_https("example.org"));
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
        store.set_hsts("example.org", 60, true);
        let upgrade = |input| {
            let mut u = Url::parse(input).unwrap();
            client.upgrade(&mut u);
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
        store.set_hsts("example.org", 0, false);
        assert_eq!(upgrade("http://a.example.org/"), "http://a.example.org/");
    }
}
