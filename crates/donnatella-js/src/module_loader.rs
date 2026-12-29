//! ES module loading for `<script type="module">` and dynamic `import()`.
//!
//! Boa parses modules but leaves fetching to the host: this loader resolves
//! specifiers against the referrer module's URL (stored as the module's
//! source path), fetches through the page's resource loader, and caches by
//! absolute URL in each realm so repeated imports share one instance there.
//! `import.meta.url` is filled in through the `init_import_meta` hook.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer};
use boa_engine::realm::Realm;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsObject, JsResult, Module, Source};

use crate::host::ScriptResourceLoader;

pub(crate) struct NetModuleLoader;

#[derive(Trace, Finalize, JsData)]
struct ModuleEnvironment {
    #[unsafe_ignore_trace]
    loader: Option<ScriptResourceLoader>,
    cache: GcRefCell<HashMap<String, Module>>,
    #[unsafe_ignore_trace]
    mute_errors: Rc<Cell<bool>>,
}

/// Note that a script came from `url`; see `DomHost::mute_errors`.
pub(crate) fn note_fetched(url: &str, mute_errors: &Cell<bool>) {
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    if !scheme.eq_ignore_ascii_case("data") {
        mute_errors.set(true);
    }
}

pub(crate) fn install(loader: Option<ScriptResourceLoader>, mute_errors: Rc<Cell<bool>>, realm: &Realm) {
    realm.host_defined_mut().insert(ModuleEnvironment {
        loader,
        cache: GcRefCell::new(HashMap::new()),
        mute_errors,
    });
}

/// Register an already-parsed top-level module so self-imports and
/// diamond imports share it instead of re-fetching.
pub(crate) fn insert_cached(url: &str, module: &Module) {
    if let Some(environment) = module.realm().host_defined().get::<ModuleEnvironment>() {
        environment.cache.borrow_mut().insert(url.to_owned(), module.clone());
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

/// Fetch or reuse a module in this realm. Cache by the requested URL, while
/// imports and import.meta.url use the final response URL.
pub(crate) fn load_url(url: &str, realm: &Realm, ctx: &mut Context) -> JsResult<Option<Module>> {
    let loader = {
        let data = realm.host_defined();
        let environment = data.get::<ModuleEnvironment>().ok_or_else(|| {
            JsNativeError::typ().with_message("missing module environment for referrer")
        })?;
        if let Some(module) = environment.cache.borrow().get(url) {
            return Ok(Some(module.clone()));
        }
        note_fetched(url, &environment.mute_errors);
        environment.loader.clone()
    };
    let Some(resource) = loader.and_then(|load| load(url)) else {
        return Ok(None);
    };
    let javascript = match resource.content_type.as_deref() {
        Some(content_type) => {
            let essence = content_type.split(';').next().unwrap_or_default().trim_ascii();
            crate::script::is_javascript_mime_essence(essence)
        }
        // Raw embedder loaders and local file responses have no MIME metadata.
        None => resource.final_url.as_deref().is_none_or(|url| url.starts_with("file:")),
    };
    if !javascript {
        return Ok(None);
    }
    let code = encoding_rs::UTF_8.decode_with_bom_removal(&resource.body).0;
    let base = resource.final_url.as_deref().unwrap_or(url);
    let module = Module::parse(
        Source::from_bytes(code.as_bytes()).with_path(Path::new(base)),
        Some(realm.clone()),
        ctx,
    )?;
    insert_cached(url, &module);
    Ok(Some(module))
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
        let realm = match &referrer {
            Referrer::Module(module) => module.realm(),
            Referrer::Realm(realm) => realm,
            Referrer::Script(script) => script.realm(),
        };
        load_url(&url, realm, &mut context.borrow_mut())?.ok_or_else(|| {
            JsNativeError::typ().with_message(format!("failed to fetch module {url}")).into()
        })
    }

    fn init_import_meta(self: Rc<Self>, import_meta: &JsObject, module: &Module, context: &mut Context) {
        if let Some(path) = module.path() {
            let url = path.to_string_lossy().into_owned();
            let _ = import_meta.set(js_string!("url"), js_string!(url.as_str()), true, context);
        }
    }
}
