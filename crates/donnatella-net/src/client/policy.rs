//! Initiating site and transport requirements survive referrer suppression,
//! thread handoff and redirects. Only top-level navigations get the Lax exception.
use crate::{Error, Result, Url};
use donnatella_storage::{same_cookie_site, CookieContext};

#[derive(Clone, Debug, Default)]
pub struct ResourcePolicy {
    site: Option<String>,
    csp: crate::Policy,
    form_action: Option<std::sync::Arc<crate::Policy>>,
    destination: Option<&'static str>,
    subresource: bool,
    secure: bool,
    block_passive_upgrade: bool,
    cross_site: bool,
}

fn trustworthy_local(host: &str) -> bool {
    match url::Host::parse(host) {
        Ok(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Ok(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Ok(url::Host::Domain(name)) => {
            let name = name.strip_suffix('.').unwrap_or(&name);
            name == "localhost" || name.ends_with(".localhost")
        }
        Err(_) => false,
    }
}

impl ResourcePolicy {
    /// No initiator (address bar or standalone client) starts at the first URL.
    pub fn navigation(initiator: Option<&str>) -> Self {
        Self {
            site: initiator.map(str::to_owned),
            ..Self::default()
        }
    }

    /// Preserve restrictions from the embedding document, including when an
    /// HTTPS frame is nested under an HTTP top-level document.
    pub fn for_document(&self, document: &str) -> Self {
        let mut policy = self.clone();
        policy.subresource = true;
        policy.secure |= Url::parse(document).is_ok_and(|url| url.scheme() == "https");
        let site = policy.site.get_or_insert_with(|| document.to_owned());
        policy.cross_site |= !same_cookie_site(site, document);
        policy
    }

    pub fn with_csp(mut self, policy: &crate::Policy) -> Self {
        self.csp = policy.clone();
        self
    }

    /// The submitting document can differ from the target frame's parent.
    pub fn with_form_action(mut self, policy: &crate::Policy) -> Self {
        self.form_action = Some(std::sync::Arc::new(policy.clone()));
        self
    }

    pub fn csp(&self) -> &crate::Policy {
        &self.csp
    }

    pub fn destination(mut self, directive: &'static str) -> Self {
        self.destination = Some(directive);
        self
    }

    /// Responsive images are blockable mixed content. Explicit CSP and
    /// HSTS upgrades still apply before the mixed content check.
    pub fn block_mixed_upgrade(mut self) -> Self {
        self.block_passive_upgrade = true;
        self
    }

    pub(super) fn upgrades(&self, target: &Url) -> bool {
        (self.subresource && self.csp.upgrades())
            || (self.secure && !self.block_passive_upgrade
                && matches!(self.destination, Some("img-src" | "media-src"))
                && !trustworthy_local(target.host_str())
                && matches!(url::Host::parse(target.host_str()), Ok(url::Host::Domain(_))))
    }

    pub fn check(&self, target: &Url) -> Result<()> {
        if self.form_action.as_ref().is_some_and(|policy| !policy.allows("form-action", &target.to_string())) {
            return Err(Error::Http("Content Security Policy blocked form-action".into()));
        }
        if let Some(kind) = self.destination {
            if self.csp.active() && !self.csp.allows(kind, &target.to_string()) {
                return Err(Error::Http(format!(
                    "Content Security Policy blocked {kind}"
                )));
            }
        }
        if self.secure && target.scheme() == "http" && !trustworthy_local(target.host_str()) {
            return Err(Error::Http("insecure subresource URL refused".into()));
        }
        Ok(())
    }

    pub(super) fn start(&mut self, target: &Url) {
        self.site.get_or_insert_with(|| target.to_string());
    }

    pub(super) fn redirect(&mut self, from: &Url) {
        self.cross_site |= self.context(from, false) != CookieContext::SameSite;
    }

    pub(super) fn context(&self, target: &Url, safe: bool) -> CookieContext {
        if !self.cross_site
            && self
                .site
                .as_ref()
                .is_some_and(|site| same_cookie_site(site, &target.to_string()))
        {
            CookieContext::SameSite
        } else if self.subresource {
            CookieContext::CrossSiteResource
        } else if safe {
            CookieContext::CrossSiteSafeNavigation
        } else {
            CookieContext::CrossSiteUnsafeNavigation
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_content_classification() {
        let policy = ResourcePolicy::default().for_document("https://one.example.org/");
        for host in ["localhost", "x.localhost.", "127.0.0.8", "[::1]"] {
            let url = Url::parse(&format!("http://{host}/")).unwrap();
            assert!(policy.check(&url).is_ok());
            assert!(!policy.clone().destination("img-src").upgrades(&url));
        }
        let image = policy.clone().destination("img-src");
        for host in ["192.0.2.1", "[::2]"] {
            let url = Url::parse(&format!("http://{host}/")).unwrap();
            assert!(!image.upgrades(&url));
            assert!(image.check(&url).is_err());
        }
        let url = Url::parse("http://localhost.example.org/").unwrap();
        assert!(image.upgrades(&url));
        assert!(!image.block_mixed_upgrade().upgrades(&url));
        assert!(policy.clone().destination("media-src").upgrades(&url));
        assert!(!policy.clone().destination("script-src-elem").upgrades(&url));
        assert!(policy.check(&url).is_err());
    }

    #[test]
    fn redirect_chain_retains_site_and_transport_restrictions() {
        let mut policy = ResourcePolicy::default().for_document("https://one.example.org/");
        let sibling = Url::parse("https://two.example.org:8443/").unwrap();
        let other = Url::parse("https://other.example.net/").unwrap();
        assert_eq!(policy.context(&sibling, true), CookieContext::SameSite);
        policy.redirect(&other);
        assert_eq!(
            policy.context(&sibling, true),
            CookieContext::CrossSiteResource
        );
        assert!(policy
            .check(&Url::parse("http://two.example.org/").unwrap())
            .is_err());
        let navigation = ResourcePolicy::navigation(Some("https://two.example.org/"));
        let http = Url::parse("http://two.example.org/").unwrap();
        assert!(navigation.check(&http).is_ok());
        assert_eq!(
            navigation.context(&http, false),
            CookieContext::CrossSiteUnsafeNavigation
        );
    }
}
