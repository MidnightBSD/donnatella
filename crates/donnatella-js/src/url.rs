//! The `URL` and `URLSearchParams` globals: a script (`url.js`) over the
//! `url` crate, which follows the WHATWG URL standard.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsData, JsResult, JsString, JsValue, NativeFunction, Source, js_string};
use std::borrow::Cow;
use url::{Url, quirks};

fn argument(args: &[JsValue], index: usize, ctx: &mut Context) -> JsResult<String> {
    let value = args.get(index).cloned().unwrap_or_default();
    Ok(value.to_string(ctx)?.to_std_string_lossy())
}

/// `[protocol, username, password, hostname, port, pathname, search, hash,
/// href, origin, host]`, as the `URL` getters report them.
fn parts(url: &Url, ctx: &mut Context) -> JsValue {
    parts_with(url, |part| part.to_owned(), ctx)
}

fn parts_with(url: &Url, restore: impl Fn(&str) -> String, ctx: &mut Context) -> JsValue {
    let values = [
        quirks::protocol(url).to_string(),
        quirks::username(url).to_string(),
        quirks::password(url).to_string(),
        quirks::hostname(url).to_string(),
        quirks::port(url).to_string(),
        quirks::pathname(url).to_string(),
        quirks::search(url).to_string(),
        quirks::hash(url).to_string(),
        quirks::href(url).to_string(),
        quirks::origin(url),
        quirks::host(url).to_string(),
    ];
    let values = values.map(|part| JsValue::from(js_string!(restore(&part).as_str())));
    JsArray::from_iter(values, ctx).into()
}

/// `parse(input, base, encoding)`; null when either is not a URL. A link's
/// query is written in its document's `encoding`.
fn parse(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = argument(args, 0, ctx)?;
    let base = match args.get(1).filter(|value| !value.is_undefined()) {
        Some(_) => match Url::parse(&argument(args, 1, ctx)?) {
            Ok(url) => Some(url),
            Err(_) => return Ok(JsValue::null()),
        },
        None => None,
    };
    let encoding = match args.get(2).filter(|value| !value.is_undefined()) {
        Some(_) => donnatella_net::url::query_encoding_override(&argument(args, 2, ctx)?),
        None => None,
    };
    let encode = encoding.as_ref().map(|encode| encode as &dyn Fn(&str) -> Cow<'_, [u8]>);
    let options = Url::options().base_url(base.as_ref()).encoding_override(encode);
    let Some(input) = adjust_input(&input, base.as_ref()) else { return Ok(JsValue::null()) };
    Ok(match options.parse(&input) {
        Ok(url) => parts(&conform(url, &input, base.as_ref()), ctx),
        Err(url::ParseError::IdnaError) => mask_punycode(&input)
            .and_then(|masked| options.parse(&masked).ok())
            .map_or_else(JsValue::null, |url| unmasked_parts(&url, ctx)),
        Err(_) => JsValue::null(),
    })
}

fn has_scheme(input: &str) -> bool {
    input.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c) || "\t\n\r".contains(c))
    })
}

/// Cases the `url` crate reads differently from the standard, settled before
/// it sees them; `None` when the input is not a URL.
fn adjust_input<'a>(input: &'a str, base: Option<&Url>) -> Option<Cow<'a, str>> {
    let trimmed = input.trim_matches(|c: char| c <= ' ');
    let Some(base) = base.filter(|_| !has_scheme(trimmed)) else { return Some(input.into()) };
    // only a fragment can be resolved against an opaque path
    if base.cannot_be_a_base() && !trimmed.starts_with('#') {
        return None;
    }
    // any run of slashes introduces the host of a special URL
    let after = trimmed.trim_start_matches(['/', '\\']);
    if matches!(base.scheme(), "http" | "https" | "ws" | "wss" | "ftp") && trimmed.len() - after.len() > 2 {
        return Some(format!("//{after}").into());
    }
    Some(input.into())
}

/// Cases the `url` crate writes differently, settled in its result.
fn conform(mut url: Url, input: &str, base: Option<&Url>) -> Url {
    normalize_drive_letter(&mut url);
    // a `file:` base keeps its host for a path-only reference
    if let Some(host) = base.filter(|base| base.scheme() == "file").and_then(Url::host_str) {
        let slashes = input.chars().take_while(|c| matches!(c, '/' | '\\')).count();
        if url.scheme() == "file" && url.host_str().is_none() && slashes < 2 && !has_scheme(input) {
            let _ = url.set_host(Some(host));
        }
    }
    // the space before the query or fragment of an opaque path is encoded
    if url.cannot_be_a_base() {
        let path = &url[..url::Position::AfterPath];
        let rest = &url[url::Position::AfterPath..];
        if let Some(before) = path.strip_suffix(' ').filter(|_| !rest.is_empty()) {
            if let Ok(encoded) = Url::parse(&format!("{before}%20{rest}")) {
                return encoded;
            }
        }
    }
    url
}

/// The standard writes a `file:` URL's leading `C|` as `C:`; the `url` crate
/// leaves the bar.
fn normalize_drive_letter(url: &mut Url) {
    if url.scheme() != "file" {
        return;
    }
    let path = url.path();
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[1].is_ascii_alphabetic() && bytes[2] == b'|' && matches!(bytes.get(3), None | Some(b'/')) {
        let path = format!("{}:{}", &path[..2], &path[3..]);
        url.set_path(&path);
    }
}

/// The standard only lowercases a host that is already ASCII, while the `url`
/// crate also validates its `xn--` labels. Hide them from it.
fn mask_punycode(input: &str) -> Option<String> {
    let start = input.find("://")? + 3;
    let end = input[start..].find(['/', '\\', '?', '#']).map_or(input.len(), |length| start + length);
    let authority = input[start..end].to_ascii_lowercase();
    if !authority.is_ascii() || !authority.contains("xn--") || authority.contains("xq--") {
        return None;
    }
    Some(format!("{}{}{}", &input[..start], authority.replace("xn--", "xq--"), &input[end..]))
}

fn unmasked_parts(url: &Url, ctx: &mut Context) -> JsValue {
    // the mask is the length of what it hides, and only hosts and user names carry it
    parts_with(url, |part| part.replace("xq--", "xn--"), ctx)
}

/// `set(href, property, value)`: the parts after a setter, which leaves the
/// URL as it was when the value is unusable.
fn set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Ok(mut url) = Url::parse(&argument(args, 0, ctx)?) else {
        return Ok(JsValue::null());
    };
    let value = argument(args, 2, ctx)?;
    match argument(args, 1, ctx)?.as_str() {
        "protocol" => drop(quirks::set_protocol(&mut url, &value)),
        "username" => drop(quirks::set_username(&mut url, &value)),
        "password" => drop(quirks::set_password(&mut url, &value)),
        "host" => drop(quirks::set_host(&mut url, &value)),
        "hostname" => drop(quirks::set_hostname(&mut url, &value)),
        "port" => drop(quirks::set_port(&mut url, &value)),
        "pathname" => quirks::set_pathname(&mut url, &value),
        "search" => quirks::set_search(&mut url, &value),
        "hash" => quirks::set_hash(&mut url, &value),
        _ => {}
    }
    normalize_drive_letter(&mut url);
    Ok(parts(&url, ctx))
}

#[derive(Trace, Finalize, JsData)]
struct HyperlinkAccessor(JsObject);

pub(crate) fn hyperlink(
    href: &str,
    base: &str,
    property: &str,
    value: Option<JsString>,
    encoding: &str,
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
        JsString::from(encoding).into(),
    ];
    args.extend(value.map(JsValue::from));
    accessor.call(&JsValue::undefined(), &args, ctx)
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let parser =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(parse)).build();
    let setter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(set)).build();
    let define = ctx.eval(Source::from_bytes(include_str!("url.js")))?;
    let define = define.as_callable().expect("URL initializer");
    let accessor = define.call(&JsValue::undefined(), &[parser.into(), setter.into()], ctx)?;
    ctx.realm().host_defined_mut().insert(HyperlinkAccessor(
        accessor.as_callable().expect("hyperlink accessor"),
    ));
    Ok(())
}
