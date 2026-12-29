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

/// When a script's request carries cookies and may store new ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credentials {
    Omit,
    SameOrigin,
    Include,
}

/// A request made by a page script (`XMLHttpRequest`, `fetch`).
#[derive(Clone, Copy, Debug)]
pub struct PageRequest<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    /// Headers set by the script, without any the browser controls.
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    /// The page the script belongs to.
    pub page: &'a Url,
    /// The page has an opaque origin, which is same-origin with nothing.
    pub opaque_origin: bool,
    pub credentials: Credentials,
    /// Refuse to send anything to another origin.
    pub same_origin_only: bool,
}

/// Send a script's request. Another origin is asked for permission first where
/// CORS says so, and its response is returned only if it allows the page to
/// read it. Response headers the script may not see are left out.
pub fn request_for_script(client: &Client, request: &PageRequest<'_>) -> Result<FetchResponse> {
    let page = request.page;
    if !matches!(page.scheme(), "http" | "https") {
        return Err(Error::Http("only pages from HTTP(S) may send requests".into()));
    }
    let page_origin = if request.opaque_origin {
        "null".to_owned()
    } else {
        format!("{}://{}", page.scheme(), page.authority())
    };
    let include = request.credentials == Credentials::Include;
    let mut current = request.url.clone();
    let mut method = request.method.to_owned();
    let mut headers = request.headers.to_vec();
    let mut body = request.body;
    let mut crossed_origin = false;
    let mut tainted_origin = false;
    let mut cors_response = false;
    let mut hop = client.clone();
    for _ in 0..=client.max_redirects {
        if !matches!(current.scheme(), "http" | "https") {
            return Err(Error::UnsupportedScheme(current.scheme().into()));
        }
        if !current.username.is_empty() || current.password.is_some() {
            return Err(Error::Http("credentials in a request URL refused".into()));
        }
        let same_origin = !request.opaque_origin && page.same_http_origin(&current);
        if page.scheme() == "https" && current.scheme() == "http" {
            return Err(Error::Http("insecure request from a secure page refused".into()));
        }
        cors_response |= !same_origin;
        if cors_response && request.same_origin_only {
            return Err(Error::Http("cross-origin request refused".into()));
        }
        let origin = if tainted_origin { "null" } else { page_origin.as_str() };
        hop.origin = (cors_response || !matches!(method.as_str(), "GET" | "HEAD")).then(|| origin.to_owned());
        if cors_response {
            preflight(&hop, &current, &method, &headers, origin, include)?;
        }
        // The cookie jar does not track SameSite=None. Limit cookies to the
        // page's site until it can make that distinction.
        let credentials = match request.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => !cors_response,
            Credentials::Include => true,
        };
        hop.cookies = client.cookies.clone().filter(|_| {
            credentials
                && !request.opaque_origin
                && donnatella_storage::same_cookie_site(&page.to_string(), &current.to_string())
        });
        let mut response = super::send_script_hop(&hop, &method, &current, &headers, body)?;
        if cors_response && !cors_allows(&response, origin, include) {
            return Err(Error::Http("CORS response refused".into()));
        }
        let follow = response.is_redirect() && !client.manual_redirect;
        if let Some(location) = response.header("location").filter(|_| follow) {
            let next = current.join(location)?;
            let changes_origin = !current.same_http_origin(&next);
            crossed_origin |= changes_origin;
            tainted_origin |= changes_origin && !same_origin;
            if changes_origin {
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
            }
            let becomes_get = match response.status {
                301 | 302 => method == "POST",
                303 => !matches!(method.as_str(), "GET" | "HEAD"),
                _ => false,
            };
            if becomes_get {
                method = "GET".into();
                body = &[];
                headers.retain(|(name, _)| !name.to_ascii_lowercase().starts_with("content-"));
            }
            // the next hop starts from what this one sent, under the policy
            // the redirect asks for
            let referer = super::referer_for(&hop, &current);
            hop.referrer_policy = match &referer {
                None => super::ReferrerPolicy::NoReferrer,
                Some(_) => response.referrer_policy().unwrap_or(hop.referrer_policy),
            };
            hop.referer = referer;
            current = next;
            continue;
        }
        response.crossed_origin = crossed_origin;
        if cors_response {
            hide_headers(&mut response, include);
        }
        return Ok(response);
    }
    Err(Error::TooManyRedirects)
}

/// Ask another origin whether it accepts a request that an HTML form could not
/// have made. The question carries no cookies and follows no redirect.
fn preflight(
    client: &Client,
    url: &Url,
    method: &str,
    headers: &[(String, String)],
    origin: &str,
    credentials: bool,
) -> Result<()> {
    let mut unsafe_headers: Vec<String> = headers.iter()
        .filter(|(name, value)| !safelisted_header(name, value))
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    unsafe_headers.sort();
    unsafe_headers.dedup();
    let simple_method = matches!(method, "GET" | "HEAD" | "POST");
    if simple_method && unsafe_headers.is_empty() {
        return Ok(());
    }
    let mut client = client.clone();
    client.cookies = None;
    client.origin = Some(origin.to_owned());
    let mut question = vec![("Access-Control-Request-Method".to_owned(), method.to_owned())];
    if !unsafe_headers.is_empty() {
        question.push(("Access-Control-Request-Headers".to_owned(), unsafe_headers.join(",")));
    }
    let response = super::send_script_hop(&client, "OPTIONS", url, &question, &[])?;
    let methods = listed(&response, "access-control-allow-methods");
    let allowed = listed(&response, "access-control-allow-headers");
    // with credentials, `*` is an ordinary name
    let any = |list: &[String]| !credentials && list.iter().any(|item| item == "*");
    let granted = (200..300).contains(&response.status)
        && cors_allows(&response, origin, credentials)
        && (simple_method || any(&methods) || methods.iter().any(|item| item == method))
        && unsafe_headers.iter().all(|name| {
            allowed.iter().any(|item| item.eq_ignore_ascii_case(name))
                || (any(&allowed) && name != "authorization")
        });
    if granted { Ok(()) } else { Err(Error::Http("CORS preflight refused".into())) }
}

/// Request headers that need no permission.
fn safelisted_header(name: &str, value: &str) -> bool {
    let plain = |value: &str| !value.bytes().any(|b| {
        (b < 0x20 && b != b'\t') || b == 0x7f || b"\"():<>?@[\\]{}".contains(&b)
    });
    value.len() <= 128 && match name.to_ascii_lowercase().as_str() {
        "accept" => plain(value),
        "accept-language" | "content-language" => {
            value.bytes().all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b))
        }
        "content-type" => plain(value) && matches!(
            value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase().as_str(),
            "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
        ),
        _ => false,
    }
}

/// The comma-separated items of every header called `name`.
fn listed(response: &FetchResponse, name: &str) -> Vec<String> {
    response.headers.iter()
        .filter(|(header, _)| header.eq_ignore_ascii_case(name))
        .flat_map(|(_, value)| value.split(','))
        .map(|item| item.trim_matches([' ', '\t']).to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// Drop the headers another origin has not exposed to scripts.
fn hide_headers(response: &mut FetchResponse, credentials: bool) {
    let exposed = listed(response, "access-control-expose-headers");
    let all = !credentials && exposed.iter().any(|item| item == "*");
    response.headers.retain(|(name, _)| {
        all || exposed.iter().any(|item| item.eq_ignore_ascii_case(name)) || matches!(
            name.to_ascii_lowercase().as_str(),
            "cache-control" | "content-language" | "content-length" | "content-type"
                | "expires" | "last-modified" | "pragma"
        )
    });
}
