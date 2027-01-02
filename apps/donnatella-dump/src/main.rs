//! donnatella-dump: parse a document and print its DOM.
//!
//! Usage:
//!   donnatella-dump [OPTIONS] <file>
//!   donnatella-dump [OPTIONS] --fetch <url>
//!   cat page.html | donnatella-dump -
//!
//! Options:
//!   --mode html5|html4|xhtml   parser mode (default: HTML5, or XHTML for XML responses)
//!   --serialize                print serialized HTML instead of the tree
//!   --url <url>                set the document URL
//!   --fetch <url>              load an HTTP(S) document and its response headers
//!   --no-scripting             parse with scripting disabled
//!   --render <out.png>         lay out and render the page to a PNG
//!   --css <file.css>           extra author stylesheet for --render
//!   --width <px>               viewport width for --render (default 800)
//!   --height <px>              fixed viewport and PNG height for --render
//!   --device-pixel-ratio <n>   device pixel ratio for responsive images (default 1)
//!   --wait <ms>                with --run-scripts, keep running timers and
//!                              animation frames until idle or <ms> pass
//!   --run-scripts              execute <script> elements (boa) before output

use donnatella_dom::{debug_tree, serialize_document, Document};
use donnatella_html::{ParserMode, ScriptedParser};
use std::time::{Duration, Instant};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Shared cookie jar + localStorage store (sqlite at the default path).
fn store() -> Arc<donnatella_storage::Store> {
    static STORE: OnceLock<Arc<donnatella_storage::Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            std::sync::Arc::new(donnatella_storage::Store::open_default())
        })
        .clone()
}

/// Fetch with the shared cookie jar: sends `Cookie`, stores `Set-Cookie`.
/// Rewrite URL prefixes per `DONNATELLA_URL_MAP="from=to;from=to"` — used by
/// the WPT harness so absolute `/fonts/...` / `/resources/...` references in
/// tests resolve into the local WPT checkout when rendering over file://.
fn map_url(url: &str) -> String {
    if let Ok(map) = std::env::var("DONNATELLA_URL_MAP") {
        for pair in map.split(';') {
            if let Some((from, to)) = pair.split_once('=') {
                if !from.is_empty() && url.starts_with(from) {
                    return format!("{}{}", to, &url[from.len()..]);
                }
            }
        }
    }
    url.to_string()
}

/// Fetch something the page refers to. Only a page from disk may read files;
/// without `--url` the page is the local file being rendered.
fn fetch_for_page(page_url: &str, url: &str, policy: &donnatella_dom::Policy, kind: &'static str) -> Option<donnatella_net::FetchResponse> {
    fetch_for_page_with_form(page_url, url, policy, kind, None)
}

fn fetch_for_page_with_form(
    page_url: &str,
    url: &str,
    policy: &donnatella_dom::Policy,
    kind: &'static str,
    form_policy: Option<&donnatella_dom::Policy>,
) -> Option<donnatella_net::FetchResponse> {
    let is_file = |u: &str| donnatella_net::Url::parse(u).is_ok_and(|u| u.scheme() == "file");
    if is_file(url) && !page_url.is_empty() && !is_file(page_url) {
        return None;
    }
    let url = map_url(url);
    let mut policy = donnatella_net::ResourcePolicy::default().for_document(page_url).with_csp(policy).destination(kind);
    if let Some(form_policy) = form_policy {
        policy = policy.with_form_action(form_policy);
    }
    let client = donnatella_net::Client {
        policy,
        cookies: Some(store()),
        ..Default::default()
    };
    donnatella_net::fetch_with(&client, &url).ok()
}

fn fetch_stylesheet_for_page(
    page_url: &str,
    url: &str,
    policy: &donnatella_dom::Policy,
    cors: Option<donnatella_net::CorsMode>,
    opaque: bool,
) -> Option<donnatella_render::StylesheetResource> {
    let is_file = |url: &str| donnatella_net::Url::parse(url).is_ok_and(|url| url.scheme() == "file");
    if is_file(url) && !page_url.is_empty() && !is_file(page_url) { return None; }
    let client = donnatella_net::Client {
        policy: donnatella_net::ResourcePolicy::default().with_csp(policy),
        cookies: Some(store()),
        ..Default::default()
    };
    donnatella_render::fetch_stylesheet_resource(&client, page_url, &map_url(url), cors, opaque)
}

/// How long to wait for the servers scripts talk to, each time.
const REQUEST_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A frame element, its connection, and its `src`, `srcdoc` and `sandbox`.
type FrameSource = (donnatella_dom::NodeId, u64, Option<String>, Option<String>, Option<String>);

struct FrameSubmission {
    target: String,
    url: String,
    policy: donnatella_dom::Policy,
}

fn html_document(input: &str, mode: ParserMode, scripting: bool, run_scripts: bool) -> (Document, Option<ScriptedParser>) {
    if scripting && run_scripts {
        let (parser, document) = ScriptedParser::new(input, mode);
        (document, Some(parser))
    } else {
        (donnatella_html::parse_with_scripting(input, mode, scripting), None)
    }
}

// A scripted parser starts with an empty arena. Inspect the same head
// metadata before any speculative request, as in the browser front end.
fn apply_policy(doc: &mut Document, policy: donnatella_dom::Policy, source: &str, scripted: bool) {
    doc.set_policy(policy);
    if scripted && source.as_bytes().windows(5).any(|w| w.eq_ignore_ascii_case(b"<meta")) {
        let mut snapshot = donnatella_html::parse_document_with_scripting(source, true);
        snapshot.set_policy(doc.policy.clone());
        snapshot.apply_meta_policy();
        doc.set_policy(snapshot.policy);
    } else {
        doc.apply_meta_policy();
    }
}

/// The type of a response that names none: HTML only if it starts like it and
/// sniffing is allowed (MIME Sniffing Standard, "identify an unknown type").
fn sniffed_type(response: &donnatella_net::FetchResponse) -> &'static str {
    let nosniff = response.header("x-content-type-options")
        .is_some_and(|value| value.split(',').next().is_some_and(|first| first.trim().eq_ignore_ascii_case("nosniff")));
    let body = response.body.trim_ascii_start();
    let starts = |tag: &str| {
        body.len() > tag.len() && body[..tag.len()].eq_ignore_ascii_case(tag.as_bytes())
            && matches!(body[tag.len()], b' ' | b'>')
    };
    let html = ["<!doctype html", "<html", "<head", "<script", "<iframe", "<h1", "<div", "<font", "<table", "<a",
        "<style", "<title", "<b", "<body", "<br", "<p", "<!--"];
    if !nosniff && html.iter().any(|tag| starts(tag)) { "text/html" } else { "" }
}

/// Parse a response that is a document: HTML or XML, by its declared type.
/// Other types, and downloads, make no document, so nothing in them can run.
fn frame_document(response: &donnatella_net::FetchResponse, scripting: bool) -> Option<(Document, Option<ScriptedParser>)> {
    if response.header("content-disposition").is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("attachment")) {
        return None;
    }
    let content_type = response.header("content-type").unwrap_or_else(|| sniffed_type(response));
    let essence = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let xml = matches!(essence.as_str(), "application/xhtml+xml" | "text/xml" | "application/xml" | "image/svg+xml");
    if !xml && essence != "text/html" {
        return None;
    }
    let policy = response.document_policy();
    let scripting = scripting && policy.scripts_allowed();
    let decoded = donnatella_html::decode_markup_with_scripting(&response.body, content_type, xml, None, scripting);
    let (mut doc, parser) = if xml {
        let mut doc = donnatella_xml::parse(&decoded.text).ok()?;
        doc.scripting_enabled = scripting;
        (doc, None)
    } else {
        html_document(&decoded.text, ParserMode::Html5, scripting, true)
    };
    doc.character_encoding = decoded.encoding;
    apply_policy(&mut doc, policy, &decoded.text, parser.is_some());
    Some((doc, parser))
}

/// What a document needs to load its images.
struct ImageTasks<'a> {
    viewport: donnatella_render::ImageViewport,
    client: &'a donnatella_net::Client,
}

impl ImageTasks<'_> {
    fn pump(&self, engine: &mut donnatella_js::JsEngine) {
        let mut client = self.client.clone();
        let allow_file = {
            let doc = engine.host.doc.borrow();
            let url = doc.url.as_deref().unwrap_or_default();
            client.policy = client.policy.for_document(url).with_csp(&doc.policy).destination("img-src");
            donnatella_net::Url::parse(url).is_ok_and(|u| u.scheme() == "file")
        };
        let origin = engine.image_origin();
        let _ = engine.pump_selected_image_tasks(self.viewport, &|url, options| {
            donnatella_render::fetch_image_request(&client, url, allow_file, origin.as_ref(), origin.is_none(), options)
        });
    }
}

/// The live documents of the page's frames, so scripts can reach them.
#[derive(Default)]
struct Frames {
    seen: std::collections::HashSet<FrameSource>,
    /// Form submissions waiting to load: the target frame's name and the URL.
    submitted: Rc<std::cell::RefCell<Vec<FrameSubmission>>>,
    navigations: usize,
    realms: Vec<donnatella_js::DocumentRealm>,
}

impl Frames {
    /// Load the document of every frame not loaded yet and fire its `load`.
    /// Returns how many there were.
    fn load(&mut self, engine: &mut donnatella_js::JsEngine, page_url: &str, images: &ImageTasks) -> usize {
        let pending: Vec<FrameSource> = {
            let doc = engine.host.doc.borrow();
            doc.get_elements_by_tag_name("iframe").into_iter()
                .chain(doc.get_elements_by_tag_name("frame"))
                .filter(|&node| doc.is_frame_element(node))
                .map(|node| (
                    node,
                    doc.frame_connection_epoch(node),
                    doc.get_attribute(node, "src").map(str::to_owned),
                    doc.get_attribute(node, "srcdoc").map(str::to_owned),
                    doc.get_attribute(node, "sandbox").map(str::to_owned),
                ))
                .filter(|frame| !self.seen.contains(frame))
                .collect()
        };
        let submitted: Vec<_> = self.submitted.borrow_mut().drain(..).collect();
        let navigated: Vec<_> = {
            let doc = engine.host.doc.borrow();
            submitted.into_iter().filter_map(|FrameSubmission { target, url, policy }| {
                let node = doc.get_elements_by_tag_name("iframe").into_iter()
                    .chain(doc.get_elements_by_tag_name("frame"))
                    .find(|&node| doc.is_frame_element(node) && doc.get_attribute(node, "name") == Some(&target))?;
                let sandbox = doc.get_attribute(node, "sandbox").map(str::to_owned);
                Some(((node, doc.frame_connection_epoch(node), Some(url), None, sandbox), policy))
            }).collect()
        };
        let loads = pending.iter().map(|frame| (frame, None))
            .chain(navigated.iter().map(|(frame, policy)| (frame, Some(policy))));
        for (frame, form_policy) in loads {
            let navigation = form_policy.is_some();
            let (node, epoch, src, srcdoc, sandbox) = frame;
            let (node, epoch) = (*node, *epoch);
            let permits = |flag: &str| sandbox.as_deref().is_none_or(|tokens| {
                tokens.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case(flag))
            });
            let (scripting, opaque) = (permits("allow-scripts"), !permits("allow-same-origin"));
            // an earlier frame's `load` may have changed this one: the next
            // pass loads what it has now, rather than firing for what it had
            let changed = {
                let doc = engine.host.doc.borrow();
                doc.get_attribute(node, "src") != src.as_deref()
                    || doc.get_attribute(node, "srcdoc") != frame.3.as_deref()
            };
            if changed && !navigation {
                continue;
            }
            // a page that keeps adding or navigating frames must still end
            if navigation {
                self.navigations += 1;
                if self.navigations > 512 {
                    continue;
                }
            } else if self.seen.len() >= 256 || !self.seen.insert(frame.clone()) {
                continue;
            }
            let target = src.as_deref().filter(|src| !src.is_empty() && *src != "about:blank").and_then(|src| {
                donnatella_net::Url::parse(page_url).and_then(|base| base.join(src)).ok()
            });
            let parent_policy = engine.host.doc.borrow().policy.clone();
            let scripting = scripting && parent_policy.scripts_allowed();
            let document = if let Some(markup) = srcdoc {
                let (mut doc, parser) = html_document(markup, ParserMode::Html5, scripting, true);
                doc.url = Some("about:srcdoc".into());
                apply_policy(&mut doc, parent_policy.inherited(), markup, parser.is_some());
                doc.inherited_base_url = Some(page_url.to_string());
                Some((doc, parser))
            } else {
                target.map(|url| url.to_string()).and_then(|url| {
                    // only the page's own origin, as scripts may reach into it
                    let base = donnatella_net::Url::parse(page_url).ok()?;
                    if !base.same_http_origin(&donnatella_net::Url::parse(&url).ok()?) {
                        return None;
                    }
                    let response = fetch_for_page_with_form(page_url, &url, &parent_policy, "frame-src", form_policy)?;
                    // a redirect must not bring in another origin's document
                    if response.crossed_origin || !base.same_http_origin(&response.final_url) {
                        return None;
                    }
                    let (mut doc, parser) = frame_document(&response, scripting)?;
                    doc.set_policy(doc.policy.embedded(&parent_policy)?);
                    doc.url = Some(response.final_url.to_string());
                    Some((doc, parser))
                })
            };
            if let Some((mut document, parser)) = document {
                if let Some(sandbox) = sandbox.as_deref() {
                    document.policy.restrict_sandbox(donnatella_dom::Sandbox::parse(sandbox));
                }
                let base = document.url.clone().filter(|url| url != "about:srcdoc")
                    .unwrap_or_else(|| page_url.to_string());
                let window = engine.take_initial_frame(node, epoch).ok().flatten()
                    .and_then(|initial| initial.document.window_proxy().cloned());
                let origin = engine.origin().clone();
                let policy = document.policy.clone();
                let scripting = scripting && policy.scripts_allowed();
                let opaque = opaque || policy.sandboxed_origin();
                let network = donnatella_net::ResourcePolicy::default().for_document(&base).with_csp(&policy);
                let styles = policy.clone();
                if let Ok(mut realm) = engine.create_window_document_realm(document, None, opaque, Some(&origin), window) {
                    engine.set_frame_document(node, Some(&realm));
                    engine.with_document(&mut realm, |engine| {
                        let stylesheet_page_url = base.clone();
                        engine.set_stylesheet_request_loader(Rc::new(move |url, cors, opaque| {
                            fetch_stylesheet_for_page(&stylesheet_page_url, url, &styles, cors, opaque)
                        }));
                        engine.set_policy_script_loader(Rc::new(move |url: &str, policy| {
                            let url = donnatella_net::Url::parse(&base).and_then(|base| base.join(url)).ok()?.to_string();
                            fetch_for_page(&base, &url, policy, "script-src-elem").filter(|response| (200..300).contains(&response.status))
                                .map(Into::into)
                        }));
                        engine.set_script_cors_client(donnatella_net::Client {
                            policy: network.clone().destination("script-src-elem"),
                            cookies: Some(store()),
                            timeout: Some(REQUEST_WAIT),
                            ..Default::default()
                        });
                        if !opaque {
                            engine.set_requester(donnatella_js::network_requester(donnatella_net::Client {
                                policy: network.clone(),
                                cookies: Some(store()),
                                ..Default::default()
                            }));
                        }
                        if scripting {
                            let _ = match parser {
                                Some(parser) => engine.run_html_parser(parser),
                                None => engine.run_document_scripts(),
                            };
                        }
                        let _ = engine.pump_timers_until_quiet(50);
                        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "DOMContentLoaded");
                        images.pump(engine);
                        let _ = engine.pump_stylesheet_tasks();
                        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "load");
                    });
                    self.realms.push(realm);
                }
            }
            let _ = engine.dispatch_ui_event(node, donnatella_js::UiEvent { kind: "load", bubbles: false, cancelable: false });
        }
        pending.len() + navigated.len()
    }

    /// Queue `GET` submissions that target a frame by name.
    fn submit_into_frames(&self, engine: &donnatella_js::JsEngine) {
        let submitted = self.submitted.clone();
        engine.set_form_submitter(true, Rc::new(move |doc, form, submitter, entries| {
            let attribute = |name: &str, replaced: &str| {
                submitter.and_then(|button| doc.get_attribute(button.node, replaced))
                    .or_else(|| doc.get_attribute(form, name))
            };
            let target = attribute("target", "formtarget").filter(|target| !target.is_empty());
            let get = attribute("method", "formmethod").is_none_or(|method| !method.eq_ignore_ascii_case("post"));
            let (Some(target), true) = (target, get) else { return };
            let action = attribute("action", "formaction").unwrap_or_default();
            let Some(mut url) = donnatella_js::form_entries::action_url(doc, action) else { return };
            if !doc.policy.allows("form-action", &url.to_string()) { return; }
            url.query = Some(donnatella_js::form_entries::urlencoded(doc, form, &entries.entries));
            url.fragment = None;
            submitted.borrow_mut().push(FrameSubmission {
                target: target.to_string(),
                url: url.to_string(),
                policy: doc.policy.clone(),
            });
        }));
    }

    /// Run due timers in every frame; returns how long until the next one.
    fn pump(&mut self, engine: &mut donnatella_js::JsEngine, images: &ImageTasks) -> Option<Duration> {
        let mut next = Self::pump_initial_frames(engine, images);
        for realm in &mut self.realms {
            let delay = engine.with_document(realm, |engine| {
                Self::pump_frame_tasks(engine, images).into_iter()
                    .chain(Self::pump_initial_frames(engine, images))
                    .min()
            });
            next = next.into_iter().chain(delay).min();
        }
        next
    }

    fn pump_initial_frames(
        engine: &mut donnatella_js::JsEngine, images: &ImageTasks,
    ) -> Option<Duration> {
        let mut next = None;
        engine.for_each_initial_frame(|frame| {
            next = next.into_iter().chain(Self::pump_frame_tasks(frame, images)).min();
        });
        next
    }

    fn pump_frame_tasks(engine: &mut donnatella_js::JsEngine, images: &ImageTasks) -> Option<Duration> {
        let _ = engine.pump_timers();
        images.pump(engine);
        let _ = engine.pump_stylesheet_tasks();
        engine.next_timer_delay()
    }
}

fn main() -> ExitCode {
    donnatella_net::reporting::enable_reporting(store);
    let _drain = donnatella_net::reporting::Drain;
    let mut args = std::env::args().skip(1);
    let mut mode = None;
    let mut serialize = false;
    let mut url: Option<String> = None;
    let mut fetch = None;
    let mut scripting = true;
    let mut render: Option<String> = None;
    let mut css_file: Option<String> = None;
    let mut width: f64 = 800.0;
    let mut viewport_height = None;
    let mut device_pixel_ratio = 1.0;
    let mut run_scripts = false;
    let mut wait: Option<u64> = None;
    let mut file: Option<String> = None;

    while let Some(a) = args.next() {
        match a.as_str() {
            "--mode" => mode = Some(args.next().unwrap_or_else(|| "html5".into())),
            "--serialize" => serialize = true,
            "--url" => url = args.next(),
            "--fetch" => {
                let Some(input_url) = args.next() else {
                    eprintln!("error: --fetch requires an HTTP(S) URL");
                    return ExitCode::from(2);
                };
                fetch = Some(input_url);
            }
            "--no-scripting" => scripting = false,
            "--render" => render = args.next(),
            "--css" => css_file = args.next(),
            "--width" => width = args.next().and_then(|s| s.parse().ok()).unwrap_or(800.0),
            "--height" => {
                let height = args.next().and_then(|s| s.parse::<i32>().ok());
                let Some(height) = height.filter(|height| *height > 0) else {
                    eprintln!("error: --height requires a positive integer");
                    return ExitCode::from(2);
                };
                viewport_height = Some(height);
            }
            "--device-pixel-ratio" => {
                let ratio = args.next().and_then(|s| s.parse::<f64>().ok());
                let Some(ratio) = ratio.filter(|ratio| ratio.is_finite() && *ratio > 0.0) else {
                    eprintln!("error: --device-pixel-ratio requires a positive number");
                    return ExitCode::from(2);
                };
                device_pixel_ratio = ratio;
            }
            "--run-scripts" => run_scripts = true,
            "--wait" => {
                let Some(ms) = args.next().and_then(|value| value.parse().ok()) else {
                    eprintln!("error: --wait requires a number of milliseconds");
                    return ExitCode::from(2);
                };
                wait = Some(ms);
            }
            "-h" | "--help" => {
                eprintln!("usage: donnatella-dump [--mode html5|html4|xhtml] [--serialize] [--no-scripting] [--run-scripts [--wait ms]] [--render out.png [--css file.css] [--width px] [--height px] [--device-pixel-ratio n]] ([--url BASE] <file|-> | --fetch URL)");
                return ExitCode::from(2);
            }
            _ => file = Some(a),
        }
    }

    let mut content_type = String::new();
    let mut policy = None;
    let mut default_style = None;
    let mut image_preloads = donnatella_render::ResponseImagePreloads::default();
    let mut image_referrer_policy = donnatella_net::ReferrerPolicy::default();
    let input = if let Some(input_url) = fetch {
        if file.is_some() || url.is_some() {
            eprintln!("error: --fetch supplies both the document and its URL");
            return ExitCode::from(2);
        }
        let client = donnatella_net::Client { cookies: Some(store()), ..Default::default() };
        let response = match donnatella_net::fetch_http_with(&client, &input_url) {
            Ok(response) => response,
            Err(error) => {
                eprintln!("error: cannot fetch {}: {}", input_url, error);
                return ExitCode::from(1);
            }
        };
        policy = Some(response.document_policy());
        url = Some(response.final_url.to_string());
        content_type = response.header("content-type").unwrap_or_default().to_owned();
        default_style = donnatella_render::default_stylesheet_set(&response).map(str::to_owned);
        image_preloads = donnatella_render::ResponseImagePreloads::from_response(&response);
        image_referrer_policy = response.referrer_policy().unwrap_or_default();
        response.body
    } else if file.as_deref() == Some("-") {
        let mut buf = Vec::new();
        use std::io::Read;
        if std::io::stdin().read_to_end(&mut buf).is_err() {
            eprintln!("error: failed to read stdin");
            return ExitCode::from(1);
        }
        buf
    } else if let Some(path) = file {
        if std::path::Path::new(&path).extension().and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("xhtml") || extension.eq_ignore_ascii_case("xht"))
        {
            content_type = "application/xhtml+xml".into();
        }
        match std::fs::read(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {}: {}", path, e);
                return ExitCode::from(1);
            }
        }
    } else {
        eprintln!("error: supply an input file, - for stdin, or --fetch URL");
        return ExitCode::from(2);
    };
    let media_type = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let xml = matches!(media_type.as_str(), "application/xml" | "text/xml") || media_type.ends_with("+xml");
    let scripting = scripting && policy.as_ref().is_none_or(|policy| policy.scripts_allowed());
    let mode = mode.as_deref().unwrap_or(if xml { "xhtml" } else { "html5" });
    let decoded = donnatella_html::decode_markup_with_scripting(
        &input, &content_type, matches!(mode, "xhtml" | "xml"), None, scripting,
    );
    let input = decoded.text;

    let (mut doc, parser) = match mode {
        "html5" => html_document(&input, ParserMode::Html5, scripting, run_scripts),
        "html4" => html_document(&input, ParserMode::Html4, scripting, run_scripts),
        "xhtml" | "xml" => match donnatella_xml::parse(&input) {
            Ok(d) => (d, None),
            Err(e) => {
                eprintln!("{}", e);
                return ExitCode::from(1);
            }
        },
        other => {
            eprintln!("error: unknown mode {:?}", other);
            return ExitCode::from(2);
        }
    };
    doc.character_encoding = decoded.encoding;
    doc.initialize_preferred_stylesheet_set(default_style);
    doc.set_url(url);
    let policy = policy.unwrap_or_else(|| donnatella_dom::Policy::response(doc.url.as_deref().unwrap_or_default(), &[]));
    apply_policy(&mut doc, policy, &input, parser.is_some());
    // Subresource fetches (stylesheets, fonts, images, scripts) carry the
    // page URL as Referer; several CDNs refuse font/CSS requests without
    // one. Only http(s) pages produce a Referer.
    donnatella_net::set_thread_referer(doc.url.clone().filter(|u| {
        donnatella_net::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https"))
    }));
    doc.scripting_enabled = scripting;

    let viewport = donnatella_render::ImageViewport {
        width,
        height: viewport_height.map(f64::from),
        device_pixel_ratio,
    };
    let image_cache = std::cell::RefCell::new(std::collections::HashMap::new());
    let image_client = donnatella_net::Client {
        policy: donnatella_net::ResourcePolicy::default().for_document(doc.url.as_deref().unwrap_or_default())
            .with_csp(&doc.policy).destination("img-src"),
        cookies: Some(store()),
        // Browsers send an image-specific Accept; some CDNs negotiate on it.
        accept: Some("image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8".to_string()),
        referrer_policy: image_referrer_policy,
        ..Default::default()
    };
    let allow_file_images = doc.url.as_deref().is_none_or(|url| {
        donnatella_net::Url::parse(url).is_ok_and(|url| url.scheme() == "file")
    });
    let image_origin = donnatella_render::image_origin_for_document(&doc);
    let image_opaque = doc.policy.sandboxed_origin() || image_origin.is_none();
    let load_image = |url: &str, options| {
        image_cache.borrow_mut().entry((url.to_owned(), options)).or_insert_with(|| {
            donnatella_render::fetch_image_request(&image_client, url, allow_file_images, image_origin.as_ref(), image_opaque, options)
        }).clone()
    };
    let image_loader = |url: &str| load_image(url, Default::default()).map(|resource| resource.image);
    if render.is_some() || run_scripts && scripting {
        for (url, options) in image_preloads.requests(&doc, viewport) {
            let _ = load_image(&url, options);
        }
    }

    let mut canvas_bitmaps = Vec::new();
    let mut blob_images = Vec::new();
    let mut scripted_css = None;
    if run_scripts && scripting {
        let mut frames = Frames::default();
        let images = ImageTasks { viewport, client: &image_client };
        // run inline + external <script> elements (external resolved against --url)
        let page_url = doc.url.clone().unwrap_or_default();
        let stylesheet_page_url = page_url.clone();
        let policy = doc.policy.clone();
        let styles = policy.clone();
        let network = donnatella_net::ResourcePolicy::default().for_document(&page_url).with_csp(&policy);
        let loader = move |u: &str, policy: &donnatella_dom::Policy| {
            let abs = donnatella_net::Url::parse(&page_url)
                .and_then(|b| b.join(u))
                .map(|x| x.to_string())
                .unwrap_or_else(|_| u.to_string());
            fetch_for_page(&page_url, &abs, policy, "script-src-elem").filter(|response| (200..300).contains(&response.status)).map(Into::into)
        };
        let mut engine = match donnatella_js::JsEngine::with_storage(
            doc,
            None,
            Some(store()),
        ) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("error: js engine init: {}", e);
                return ExitCode::from(1);
            }
        };
        engine.set_policy_script_loader(Rc::new(loader));
        engine.set_script_cors_client(donnatella_net::Client {
            policy: network.clone().destination("script-src-elem"),
            cookies: Some(store()),
            timeout: Some(REQUEST_WAIT),
            ..Default::default()
        });
        engine.set_viewport(width, viewport_height.map(f64::from));
        frames.submit_into_frames(&engine);
        // XMLHttpRequest and fetch, restricted to the page's own origin
        engine.set_device_pixel_ratio(device_pixel_ratio);
        engine.set_stylesheet_request_loader(Rc::new(move |url, cors, opaque| {
            fetch_stylesheet_for_page(&stylesheet_page_url, url, &styles, cors, opaque)
        }));
        engine.set_requester(donnatella_js::network_requester(donnatella_net::Client {
            policy: network,
            cookies: Some(store()),
            timeout: Some(REQUEST_WAIT),
            ..Default::default()
        }));
        let script_result = match parser {
            Some(parser) => engine.run_html_parser(parser),
            None => engine.run_document_scripts(),
        };
        if let Err(e) = script_result {
            eprintln!("[script error: {}]", e);
        }
        // Give initial iframe timers a turn before draining chained root timers.
        engine.for_each_initial_frame(|frame| { let _ = frame.pump_timers(); });

        let _ = engine.pump_timers_until_quiet(50);
        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "DOMContentLoaded");
        let _ = engine.pump_selected_image_tasks(viewport, &load_image);
        let _ = engine.pump_stylesheet_tasks();
        let frame_base = engine.host.doc.borrow().url.clone().unwrap_or_default();
        frames.load(&mut engine, &frame_base, &images);
        let _ = engine.dispatch_event(donnatella_dom::DOCUMENT_NODE, "load");
        let _ = engine.pump_selected_image_tasks(viewport, &load_image);
        let _ = engine.pump_animation_frame();
        let _ = engine.pump_selected_image_tasks(viewport, &load_image);
        let _ = engine.pump_stylesheet_tasks();
        // Observers see the final layout, and may adjust the page to it in
        // the next animation frame.
        // with a time limit, these early waits must leave most of it to the
        // loop below: a response that never ends would otherwise outlast both
        let request_wait = wait.map_or(REQUEST_WAIT, |ms| REQUEST_WAIT.min(Duration::from_millis(ms / 8)));
        for _ in 0..3 {
            engine.allow_layout();
            let _ = engine.pump_animation_frame();
            let _ = engine.pump_timers_until_quiet(50);
            let _ = engine.pump_requests(request_wait);
            let _ = engine.pump_selected_image_tasks(viewport, &load_image);
        }
        if let Some(ms) = wait {
            let deadline = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < deadline {
                if engine.pump_timers().is_err() {
                    break;
                }
                let _ = engine.pump_animation_frame();
                let _ = engine.pump_selected_image_tasks(viewport, &load_image);
                let _ = engine.pump_stylesheet_tasks();
                let added = frames.load(&mut engine, &frame_base, &images);
                let in_frames = frames.pump(&mut engine, &images);
                let delay = match (engine.next_timer_delay(), in_frames) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                match delay {
                    None if !engine.has_animation_frames() && added == 0 => break,
                    delay => std::thread::sleep(delay.unwrap_or_default().min(Duration::from_millis(4))),
                }
            }
        }
        for (level, text) in engine.host.take_console() {
            eprintln!("[console.{}] {}", level, text);
        }
        if render.is_some() {
            canvas_bitmaps = engine.canvas_bitmaps();
            let live_doc = engine.host.doc.borrow();
            blob_images = engine.blob_images(&engine.selected_images(&live_doc, viewport));
            scripted_css = Some(engine.author_stylesheets(&engine.host.doc.borrow(), viewport));
        }
        doc = std::mem::replace(&mut engine.host.doc.borrow_mut(), Document::new());
    }

    // Hydrate lazy images (data-src attributes, picture[data-lazy] with a
    // noscript sibling) the way page scripts would, before image selection
    // and layout. Idempotent, so re-renders are safe.
    let hydrated = donnatella_render::hydrate_lazy_pictures(&mut doc);
    if hydrated > 0 {
        eprintln!("[{hydrated} lazy pictures hydrated]");
    }

    if let Some(png) = render {
        let page_url = doc.url.clone().unwrap_or_default();
        let mut css = scripted_css.unwrap_or_else(|| {
            donnatella_render::collect_author_css_with_request(&doc, viewport, &|url, cors| {
                let resource = fetch_stylesheet_for_page(&page_url, url, &doc.policy, cors, doc.policy.sandboxed_origin());
                if resource.is_none() {
                    eprintln!("[css fetch {url} failed]");
                }
                resource
            })
        });
        if let Some(f) = css_file {
            match std::fs::read_to_string(&f) {
                Ok(s) => css.push_str(&s),
                Err(e) => {
                    eprintln!("error: cannot read css {}: {}", f, e);
                    return ExitCode::from(1);
                }
            }
        }
        // Register fonts before measuring the content width for sizes=auto.
        let nfonts = donnatella_render::webfont::install_webfonts_with_policy(&css, doc.url.as_deref(), &doc.policy, &|u| {
            let client = donnatella_net::Client {
                policy: donnatella_net::ResourcePolicy::default().for_document(&page_url)
                    .with_csp(&doc.policy).destination("font-src"),
                cookies: Some(store()),
                ..Default::default()
            };
            donnatella_render::webfont::fetch_font(&client, &page_url, &map_url(u))
        });
        eprintln!("[{} webfonts installed]", nfonts);
        let metrics = donnatella_render::PangoMetrics::new();
        // fetch + decode <img> resources (http(s), file, data: URIs)
        if !run_scripts || !scripting {
            for (_, (url, options)) in donnatella_render::image_preloads(&doc, viewport) {
                let _ = load_image(&url, options);
            }
        }
        let sources = donnatella_render::select_images_for_layout(&doc, &css, viewport, &metrics);
        let mut images = donnatella_render::load_selected_image_requests(&sources, &|source| load_image(&source.url, source.options).map(|resource| resource.image));
        images.extend(blob_images);
        let unavailable = donnatella_render::image::unavailable_images(&doc, &images);
        images.extend(canvas_bitmaps.into_iter().map(|(node, bitmap)| {
            (node, donnatella_render::Image::from_rgba(bitmap.width, bitmap.height, bitmap.rgba))
        }));
        let page_styles = donnatella_layout::style_page_for_layout(&doc, &css, width, viewport.height, &metrics);
        for (el, img) in donnatella_render::collect_styled_background_images(&doc, &page_styles.elements, &|u| {
            fetch_for_page(&page_url, u, &doc.policy, "img-src").map(|r| r.body)
        }) {
            images.entry(el).or_insert(img);
        }
        eprintln!("[{} images decoded]", images.len());
        let posters = donnatella_render::load_selected_images(
            &donnatella_render::select_video_posters(&doc), &image_loader,
        );
        let mut element_sizes = donnatella_render::image_intrinsic_sizes(&images, &sources);
        element_sizes.retain(|&node, _| !doc.is_html_element(node, "video"));
        element_sizes.extend(posters.iter().map(|(&node, poster)| (node, poster.natural_size())));
        let (tree, markers) = donnatella_render::layout_styled_page(
            &doc,
            &page_styles,
            width,
            viewport_height.map(f64::from),
            &metrics,
            &element_sizes,
            &unavailable,
            &Default::default(),
            &Default::default(),
            &|u| fetch_for_page(&page_url, u, &doc.policy, "img-src").map(|r| r.body),
        );
        // cairo image surfaces max out at 32767px — clamp (bottom is clipped)
        let height = viewport_height
            .map(|vh| vh.max(8).min(32000))
            .unwrap_or_else(|| {
                (donnatella_render::content_height(&tree).ceil() as i32)
                    .max(8)
                    .min(32000)
            });
        let resources = donnatella_render::ImageResources { elements: &images, markers: &markers, posters: &posters, text_ink: None, progress_position: None };
        match donnatella_render::render_to_png_with_resources(&png, width as i32, height, &tree, resources, &metrics) {
            Ok(()) => eprintln!(
                "[rendered {}x{} -> {} ({} bytes of layout, quirks {:?})]",
                width as i32,
                height,
                png,
                tree.root.height,
                doc.quirks_mode
            ),
            Err(e) => {
                eprintln!("error: render failed: {}", e);
                return ExitCode::from(1);
            }
        }
        return ExitCode::SUCCESS;
    }

    if serialize {
        print!("{}", serialize_document(&doc));
    } else {
        print!("{}", debug_tree(&doc));
        eprintln!(
            "[quirks: {:?}, nodes: {}]",
            doc.quirks_mode,
            doc.node_count()
        );
    }
    ExitCode::SUCCESS
}
