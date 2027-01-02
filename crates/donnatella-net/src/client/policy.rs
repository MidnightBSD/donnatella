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
    cross_site: bool,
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

    pub(super) fn upgrades(&self) -> bool {
        self.subresource && self.csp.upgrades()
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
        if self.secure && target.scheme() == "http" {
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
