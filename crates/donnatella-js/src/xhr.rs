//! `XMLHttpRequest`, restricted to the page's own origin.
//!
//! A request is sent from a timer task, so it completes after the calling
//! script has returned; the page's script thread waits for the response.

use std::rc::Rc;
use std::sync::Arc;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsObject, JsResult, JsString, JsValue, NativeFunction, Source};

use crate::bindings::Cap;
use crate::host::DomHost;

/// A request a script asked for. The URL is absolute and same-origin.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ScriptResponse {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub type Requester = Box<dyn Fn(&ScriptRequest) -> Option<ScriptResponse>>;

/// A requester that uses the network the way `client` is set up to.
pub fn network_requester(client: donnatella_net::Client) -> Requester {
    Box::new(move |request| {
        let response = donnatella_net::request_same_origin(
            &client, &request.method, &request.url, &request.headers, &request.body,
        ).ok()?;
        Some(ScriptResponse {
            url: response.final_url.to_string(),
            status: response.status,
            status_text: response.reason,
            headers: response.headers,
            body: response.body,
        })
    })
}

/// Headers the browser controls; scripts may not set them.
fn forbidden_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("proxy-") || name.starts_with("sec-") || matches!(name.as_str(),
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
    if !base.same_http_origin(&url) {
        return None;
    }
    request.url = url.to_string();
    request.method = request.method.to_ascii_uppercase();
    if !matches!(request.method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return None;
    }
    // checked first, so a malformed name cannot slip past the list below
    if !request.headers.iter().all(|(name, value)| valid_header(name, value)) {
        return None;
    }
    request.headers.retain(|(name, _)| !forbidden_header(name));
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        let port = url.port_or_default().filter(|&port| port != if url.scheme() == "https" { 443 } else { 80 });
        let host = url.host_str();
        let port = port.map(|port| format!(":{port}")).unwrap_or_default();
        request.headers.push(("Origin".into(), format!("{}://{host}{port}", url.scheme())));
    } else {
        request.body.clear();
    }
    Some(request)
}

fn text(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(value.to_string(ctx)?.to_std_string_lossy())
}

/// `send(method, url, [name, value, …], body)` → response object or null.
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
    let request = ScriptRequest {
        method: text(&argument(0), ctx)?,
        url: text(&argument(1), ctx)?,
        headers,
        body: if body.is_null_or_undefined() { Vec::new() } else { text(&body, ctx)?.into_bytes() },
    };
    let document_url = cap.host.doc.borrow().url.clone();
    let Some(request) = document_url.and_then(|url| prepare(&url, request)) else {
        cap.host.push_console("error", "XMLHttpRequest blocked: only same-origin HTTP(S) requests are supported".into());
        return Ok(JsValue::null());
    };
    let response = cap.host.requester.borrow().as_ref().and_then(|requester| requester(&request));
    let Some(response) = response else { return Ok(JsValue::null()) };
    let headers: String = response.headers.iter()
        // script must not see cookies, HttpOnly ones included
        .filter(|(name, _)| !name.to_ascii_lowercase().starts_with("set-cookie"))
        .map(|(name, value)| format!("{}: {value}\r\n", name.to_ascii_lowercase()))
        .collect();
    let body = String::from_utf8_lossy(&response.body);
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("url"), JsString::from(response.url.as_str()), Attribute::all())
        .property(js_string!("status"), response.status, Attribute::all())
        .property(js_string!("statusText"), JsString::from(response.status_text.as_str()), Attribute::all())
        .property(js_string!("headers"), JsString::from(headers.as_str()), Attribute::all())
        .property(js_string!("body"), JsString::from(body.as_ref()), Attribute::all())
        .build()
        .into())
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
    this._change(1);
  };
  proto.setRequestHeader = function (name, value) { this._headers.push(String(name), String(value)); };
  proto.overrideMimeType = function () {};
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
  proto.send = function (body) {
    var xhr = this, token = {};
    xhr._pending = token;
    var run = function () {
      if (xhr._pending !== token) { return; }
      xhr._pending = null;
      var headers = xhr._headers;
      if (body !== undefined && body !== null &&
          !headers.some(function (h, i) { return i % 2 === 0 && h.toLowerCase() === 'content-type'; })) {
        headers = headers.concat(['Content-Type', 'text/plain;charset=UTF-8']);
      }
      var result = send(xhr._method, xhr._url, headers, body);
      if (result === null) {
        if (xhr._sync) {
          xhr.readyState = 4;
          throw new global.DOMException('The request failed', 'NetworkError');
        }
        xhr._change(4); xhr._fire('error'); xhr._fire('loadend');
        return;
      }
      xhr.status = result.status; xhr.statusText = result.statusText;
      xhr.responseURL = result.url; xhr._response = result.headers;
      xhr.responseText = result.body;
      xhr.response = result.body;
      if (xhr.responseType === 'json') {
        try { xhr.response = JSON.parse(result.body); } catch (error) { xhr.response = null; }
      }
      if (!xhr._sync) { xhr._change(2); }
      xhr._change(4); xhr._fire('load'); xhr._fire('loadend');
    };
    if (xhr._sync) { run(); } else { setTimeout(run, 0); }
  };
  proto.abort = function () {
    var active = this._pending !== null && this._pending !== undefined;
    this._pending = null; this.status = 0;
    if (active) { this._change(4); this._fire('abort'); this._fire('loadend'); }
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
    let send = NativeFunction::from_copy_closure_with_captures(send, Cap { host: host.clone() });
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

    fn with_header(name: &str, value: &str) -> Option<ScriptRequest> {
        prepare("https://example.test/", ScriptRequest {
            method: "GET".into(),
            url: "/a".into(),
            headers: vec![(name.into(), value.into())],
            body: Vec::new(),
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
    }
}
