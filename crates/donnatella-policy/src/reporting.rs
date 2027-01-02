//! CSP violation records are shared by request snapshots of one document.
use super::{Directives, Policy};
use std::sync::{Arc, Mutex, OnceLock};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub document: String,
    pub blocked: String,
    pub directive: String,
    pub original: String,
    pub disposition: &'static str,
    pub endpoints: Vec<String>,
    pub modern: bool,
}

static SEND: OnceLock<fn(Violation)> = OnceLock::new();

pub fn set_report_sender(sender: fn(Violation)) {
    let _ = SEND.set(sender);
}

#[derive(Default, Debug, Clone)]
pub(super) struct Queue(Arc<Mutex<(usize, Vec<Violation>)>>);

// Event delivery is mutable state, independent of policy equality.
impl PartialEq for Queue {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Queue {}

fn sanitize(mut url: Url, owner: &Url) -> String {
    if !matches!(url.scheme(), "https" | "http") {
        return url.scheme().into();
    }
    if url.origin() != owner.origin() {
        return url.origin().ascii_serialization();
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    url.into()
}

impl Policy {
    pub fn take_violations(&self) -> Vec<Violation> {
        std::mem::take(&mut self.queue.0.lock().unwrap().1)
    }

    pub fn report_violation(&self, directive: &str, blocked: &str) {
        for (i, rule) in self.rules.iter().enumerate() {
            if rule.contains_key(directive) {
                self.record(i, directive, blocked);
            }
        }
    }

    pub(super) fn record(&self, i: usize, directive: &str, blocked: &str) {
        let Some(owner) = self.owner.as_deref() else {
            return;
        };
        let (original, report_only) = &self.details[i];
        let rule: &Directives = &self.rules[i];
        let mut state = self.queue.0.lock().unwrap();
        if state.0 >= 100 {
            return;
        }
        let modern = rule.contains_key("report-to");
        let targets = if modern {
            rule["report-to"]
                .first()
                .and_then(|name| self.endpoints.get(name))
                .map(std::slice::from_ref)
                .unwrap_or_default()
        } else {
            rule.get("report-uri")
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        let endpoints = targets
            .iter()
            .filter_map(|target| {
                if !matches!(owner.scheme(), "http" | "https") {
                    return None;
                }
                let endpoint = owner.join(target).ok()?;
                if !endpoint.username().is_empty() || endpoint.password().is_some() {
                    return None;
                }
                if endpoint.scheme() != "https"
                    && !(endpoint.scheme() == "http" && owner.scheme() == "http")
                {
                    return None;
                }
                Some(endpoint.into())
            })
            .take(8)
            .collect();
        let event = Violation {
            document: sanitize(owner.clone(), owner),
            blocked: Url::parse(blocked)
                .map(|url| sanitize(url, owner))
                .unwrap_or_else(|_| match blocked {
                    "eval" | "inline" | "trusted-types-sink" | "trusted-types-policy" => {
                        blocked.to_owned()
                    }
                    _ => String::new(),
                }),
            directive: directive.to_owned(),
            original: original.clone(),
            disposition: if *report_only { "report" } else { "enforce" },
            endpoints,
            modern,
        };
        if state.1.contains(&event) {
            return;
        }
        state.0 += 1;
        state.1.push(event.clone());
        drop(state);
        if !event.endpoints.is_empty() {
            if let Some(send) = SEND.get() {
                send(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_only_intersects_without_enforcing_and_strips_cross_origin_paths() {
        let p = Policy::response(
            "https://user:secret@page.test/p#secret",
            &[
                (
                    "Content-Security-Policy-Report-Only".into(),
                    "img-src 'none'; report-to csp".into(),
                ),
                ("Reporting-Endpoints".into(), "csp=\"/collect\"".into()),
                (
                    "Content-Security-Policy".into(),
                    "script-src 'none'; report-uri /legacy http://insecure.test/".into(),
                ),
            ],
        );
        assert!(p.allows("img-src", "https://other.test/private?query"));
        assert!(!p.inline("script-src-elem", "secret", None));
        let v = p.take_violations();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].blocked, "https://other.test");
        assert_eq!(v[0].document, "https://page.test/p");
        assert_eq!(v[0].disposition, "report");
        assert_eq!(v[1].blocked, "inline");
        assert_eq!(v[1].disposition, "enforce");
        assert!(v[0].endpoints.is_empty());
        let modern = Policy::response("https://page.test/", &[
            ("Content-Security-Policy-Report-Only".into(), "script-src 'none'; report-to csp; report-uri /legacy; sandbox; upgrade-insecure-requests".into()),
            ("Reporting-Endpoints".into(), "csp=\"/collect\"".into()),
        ]);
        assert!(modern.scripts_allowed() && !modern.upgrades());
        assert!(modern.inline("script-src-elem", "ok", None));
        let reports = modern.take_violations();
        assert!(reports[0].modern);
        assert_eq!(reports[0].endpoints, ["https://page.test/collect"]);
        let p = Policy::response(
            "https://page.test/",
            &[(
                "Content-Security-Policy".into(),
                "default-src 'none'; report-uri /legacy http://bad.test/".into(),
            )],
        );
        assert!(!p.allows("img-src", "data:,hi"));
        assert_eq!(
            p.take_violations()[0].endpoints,
            ["https://page.test/legacy"]
        );
    }
}
