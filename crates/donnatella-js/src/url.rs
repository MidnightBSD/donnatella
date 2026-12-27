//! The `URL` and `URLSearchParams` globals: a script (`url.js`) over the
//! network stack's URL parser.

use boa_engine::object::builtins::JsArray;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{js_string, Context, JsResult, JsValue, NativeFunction, Source};
use donnatella_net::Url;

/// Percent-encode spaces, controls, non-ASCII and the characters that may not
/// appear raw in a URL component.
fn encode(component: &str) -> String {
    component
        .bytes()
        .map(|b| match b {
            0x21..=0x7e if !matches!(b, b'"' | b'<' | b'>' | b'`') => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn parse(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = |value: &JsValue, ctx: &mut Context| {
        value.to_string(ctx).map(|s| s.to_std_string_lossy())
    };
    let input = text(args.first().unwrap_or(&JsValue::undefined()), ctx)?;
    let base = match args.get(1).filter(|value| !value.is_undefined()) {
        Some(value) => match Url::parse(&text(value, ctx)?) {
            Ok(url) => Some(url),
            Err(_) => return Ok(JsValue::null()),
        },
        None => None,
    };
    let Ok(url) = Url::parse_with_base(&input, base.as_ref()) else {
        return Ok(JsValue::null());
    };
    let optional = |prefix: char, part: &Option<String>| {
        part.as_ref().map_or_else(String::new, |part| format!("{prefix}{}", encode(part)))
    };
    // `data:` payloads are opaque and kept as written
    let path = if url.scheme == "data" { url.path.clone() } else { encode(&url.path) };
    let parts = [
        format!("{}:", url.scheme),
        url.username.clone(),
        url.password.clone().unwrap_or_default(),
        url.host.clone().unwrap_or_default(),
        url.port.map_or_else(String::new, |port| port.to_string()),
        path,
        optional('?', &url.query),
        optional('#', &url.fragment),
    ];
    let values = parts.map(|part| JsValue::from(js_string!(part.as_str())));
    Ok(JsArray::from_iter(values, ctx).into())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let parser = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(parse)).build();
    let define = ctx.eval(Source::from_bytes(include_str!("url.js")))?;
    if let Some(define) = define.as_callable() {
        define.call(&JsValue::undefined(), &[parser.into()], ctx)?;
    }
    Ok(())
}
