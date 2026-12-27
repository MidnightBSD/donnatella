//! ES module loading for `<script type="module">` and dynamic `import()`.
//!
//! Boa parses modules but leaves fetching to the host: this loader resolves
//! specifiers against the referrer module's URL (stored as the module's
//! source path), fetches through the page's resource loader, and caches by
//! absolute URL so repeated imports of the same module share one instance.
//! `import.meta.url` is filled in through the `init_import_meta` hook.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer};
use boa_engine::{js_string, Context, JsNativeError, JsObject, JsResult, Module, Source};

use crate::host::Loader;

pub struct NetModuleLoader {
    loader: Option<Loader>,
    /// Absolute module URL -> parsed module (also satisfies the host hook
    /// requirement that repeated loads of the same specifier return the
    /// same module record).
    cache: RefCell<HashMap<String, Module>>,
}

impl NetModuleLoader {
    pub fn new(loader: Option<Loader>) -> Rc<Self> {
        Rc::new(Self {
            loader,
            cache: RefCell::new(HashMap::new()),
        })
    }

    /// Register an already-parsed top-level module so self-imports and
    /// diamond imports share it instead of re-fetching.
    pub fn insert_cached(&self, url: &str, module: Module) {
        self.cache.borrow_mut().insert(url.to_string(), module);
    }
}

/// Resolve `specifier` against the referrer URL. Bare specifiers (no
/// import map support yet) and unresolvable URLs are errors.
fn resolve_specifier(referrer: Option<&Path>, specifier: &str) -> JsResult<String> {
    let base = referrer
        .map(|p| p.to_string_lossy().into_owned())
        .and_then(|u| donnatella_net::Url::parse(&u).ok());
    match donnatella_net::Url::parse_with_base(specifier, base.as_ref()) {
        Ok(url) if matches!(url.scheme(), "http" | "https" | "file" | "data") => Ok(url.to_string()),
        Ok(url) => Err(JsNativeError::typ()
            .with_message(format!("unsupported module scheme: {}", url.scheme()))
            .into()),
        Err(_) => Err(JsNativeError::typ()
            .with_message(format!("cannot resolve module specifier {specifier:?}"))
            .into()),
    }
}

impl ModuleLoader for NetModuleLoader {
    async fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> JsResult<Module> {
        let specifier = request.specifier().to_std_string_escaped();
        let url = resolve_specifier(referrer.path(), &specifier)?;
        if let Some(module) = self.cache.borrow().get(&url) {
            return Ok(module.clone());
        }
        let Some(code) = self.loader.as_ref().and_then(|l| l(&url)) else {
            return Err(JsNativeError::typ()
                .with_message(format!("failed to fetch module {url}"))
                .into());
        };
        let code = String::from_utf8_lossy(&code).into_owned();
        let mut ctx = context.borrow_mut();
        let module = Module::parse(
            Source::from_bytes(&code).with_path(Path::new(&url)),
            None,
            &mut ctx,
        )?;
        self.cache.borrow_mut().insert(url, module.clone());
        Ok(module)
    }

    fn init_import_meta(self: Rc<Self>, import_meta: &JsObject, module: &Module, context: &mut Context) {
        if let Some(path) = module.path() {
            let url = path.to_string_lossy().into_owned();
            let _ = import_meta.set(js_string!("url"), js_string!(url.as_str()), true, context);
        }
    }
}
