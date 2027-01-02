//! Preparation and execution of parser-inserted and DOM-inserted scripts.

use std::path::Path;
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::job::PromiseJob;
use boa_engine::{Context, JsError, JsResult, Module, Source};
use donnatella_dom::{DOCUMENT_NODE, Document, Namespace, NodeId, QuirksMode};
use donnatella_html::{ParseProgress, ScriptedParser};
use donnatella_net::{CorsMode, Url};
use encoding_rs::{Encoding, UTF_8};

use crate::events::{self, EventDetail, UiEvent};
use crate::host::{DomHost, ScriptResource};
use crate::module_loader;
use crate::report_error;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReadyState {
    Loading,
    Interactive,
    #[default]
    Complete,
}

impl ReadyState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Interactive => "interactive",
            Self::Complete => "complete",
        }
    }
}

pub(crate) fn set_ready_state(
    host: &Rc<DomHost>,
    state: ReadyState,
    ctx: &mut Context,
) -> JsResult<()> {
    if host.ready_state.replace(state) != state {
        notify(host, DOCUMENT_NODE, "readystatechange", ctx)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Classic,
    Module,
    ImportMap,
}

#[derive(Clone, Copy)]
enum Timing {
    Immediate,
    Deferred,
    Async,
}

pub(crate) struct PreparedScript {
    node: NodeId,
    kind: Kind,
    timing: Timing,
    source: ScriptSource,
    policy: donnatella_dom::Policy,
    integrity: String,
}

enum ScriptSource {
    Inline { text: String, url: String },
    External { url: Option<String>, encoding: &'static Encoding, cors: Option<CorsMode> },
}

pub(crate) struct LiveParser {
    parser: ScriptedParser,
    pending: Option<PreparedScript>,
    deferred: Vec<PreparedScript>,
    paused: bool,
    script_created: bool,
    closed: bool,
}

impl LiveParser {
    fn new(parser: ScriptedParser, script_created: bool) -> Self {
        Self {
            parser,
            pending: None,
            deferred: Vec::new(),
            paused: false,
            script_created,
            closed: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseDrive {
    Response,
    Write,
    Close,
    PendingScript,
}

pub(crate) fn is_script(doc: &Document, node: NodeId) -> bool {
    doc.element_name(node) == Some("script")
        && matches!(
            doc.element_namespace(node),
            Some(Namespace::Html | Namespace::Svg)
        )
}

fn script_kind(doc: &Document, node: NodeId) -> Option<Kind> {
    if doc.get_attribute(node, "type").is_some_and(|value| value.eq_ignore_ascii_case("importmap")) {
        return doc.is_html_element(node, "script").then_some(Kind::ImportMap);
    }
    let language;
    let explicit_type = doc.get_attribute(node, "type");
    let kind = match explicit_type {
        Some("") => return Some(Kind::Classic),
        Some(value) => value,
        None => {
            let Some(value) = doc
                .get_attribute(node, "language")
                .filter(|value| !value.is_empty())
            else {
                return Some(Kind::Classic);
            };
            language = format!("text/{value}");
            &language
        }
    };
    if kind.eq_ignore_ascii_case("module") {
        return Some(Kind::Module);
    }
    let classic_type = explicit_type.map_or(kind, |value| {
        value.trim_matches(|c| matches!(c, '\t' | '\n' | '\u{000C}' | '\r' | ' '))
    });
    is_javascript_mime_essence(classic_type).then_some(Kind::Classic)
}

pub(crate) fn is_javascript_mime_essence(essence: &str) -> bool {
    const JAVASCRIPT_TYPES: &[&str] = &[
        "application/ecmascript",
        "application/javascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript",
        "text/javascript1.0",
        "text/javascript1.1",
        "text/javascript1.2",
        "text/javascript1.3",
        "text/javascript1.4",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
    ];
    JAVASCRIPT_TYPES
        .iter()
        .any(|known| essence.eq_ignore_ascii_case(known))
}

fn resolve_script_url(doc: &Document, node: NodeId, source: &str) -> Option<String> {
    if source.trim_ascii().is_empty() {
        return None;
    }
    let fallback = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = donnatella_render::resolve_document_base(doc, fallback.as_ref());
    let url = if doc.is_html_element(node, "script") {
        Url::parse_with_base_and_encoding(source, base.as_ref(), doc.character_encoding)
    } else {
        Url::parse_with_base(source, base.as_ref())
    };
    url.ok()
        .map(|url| url.to_string())
        // Embedders using an in-memory document can provide a relative-name loader.
        .or_else(|| base.is_none().then(|| source.to_owned()))
}

fn prepare(host: &Rc<DomHost>, node: NodeId, parser_inserted: bool) -> Option<PreparedScript> {
    let (kind, timing, source, policy, integrity) = {
        let mut doc = host.doc.borrow_mut();
        if !doc.scripting_enabled
            || !doc.is_live_node(node)
            || !doc.is_connected(node)
            || !is_script(&doc, node)
            || doc.script_already_started(node)
        {
            return None;
        }
        if parser_inserted && !doc.has_attribute(node, "async") {
            // Preparation clears parser ownership. If it exits before starting
            // the script, later DOM edits prepare it with dynamic defaults.
            doc.set_script_force_async(node);
        }
        let kind = script_kind(&doc, node)?;
        let src = doc.get_attribute(node, "src");
        let external = src.is_some();
        let text = if external {
            String::new()
        } else {
            doc.child_text_content(node)
        };
        if !external && text.is_empty() {
            return None;
        }
        let integrity = doc.get_attribute(node, "integrity").unwrap_or("").to_owned();
        let nonce = doc.nonce(node);
        let policy = doc.policy.for_script(nonce, parser_inserted);
        // Child text can also arrive through appendChild, CharacterData
        // edits or adoption, bypassing the script element's IDL setters.
        if !external && !parser_inserted && policy.requires_trusted_types()
            && host.trusted_script_text.borrow_mut().remove(&node).as_ref() != Some(&text)
        {
            policy.report_violation("require-trusted-types-for", "trusted-types-sink");
            doc.mark_script_started(node);
            return None;
        }
        if !external && !policy.inline("script-src-elem", &text, nonce) {
            doc.mark_script_started(node);
            return None;
        }
        let source = if let Some(src) = src {
            let encoding = doc.get_attribute(node, "charset")
                .and_then(|charset| Encoding::for_label(charset.as_bytes()))
                .or_else(|| Encoding::for_label(doc.character_encoding.as_bytes()))
                .unwrap_or(UTF_8);
            ScriptSource::External {
                url: resolve_script_url(&doc, node, src)
                    .filter(|url| policy.allows("script-src-elem", url)),
                encoding,
                cors: classic_cors_mode(&doc, node),
            }
        } else {
            let fallback = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
            let url = donnatella_render::resolve_document_base(&doc, fallback.as_ref())
                .map(|url| url.to_string());
            ScriptSource::Inline {
                text,
                url: url.unwrap_or_default(),
            }
        };
        let timing = if !parser_inserted {
            if external || kind == Kind::Module {
                Timing::Async
            } else {
                Timing::Immediate
            }
        } else if (external || kind == Kind::Module) && doc.has_attribute(node, "async") {
            Timing::Async
        } else if kind == Kind::Module || external && doc.has_attribute(node, "defer") {
            Timing::Deferred
        } else {
            Timing::Immediate
        };
        let html = doc.element_namespace(node) == Some(&Namespace::Html);
        let skip_classic = html
            && kind == Kind::Classic
            && (doc.has_attribute(node, "nomodule") || !legacy_event_script(&doc, node));
        if parser_inserted {
            doc.clear_script_force_async(node);
        }
        doc.mark_script_started(node);
        if skip_classic {
            return None;
        }
        (kind, timing, source, policy, integrity)
    };
    Some(PreparedScript {
        node,
        kind,
        timing,
        source,
        policy,
        integrity,
    })
}

fn classic_cors_mode(doc: &Document, node: NodeId) -> Option<CorsMode> {
    doc.get_attribute(node, "crossorigin").map(|value| {
        if value.eq_ignore_ascii_case("use-credentials") {
            CorsMode::UseCredentials
        } else {
            CorsMode::Anonymous
        }
    })
}

/// External classic scripts eligible for an ordinary no-CORS prefetch, in
/// document order. CORS requests use their own transport.
pub fn document_script_urls(doc: &Document) -> Vec<String> {
    if !doc.scripting_enabled {
        return Vec::new();
    }
    doc.get_elements_by_tag_name("script").into_iter()
        .filter(|&node| is_script(doc, node) && !doc.script_already_started(node))
        .filter(|&node| match script_kind(doc, node) {
            Some(Kind::Classic) => classic_cors_mode(doc, node).is_none()
                && (doc.element_namespace(node) != Some(&Namespace::Html)
                    || !doc.has_attribute(node, "nomodule") && legacy_event_script(doc, node)),
            Some(Kind::Module | Kind::ImportMap) | None => false,
        })
        .filter_map(|node| {
            let url = resolve_script_url(doc, node, doc.get_attribute(node, "src")?)?;
            doc.policy.for_script(doc.nonce(node), true)
                .allows("script-src-elem", &url).then_some(url)
        })
        .collect()
}

/// External module entry points eligible for this document's CORS prefetch.
pub fn document_module_urls(doc: &Document) -> Vec<String> {
    if !doc.scripting_enabled {
        return Vec::new();
    }
    doc.get_elements_by_tag_name("script").into_iter()
        .filter(|&node| is_script(doc, node) && !doc.script_already_started(node))
        .filter(|&node| script_kind(doc, node) == Some(Kind::Module))
        .filter_map(|node| {
            let url = resolve_script_url(doc, node, doc.get_attribute(node, "src")?)?;
            doc.policy.for_script(doc.nonce(node), true)
                .allows("script-src-elem", &url).then_some(url)
        })
        .collect()
}

// The HTML for/event pair supports only the legacy window load handler.
fn legacy_event_script(doc: &Document, node: NodeId) -> bool {
    let (Some(target), Some(event)) = (
        doc.get_attribute(node, "for"),
        doc.get_attribute(node, "event"),
    ) else {
        return true;
    };
    target.trim_ascii().eq_ignore_ascii_case("window")
        && ["onload", "onload()"]
            .iter()
            .any(|name| event.trim_ascii().eq_ignore_ascii_case(name))
}

pub(crate) fn eval_module(
    host: &Rc<DomHost>,
    code: &str,
    url: &str,
    ctx: &mut Context,
) -> JsResult<()> {
    let module = Module::parse(Source::from_bytes(code).with_path(Path::new(url)), None, ctx);
    if let Ok(module) = &module {
        module_loader::insert_cached(url, module);
    }
    evaluate_module(host, module, ctx)
}

fn evaluate_module(host: &Rc<DomHost>, module: JsResult<Module>, ctx: &mut Context) -> JsResult<()> {
    let result = module.and_then(|module| {
        let promise = module.load_link_evaluate(ctx);
        ctx.run_jobs()?;
        match promise.state() {
            PromiseState::Rejected(error) => Err(JsError::from_opaque(error)),
            _ => Ok(()),
        }
    });
    if let Err(error) = &result {
        report_error(host, ctx, error);
    }
    result
}

fn notify(host: &Rc<DomHost>, node: NodeId, kind: &'static str, ctx: &mut Context) -> JsResult<()> {
    events::dispatch(
        ctx,
        host,
        node,
        UiEvent {
            kind,
            bubbles: false,
            cancelable: false,
        },
        EventDetail::None,
    )?;
    Ok(())
}

fn http_url(url: &str) -> Option<Url> {
    Url::parse(url).ok().filter(|url| matches!(url.scheme(), "http" | "https"))
}

fn document_origin(host: &DomHost) -> Option<crate::Origin> {
    let realm = crate::bindings::document_realm(host)?;
    let data = realm.host_defined();
    data.get::<crate::Origin>().cloned()
}

fn document_matches_script_origin(host: &DomHost, url: &str) -> bool {
    let script_origin = crate::Origin::for_url(Some(url), false);
    document_origin(host).is_some_and(|origin| origin.same_origin(&script_origin))
}

fn load_raw_script(host: &DomHost, url: &str, policy: &donnatella_dom::Policy) -> Option<ScriptResource> {
    let loader = host.script_loader.borrow().clone()?;
    let resource = loader(url, policy)?;
    if let Some(target) = resource.final_url.as_deref() {
        if !policy.allows("script-src-elem", target) { return None; }
    }
    Some(resource)
}

fn load_cors_script(host: &DomHost, url: &Url, mode: CorsMode, policy: &donnatella_dom::Policy) -> Option<ScriptResource> {
    let mut client = host.script_cors_client.borrow().clone()?;
    client.policy = client.policy.with_csp(policy).destination("script-src-elem");
    let origin = document_origin(host)?;
    // Use the actual realm origin, even for inherited about:blank and srcdoc.
    // An opaque HTTPS document still supplies its scheme for mixed content.
    let initiator = http_url(&origin.serialize()).or_else(|| {
        host.doc.borrow().url.as_deref().and_then(http_url)
    });
    let response = donnatella_net::fetch_cors_with(
        &client, url, initiator.as_ref(), mode, origin.is_opaque(),
    ).ok()?;
    (200..300).contains(&response.status).then(|| response.into())
}

pub(crate) fn load_module_resource(host: &DomHost, url: &str) -> Option<ScriptResource> {
    // Dependencies and dynamic imports are not parser-inserted elements.
    let policy = host.doc.borrow().policy.for_script(None, false);
    load_module_with_policy(host, url, &policy)
}

fn load_module_with_policy(host: &DomHost, url: &str, policy: &donnatella_dom::Policy) -> Option<ScriptResource> {
    if !policy.allows("script-src-elem", url) { return None; }
    if let Some(http) = http_url(url).filter(|_| host.script_cors_client.borrow().is_some()) {
        if let Some(prefetched) = host.module_prefetch.borrow().as_ref().and_then(|load| load(url)) {
            return prefetched;
        }
        return load_cors_script(host, &http, CorsMode::Anonymous, policy);
    }
    load_raw_script(host, url, policy)
}

/// An opaque HTTP response must not reveal its response URL through a relative
/// import. Crossing an origin on a redirect can taint a request that returns
/// to the initiating origin before serving the script.
fn classic_response_base<'a>(
    host: &DomHost, request: &'a str, resource: &'a ScriptResource, cors_readable: bool,
) -> &'a str {
    let response = resource.final_url.as_deref().unwrap_or(request);
    if cors_readable {
        return response;
    }
    if http_url(request).is_none() {
        return request;
    }
    if !resource.crossed_origin
        && document_matches_script_origin(host, request)
        && document_matches_script_origin(host, response)
    {
        response
    } else {
        "about:blank"
    }
}

fn execute(host: &Rc<DomHost>, script: PreparedScript, ctx: &mut Context) -> JsResult<()> {
    let node = script.node;
    if !host.doc.borrow().is_live_node(node) {
        return Ok(());
    }
    if script.kind == Kind::ImportMap {
        return match script.source {
            ScriptSource::External { .. } => notify(host, node, "error", ctx),
            ScriptSource::Inline { text, url } => {
                crate::bindings::in_document_realm(host, ctx, |ctx| {
                    if let Err(error) = module_loader::register_import_map(ctx.realm(), &text, &url) {
                        report_error(host, ctx, &error);
                    }
                });
                Ok(())
            }
        };
    }
    let external = matches!(script.source, ScriptSource::External { .. });
    let (code, url) = match script.source {
        ScriptSource::Inline { text, url } => (Some(text), url),
        ScriptSource::External { url: None, .. } => return notify(host, node, "error", ctx),
        ScriptSource::External { url: Some(url), .. } if script.kind == Kind::Module => (None, url),
        ScriptSource::External { url: Some(url), encoding, cors } => {
            let cors_request = cors.zip(http_url(&url));
            let cors_readable = cors_request.is_some() && host.script_cors_client.borrow().is_some();
            let resource = match cors_request {
                Some((mode, request)) if cors_readable => load_cors_script(host, &request, mode, &script.policy),
                Some(_) if document_matches_script_origin(host, &url) => {
                    // A trusted embedder may supply same-origin bytes without
                    // HTTP response metadata. Its loader cannot validate CORS.
                    load_raw_script(host, &url, &script.policy).filter(|response| {
                        !response.crossed_origin
                            && response.final_url.as_deref().is_none_or(|target| {
                                document_matches_script_origin(host, target)
                            })
                    })
                }
                Some(_) => None,
                None => load_raw_script(host, &url, &script.policy),
            };
            let Some(resource) = resource else {
                return notify(host, node, "error", ctx);
            };
            let opaque = classic_response_base(host, &url, &resource, cors_readable) == "about:blank";
            if !donnatella_net::integrity::nosniff_allows(resource.content_type.as_deref(), resource.nosniff, true)
                || !donnatella_net::integrity::integrity_allows(&script.integrity, &resource.body, opaque)
            {
                return notify(host, node, "error", ctx);
            }
            crate::module_loader::note_fetched(&url, &host.mute_errors);
            let encoding = resource.content_type.as_deref()
                .and_then(|content_type| donnatella_html::content_type_charset_parameter(content_type.as_bytes()))
                .and_then(|charset| Encoding::for_label(&charset))
                .unwrap_or(encoding);
            let base = classic_response_base(host, &url, &resource, cors_readable).to_owned();
            if base == "about:blank" && http_url(&url).is_some() {
                if let Some(agent) = host.realm_agent.borrow().as_ref().and_then(|(agent, _)| agent.upgrade()) {
                    agent.loaded_opaque_classic.set(true);
                }
            }
            (Some(encoding.decode(&resource.body).0.into_owned()), base)
        }
    };
    let expose_current = {
        let doc = host.doc.borrow();
        script.kind == Kind::Classic && doc.shadow_host(doc.tree_root(node)).is_none()
    };
    let current = expose_current.then(|| host.node_identity(node));
    let previous = host.current_script.replace(current);
    let ignored = host.ignore_destructive_writes.get();
    if external || script.kind == Kind::Module {
        host.ignore_destructive_writes.set(ignored + 1);
    }
    let success = crate::bindings::in_document_realm(host, ctx, |ctx| match code.as_deref() {
        Some(code) if script.kind == Kind::Classic => {
            if let Err(error) = ctx.eval(Source::from_bytes(code).with_path(Path::new(&url))) {
                report_error(host, ctx, &error);
            }
            true
        }
        Some(code) => {
            let module = Module::parse(Source::from_bytes(code).with_path(Path::new(&url)), None, ctx);
            evaluate_module(host, module, ctx).is_ok()
        }
        None => {
            let module = module_loader::load_url_with_integrity(&url, &ctx.realm().clone(), ctx, |_| {
                load_module_with_policy(host, &url, &script.policy)
            }, &script.integrity);
            match module.transpose() {
                None => false,
                Some(module) => evaluate_module(host, module, ctx).is_ok(),
            }
        }
    });
    host.ignore_destructive_writes.set(ignored);
    host.current_script.replace(previous);
    if external || script.kind == Kind::Module {
        notify(host, node, if success { "load" } else { "error" }, ctx)?;
    }
    Ok(())
}

pub(crate) fn run_document_scripts(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    if host.ready_state.get() != ReadyState::Loading {
        return Ok(());
    }
    if !host.doc.borrow().scripting_enabled {
        return set_ready_state(host, ReadyState::Interactive, ctx);
    }
    let mut deferred = Vec::new();
    loop {
        let node = host.parser_scripts.borrow_mut().pop_front();
        let Some(node) = node else { break };
        let Some(script) = prepare(host, node, true) else {
            continue;
        };
        match script.timing {
            Timing::Immediate => {
                host.load_preceding_stylesheets(Some(node));
                let previous = host.legacy_parser_script.replace(true);
                let executed = execute(host, script, ctx).and_then(|()| ctx.run_jobs());
                host.legacy_parser_script.set(previous);
                executed?;
            }
            Timing::Deferred => deferred.push(script),
            Timing::Async => host.async_parser_scripts.borrow_mut().push(script),
        }
    }
    finish_parser_scripts(host, deferred, ctx)
}

fn install_parser(host: &DomHost, parser: LiveParser) -> u64 {
    let epoch = host.parser_epoch.get().wrapping_add(1);
    host.parser_epoch.set(epoch);
    host.script_parser.replace(Some(parser));
    epoch
}

pub(crate) fn run_html_parser(
    host: &Rc<DomHost>,
    parser: ScriptedParser,
    ctx: &mut Context,
) -> JsResult<()> {
    let epoch = install_parser(host, LiveParser::new(parser, false));
    let result = drive_parser(host, epoch, ParseDrive::Response, ctx);
    if host.parser_epoch.get() != epoch {
        return result.map(|_| ());
    }
    let live = host.script_parser.take();
    if let (true, Some(live)) = (result?, live) {
        finish_parser_scripts(host, live.deferred, ctx)?;
    }
    Ok(())
}

pub(crate) fn open_input_stream(
    host: &Rc<DomHost>,
    entry_host: Option<&Rc<DomHost>>,
    ctx: &mut Context,
) -> JsResult<()> {
    if host.legacy_parser_script.get()
        || host
            .script_parser
            .borrow()
            .as_ref()
            .is_some_and(|live| live.parser.script_is_running())
    {
        return Ok(());
    }

    let global = crate::bindings::document_global(host);
    let new_url = entry_host
        .filter(|entry| !Rc::ptr_eq(entry, host))
        .and_then(|entry| {
            entry
                .doc
                .borrow()
                .url
                .as_deref()
                .and_then(|url| url.split('#').next())
                .map(str::to_owned)
        });
    host.erase_document_listeners();
    if let Some(global) = &global {
        // These two event handlers are currently stored as data properties.
        for name in ["onload", "onerror"] {
            let _ = global.define_property_or_throw(
                boa_engine::JsString::from(name),
                boa_engine::property::PropertyDescriptor::builder()
                    .value(boa_engine::JsValue::undefined())
                    .writable(true)
                    .enumerable(true)
                    .configurable(true)
                    .build(),
                ctx,
            );
        }
    }

    let scripting = {
        let mut doc = host.doc.borrow_mut();
        doc.remove_children(DOCUMENT_NODE);
        doc.quirks_mode = QuirksMode::NoQuirks;
        doc.legacy_html_compatibility = false;
        if let Some(url) = new_url.filter(|_| global.is_some()) {
            if !Url::parse(&url).is_ok_and(|url| crate::is_about_blank(&url)) {
                doc.inherited_base_url = None;
            }
            doc.set_url(Some(url));
        }
        doc.scripting_enabled && global.is_some()
    };
    host.set_focused_node(None);
    host.parser_scripts.borrow_mut().clear();
    host.async_parser_scripts.borrow_mut().clear();
    host.dynamic_script_tasks.borrow_mut().clear();
    host.mark_dirty();

    let parser = ScriptedParser::script_created(scripting, global.is_some());
    install_parser(host, LiveParser::new(parser, true));
    host.opened_input_stream.set(true);
    set_ready_state(host, ReadyState::Loading, ctx)
}

/// Feed the active insertion point or implicitly open a replacement stream.
/// A legacy front end that still runs scripts from a completed tree may ask
/// the binding to use its existing append fallback during a parser script.
pub(crate) fn write_markup(
    host: &Rc<DomHost>,
    markup: &str,
    allow_open: impl FnOnce(&mut Context) -> JsResult<()>,
    ctx: &mut Context,
) -> JsResult<bool> {
    let insert = || {
        host.script_parser.borrow_mut().as_mut().and_then(|live| {
            live.parser
                .insert(markup)
                .then(|| (host.parser_epoch.get(), live.paused))
        })
    };
    let (epoch, paused) = if let Some(position) = insert() {
        position
    } else {
        if host.legacy_parser_script.get() {
            return Ok(false);
        }
        if host.ignore_destructive_writes.get() != 0 {
            return Ok(true);
        }
        allow_open(ctx)?;
        let Some(position) = insert() else {
            return Ok(true);
        };
        position
    };
    if !paused && drive_parser(host, epoch, ParseDrive::Write, ctx)? {
        finish_script_created(host, epoch, ctx)?;
    }
    Ok(true)
}

pub(crate) fn close_input_stream(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    let epoch = host.parser_epoch.get();
    {
        let mut state = host.script_parser.borrow_mut();
        let Some(live) = state.as_mut().filter(|live| live.script_created) else {
            return Ok(());
        };
        live.closed = true;
    }
    if drive_parser(host, epoch, ParseDrive::Close, ctx)? {
        finish_script_created(host, epoch, ctx)?;
    }
    Ok(())
}

fn queue_parser_resume(host: &Rc<DomHost>, epoch: u64, ctx: &mut Context) {
    let Some(realm) = crate::bindings::document_realm(host) else {
        return;
    };
    let host = Rc::downgrade(host);
    ctx.enqueue_job(
        PromiseJob::with_realm(
            move |ctx| {
                if let Some(host) = host
                    .upgrade()
                    .filter(|host| host.parser_epoch.get() == epoch)
                {
                    if drive_parser(&host, epoch, ParseDrive::PendingScript, ctx)? {
                        finish_script_created(&host, epoch, ctx)?;
                    }
                }
                Ok(boa_engine::JsValue::undefined())
            },
            realm,
        )
        .into(),
    );
}

fn drive_parser(
    host: &Rc<DomHost>,
    epoch: u64,
    mode: ParseDrive,
    ctx: &mut Context,
) -> JsResult<bool> {
    while host.parser_epoch.get() == epoch {
        let (pending, progress) = {
            let mut state = host.script_parser.borrow_mut();
            let Some(live) = state.as_mut() else {
                return Ok(false);
            };
            let can_resume = matches!(mode, ParseDrive::Response | ParseDrive::PendingScript)
                && !live.parser.script_is_running();
            if live.paused || live.pending.is_some() && !can_resume {
                return Ok(false);
            }
            if let Some(script) = live.pending.take() {
                (Some(script), None)
            } else {
                let mut doc = host.doc.borrow_mut();
                let first_node = doc.node_count();
                let progress = if live.closed && mode != ParseDrive::Write {
                    live.parser.advance_to_eof(&mut doc)
                } else {
                    live.parser.advance(&mut doc)
                };
                doc.bootstrap_frame_initializations();
                doc.refresh_fragment_target();
                if let Some(refresh) = host.declarative_refresh.borrow_mut().as_mut() {
                    refresh.observe_parser_nodes(&doc, first_node);
                }
                drop(doc);
                host.mark_dirty();
                (None, Some(progress))
            }
        };
        let next = match progress {
            Some(ParseProgress::Script(node)) => {
                crate::bindings::schedule_dom_updates(host, ctx);
                if mode == ParseDrive::Response {
                    ctx.run_jobs()?;
                    if host.parser_epoch.get() != epoch {
                        return Ok(false);
                    }
                }
                prepare(host, node, true)
            }
            Some(ParseProgress::InsertionPoint) => {
                crate::bindings::schedule_dom_updates(host, ctx);
                return Ok(false);
            }
            Some(ParseProgress::Complete) => {
                crate::bindings::schedule_dom_updates(host, ctx);
                return Ok(true);
            }
            None => pending,
        };
        let Some(script) = next else { continue };
        match script.timing {
            Timing::Immediate => {
                if matches!(script.source, ScriptSource::External { .. })
                    && mode != ParseDrive::Response
                {
                    let mut state = host.script_parser.borrow_mut();
                    let live = state.as_mut().expect("active parser");
                    if mode == ParseDrive::Write || live.parser.script_is_running() {
                        live.pending = Some(script);
                        if live.script_created {
                            drop(state);
                            queue_parser_resume(host, epoch, ctx);
                        }
                        return Ok(false);
                    }
                }

                host.load_preceding_stylesheets(Some(script.node));
                {
                    let mut state = host.script_parser.borrow_mut();
                    let live = state.as_mut().expect("active parser");
                    live.parser.enter_script();
                    // Foreign-content rules pause tokenization through SVG script execution.
                    live.paused =
                        host.doc.borrow().element_namespace(script.node) == Some(&Namespace::Svg);
                }
                let executed = execute(host, script, ctx);
                let result = executed.and_then(|()| {
                    if mode == ParseDrive::Response {
                        ctx.run_jobs()
                    } else {
                        Ok(())
                    }
                });
                if host.parser_epoch.get() == epoch {
                    if let Some(live) = host.script_parser.borrow_mut().as_mut() {
                        live.parser.leave_script();
                        live.paused = false;
                    }
                }
                result?;
            }
            Timing::Deferred => host
                .script_parser
                .borrow_mut()
                .as_mut()
                .unwrap()
                .deferred
                .push(script),
            Timing::Async => host.async_parser_scripts.borrow_mut().push(script),
        }
    }
    Ok(false)
}

fn finish_script_created(host: &Rc<DomHost>, epoch: u64, ctx: &mut Context) -> JsResult<()> {
    if host.parser_epoch.get() != epoch {
        return Ok(());
    }
    let Some(live) = host.script_parser.take() else {
        return Ok(());
    };
    debug_assert!(live.script_created);
    set_ready_state(host, ReadyState::Interactive, ctx)?;
    let Some(realm) = crate::bindings::document_realm(host) else {
        return Ok(());
    };
    let host = Rc::downgrade(host);
    ctx.enqueue_job(
        PromiseJob::with_realm(
            move |ctx| {
                if let Some(host) = host
                    .upgrade()
                    .filter(|host| host.parser_epoch.get() == epoch)
                {
                    complete_script_created(&host, epoch, live.deferred, ctx)?;
                }
                Ok(boa_engine::JsValue::undefined())
            },
            realm,
        )
        .into(),
    );
    Ok(())
}

fn complete_script_created(
    host: &Rc<DomHost>,
    epoch: u64,
    deferred: Vec<PreparedScript>,
    ctx: &mut Context,
) -> JsResult<()> {
    host.associate_preferred_stylesheets(false);
    if !deferred.is_empty() {
        host.load_preceding_stylesheets(None);
    }
    for script in deferred {
        if host.parser_epoch.get() != epoch {
            return Ok(());
        }
        execute(host, script, ctx)?;
    }
    if host.parser_epoch.get() == epoch {
        crate::dispatch_event(ctx, host, DOCUMENT_NODE, "DOMContentLoaded")?;
    }
    while host.parser_epoch.get() == epoch {
        let script = {
            let mut scripts = host.async_parser_scripts.borrow_mut();
            (!scripts.is_empty()).then(|| scripts.remove(0))
        };
        let Some(script) = script else { break };
        execute(host, script, ctx)?;
    }
    if host.parser_epoch.get() != epoch {
        return Ok(());
    }
    set_ready_state(host, ReadyState::Complete, ctx)?;
    if host.parser_epoch.get() != epoch {
        return Ok(());
    }
    crate::dispatch_event(ctx, host, DOCUMENT_NODE, "load")?;
    if host.parser_epoch.get() == epoch {
        if let Some((owner, frame)) = crate::bindings::document_window_proxy(host)
            .and_then(|window| window.connected_frame_owner())
        {
            notify(&owner, frame, "load", ctx)?;
        }
    }
    Ok(())
}

fn finish_parser_scripts(host: &Rc<DomHost>, deferred: Vec<PreparedScript>, ctx: &mut Context) -> JsResult<()> {
    host.associate_preferred_stylesheets(false);
    set_ready_state(host, ReadyState::Interactive, ctx)?;
    if !deferred.is_empty() {
        host.load_preceding_stylesheets(None);
    }
    for script in deferred {
        execute(host, script, ctx)?;
        ctx.run_jobs()?;
    }
    Ok(())
}

pub(crate) fn run_async_scripts(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    while run_async_script(host, ctx)? {}
    Ok(())
}

/// Run the first async script still waiting. False if there is none.
pub(crate) fn run_async_script(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<bool> {
    let script = {
        let mut scripts = host.async_parser_scripts.borrow_mut();
        if scripts.is_empty() {
            return Ok(false);
        }
        scripts.remove(0)
    };
    execute(host, script, ctx)?;
    ctx.run_jobs()?;
    Ok(true)
}

/// Run the scripts that scripts have inserted so far, until `stop` says to
/// leave the others for the next call.
pub(crate) fn pump_dynamic_scripts(
    host: &Rc<DomHost>,
    ctx: &mut Context,
    stop: impl Fn() -> bool,
) -> JsResult<usize> {
    let waiting = host.dynamic_script_tasks.borrow().len();
    let mut count = 0;
    while count < waiting && !host.dynamic_script_tasks.borrow().is_empty() {
        let script = host.dynamic_script_tasks.borrow_mut().remove(0);
        count += 1;
        execute(host, script, ctx)?;
        ctx.run_jobs()?;
        if stop() {
            break;
        }
    }
    Ok(count)
}

/// Script preparation triggered by a DOM edit. Parser-owned scripts are
/// prepared by the initial document runner in source order.
pub(crate) fn changed(host: &Rc<DomHost>, node: NodeId, ctx: &mut Context) -> JsResult<()> {
    if !host.has_browsing_context.get() || host.parser_scripts.borrow().contains(&node) {
        return Ok(());
    }
    let Some(script) = prepare(host, node, false) else {
        return Ok(());
    };
    if matches!(script.timing, Timing::Immediate) {
        return execute(host, script, ctx);
    }
    host.dynamic_script_tasks.borrow_mut().push(script);
    Ok(())
}

pub(crate) fn text_changed(host: &Rc<DomHost>, node: NodeId, ctx: &mut Context) -> JsResult<()> {
    let script = {
        let doc = host.doc.borrow();
        if is_script(&doc, node) {
            Some(node)
        } else if doc.character_data(node).is_some() {
            doc.parent(node).filter(|&parent| is_script(&doc, parent))
        } else {
            None
        }
    };
    if let Some(script) = script {
        changed(host, script, ctx)?;
    }
    Ok(())
}

pub(crate) fn inserted(host: &Rc<DomHost>, roots: &[NodeId], ctx: &mut Context) -> JsResult<()> {
    if !host.has_browsing_context.get() || !host.doc.borrow().scripting_enabled {
        return Ok(());
    }
    let scripts = {
        let doc = host.doc.borrow();
        let mut scripts = Vec::new();
        let mut pending: Vec<_> = roots
            .iter()
            .filter(|&&node| doc.is_connected(node))
            .rev()
            .copied()
            .collect();
        while let Some(node) = pending.pop() {
            if is_script(&doc, node) {
                scripts.push(node);
            }
            pending.extend(doc.children(node).iter().rev().copied());
            if let Some(root) = doc.shadow_root(node) {
                pending.push(root.node);
            }
        }
        scripts
    };
    for node in scripts {
        changed(host, node, ctx)?;
    }
    Ok(())
}
