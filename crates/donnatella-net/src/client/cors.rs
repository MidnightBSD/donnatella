//! Same-origin and CORS HTTP GETs for subresources.

use super::{Client, FetchResponse, fetch_http};
use crate::{Error, Result, Url};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorsMode {
    SameOrigin,
    Anonymous,
    UseCredentials,
}

/// Fetch a subresource with the initiator's origin and the selected CORS mode.
/// Redirects are checked before a request is sent to the next location.
pub fn fetch_cors_with(
    client: &Client,
    url: &Url,
    initiator: Option<&Url>,
    mode: CorsMode,
    opaque_origin: bool,
) -> Result<FetchResponse> {
    let document_url = initiator;
    let initiator = initiator.filter(|_| !opaque_origin);
    let origin = initiator
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(|url| format!("{}://{}", url.scheme(), url.authority()));
    let mut current = url.clone();
    let mut crossed_origin = false;
    let mut tainted_origin = false;
    let mut cors_response = false;
    let mut hop = client.clone();
    for redirects in 0..=client.max_redirects {
        if !matches!(current.scheme(), "http" | "https") {
            return Err(Error::UnsupportedScheme(current.scheme().into()));
        }
        if !current.username.is_empty() || current.password.is_some() {
            return Err(Error::Http("credentials in subresource URL refused".into()));
        }
        if document_url.is_some_and(|page| page.scheme() == "https") && current.scheme() == "http" {
            return Err(Error::Http("insecure subresource URL refused".into()));
        }
        let same_origin = initiator.is_some_and(|page| page.same_http_origin(&current));
        if mode == CorsMode::SameOrigin && !same_origin {
            return Err(Error::Http("cross-origin subresource refused".into()));
        }
        cors_response |= !same_origin;
        let origin_header = cors_response.then(|| {
            if tainted_origin {
                "null"
            } else {
                origin.as_deref().unwrap_or("null")
            }
        });
        hop.origin = origin_header.map(str::to_owned);
        // The cookie jar does not track SameSite=None. Limit cookies to
        // requests on the initiator's site until it can make that distinction.
        let request_url = current.to_string();
        let credentials = !cors_response || mode == CorsMode::UseCredentials;
        hop.cookies = if credentials
            && initiator.is_some_and(|page| {
                donnatella_storage::same_cookie_site(&page.to_string(), &request_url)
            }) {
            client.cookies.clone()
        } else {
            None
        };
        let mut response = fetch_http(&hop, &current)?;
        if let Some(store) = &hop.cookies {
            for (name, value) in &response.headers {
                if name.eq_ignore_ascii_case("set-cookie") {
                    store.store_set_cookie(&request_url, value);
                }
            }
        }
        if let Some(origin) = origin_header {
            if !cors_allows(&response, origin, mode == CorsMode::UseCredentials) {
                return Err(Error::Http("CORS response refused".into()));
            }
        }
        if let Some(location) = response
            .header("location")
            .filter(|_| response.is_redirect())
        {
            if redirects == client.max_redirects {
                return Err(Error::TooManyRedirects);
            }
            let next = current.join(location)?;
            let changes_origin = !current.same_http_origin(&next);
            crossed_origin |= changes_origin;
            tainted_origin |= changes_origin && !same_origin;
            current = next;
            continue;
        }
        response.crossed_origin = crossed_origin;
        return Ok(response);
    }
    Err(Error::TooManyRedirects)
}

fn single_header<'a>(response: &'a FetchResponse, header: &str) -> Option<&'a str> {
    let mut values = response
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(header));
    let value = values.next()?.1.trim_matches([' ', '\t']);
    values.next().is_none().then_some(value)
}

fn cors_allows(response: &FetchResponse, origin: &str, credentials: bool) -> bool {
    match single_header(response, "access-control-allow-origin") {
        Some("*") => !credentials,
        Some(allowed) if allowed == origin => {
            !credentials
                || single_header(response, "access-control-allow-credentials") == Some("true")
        }
        _ => false,
    }
}
