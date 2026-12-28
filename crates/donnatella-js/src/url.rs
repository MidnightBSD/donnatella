//! The `URL` and `URLSearchParams` globals: a script (`url.js`) over the
//! `url` crate, which follows the WHATWG URL standard.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{Context, JsData, JsResult, JsString, JsValue, NativeFunction, Source, js_string};
use encoding_rs::{Encoding, EncoderResult, UTF_8};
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

/// Encode a query in a document's character set, writing what it cannot hold
/// as a percent-encoded numeric character reference.
fn encode_query(encoding: &'static Encoding, query: &str) -> Vec<u8> {
    let mut encoder = encoding.new_encoder();
    let (mut out, mut rest) = (Vec::with_capacity(query.len() + 16), query);
    loop {
        out.reserve(rest.len() + 16);
        let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(rest, &mut out, true);
        rest = &rest[read..];
        match result {
            EncoderResult::InputEmpty => return out,
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(c) => out.extend(format!("%26%23{}%3B", u32::from(c)).bytes()),
        }
    }
}

/// Gives a closure the signature the parser's encoding override needs.
fn query_encoder<F: Fn(&str) -> Cow<'_, [u8]>>(encode: F) -> F {
    encode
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
        Some(_) => Encoding::for_label(argument(args, 2, ctx)?.as_bytes())
            .map(Encoding::output_encoding)
            .filter(|&encoding| encoding != UTF_8),
        None => None,
    };
    let encode = encoding.map(|encoding| {
        query_encoder(move |query: &str| Cow::Owned(encode_query(encoding, query)))
    });
    let encode = encode.as_ref().map(|encode| encode as &dyn Fn(&str) -> Cow<'_, [u8]>);
    let options = Url::options().base_url(base.as_ref()).encoding_override(encode);
    Ok(match options.parse(&input) {
        Ok(url) => parts(&url, ctx),
        Err(url::ParseError::IdnaError) => mask_punycode(&input)
            .and_then(|masked| options.parse(&masked).ok())
            .map_or_else(JsValue::null, |url| unmasked_parts(&url, ctx)),
        Err(_) => JsValue::null(),
    })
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
