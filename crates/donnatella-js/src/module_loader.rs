//! ES module loading for `<script type="module">` and dynamic `import()`.
//!
//! Boa parses modules but leaves fetching to the host: this loader resolves
//! specifiers against the referrer module's URL (stored as the module's
//! source path), fetches through the page's resource loader, and caches by
//! absolute URL in each realm so repeated imports share one instance there.
//! Import maps participate in both loading and `import.meta.resolve`.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer};
use boa_engine::realm::Realm;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsObject, JsResult, JsValue, Module, NativeFunction, Source};

use crate::{host::ScriptResourceLoader, import_map::ImportMaps};

pub(crate) struct NetModuleLoader;

#[derive(Trace, Finalize, JsData)]
struct ModuleEnvironment {
    #[unsafe_ignore_trace]
    loader: Option<ScriptResourceLoader>,
    cache: GcRefCell<HashMap<String, Module>>,
    #[unsafe_ignore_trace]
    cache_bytes: RefCell<HashMap<String, Vec<u8>>>,
    #[unsafe_ignore_trace]
    import_maps: RefCell<ImportMaps>,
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
        cache_bytes: RefCell::new(HashMap::new()),
        import_maps: RefCell::default(),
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

pub(crate) fn register_import_map(realm: &Realm, text: &str, base: &str) -> JsResult<()> {
    let data = realm.host_defined();
    let environment = data.get::<ModuleEnvironment>().ok_or_else(|| {
        JsNativeError::typ().with_message("missing module environment for import map")
    })?;
    let base = url::Url::parse(base).ok();
    let result = environment.import_maps.borrow_mut().register(text, base.as_ref());
    result
}

fn resolve_specifier(realm: &Realm, referrer: Option<&Path>, specifier: &str) -> JsResult<url::Url> {
    let data = realm.host_defined();
    let environment = data.get::<ModuleEnvironment>().ok_or_else(|| {
        JsNativeError::typ().with_message("missing module environment for referrer")
    })?;
    let base = referrer.and_then(|path| url::Url::parse(&path.to_string_lossy()).ok());
    let result = environment.import_maps.borrow_mut().resolve(specifier, base.as_ref());
    result
}

/// Fetch or reuse a module in this realm. Cache by the requested URL, while
/// imports and import.meta.url use the final response URL.
pub(crate) fn load_url(url: &str, realm: &Realm, ctx: &mut Context) -> JsResult<Option<Module>> {
    load_url_with(url, realm, ctx, |loader| loader.and_then(|load| load(url)))
}

pub(crate) fn load_url_with(
    url: &str, realm: &Realm, ctx: &mut Context,
    fetch: impl FnOnce(Option<ScriptResourceLoader>) -> Option<crate::ScriptResource>,
) -> JsResult<Option<Module>> {
    load_url_with_integrity(url, realm, ctx, fetch, "")
}

pub(crate) fn load_url_with_integrity(
    url: &str, realm: &Realm, ctx: &mut Context,
    fetch: impl FnOnce(Option<ScriptResourceLoader>) -> Option<crate::ScriptResource>,
    integrity: &str,
) -> JsResult<Option<Module>> {
    let loader = {
        let data = realm.host_defined();
        let environment = data.get::<ModuleEnvironment>().ok_or_else(|| {
            JsNativeError::typ().with_message("missing module environment for referrer")
        })?;
        if let Some(module) = environment.cache.borrow().get(url) {
            let bytes = environment.cache_bytes.borrow();
            return Ok(if integrity.is_empty() || bytes.get(url).is_some_and(|bytes| donnatella_net::integrity::integrity_allows(integrity, bytes, false)) {
                Some(module.clone())
            } else { None });
        }
        note_fetched(url, &environment.mute_errors);
        environment.loader.clone()
    };
    let Some(resource) = fetch(loader) else {
        return Ok(None);
    };
    if !donnatella_net::integrity::integrity_allows(integrity, &resource.body, false) {
        return Ok(None);
    }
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
    if let Some(environment) = realm.host_defined().get::<ModuleEnvironment>() {
        environment.cache_bytes.borrow_mut().insert(url.to_owned(), resource.body);
    }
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
        let realm = match &referrer {
            Referrer::Module(module) => module.realm(),
            Referrer::Realm(realm) => realm,
            Referrer::Script(script) => script.realm(),
        };
        let url = resolve_specifier(realm, referrer.path(), &specifier)?;
        if !matches!(url.scheme(), "http" | "https" | "file" | "data") {
            return Err(JsNativeError::typ().with_message(format!("unsupported module scheme: {}", url.scheme())).into());
        }
        load_url(url.as_str(), realm, &mut context.borrow_mut())?.ok_or_else(|| {
            JsNativeError::typ().with_message(format!("failed to fetch module {url}")).into()
        })
    }

    fn init_import_meta(self: Rc<Self>, import_meta: &JsObject, module: &Module, context: &mut Context) {
        if let Some(path) = module.path() {
            let url = path.to_string_lossy().into_owned();
            let _ = import_meta.set(js_string!("url"), js_string!(url.as_str()), true, context);
        }
        let resolve = FunctionObjectBuilder::new(module.realm(), NativeFunction::from_copy_closure_with_captures(
            |_, args, module, ctx| {
                let value = args.first().cloned().unwrap_or_else(JsValue::undefined);
                let specifier = value.to_string(ctx)?.to_std_string_lossy();
                let url = resolve_specifier(module.realm(), module.path(), &specifier)?;
                Ok(js_string!(url.as_str()).into())
            },
            module.clone(),
        ))
        .name(js_string!("resolve"))
        .length(1)
        .build();
        let _ = import_meta.set(js_string!("resolve"), resolve, true, context);
    }
}
