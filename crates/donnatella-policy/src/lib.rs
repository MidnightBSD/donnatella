//! Parsed document policy. Each CSP field (and each comma-separated policy)
//! is enforced independently. A missing directive uses its CSP fallback list.
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::digest;
use std::{collections::HashMap, sync::Arc};
use url::Url;

mod reporting;
pub use reporting::{Violation, set_report_sender};

type Directives = HashMap<String, Vec<String>>;

/// Permissions granted by a sandbox. Multiple sandbox sources intersect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sandbox {
    pub scripts: bool,
    pub forms: bool,
    pub same_origin: bool,
    pub top: bool,
    pub top_with_activation: bool,
    pub popups: bool,
    pub escaping_popups: bool,
    pub downloads: bool,
}

impl Sandbox {
    pub fn parse(value: &str) -> Self {
        Self::from_tokens(value.split_ascii_whitespace())
    }

    fn from_tokens<'a>(tokens: impl Iterator<Item = &'a str> + Clone) -> Self {
        let allows = |flag: &str| tokens.clone().any(|token| token.eq_ignore_ascii_case(flag));
        let top = allows("allow-top-navigation");
        Self {
            scripts: allows("allow-scripts"),
            forms: allows("allow-forms"),
            same_origin: allows("allow-same-origin"),
            top,
            top_with_activation: top || allows("allow-top-navigation-by-user-activation"),
            popups: allows("allow-popups"),
            escaping_popups: allows("allow-popups-to-escape-sandbox"),
            downloads: allows("allow-downloads"),
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            scripts: self.scripts && other.scripts,
            forms: self.forms && other.forms,
            same_origin: self.same_origin && other.same_origin,
            top: self.top && other.top,
            top_with_activation: self.top_with_activation && other.top_with_activation,
            popups: self.popups && other.popups,
            escaping_popups: self.escaping_popups && other.escaping_popups,
            downloads: self.downloads && other.downloads,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    owner: Option<Arc<Url>>,
    rules: Arc<Vec<Directives>>,
    details: Arc<Vec<(String, bool)>>,
    endpoints: Arc<HashMap<String, String>>,
    queue: reporting::Queue,
    ancestors: Arc<Vec<Option<Arc<Url>>>>,
    framing: Framing,
    sandbox: Option<Sandbox>,
    header_delivered: bool,
    script: Option<Arc<ScriptContext>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScriptContext {
    nonce: Option<String>,
    parser_inserted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Framing {
    #[default]
    Unspecified,
    Deny,
    SameOrigin,
}

impl Policy {
    pub fn response(url: &str, headers: &[(String, String)]) -> Self {
        let mut result = Self {
            owner: Url::parse(url).ok().map(Arc::new),
            ..Self::default()
        };
        let mut options = Vec::new();
        for (name, value) in headers {
            // Report-only headers also trigger nonce hiding, without
            // contributing any enforced source restrictions.
            if name.eq_ignore_ascii_case("content-security-policy")
                || name.eq_ignore_ascii_case("content-security-policy-report-only")
            {
                result.header_delivered |= value.split(',').any(|part| !part.trim().is_empty());
            }
            if name.eq_ignore_ascii_case("content-security-policy") {
                result.add(value, false, false);
            } else if name.eq_ignore_ascii_case("content-security-policy-report-only") {
                result.add(value, false, true);
            } else if name.eq_ignore_ascii_case("reporting-endpoints") {
                for part in value.split(',') {
                    let Some((name, endpoint)) = part.split_once('=') else { continue };
                    if let Some(url) = endpoint.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                        Arc::make_mut(&mut result.endpoints).insert(name.trim().into(), url.into());
                    }
                }
            } else if name.eq_ignore_ascii_case("x-frame-options") {
                options.extend(
                    value
                        .split(',')
                        .map(|part| part.trim().to_ascii_lowercase()),
                );
            }
        }
        if let Some(first) = options.first() {
            result.framing = if first == "deny" || options.iter().any(|other| other != first) {
                Framing::Deny
            } else if first == "sameorigin" {
                Framing::SameOrigin
            } else {
                Framing::Unspecified
            };
        }
        result
    }

    pub fn hides_nonces(&self) -> bool {
        self.header_delivered
    }

    pub fn add_meta(&mut self, content: &str) {
        self.add(content, true, false);
    }

    fn add(&mut self, content: &str, meta: bool, report_only: bool) {
        for policy in content.split(',') {
            let mut directives = Directives::new();
            for directive in policy.split(';') {
                let mut words = directive.split_ascii_whitespace();
                let Some(name) = words.next() else { continue };
                let name = name.to_ascii_lowercase();
                if meta && matches!(name.as_str(), "frame-ancestors" | "sandbox" | "report-uri" | "report-to") {
                    continue;
                }
                directives
                    .entry(name)
                    .or_insert_with(|| words.map(str::to_owned).collect());
            }
            if let Some(tokens) = directives.get("sandbox").filter(|_| !report_only) {
                self.restrict_sandbox(Sandbox::from_tokens(tokens.iter().map(String::as_str)));
            }
            if !directives.is_empty() {
                Arc::make_mut(&mut self.rules).push(directives);
                Arc::make_mut(&mut self.details).push((policy.trim().into(), report_only));
            }
        }
    }

    // Opaque ancestors cannot satisfy origin-based embedding checks.
    fn ancestor_url(&self) -> Option<Arc<Url>> {
        self.owner.clone().filter(|_| !self.sandboxed_origin())
    }

    /// Blank and srcdoc documents inherit the policy and origin of their creator.
    pub fn inherited(&self) -> Self {
        let mut child = self.clone();
        child.queue = reporting::Queue::default();
        Arc::make_mut(&mut child.ancestors).push(self.ancestor_url());
        child
    }

    pub fn active(&self) -> bool {
        !self.rules.is_empty() || self.sandbox.is_some()
    }

    pub fn sandbox(&self) -> Option<Sandbox> {
        self.sandbox
    }

    pub fn restrict_sandbox(&mut self, sandbox: Sandbox) {
        self.sandbox = Some(self.sandbox.map_or(sandbox, |current| current.intersect(sandbox)));
    }

    pub fn sandboxed_origin(&self) -> bool {
        self.sandbox.is_some_and(|sandbox| !sandbox.same_origin)
    }

    pub fn scripts_allowed(&self) -> bool {
        self.sandbox.is_none_or(|sandbox| sandbox.scripts)
    }

    pub fn forms_allowed(&self) -> bool {
        self.sandbox.is_none_or(|sandbox| sandbox.forms)
    }

    pub fn upgrades(&self) -> bool {
        self.rules
            .iter()
            .enumerate().any(|(i, rule)| !self.details[i].1 && rule.contains_key("upgrade-insecure-requests"))
    }

    fn requires_script(list: &Directives) -> bool {
        list.get("require-trusted-types-for").is_some_and(|tokens| tokens.iter().any(|s| s == "'script'"))
    }

    pub fn requires_trusted_types(&self) -> bool {
        self.rules.iter().enumerate().any(|(i, rule)| !self.details[i].1 && Self::requires_script(rule))
    }

    pub fn observe_trusted_sink(&self) {
        for (i, rule) in self.rules.iter().enumerate() {
            if self.details[i].1 && Self::requires_script(rule) {
                self.record(i, "require-trusted-types-for", "trusted-types-sink");
            }
        }
    }

    pub fn allows_trusted_type_policy(&self, name: &str, duplicate: bool) -> bool {
        let mut permitted = true;
        for (i, rule) in self.rules.iter().enumerate() {
            let Some(tokens) = rule.get("trusted-types") else { continue };
            if (duplicate && !tokens.iter().any(|s| s == "'allow-duplicates'"))
                || !tokens.iter().any(|s| s == "*" || s == name)
            {
                self.record(i, "trusted-types", "trusted-types-policy");
                permitted &= self.details[i].1;
            }
        }
        permitted
    }

    /// Frame-ancestors overrides XFO, including when its source list is empty.
    /// Each ancestor must match every enforced frame-ancestors directive.
    pub fn embedded(&self, parent: &Self) -> Option<Self> {
        let mut child = self.clone();
        let mut chain = parent.ancestors.clone();
        Arc::make_mut(&mut chain).push(parent.ancestor_url());
        let mut has_ancestors = false;
        let mut denied = false;
        for (i, rule) in self.rules.iter().enumerate() {
            if let Some(list) = rule.get("frame-ancestors") {
                let enforced = !self.details[i].1;
                has_ancestors |= enforced;
                for ancestor in chain.iter() {
                    if !ancestor.as_ref().is_some_and(|url| list.iter()
                        .any(|src| matches_source(src, self.owner.as_deref(), url))) {
                        self.record(i, "frame-ancestors", "");
                        denied |= enforced;
                        break;
                    }
                }
            }
        }
        if denied { return None; }
        if !has_ancestors {
            match self.framing {
                Framing::Deny => return None,
                Framing::SameOrigin => {
                    let origin = self.owner.as_ref()?.origin();
                    if !origin.is_tuple()
                        || chain
                            .iter()
                            .any(|a| a.as_ref().is_none_or(|a| a.origin() != origin))
                    {
                        return None;
                    }
                }
                Framing::Unspecified => {}
            }
        }
        // A navigation replaces source lists, but cannot relax the active
        // sandbox restrictions of any ancestor browsing context.
        if let Some(sandbox) = parent.sandbox {
            child.restrict_sandbox(sandbox);
        }
        child.ancestors = chain;
        Some(child)
    }

    fn check_lists(&self, kind: &str, blocked: &str, permits: impl Fn(&[String]) -> bool) -> bool {
        let mut allowed = true;
        for (i, rule) in self.rules.iter().enumerate() {
            let list = rule.get(kind)
                .or_else(|| match kind {
                    "script-src-elem" | "script-src-attr" => rule.get("script-src"),
                    "style-src-elem" | "style-src-attr" => rule.get("style-src"),
                    "frame-src" => rule.get("child-src"),
                    _ => None,
                })
                .or_else(|| match kind {
                    "base-uri" | "form-action" | "frame-ancestors" => None,
                    _ => rule.get("default-src"),
                });
            if list.is_some_and(|sources| !permits(sources)) {
                self.record(i, kind, blocked);
                allowed &= self.details[i].1;
            }
        }
        allowed
    }

    /// Capture element metadata at preparation time. Only this request and
    /// its redirects use the snapshot, never the document or other elements.
    pub fn for_script(&self, nonce: Option<&str>, parser_inserted: bool) -> Self {
        let mut policy = self.clone();
        if self.active() {
            policy.script = Some(Arc::new(ScriptContext {
                nonce: nonce.filter(|s| !s.is_empty()).map(str::to_owned),
                parser_inserted,
            }));
        }
        policy
    }

    fn dynamic_script(&self) -> bool {
        self.script
            .as_ref()
            .is_some_and(|script| !script.parser_inserted)
    }

    pub fn allows(&self, kind: &str, target: &str) -> bool {
        if (!self.scripts_allowed()
            && matches!(kind, "script-src" | "script-src-elem" | "script-src-attr"))
            || (!self.forms_allowed() && kind == "form-action")
        {
            return false;
        }
        if !self.active() {
            return true;
        }
        let url = Url::parse(target).ok().map(|mut url| {
            if self.upgrades()
                && !matches!(
                    kind,
                    "base-uri" | "form-action" | "frame-ancestors" | "navigate-to"
                )
                && url.scheme() == "http"
            {
                let _ = url.set_scheme("https");
            }
            url
        });
        self.check_lists(kind, target, |list| {
            if kind == "script-src-elem" {
                if let Some(nonce) = self.script.as_ref().and_then(|s| s.nonce.as_deref()) {
                    if list.iter().any(|token| nonce_source(token) == Some(nonce)) {
                        return true;
                    }
                }
                if list
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case("'strict-dynamic'"))
                {
                    return self.dynamic_script();
                }
            }
            url.as_ref().is_some_and(|url| {
                list.iter()
                    .any(|src| matches_source(src, self.owner.as_deref(), url))
            })
        })
    }

    pub fn allows_eval(&self) -> bool {
        self.scripts_allowed()
            && self.check_lists("script-src", "eval", |list| list.iter().any(|s| s.eq_ignore_ascii_case("'unsafe-eval'")))
    }

    pub fn inline(&self, kind: &str, text: &str, nonce: Option<&str>) -> bool {
        if !self.scripts_allowed() && kind.starts_with("script-src") {
            return false;
        }
        let attribute = kind.ends_with("-attr");
        self.check_lists(kind, "inline", |list| {
            let mut unrestricted = false;
            let mut pinned = false;
            let hashes = !attribute
                || list
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case("'unsafe-hashes'"));
            for token in list {
                if kind.starts_with("script-src") && token.eq_ignore_ascii_case("'strict-dynamic'")
                {
                    if !attribute && self.dynamic_script() {
                        return true;
                    }
                    pinned = true;
                }
                if token.eq_ignore_ascii_case("'unsafe-inline'") {
                    unrestricted = true;
                }
                let Some(value) = token.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))
                else {
                    continue;
                };
                let Some((name, data)) = value.split_once('-') else {
                    continue;
                };
                if data.is_empty() {
                    continue;
                }
                let algorithm = match name.to_ascii_lowercase().as_str() {
                    "nonce" => {
                        pinned = true;
                        if !attribute && nonce.is_some() && nonce_source(token) == nonce {
                            return true;
                        }
                        continue;
                    }
                    "sha256" => &digest::SHA256,
                    "sha384" => &digest::SHA384,
                    "sha512" => &digest::SHA512,
                    _ => continue,
                };
                pinned = true;
                if hashes
                    && STANDARD
                        .encode(digest::digest(algorithm, text.as_bytes()))
                        .trim_end_matches('=')
                        == data
                            .replace('-', "+")
                            .replace('_', "/")
                            .trim_end_matches('=')
                {
                    return true;
                }
            }
            unrestricted && !pinned
        })
    }
}

fn nonce_source(token: &str) -> Option<&str> {
    let (name, value) = token
        .strip_prefix('\'')?
        .strip_suffix('\'')?
        .split_once('-')?;
    let raw = value.trim_end_matches('=');
    (name.eq_ignore_ascii_case("nonce")
        && !raw.is_empty()
        && value.len() - raw.len() <= 2
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_')))
    .then_some(value)
}

fn scheme_matches(source: &str, scheme: &str) -> bool {
    source.eq_ignore_ascii_case(scheme) || source.eq_ignore_ascii_case("http") && scheme == "https"
}

fn matches_source(source: &str, owner: Option<&Url>, url: &Url) -> bool {
    if source.eq_ignore_ascii_case("'self'") {
        return owner
            .is_some_and(|owner| owner.origin().is_tuple() && owner.origin() == url.origin());
    }
    if source == "*" {
        return matches!(url.scheme(), "http" | "https");
    }
    if let Some(scheme) = source.strip_suffix(':') {
        return scheme.eq_ignore_ascii_case(url.scheme()) || scheme_matches(scheme, url.scheme());
    }
    let (scheme, rest) = source
        .split_once("://")
        .unwrap_or((owner.map_or("", Url::scheme), source));
    if !scheme_matches(scheme, url.scheme()) {
        return false;
    }
    let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let (host, port) = authority
        .rsplit_once(':')
        .filter(|(_, p)| !p.contains(']'))
        .map_or((authority, None), |(h, p)| (h, Some(p)));
    let Some(actual) = url.host_str() else {
        return false;
    };
    let host_match = host == "*"
        || matches!(url.host(), Some(url::Host::Ipv6(address)) if host.strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.parse::<std::net::Ipv6Addr>().ok()) == Some(address))
        || if let Some(suffix) = host.strip_prefix("*.") {
            !suffix.is_empty()
                && actual
                    .to_ascii_lowercase()
                    .ends_with(&format!(".{}", suffix.to_ascii_lowercase()))
        } else {
            actual.eq_ignore_ascii_case(host)
        };
    let port_match = match port {
        Some("*") => true,
        Some(p) => p
            .parse::<u16>()
            .is_ok_and(|p| Some(p) == url.port_or_known_default()),
        None => url.port().is_none(),
    };
    host_match
        && port_match
        && (path.is_empty()
            || if path.ends_with('/') {
                url.path().starts_with(path)
            } else {
                url.path() == path
            })
}

#[cfg(test)]
mod tests {
    use super::Policy;

    fn policy(url: &str, fields: &[(&str, &str)]) -> Policy {
        Policy::response(
            url,
            &fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn script_metadata_is_scoped_to_each_policy_and_request() {
        let url = "https://example.test/";
        let header = "Content-Security-Policy";
        let p = policy(
            url,
            &[
                (
                    header,
                    "script-src https: 'unsafe-inline' 'strict-dynamic' 'nonce-Ok'",
                ),
                (header, "default-src 'self'"),
            ],
        );
        assert!(!p.allows("script-src-elem", url));
        assert!(!p.inline("script-src-elem", "go()", None));
        assert!(!p.inline("script-src-attr", "go()", None));
        assert!(!p
            .for_script(Some("ok"), true)
            .allows("script-src-elem", url));
        for authorized in [p.for_script(Some("Ok"), true), p.for_script(None, false)] {
            assert!(authorized.allows("script-src-elem", url));
            assert!(!authorized.allows("script-src-elem", "https://other.test/"));
            assert!(!authorized.allows("img-src", "https://other.test/"));
        }
        let invalid = policy(url, &[(header, "script-src 'nonce-invalid!'")]);
        assert!(!invalid
            .for_script(Some("invalid!"), true)
            .allows("script-src-elem", url));
        assert!(!invalid.inline("script-src-elem", "go()", Some("invalid!")));
        let strict = policy(
            url,
            &[(header, "default-src 'strict-dynamic' 'unsafe-inline'")],
        );
        assert!(!strict.inline("script-src-elem", "go()", None));
        assert!(strict
            .for_script(None, false)
            .inline("script-src-elem", "go()", None));
        assert!(strict.inline("style-src-elem", "p {}", None));
        let sandbox = policy(
            url,
            &[(header, "sandbox; script-src 'strict-dynamic' 'nonce-Ok'")],
        );
        assert!(!sandbox
            .for_script(Some("Ok"), false)
            .allows("script-src-elem", url));
    }

    #[test]
    fn response_sandbox_intersects_and_propagates_across_navigations() {
        let url = "https://example.org/";
        let field = "Content-Security-Policy";
        let mut parent = policy(url, &[(field, "sandbox ALLOW-SCRIPTS; default-src 'none'")]);
        parent.add_meta("sandbox");
        assert!(parent.scripts_allowed());
        assert!(!parent.forms_allowed());
        let same = policy(url, &[("X-Frame-Options", "SAMEORIGIN")]);
        assert!(same.embedded(&parent).is_none());
        let tuple = policy(url, &[(field, "sandbox allow-same-origin")]);
        assert!(same.embedded(&tuple).is_some());
        assert!(!parent.inherited().allows("form-action", url));
        let child = policy(url, &[(field, "sandbox allow-forms")])
            .embedded(&parent)
            .unwrap();
        assert!(!child.scripts_allowed());
        assert!(!child.forms_allowed());
        assert!(!child.allows_eval());
        assert!(!child.inline("script-src-attr", "go()", None));
        assert!(!child.allows("script-src-elem", url));
        let grandchild = policy(url, &[]).embedded(&child).unwrap();
        assert!(grandchild.active());
        assert!(grandchild.sandboxed_origin());
        assert!(!grandchild.allows("form-action", url));
        assert!(!grandchild.allows("script-src-elem", url));
        assert!(grandchild.allows("img-src", url));
        let combined = policy(
            url,
            &[
                (field, "sandbox allow-forms"),
                (field, "sandbox allow-scripts"),
            ],
        );
        assert!(!combined.scripts_allowed() && !combined.forms_allowed());
    }

    #[test]
    fn sandbox_navigation_permissions_intersect_and_survive_embedding() {
        let url = "https://example.org/";
        let header = "Content-Security-Policy";
        let mut parent = policy(url, &[
            (header, "sandbox allow-top-navigation allow-popups allow-popups-to-escape-sandbox"),
            (header, "sandbox allow-top-navigation-by-user-activation allow-popups"),
        ]);
        parent.add_meta("sandbox");
        let sandbox = parent.sandbox().unwrap();
        assert!(!sandbox.top);
        assert!(sandbox.top_with_activation);
        assert!(sandbox.popups);
        assert!(!sandbox.escaping_popups);
        assert!(parent.inherited().sandbox() == Some(sandbox));
        let child = policy(url, &[(header, "sandbox allow-top-navigation allow-popups")])
            .embedded(&parent).unwrap();
        assert_eq!(child.sandbox(), Some(sandbox));
    }

    #[test]
    fn sources_fallback_and_intersect() {
        let p = policy("https://example.test/page", &[
            ("Content-Security-Policy", "default-src 'self'; script-src https://cdn.test; child-src https://frames.test"),
            ("content-security-policy", "script-src https://cdn.test https://other.test"),
        ]);
        assert!(p.allows("script-src-elem", "https://cdn.test/a.js"));
        assert!(!p.allows("script-src-elem", "https://other.test/a.js"));
        assert!(p.allows("img-src", "https://example.test/a.png"));
        assert!(!p.allows("img-src", "https://other.test/a.png"));
        assert!(p.allows("frame-src", "https://frames.test/"));
        assert!(p.allows("form-action", "https://other.test/"));
        assert!(!p.allows_eval());
        let p = policy(
            "https://example.test/",
            &[("Content-Security-Policy", "default-src 'none', img-src *")],
        );
        assert!(!p.allows("img-src", "https://example.test/a"));
        let fields = [
            (
                "Content-Security-Policy",
                "img-src https://allowed.test https://later-denied.test",
            ),
            ("Content-Security-Policy", "img-src https://allowed.test"),
        ];
        let headers = policy("https://example.test/", &fields);
        let comma = policy("https://example.test/", &[("Content-Security-Policy", "img-src https://allowed.test https://later-denied.test, img-src https://allowed.test")]);
        for p in [headers, comma] {
            assert!(p.allows("img-src", "https://allowed.test/a"));
            assert!(!p.allows("img-src", "https://later-denied.test/a"));
        }
    }

    #[test]
    fn upgrade_before_subresource_source_matching() {
        let p = policy("https://example.test/", &[("Content-Security-Policy", "upgrade-insecure-requests; img-src 'self' https://example.test:8080; form-action 'self'; base-uri 'self'")]);
        assert!(p.allows("img-src", "http://example.test/a"));
        assert!(p.allows("img-src", "http://example.test:80/a"));
        assert!(p.allows("img-src", "http://example.test:8080/a"));
        assert!(!p.allows("img-src", "http://example.test:8081/a"));
        assert!(!p.allows("form-action", "http://example.test/a"));
        assert!(!p.allows("base-uri", "http://example.test/a"));
    }

    #[test]
    fn ipv6_source_hosts_are_normalized() {
        let p = policy(
            "https://example.test/",
            &[(
                "Content-Security-Policy",
                "img-src https://[2001:0db8::1]:8443/images/ https://[::1]",
            )],
        );
        assert!(p.allows("img-src", "https://[2001:db8::1]:8443/images/a"));
        assert!(!p.allows("img-src", "https://[2001:db8::2]:8443/images/a"));
        assert!(!p.allows("img-src", "https://[2001:db8::1]/images/a"));
        assert!(p.allows("img-src", "https://[::1]/a"));
    }

    #[test]
    fn source_host_scheme_port_and_path() {
        let p = policy(
            "https://example.test/",
            &[(
                "Content-Security-Policy",
                "img-src https://*.cdn.test:8443/images/",
            )],
        );
        assert!(p.allows("img-src", "https://a.cdn.test:8443/images/a.png"));
        assert!(!p.allows("img-src", "https://cdn.test:8443/images/a.png"));
        assert!(!p.allows("img-src", "https://a.cdn.test/images/a.png"));
        assert!(!p.allows("img-src", "https://a.cdn.test:8443/other"));
    }

    #[test]
    fn inline_nonce_hash_and_unsafe_inline() {
        let p = policy(
            "https://example.test/",
            &[(
                "Content-Security-Policy",
                "script-src 'unsafe-inline' 'nonce-AbC'",
            )],
        );
        assert!(p.inline("script-src-elem", "anything", Some("AbC")));
        assert!(!p.inline("script-src-elem", "anything", Some("abc")));
        assert!(!p.inline("script-src-attr", "anything", Some("AbC")));
        let hash = "'sha256-LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ='";
        let p = policy(
            "https://example.test/",
            &[(
                "Content-Security-Policy",
                &format!("script-src {hash} 'unsafe-hashes'"),
            )],
        );
        assert!(p.inline("script-src-elem", "hello", None));
        assert!(p.inline("script-src-attr", "hello", None));
        assert!(!p.inline("script-src-elem", "Hello", None));
        let p = policy(
            "https://example.test/",
            &[("Content-Security-Policy", &format!("script-src {hash}"))],
        );
        assert!(!p.inline("script-src-attr", "hello", None));
    }

    #[test]
    fn framing_checks_all_ancestors_and_header_precedence() {
        let top = policy("https://top.test/", &[]);
        let middle = policy("https://middle.test/", &[]).embedded(&top).unwrap();
        let child = policy(
            "https://child.test/",
            &[
                (
                    "Content-Security-Policy",
                    "frame-ancestors https://middle.test https://top.test",
                ),
                ("X-Frame-Options", "DENY"),
            ],
        );
        assert!(child.embedded(&middle).is_some());
        let child = policy(
            "https://child.test/",
            &[(
                "Content-Security-Policy",
                "frame-ancestors https://middle.test",
            )],
        );
        assert!(child.embedded(&middle).is_none());
        let child = policy(
            "https://child.test/",
            &[
                ("X-Frame-Options", "SAMEORIGIN"),
                ("X-Frame-Options", "DENY"),
            ],
        );
        assert!(child
            .embedded(&policy("https://child.test/", &[]))
            .is_none());
        let child = policy("https://child.test/", &[("X-Frame-Options", "SAMEORIGIN")]);
        assert!(child
            .embedded(&policy("https://child.test/", &[]))
            .is_some());
        assert!(child.embedded(&middle).is_none());
        let child = policy(
            "https://child.test/",
            &[
                (
                    "Content-Security-Policy",
                    "frame-ancestors https://middle.test https://top.test",
                ),
                ("Content-Security-Policy", "frame-ancestors 'none'"),
            ],
        );
        assert!(child.embedded(&middle).is_none());
    }

    #[test]
    fn meta_ignores_frame_ancestors_and_inherited_adds_ancestor() {
        let mut parent = policy("https://parent.test/", &[]);
        parent.add_meta("frame-ancestors 'none'; img-src 'none'");
        assert!(!parent.allows("img-src", "https://parent.test/a"));
        assert!(parent
            .embedded(&policy("https://other.test/", &[]))
            .is_some());
        let srcdoc = parent.inherited();
        assert!(!srcdoc.allows("img-src", "https://parent.test/a"));
        let child = policy(
            "https://child.test/",
            &[(
                "Content-Security-Policy",
                "frame-ancestors https://parent.test",
            )],
        );
        assert!(child.embedded(&srcdoc).is_some());
        let top = policy("https://top.test/", &[]);
        let parent = parent.embedded(&top).unwrap();
        assert!(child.embedded(&parent.inherited()).is_none());
    }
}
