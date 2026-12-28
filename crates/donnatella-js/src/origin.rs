//! Explicit document origins for same-origin child access.
//!
//! A URL alone does not determine the origin of inherited documents such as
//! `about:blank` and `srcdoc`. Callers select the provenance at document
//! creation and retain that origin for the life of the document.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::realm::Realm;
use boa_engine::vm::ActiveRunnable;
use boa_engine::{Context, JsData};
use donnatella_net::Url;
use std::sync::Arc;

#[derive(Clone, Debug, Trace, Finalize, JsData)]
pub struct Origin(#[unsafe_ignore_trace] OriginKind);

#[derive(Clone, Debug)]
enum OriginKind {
    Tuple {
        scheme: String,
        host: String,
        port: u16,
    },
    Opaque(Arc<()>),
}

/// The source of a new document's origin. Inherited provenance must be used
/// for initial about:blank, srcdoc, and other documents whose origin is
/// supplied by their creator rather than obtained from a response URL.
pub enum OriginSource<'a> {
    Response(&'a Url),
    Inherited(&'a Origin),
}

impl Origin {
    /// A new, unique opaque origin. A clone denotes the same origin; another
    /// call creates a distinct origin even for an identical data or file URL.
    pub fn opaque() -> Self {
        Self(OriginKind::Opaque(Arc::new(())))
    }

    /// Establish the origin once for a newly created document. Sandboxing
    /// overrides both response and inherited origins with a fresh opaque one.
    /// Retain/clone the result for later checks; do not call this on repaint.
    pub fn for_document(source: OriginSource<'_>, sandboxed_origin: bool) -> Self {
        if sandboxed_origin {
            return Self::opaque();
        }
        match source {
            OriginSource::Inherited(origin) => origin.clone(),
            OriginSource::Response(url) => Self::response(url),
        }
    }

    pub(crate) fn for_url(url: Option<&str>, sandboxed_origin: bool) -> Self {
        url.and_then(|value| Url::parse(value).ok())
            .map_or_else(Self::opaque, |url| {
                Self::for_document(OriginSource::Response(&url), sandboxed_origin)
            })
    }

    fn response(url: &Url) -> Self {
        let scheme = url.scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            return Self::opaque();
        }
        let Some(host) = url.host.as_ref().filter(|host| !host.is_empty()) else {
            return Self::opaque();
        };
        let port = url.port.unwrap_or(if scheme == "https" { 443 } else { 80 });
        Self(OriginKind::Tuple {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    /// Same-origin comparison, without `document.domain` relaxation.
    pub fn same_origin(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (
                OriginKind::Tuple {
                    scheme: a,
                    host: b,
                    port: c,
                },
                OriginKind::Tuple {
                    scheme: x,
                    host: y,
                    port: z,
                },
            ) => a == x && b == y && c == z,
            (OriginKind::Opaque(a), OriginKind::Opaque(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn is_opaque(&self) -> bool {
        matches!(&self.0, OriginKind::Opaque(_))
    }

    pub(crate) fn serialize(&self) -> String {
        match &self.0 {
            OriginKind::Opaque(_) => "null".into(),
            OriginKind::Tuple { scheme, host, port } => {
                if (*port == 80 && scheme == "http") || (*port == 443 && scheme == "https") {
                    format!("{scheme}://{host}")
                } else {
                    format!("{scheme}://{host}:{port}")
                }
            }
        }
    }
}

/// Native DOM accessors execute in their defining realm. The active script
/// can belong to a different document when it borrows one of those accessors.
pub(crate) fn caller_realm(ctx: &Context) -> Realm {
    match ctx.get_active_script_or_module() {
        Some(ActiveRunnable::Script(script)) => script.realm().clone(),
        Some(ActiveRunnable::Module(module)) => module.realm().clone(),
        None => ctx.realm().clone(),
    }
}

pub(crate) fn caller_origin(ctx: &Context) -> Option<Origin> {
    caller_realm(ctx).host_defined().get::<Origin>().cloned()
}

impl PartialEq for Origin {
    fn eq(&self, other: &Self) -> bool {
        self.same_origin(other)
    }
}
impl Eq for Origin {}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(value: &str) -> Origin {
        Origin::for_document(OriginSource::Response(&Url::parse(value).unwrap()), false)
    }

    #[test]
    fn http_origins_compare_scheme_host_and_effective_port() {
        let first = response("https://EXAMPLE.test/path?a#b");
        assert!(first.same_origin(&response("https://example.test:443/other")));
        assert!(!first.same_origin(&response("https://example.test:444/")));
        assert!(!first.same_origin(&response("http://example.test/")));
        assert!(!first.same_origin(&response("https://other.test/")));
        assert_eq!(
            response("http://example.test/"),
            response("http://example.test:80/")
        );
    }

    #[test]
    fn blank_and_srcdoc_inherit_explicit_creator_identity() {
        let creator = response("https://example.test/parent");
        let blank = Origin::for_document(OriginSource::Inherited(&creator), false);
        let srcdoc = Origin::for_document(OriginSource::Inherited(&creator), false);
        assert_eq!(creator, blank);
        assert_eq!(blank, srcdoc);
        let opaque_creator = Origin::opaque();
        let inherited = Origin::for_document(OriginSource::Inherited(&opaque_creator), false);
        assert!(inherited.is_opaque());
        assert_eq!(opaque_creator, inherited);
        assert_ne!(inherited, Origin::opaque());
    }

    #[test]
    fn opaque_origins_are_distinct_per_navigation_and_sandbox() {
        let data = Url::parse("data:text/html,hello").unwrap();
        let first = Origin::for_document(OriginSource::Response(&data), false);
        let next = Origin::for_document(OriginSource::Response(&data), false);
        assert!(first.is_opaque());
        assert_ne!(first, next);
        assert_eq!(first, first.clone());
        let file = Url::parse("file:///tmp/test.html").unwrap();
        assert_ne!(
            Origin::for_document(OriginSource::Response(&file), false),
            Origin::for_document(OriginSource::Response(&file), false)
        );
        let parent = response("https://example.test/");
        let sandbox = Origin::for_document(OriginSource::Inherited(&parent), true);
        assert!(sandbox.is_opaque());
        assert_ne!(sandbox, parent);
        assert_ne!(
            sandbox,
            Origin::for_document(OriginSource::Inherited(&parent), true)
        );
    }
}
