//! Preparation and execution of parser-inserted and DOM-inserted scripts.

use std::path::Path;
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::{Context, JsError, JsResult, Module, Source};
use donnatella_dom::{DOCUMENT_NODE, Document, Namespace, NodeId};
use donnatella_html::{ParseProgress, ScriptedParser};
use donnatella_net::Url;

use crate::events::{self, EventDetail, UiEvent};
use crate::host::DomHost;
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
}

enum ScriptSource {
    Inline { text: String, url: String },
    External(Option<String>),
}

pub(crate) struct LiveParser {
    parser: ScriptedParser,
    pending: Option<PreparedScript>,
    deferred: Vec<PreparedScript>,
    paused: bool,
}

pub(crate) fn is_script(doc: &Document, node: NodeId) -> bool {
    doc.element_name(node) == Some("script")
        && matches!(
            doc.element_namespace(node),
            Some(Namespace::Html | Namespace::Svg)
        )
}

fn script_kind(doc: &Document, node: NodeId) -> Option<Kind> {
    let language;
    let kind = match doc.get_attribute(node, "type") {
        Some("") => return Some(Kind::Classic),
        Some(value) => value.trim_matches(|c| matches!(c, '\t' | '\n' | '\u{000C}' | '\r' | ' ')),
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
        .any(|known| kind.eq_ignore_ascii_case(known))
        .then_some(Kind::Classic)
}

fn resolve_script_url(doc: &Document, source: &str) -> Option<String> {
    if source.trim_ascii().is_empty() {
        return None;
    }
    let fallback = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = donnatella_render::resolve_document_base(doc, fallback.as_ref());
    Url::parse_with_base(source, base.as_ref())
        .ok()
        .map(|url| url.to_string())
        // Embedders using an in-memory document can provide a relative-name loader.
        .or_else(|| base.is_none().then(|| source.to_owned()))
}

fn prepare(host: &Rc<DomHost>, node: NodeId, parser_inserted: bool) -> Option<PreparedScript> {
    let (kind, timing, source) = {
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
        let source = if let Some(src) = src {
            ScriptSource::External(resolve_script_url(&doc, src))
        } else {
            let url = if kind == Kind::Module {
                let fallback = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
                donnatella_render::resolve_document_base(&doc, fallback.as_ref())
                    .map(|url| url.to_string())
            } else {
                doc.url.clone()
            };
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
        (kind, timing, source)
    };
    Some(PreparedScript {
        node,
        kind,
        timing,
        source,
    })
}

/// External scripts that [`run_document_scripts`] is going to load, in
/// document order, for front ends that load them ahead of time.
pub fn document_script_urls(doc: &Document) -> Vec<String> {
    if !doc.scripting_enabled {
        return Vec::new();
    }
    doc.get_elements_by_tag_name("script").into_iter()
        .filter(|&node| is_script(doc, node) && !doc.script_already_started(node))
        .filter(|&node| match script_kind(doc, node) {
            Some(Kind::Classic) => doc.element_namespace(node) != Some(&Namespace::Html)
                || !doc.has_attribute(node, "nomodule") && legacy_event_script(doc, node),
            Some(Kind::Module) => true,
            None => false,
        })
        .filter_map(|node| resolve_script_url(doc, doc.get_attribute(node, "src")?))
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
    let result = (|| {
        let module = Module::parse(
            Source::from_bytes(code).with_path(Path::new(url)),
            None,
            ctx,
        )?;
        module_loader::insert_cached(url, &module);
        let promise = module.load_link_evaluate(ctx);
        ctx.run_jobs()?;
        match promise.state() {
            PromiseState::Rejected(error) => Err(JsError::from_opaque(error)),
            _ => Ok(()),
        }
    })();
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

fn execute(host: &Rc<DomHost>, script: PreparedScript, ctx: &mut Context) -> JsResult<()> {
    let node = script.node;
    if !host.doc.borrow().is_live_node(node) {
        return Ok(());
    }
    let external = matches!(script.source, ScriptSource::External(_));
    let (code, url) = match script.source {
        ScriptSource::Inline { text, url } => (text, url),
        ScriptSource::External(url) => {
            let Some((url, bytes)) =
                url.and_then(|url| host.loader.as_ref()?.as_ref()(&url).map(|bytes| (url, bytes)))
            else {
                return notify(host, node, "error", ctx);
            };
            crate::module_loader::note_fetched(&url, &host.mute_errors);
            (String::from_utf8_lossy(&bytes).into_owned(), url)
        }
    };
    let expose_current = {
        let doc = host.doc.borrow();
        script.kind == Kind::Classic && doc.shadow_host(doc.tree_root(node)).is_none()
    };
    let current = expose_current.then(|| host.node_identity(node));
    let previous = host.current_script.replace(current);
    let success = crate::bindings::in_document_realm(host, ctx, |ctx| match script.kind {
        Kind::Classic => {
            if let Err(error) = ctx.eval(Source::from_bytes(&code).with_path(Path::new(&url))) {
                report_error(host, ctx, &error);
            }
            true
        }
        Kind::Module => eval_module(host, &code, &url, ctx).is_ok(),
    });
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
                execute(host, script, ctx)?;
                ctx.run_jobs()?;
            }
            Timing::Deferred => deferred.push(script),
            Timing::Async => host.async_parser_scripts.borrow_mut().push(script),
        }
    }
    finish_parser_scripts(host, deferred, ctx)
}

pub(crate) fn run_html_parser(host: &Rc<DomHost>, parser: ScriptedParser, ctx: &mut Context) -> JsResult<()> {
    host.script_parser.replace(Some(LiveParser { parser, pending: None, deferred: Vec::new(), paused: false }));
    let parsed = drive_parser(host, false, ctx);
    let live = host.script_parser.take().expect("parser is installed");
    parsed?;
    finish_parser_scripts(host, live.deferred, ctx)
}

/// Parse written input synchronously when the active parser has an insertion point.
pub(crate) fn write_to_parser(host: &Rc<DomHost>, markup: &str, ctx: &mut Context) -> JsResult<bool> {
    let (inserted, paused) = host.script_parser.borrow_mut().as_mut()
        .map_or((false, false), |live| (live.parser.insert(markup), live.paused));
    if inserted && !paused {
        drive_parser(host, true, ctx)?;
    }
    Ok(inserted)
}

fn drive_parser(host: &Rc<DomHost>, writing: bool, ctx: &mut Context) -> JsResult<()> {
    loop {
        let next = {
            let mut state = host.script_parser.borrow_mut();
            let live = state.as_mut().expect("parser is installed");
            if writing && live.pending.is_some() {
                return Ok(());
            }
            if let Some(script) = live.pending.take() {
                Some(script)
            } else {
                let mut doc = host.doc.borrow_mut();
                let first_node = doc.node_count();
                let progress = live.parser.advance(&mut doc);
                doc.bootstrap_frame_initializations();
                doc.refresh_fragment_target();
                if let Some(refresh) = host.declarative_refresh.borrow_mut().as_mut() {
                    refresh.observe_parser_nodes(&doc, first_node);
                }
                drop(doc);
                host.mark_dirty();
                match progress {
                    ParseProgress::Script(node) => prepare(host, node, true),
                    ParseProgress::InsertionPoint | ParseProgress::Complete => return Ok(()),
                }
            }
        };
        let Some(script) = next else { continue };
        match script.timing {
            Timing::Immediate => {
                if writing && matches!(script.source, ScriptSource::External(_)) {
                    host.script_parser.borrow_mut().as_mut().unwrap().pending = Some(script);
                    return Ok(());
                }
                host.load_preceding_stylesheets(Some(script.node));
                {
                    let mut state = host.script_parser.borrow_mut();
                    let live = state.as_mut().unwrap();
                    live.parser.enter_script();
                    // Foreign-content rules pause tokenization through SVG script execution.
                    live.paused = host.doc.borrow().element_namespace(script.node) == Some(&Namespace::Svg);
                }
                let executed = execute(host, script, ctx);
                let result = executed.and_then(|()| if writing { Ok(()) } else { ctx.run_jobs() });
                {
                    let mut state = host.script_parser.borrow_mut();
                    let live = state.as_mut().unwrap();
                    live.parser.leave_script();
                    live.paused = false;
                }
                result?;
            }
            Timing::Deferred => host.script_parser.borrow_mut().as_mut().unwrap().deferred.push(script),
            Timing::Async => host.async_parser_scripts.borrow_mut().push(script),
        }
    }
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
