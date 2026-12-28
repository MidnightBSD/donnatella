//! Referrer provenance for a refresh initiated by a child document.

use std::sync::Arc;

use donnatella_dom::Document;
use donnatella_net::{Client, FetchResponse, ReferrerPolicy};

use crate::embedded::{EmbeddedResponse, is_http_url};

#[derive(Clone)]
pub(crate) struct RefreshReferrer(Arc<ReferrerContext>);

struct ReferrerContext {
    source: Option<String>,
    policy: ReferrerPolicy,
}

/// The last recognized policy across the response's header fields and tokens.
pub(crate) fn response_policy(response: &FetchResponse) -> Option<ReferrerPolicy> {
    response.headers.iter().rev()
        .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
        .find_map(|(_, value)| value.rsplit(',').find_map(|value| ReferrerPolicy::parse(value.trim())))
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
        Self(Arc::new(ReferrerContext {
            source: (!opaque).then(|| referrer_source(doc)).flatten().map(str::to_owned),
            policy: effective_policy(doc).and_then(|value| ReferrerPolicy::parse(value.trim())).unwrap_or_default(),
        }))
    }

    pub(crate) fn fetch(&self, url: &str, client: &Client) -> Option<EmbeddedResponse> {
        let response = donnatella_net::fetch_http_with(&self.client(client), url).ok()?;
        Some(EmbeddedResponse::from_fetch(response, "text/html"))
    }

    pub(crate) fn client(&self, client: &Client) -> Client {
        Client {
            referer: self.0.source.clone(),
            // An explicit absence must not fall back to the page worker's referrer.
            referrer_policy: if self.0.source.is_none() { ReferrerPolicy::NoReferrer } else { self.0.policy },
            ..client.clone()
        }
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
