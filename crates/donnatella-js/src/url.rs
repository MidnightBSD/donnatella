//! The `URL` and `URLSearchParams` globals: a script (`url.js`) over the
//! network stack's URL parser.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsData, JsResult, JsString, JsValue, NativeFunction, Source, js_string};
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
    let text =
        |value: &JsValue, ctx: &mut Context| value.to_string(ctx).map(|s| s.to_std_string_lossy());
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
        part.as_ref()
            .map_or_else(String::new, |part| format!("{prefix}{}", encode(part)))
    };
    // `data:` payloads are opaque and kept as written
    let path = if url.scheme == "data" {
        url.path.clone()
    } else {
        encode(&url.path)
    };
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

#[derive(Trace, Finalize, JsData)]
struct HyperlinkAccessor(JsObject);

pub(crate) fn hyperlink(
    href: &str,
    base: &str,
    property: &str,
    value: Option<JsString>,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let accessor = ctx
        .realm().host_defined().get::<HyperlinkAccessor>()
        .expect("URL support installed")
        .0
        .clone();
    let mut args = vec![
        JsString::from(href).into(),
        JsString::from(base).into(),
        JsString::from(property).into(),
    ];
    args.extend(value.map(JsValue::from));
    accessor.call(&JsValue::undefined(), &args, ctx)
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let parser =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(parse)).build();
    let define = ctx.eval(Source::from_bytes(include_str!("url.js")))?;
    let define = define.as_callable().expect("URL initializer");
    let accessor = define.call(&JsValue::undefined(), &[parser.into()], ctx)?;
    ctx.realm().host_defined_mut().insert(HyperlinkAccessor(
        accessor.as_callable().expect("hyperlink accessor"),
    ));
    Ok(())
}
