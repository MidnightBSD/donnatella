//! Script-created URLs for immutable Blob and File data.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, NativeFunction, js_string};
use donnatella_net::{FetchResponse, Url};

use crate::{DomHost, JsEngine, NavigationHost, Origin, blob};

struct Entry {
    document: Weak<DomHost>,
    origin: Origin,
    body: Arc<[u8]>,
    content_type: String,
}

#[derive(Default)]
pub(crate) struct BlobUrlStore(RefCell<HashMap<String, Entry>>);

impl BlobUrlStore {
    pub(crate) fn is_available(&self, address: &str, origin: &Origin) -> bool {
        let Some(url) = url_for_blob(address) else {
            return false;
        };
        self.0
            .borrow()
            .get(&url.to_string())
            .is_some_and(|entry| entry.origin.same_origin(origin))
    }

    pub(crate) fn remove_document(&self, document: &DomHost) {
        self.0
            .borrow_mut()
            .retain(|_, entry| !std::ptr::eq(entry.document.as_ptr(), document));
    }
}

/// Resolve local blob resources on behalf of a document in the current page.
pub struct BlobUrlLoader {
    store: Rc<BlobUrlStore>,
    origin: Origin,
}

impl BlobUrlLoader {
    pub fn fetch(&self, address: &str) -> Option<FetchResponse> {
        let url = url_for_blob(address)?;
        let entries = self.store.0.borrow();
        let entry = entries.get(&url.to_string())?;
        if !entry.origin.same_origin(&self.origin) {
            return None;
        }
        Some(FetchResponse {
            final_url: Url::parse(address).ok()?,
            crossed_origin: false,
            status: 200,
            reason: "OK".into(),
            version: String::new(),
            headers: vec![("content-type".into(), entry.content_type.clone())],
            body: entry.body.to_vec(),
        })
    }
}

impl JsEngine {
    pub fn blob_url_loader(&self) -> BlobUrlLoader {
        BlobUrlLoader {
            store: Rc::clone(&self.agent.blob_urls),
            origin: self.origin.clone(),
        }
    }
}

fn url_for_blob(address: &str) -> Option<Url> {
    let mut url = Url::parse(address).ok()?;
    if url.scheme() != "blob" {
        return None;
    }
    url.fragment = None;
    Some(url)
}

fn active_document(
    ctx: &Context,
) -> Option<(Rc<DomHost>, Rc<crate::document_realm::RealmAgent>, Origin)> {
    let host = ctx
        .realm()
        .host_defined()
        .get::<NavigationHost>()?
        .0
        .upgrade()?;
    let (agent, origin) = host.realm_agent.borrow().as_ref()?.clone();
    if !host.has_browsing_context.get() {
        return None;
    }
    Some((host, agent.upgrade()?, origin))
}

fn create(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let value = args.first().cloned().unwrap_or_default();
    let (body, content_type) = blob::with_blob(&value, blob::Blob::resource)?;
    let (document, agent, origin) = active_document(ctx).ok_or_else(|| {
        JsNativeError::typ().with_message("The document has no active browsing context")
    })?;
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| JsNativeError::error().with_message("Could not allocate a blob URL"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    let url = format!(
        "blob:{}/{}-{}-{}-{}-{}",
        origin.serialize(),
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    agent.blob_urls.0.borrow_mut().insert(
        url.clone(),
        Entry {
            document: Rc::downgrade(&document),
            origin,
            body,
            content_type,
        },
    );
    Ok(js_string!(url).into())
}

fn revoke(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let address = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("revokeObjectURL requires a URL"))?
        .to_string(ctx)?
        .to_std_string_lossy();
    if let Some(url) = url_for_blob(&address) {
        if let Some((_, agent, origin)) = active_document(ctx) {
            let key = url.to_string();
            let mut entries = agent.blob_urls.0.borrow_mut();
            if entries
                .get(&key)
                .is_some_and(|entry| entry.origin.same_origin(&origin))
            {
                entries.remove(&key);
            }
        }
    }
    Ok(JsValue::undefined())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let constructor = ctx
        .global_object()
        .get(js_string!("URL"), ctx)?
        .as_object()
        .expect("URL constructor");
    for (name, function) in [
        ("createObjectURL", NativeFunction::from_fn_ptr(create)),
        ("revokeObjectURL", NativeFunction::from_fn_ptr(revoke)),
    ] {
        let method = FunctionObjectBuilder::new(ctx.realm(), function)
            .name(js_string!(name))
            .length(1)
            .build();
        constructor.define_property_or_throw(
            js_string!(name),
            boa_engine::property::PropertyDescriptor::builder()
                .value(method)
                .writable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(address: &str) -> donnatella_dom::Document {
        let mut doc = donnatella_html::parse("<!doctype html>");
        doc.set_url(Some(address.into()));
        doc
    }

    fn create_file_url(engine: &mut JsEngine) -> String {
        engine
            .eval("URL.createObjectURL(new File(['payload'], 'sample.txt', {type:'text/plain'}))")
            .unwrap()
            .as_string()
            .unwrap()
            .to_std_string_lossy()
    }

    #[test]
    fn blob_urls_are_origin_scoped_and_revocable() {
        let mut engine = JsEngine::new(document("https://example.test/")).unwrap();
        let address = create_file_url(&mut engine);
        assert!(address.starts_with("blob:https://example.test/"));
        let response = engine
            .blob_url_loader()
            .fetch(&format!("{address}#part"))
            .unwrap();
        assert_eq!(response.body, b"payload");
        assert_eq!(response.header("content-type"), Some("text/plain"));
        assert_eq!(response.final_url.fragment.as_deref(), Some("part"));

        let mut other = engine
            .create_document_realm(document("https://other.test/"), None, false, None)
            .unwrap();
        engine.with_document(&mut other, |other| {
            assert!(other.blob_url_loader().fetch(&address).is_none());
            other
                .eval(&format!("URL.revokeObjectURL('{address}')"))
                .unwrap();
        });
        let mut child = engine
            .create_document_realm(document(&address), None, false, None)
            .unwrap();
        engine.with_document(&mut child, |child| {
            assert!(child.blob_url_loader().fetch(&address).is_some());
            assert_eq!(
                child
                    .eval("origin")
                    .unwrap()
                    .as_string()
                    .unwrap()
                    .to_std_string_lossy(),
                "https://example.test"
            );
            child
                .eval(&format!("URL.revokeObjectURL('{address}#part')"))
                .unwrap();
        });
        assert!(engine.blob_url_loader().fetch(&address).is_none());
    }

    #[test]
    fn blob_urls_are_removed_when_the_creating_realm_retires() {
        let mut engine = JsEngine::new(document("https://example.test/")).unwrap();
        let mut frame = engine
            .create_document_realm(document("https://example.test/frame"), None, false, None)
            .unwrap();
        let address = engine.with_document(&mut frame, create_file_url);
        let loader = engine.blob_url_loader();
        assert!(loader.fetch(&address).is_some());
        drop(frame);
        assert!(loader.fetch(&address).is_none());
    }
}
