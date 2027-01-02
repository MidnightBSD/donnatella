//! Request context retained across refreshes and targeted form navigations.

use std::sync::Arc;

use donnatella_dom::Document;
use donnatella_net::{Client, ReferrerPolicy};

use crate::embedded::{EmbeddedResponse, is_http_url};

#[derive(Clone)]
pub(crate) struct RefreshReferrer {
    referrer: Option<Arc<ReferrerContext>>,
    form_policy: Option<std::sync::Arc<donnatella_dom::Policy>>,
}

struct ReferrerContext {
    document: String,
    source: Option<String>,
    policy: ReferrerPolicy,
}

fn effective_policy(doc: &Document) -> Option<&str> {
    doc.get_elements_by_tag_name("meta").into_iter().rev().find_map(|node| {
        if !doc.is_html_element(node, "meta")
            || !doc.content_attribute(node, "name").is_some_and(|name| name.eq_ignore_ascii_case("referrer"))
        {
            return None;
        }
        doc.content_attribute(node, "content").filter(|value| ReferrerPolicy::parse(value.trim()).is_some())
    }).or(doc.referrer_policy())
}

fn referrer_source(doc: &Document) -> Option<&str> {
    doc.inherited_referrer_url().or(doc.url.as_deref()).filter(|url| is_http_url(url))
}

pub(crate) fn inherit_for_srcdoc(doc: &mut Document, parent: &Document) {
    doc.set_referrer_metadata(effective_policy(parent).map(str::to_owned), referrer_source(parent).map(str::to_owned));
}

impl RefreshReferrer {
    pub(crate) fn capture(doc: &Document, opaque: bool) -> Self {
        Self {
            referrer: Some(Arc::new(ReferrerContext {
                document: referrer_source(doc).unwrap_or_default().to_owned(),
                source: (!opaque).then(|| referrer_source(doc)).flatten().map(str::to_owned),
                policy: effective_policy(doc).and_then(|value| ReferrerPolicy::parse(value.trim())).unwrap_or_default(),
            })),
            form_policy: None,
        }
    }

    pub(crate) fn for_form(policy: std::sync::Arc<donnatella_dom::Policy>) -> Self {
        Self { referrer: None, form_policy: Some(policy) }
    }

    fn allows_form_action(&self, url: &str) -> bool {
        self.form_policy.as_ref().is_none_or(|policy| policy.allows("form-action", url))
    }

    /// A custom fixture loader cannot enforce policy on intermediate hops.
    /// Always route HTTP form submissions through the policy-aware client.
    pub(crate) fn fetch_navigation(
        &self, url: &str, directive: &'static str, network: bool,
        fallback: impl FnOnce(&str) -> Option<EmbeddedResponse>,
    ) -> Option<EmbeddedResponse> {
        if !self.allows_form_action(url) {
            return None;
        }
        if is_http_url(url) && (network || self.form_policy.is_some()) {
            let mut client = crate::page_client();
            client.policy = client.policy.destination(directive);
            return self.fetch(url, &client);
        }
        fallback(url).filter(|response| self.allows_form_action(&response.url))
    }

    pub(crate) fn fetch(&self, url: &str, client: &Client) -> Option<EmbeddedResponse> {
        let response = donnatella_net::fetch_http_with(&self.client(client), url).ok()?;
        Some(EmbeddedResponse::from_fetch(response, "text/html"))
    }

    pub(crate) fn client(&self, client: &Client) -> Client {
        let mut client = client.clone();
        if let Some(context) = &self.referrer {
            client.policy = client.policy.for_document(&context.document);
            client.referer = context.source.clone();
            // An explicit absence must not fall back to the page worker's referrer.
            client.referrer_policy = if context.source.is_none() { ReferrerPolicy::NoReferrer } else { context.policy };
        }
        if let Some(policy) = &self.form_policy {
            client.policy = client.policy.with_form_action(policy);
        }
        client
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srcdoc_referrer_inherits_the_parent_url_and_policy_instead_of_its_base() {
        let mut parent = donnatella_html::parse("<base href='/base/'><meta name=Referrer content=origin>");
        parent.set_url(Some("https://example.test/actual?value#fragment".into()));
        let mut inline = donnatella_html::parse("<base href='/different/'>");
        inline.set_url(Some("about:srcdoc".into()));
        inherit_for_srcdoc(&mut inline, &parent);
        let client = RefreshReferrer::capture(&inline, false).client(&Client::default());
        assert_eq!(client.referer, parent.url);
        assert_eq!(client.referrer_policy, ReferrerPolicy::Origin);
        let opaque = RefreshReferrer::capture(&inline, true).client(&Client::default());
        assert_eq!(opaque.referrer_policy, ReferrerPolicy::NoReferrer);
    }
}
