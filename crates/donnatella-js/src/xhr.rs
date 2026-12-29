//! `XMLHttpRequest`, which `fetch` is built on.
//!
//! Requests run on worker threads, so scripts and painting go on while a
//! server takes its time; `JsEngine::pump_timers` delivers the responses.
//! Other origins are reached under the rules of CORS, which
//! `donnatella_net::request_for_script` enforces.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use boa_engine::object::builtins::{AlignedVec, JsArrayBuffer, JsUint8Array};
use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsObject, JsResult, JsString, JsValue, NativeFunction, Source};
pub use donnatella_net::Credentials;

use crate::bindings::Cap;
use crate::host::DomHost;

/// Requests of one page that run at the same time.
const WORKERS: usize = 6;

/// A request a script asked for. Both URLs are absolute.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The page that asks.
    pub page: String,
    pub opaque_origin: bool,
    pub credentials: Credentials,
    /// `fetch`'s referrer: the page's if `None`, nothing if empty.
    pub referrer: Option<String>,
    /// `fetch`'s referrer policy; empty leaves the client's.
    pub referrer_policy: String,
    /// Answer with a redirect response instead of following it.
    pub manual_redirect: bool,
    pub same_origin_only: bool,
}

#[derive(Debug, Clone)]
pub struct ScriptResponse {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Performs a request; called on a worker thread.
pub type Requester = Arc<dyn Fn(&ScriptRequest) -> Option<ScriptResponse> + Send + Sync>;

/// A requester that uses the network the way `client` is set up to.
pub fn network_requester(client: donnatella_net::Client) -> Requester {
    Arc::new(move |request| {
        let url = donnatella_net::Url::parse(&request.url).ok()?;
        let page = donnatella_net::Url::parse(&request.page).ok()?;
        // the page thread's referrer is not known on this one
        let referrer = request.referrer.clone().unwrap_or_else(|| request.page.clone());
        let referrer_policy = if referrer.is_empty() {
            donnatella_net::ReferrerPolicy::NoReferrer
        } else {
            donnatella_net::ReferrerPolicy::parse(&request.referrer_policy).unwrap_or(client.referrer_policy)
        };
        let client = donnatella_net::Client {
            referer: Some(referrer),
            referrer_policy,
            manual_redirect: request.manual_redirect,
            ..client.clone()
        };
        let response = donnatella_net::request_for_script(&client, &donnatella_net::PageRequest {
            method: &request.method,
            url: &url,
            headers: &request.headers,
            body: &request.body,
            page: &page,
            opaque_origin: request.opaque_origin,
            credentials: request.credentials,
            same_origin_only: request.same_origin_only,
        }).ok()?;
        // a redirect that was asked not to be followed tells the script nothing:
        // not where it leads, nor what the server sent with it. Status 0 is how
        // `fetch` knows it apart. Filtered here, out of the page's reach.
        if request.manual_redirect && response.is_redirect() {
            return Some(ScriptResponse {
                url: request.url.clone(),
                status: 0,
                status_text: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            });
        }
        Some(ScriptResponse {
            url: response.final_url.to_string(),
            status: response.status,
            status_text: response.reason,
            headers: response.headers,
            body: response.body,
        })
    })
}

struct Job {
    requester: Requester,
    request: ScriptRequest,
    reply: Sender<Option<ScriptResponse>>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    workers: usize,
}

/// The requests a page is waiting for, each with the function to call.
#[derive(Default)]
pub(crate) struct Requests {
    queue: Arc<Mutex<Queue>>,
    waiting: Vec<(Receiver<Option<ScriptResponse>>, JsValue)>,
}

impl Drop for Requests {
    fn drop(&mut self) {
        // what has not been sent yet is of no use without the page
        lock(&self.queue).jobs.clear();
    }
}

impl Requests {
    pub(crate) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    fn start(&mut self, requester: Requester, request: ScriptRequest, callback: JsValue) {
        let (reply, response) = channel();
        self.waiting.push((response, callback));
        let mut queue = lock(&self.queue);
        queue.jobs.push_back(Job { requester, request, reply });
        if queue.workers < WORKERS {
            let shared = self.queue.clone();
            // without a thread, a later request's worker takes the job
            if std::thread::Builder::new().name("script-request".into()).spawn(move || work(&shared)).is_ok() {
                queue.workers += 1;
            }
        }
    }

    /// Take the requests that have finished.
    fn finished(&mut self) -> Vec<(Option<ScriptResponse>, JsValue)> {
        let mut finished = Vec::new();
        self.waiting.retain(|(response, callback)| {
            let response = match response.try_recv() {
                Ok(response) => response,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => None,
            };
            finished.push((response, callback.clone()));
            false
        });
        finished
    }
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

fn work(queue: &Mutex<Queue>) {
    loop {
        let job = {
            let mut queue = lock(queue);
            let Some(job) = queue.jobs.pop_front() else {
                queue.workers -= 1;
                return;
            };
            job
        };
        // a request that panics fails; the worker goes on
        let run = std::panic::AssertUnwindSafe(|| (job.requester)(&job.request));
        let _ = job.reply.send(std::panic::catch_unwind(run).unwrap_or(None));
    }
}

/// Give finished requests to their scripts. Returns how many there were.
pub(crate) fn pump(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<usize> {
    let finished = host.requests.borrow_mut().finished();
    let count = finished.len();
    for (response, callback) in finished {
        if host.retired.get() {
            continue;
        }
        let response = match response {
            Some(response) => response_object(&response, ctx),
            None => JsValue::null(),
        };
        if let Some(callback) = callback.as_callable() {
            if let Err(error) = callback.call(&JsValue::undefined(), &[response], ctx) {
                crate::report_error(host, ctx, &error);
            }
            ctx.run_jobs()?;
        }
    }
    Ok(count)
}

/// Headers the browser controls; scripts may not set them.
fn forbidden_header(name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    // a method override must not smuggle in a forbidden method
    let overrides = matches!(name.as_str(), "x-http-method-override" | "x-http-method" | "x-method-override")
        && value.split(',').map(str::trim).any(|method| {
            ["connect", "trace", "track"].iter().any(|forbidden| method.eq_ignore_ascii_case(forbidden))
        });
    overrides || name.starts_with("proxy-") || name.starts_with("sec-") || matches!(name.as_str(),
        "accept-charset" | "accept-encoding" | "access-control-request-headers"
        | "access-control-request-method" | "connection" | "content-length" | "cookie"
        | "cookie2" | "date" | "dnt" | "expect" | "host" | "keep-alive" | "origin"
        | "referer" | "set-cookie" | "te" | "trailer" | "transfer-encoding" | "upgrade"
        | "user-agent" | "via")
}

/// A header name must be a token and a value must stay on its line.
fn valid_header(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        && !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
}

/// Resolve and check a script's request against the document's URL.
fn prepare(document_url: &str, mut request: ScriptRequest) -> Option<ScriptRequest> {
    let base = donnatella_net::Url::parse(document_url).ok()?;
    let url = base.join(&request.url).ok()?;
    if ![&base, &url].iter().all(|url| matches!(url.scheme(), "http" | "https")) {
        return None;
    }
    request.url = url.to_string();
    // a page may name only its own origin's URLs as the referrer; anything else
    // falls back to the page's. Checked here, out of page script's reach.
    let opaque = request.opaque_origin;
    request.referrer = request.referrer.take().filter(|referrer| {
        referrer.is_empty()
            || (!opaque
                && referrer.bytes().all(|byte| byte.is_ascii_graphic())
                && donnatella_net::Url::parse(referrer).is_ok_and(|claimed| base.same_http_origin(&claimed)))
    });
    request.method = request.method.to_ascii_uppercase();
    if !matches!(request.method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return None;
    }
    // checked first, so a malformed name cannot slip past the list below
    if !request.headers.iter().all(|(name, value)| valid_header(name, value)) {
        return None;
    }
    // the one check page script cannot get around, for fetch and XHR alike
    request.headers.retain(|(name, value)| !forbidden_header(name, value));
    if matches!(request.method.as_str(), "GET" | "HEAD") {
        request.body.clear();
    }
    Some(request)
}

fn text(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(value.to_string(ctx)?.to_std_string_lossy())
}

/// `send(method, url, [name, value, …], body, credentials, sameOriginOnly,
/// callback, synchronous)` → whether the request was started. The callback gets
/// a response object, or null after a failure; when synchronous, before `send`
/// returns.
fn send(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult<JsValue> {
    let argument = |index: usize| args.get(index).cloned().unwrap_or_default();
    let mut headers = Vec::new();
    if let Some(list) = argument(2).as_object() {
        let length = list.get(js_string!("length"), ctx)?.to_u32(ctx)?;
        for index in (0..length.min(200)).step_by(2) {
            let name = list.get(index, ctx)?;
            let value = list.get(index + 1, ctx)?;
            headers.push((text(&name, ctx)?, text(&value, ctx)?));
        }
    }
    let body = argument(3);
    let document_url = cap.host.doc.borrow().url.clone().unwrap_or_default();
    let request = ScriptRequest {
        method: text(&argument(0), ctx)?,
        url: text(&argument(1), ctx)?,
        headers,
        body: body_bytes(&body, ctx)?,
        page: document_url.clone(),
        opaque_origin: cap.host.opaque_origin.get(),
        credentials: match text(&argument(4), ctx)?.as_str() {
            "include" => Credentials::Include,
            "omit" => Credentials::Omit,
            _ => Credentials::SameOrigin,
        },
        same_origin_only: argument(5).to_boolean(),
        referrer: match argument(8) {
            value if value.is_null_or_undefined() => None,
            value => Some(text(&value, ctx)?),
        },
        referrer_policy: match argument(9) {
            value if value.is_null_or_undefined() => String::new(),
            value => text(&value, ctx)?,
        },
        manual_redirect: argument(10).to_boolean(),
    };
    let Some(request) = prepare(&document_url, request) else {
        cap.host.push_console("error", "XMLHttpRequest blocked: only well-formed HTTP(S) requests are supported".into());
        return Ok(false.into());
    };
    let Some(requester) = cap.host.requester.borrow().clone() else { return Ok(false.into()) };
    if argument(7).to_boolean() {
        let response = requester(&request).map_or_else(JsValue::null, |response| response_object(&response, ctx));
        if let Some(callback) = argument(6).as_callable() {
            callback.call(&JsValue::undefined(), &[response], ctx)?;
        }
        return Ok(true.into());
    }
    cap.host.requests.borrow_mut().start(requester, request, argument(6));
    Ok(true.into())
}

/// A request body: the bytes of a `Uint8Array`, or a string's UTF-8.
fn body_bytes(body: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    if body.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    if let Some(view) = body.as_object().and_then(|object| JsUint8Array::from_object(object).ok()) {
        let length = view.length(ctx)?;
        return (0..length).map(|index| view.get(index, ctx)?.to_uint8(ctx)).collect();
    }
    Ok(text(body, ctx)?.into_bytes())
}

fn response_object(response: &ScriptResponse, ctx: &mut Context) -> JsValue {
    let headers: String = response.headers.iter()
        // script must not see cookies, HttpOnly ones included
        .filter(|(name, _)| !name.to_ascii_lowercase().starts_with("set-cookie"))
        .map(|(name, value)| format!("{}: {value}\r\n", name.to_ascii_lowercase()))
        .collect();
    let data = AlignedVec::from_iter(0, response.body.iter().copied());
    let bytes = JsArrayBuffer::from_byte_block(data, ctx)
        .and_then(|buffer| JsUint8Array::from_array_buffer(buffer, ctx))
        .map_or_else(|_| JsValue::null(), JsValue::from);
    ObjectInitializer::new(ctx)
        .property(js_string!("url"), JsString::from(response.url.as_str()), Attribute::all())
        .property(js_string!("status"), response.status, Attribute::all())
        .property(js_string!("statusText"), JsString::from(response.status_text.as_str()), Attribute::all())
        .property(js_string!("headers"), JsString::from(headers.as_str()), Attribute::all())
        .property(js_string!("bytes"), bytes, Attribute::all())
        .build()
        .into()
}

const PRELUDE: &str = r#"(function (global, send) {
  function XMLHttpRequest() {
    this.readyState = 0; this.status = 0; this.statusText = '';
    this.responseText = ''; this.response = ''; this.responseType = '';
    this.responseURL = ''; this.timeout = 0; this.withCredentials = false;
    this._listeners = {}; this._headers = []; this._response = '';
  }
  var states = ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'];
  states.forEach(function (name, value) {
    XMLHttpRequest[name] = XMLHttpRequest.prototype[name] = value;
  });
  var proto = XMLHttpRequest.prototype;
  proto.open = function (method, url, async) {
    if (arguments.length < 2) { throw new TypeError('open requires a method and a URL'); }
    try { new global.URL(String(url), global.document.baseURI); }
    catch (error) { throw new global.DOMException('Invalid URL', 'SyntaxError'); }
    this._sync = arguments.length > 2 && !async;
    this._method = String(method); this._url = String(url); this._headers = [];
    this._pending = null; this.status = 0; this.responseText = this.response = '';
    this._bytes = null;
    this._change(1);
  };
  proto.setRequestHeader = function (name, value) {
    if (arguments.length < 2) { throw new TypeError('setRequestHeader requires a name and a value'); }
    name = String(name); value = String(value);
    if (/[^\x00-\xff]/.test(name + value)) { throw new TypeError('A header is not a byte string'); }
    if (this.readyState !== 1 || this._pending) {
      throw new global.DOMException('The request is not open', 'InvalidStateError');
    }
    value = value.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(name) || /[\0\r\n]/.test(value)) {
      throw new global.DOMException('Not a valid header', 'SyntaxError');
    }
    this._headers.push(name, value);
  };
  // the response as a document, parsed when first asked for
  var documentOf = function (xhr) {
    if (xhr._xml === undefined) {
      var essence = xhr._mime.split(';')[0].trim().toLowerCase();
      var type = essence === '' || /^(text|application)\/xml$|\+xml$/.test(essence) ? 'application/xml'
        : essence === 'text/html' && xhr.responseType === 'document' ? 'text/html' : null;
      var parsed = type ? new global.DOMParser().parseFromString(xhr.responseText, type) : null;
      xhr._xml = parsed && !parsed.getElementsByTagName('parsererror').length ? parsed : null;
    }
    return xhr._xml;
  };
  Object.defineProperty(proto, 'responseXML', {
    get: function () {
      if (this.responseType !== '' && this.responseType !== 'document') {
        throw new global.DOMException('The response is not a document', 'InvalidStateError');
      }
      return this.readyState === 4 && this._bytes ? documentOf(this) : null;
    },
    enumerable: true, configurable: true
  });
  proto.overrideMimeType = function (mime) {
    if (this.readyState === 3 || this.readyState === 4) {
      throw new global.DOMException('The response is already arriving', 'InvalidStateError');
    }
    mime = String(mime);
    this._override = /^\s*[!#$%&'*+\-.^_`|~0-9A-Za-z]+\/[!#$%&'*+\-.^_`|~0-9A-Za-z]+\s*(;|$)/.test(mime)
      ? mime.trim() : 'application/octet-stream';
  };
  proto.addEventListener = function (type, listener) {
    (this._listeners[type] = this._listeners[type] || []).push(listener);
  };
  proto.removeEventListener = function (type, listener) {
    this._listeners[type] = (this._listeners[type] || []).filter(function (l) { return l !== listener; });
  };
  proto._fire = function (type) {
    var event = { type: type, target: this, currentTarget: this };
    var handlers = [this['on' + type]].concat(this._listeners[type] || []);
    for (var i = 0; i < handlers.length; i++) {
      if (typeof handlers[i] === 'function') {
        try { handlers[i].call(this, event); } catch (error) { console.error('Uncaught ' + error); }
      }
    }
  };
  proto._change = function (state) { this.readyState = state; this._fire('readystatechange'); };
  proto._fail = function (type) {
    this._pending = null; this.status = 0;
    this._change(4); this._fire(type); this._fire('loadend');
  };
  proto.send = function (body) {
    var xhr = this, token = {}, active = function () { return xhr._pending === token; };
    xhr._pending = token;
    var hasType = function () {
      return xhr._headers.some(function (h, i) { return i % 2 === 0 && h.toLowerCase() === 'content-type'; });
    };
    var run = function () {
      if (!active()) { return; }
      var headers = xhr._headers;
      var type = null;
      if (body !== undefined && body !== null) {
        // bytes go as they are, named only by a Blob that has a type
        if (body instanceof ArrayBuffer) { body = new Uint8Array(body.slice(0)); }
        else if (ArrayBuffer.isView(body)) {
          body = new Uint8Array(body.buffer.slice(body.byteOffset, body.byteOffset + body.byteLength));
        } else if (global.Blob && body instanceof global.Blob) {
          type = body.type || null;
          if (!xhr._sync) {
            var blob = body;
            blob.arrayBuffer().then(function (buffer) {
              if (active()) { body = new Uint8Array(buffer); run(); }
            });
            if (type && !hasType()) { xhr._headers = headers.concat(['Content-Type', type]); }
            return;
          }
        } else if (!(body instanceof Uint8Array)) {
          type = global.URLSearchParams && body instanceof global.URLSearchParams
            ? 'application/x-www-form-urlencoded;charset=UTF-8' : 'text/plain;charset=UTF-8';
        }
      }
      if (type && !hasType()) { headers = headers.concat(['Content-Type', type]); }
      var fail = function (type) {
        if (!xhr._sync) { xhr._fail(type); return; }
        xhr._pending = null;
        xhr.readyState = 4;
        throw new global.DOMException('The request failed', 'NetworkError');
      };
      var done = function (result) {
        if (!active()) { return; }
        if (result === null) { fail('error'); return; }
        xhr.status = result.status; xhr.statusText = result.statusText;
        xhr.responseURL = result.url; xhr._response = result.headers;
        if (!xhr._sync) {
          xhr._change(2);
          // the handler may have given up on this request
          if (xhr.readyState !== 2 || !active()) { return; }
        }
        xhr._pending = null;
        var mime = /(^|\n)content-type:([^\r\n]*)/.exec(result.headers);
        mime = mime ? mime[2].trim() : '';
        var label = /;\s*charset="?([^";\s]+)/i;
        var charset = (xhr._override && label.exec(xhr._override)) || label.exec(mime);
        mime = xhr._override || mime;
        var decoded;
        try { decoded = new TextDecoder(charset ? charset[1] : 'utf-8').decode(result.bytes); }
        catch (error) { decoded = new TextDecoder().decode(result.bytes); }
        xhr._bytes = result.bytes;
        xhr._mime = mime;
        xhr._xml = undefined;
        xhr.responseText = decoded;
        xhr.response = decoded;
        if (xhr.responseType === 'json') {
          try { xhr.response = JSON.parse(new TextDecoder().decode(result.bytes)); } catch (error) { xhr.response = null; }
        } else if (xhr.responseType === 'arraybuffer') {
          xhr.response = result.bytes.slice().buffer;
        } else if (xhr.responseType === 'blob') {
          xhr.response = new global.Blob([result.bytes], { type: (mime || 'text/xml').toLowerCase() });
        } else if (xhr.responseType === 'document') {
          xhr.response = documentOf(xhr);
        }
        xhr._change(4); xhr._fire('load'); xhr._fire('loadend');
      };
      var credentials = xhr._credentials || (xhr.withCredentials ? 'include' : 'same-origin');
      var started = send(xhr._method, xhr._url, headers, body, credentials, !!xhr._sameOriginOnly, done, xhr._sync,
        xhr._referrer, xhr._referrerPolicy, !!xhr._manualRedirect);
      if (!started) { fail('error'); return; }
      if (!xhr._sync && xhr.timeout > 0) {
        setTimeout(function () { if (active()) { fail('timeout'); } }, xhr.timeout);
      }
    };
    if (xhr._sync) { run(); } else { setTimeout(run, 0); }
  };
  proto.abort = function () {
    if (this._pending !== null && this._pending !== undefined) { this._fail('abort'); }
    this._pending = null; this.status = 0;
    this.readyState = 0;
  };
  proto.getAllResponseHeaders = function () { return this._response; };
  proto.getResponseHeader = function (name) {
    var prefix = String(name).toLowerCase() + ': ';
    var found = this._response.split('\r\n').filter(function (line) { return line.indexOf(prefix) === 0; });
    return found.length ? found.map(function (line) { return line.slice(prefix.length); }).join(', ') : null;
  };
  global.XMLHttpRequest = XMLHttpRequest;
})"#;

pub(crate) fn install(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    let send = NativeFunction::from_copy_closure_with_captures(send, Cap {
        host: host.clone(), template_depth: 0, document_node: donnatella_dom::DOCUMENT_NODE,
    });
    let send: JsObject = boa_engine::object::FunctionObjectBuilder::new(ctx.realm(), send).build().into();
    let prelude = ctx.eval(Source::from_bytes(PRELUDE))?;
    if let Some(prelude) = prelude.as_callable() {
        let global = ctx.global_object();
        prelude.call(&JsValue::undefined(), &[global.into(), send.into()], ctx)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfollowed_redirect_tells_the_script_nothing() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).unwrap();
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /token?secret=1\r\nX-Secret: 2\r\n\
                Content-Length: 6\r\nConnection: close\r\n\r\nsecret").unwrap();
        });
        let request = ScriptRequest {
            url: format!("{origin}/from"),
            method: "GET".into(),
            headers: Vec::new(),
            body: Vec::new(),
            credentials: Credentials::SameOrigin,
            referrer: None,
            referrer_policy: String::new(),
            manual_redirect: true,
            same_origin_only: false,
            page: format!("{origin}/page"),
            opaque_origin: false,
        };
        let response = network_requester(donnatella_net::Client::default())(&request).unwrap();
        server.join().unwrap();
        assert_eq!((response.status, response.url), (0, format!("{origin}/from")));
        assert!(response.status_text.is_empty() && response.headers.is_empty() && response.body.is_empty());
    }

    #[test]
    fn only_the_pages_own_origin_can_be_named_as_referrer() {
        let sent = |referrer: &str, opaque_origin: bool| {
            let request = ScriptRequest {
                method: "GET".into(),
                url: "https://other.test/".into(),
                headers: Vec::new(),
                body: Vec::new(),
                page: "https://example.test/".into(),
                opaque_origin,
                credentials: Credentials::SameOrigin,
                same_origin_only: false,
                referrer: Some(referrer.into()),
                referrer_policy: "unsafe-url".into(),
                manual_redirect: false,
            };
            prepare("https://example.test/page", request).unwrap().referrer
        };
        assert_eq!(sent("https://example.test/a", false).as_deref(), Some("https://example.test/a"));
        assert_eq!(sent("", false).as_deref(), Some(""));
        assert_eq!(sent("https://victim.test/a", false), None);
        assert_eq!(sent("http://example.test/a", false), None);
        assert_eq!(sent("https://example.test/a\r\nX-Injected: 1", false), None);
        assert_eq!(sent("https://example.test/a", true), None);
    }

    fn with_header(name: &str, value: &str) -> Option<ScriptRequest> {
        prepare("https://example.test/", ScriptRequest {
            method: "GET".into(),
            url: "/a".into(),
            headers: vec![(name.into(), value.into())],
            body: Vec::new(),
            page: "https://example.test/".into(),
            opaque_origin: false,
            credentials: Credentials::SameOrigin,
            referrer: None,
            referrer_policy: String::new(),
            manual_redirect: false,
            same_origin_only: false,
        })
    }

    #[test]
    fn a_malformed_header_refuses_the_whole_request() {
        for (name, value) in [
            ("X\r\nCookie", "1"), ("Cookie ", "1"), ("Cookie:x", "1"), ("", "1"),
            ("X-A", "1\r\nCookie: forged"), ("X-A", "1\n"), ("X-A", "1\0"),
        ] {
            assert_eq!(with_header(name, value), None, "{name:?}: {value:?}");
        }
        assert_eq!(with_header("X-A", "a b").unwrap().headers.len(), 1);
        assert!(with_header("Cookie", "1").unwrap().headers.is_empty());
        assert!(with_header("X-Method-Override", "GET, trace").unwrap().headers.is_empty());
        assert_eq!(with_header("X-Method-Override", "PATCH").unwrap().headers.len(), 1);
    }
}
