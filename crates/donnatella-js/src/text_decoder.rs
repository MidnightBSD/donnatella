//! The decoders behind `TextDecoder`, for every encoding of the Encoding
//! standard.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string};
use encoding_rs::{Decoder, DecoderResult, Encoding};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Trace, Finalize)]
struct State {
    #[unsafe_ignore_trace]
    encoding: &'static Encoding,
    #[unsafe_ignore_trace]
    decoder: Rc<RefCell<Option<Decoder>>>,
    fatal: bool,
    ignore_bom: bool,
}

/// `decode(bytes, stream)`: a streaming call keeps an incomplete sequence for
/// the next one.
fn decode(_: &JsValue, args: &[JsValue], state: &State, ctx: &mut Context) -> JsResult<JsValue> {
    let mut bytes = Vec::new();
    if let Some(input) = args.first().filter(|input| !input.is_undefined()) {
        crate::blob::append_part(&mut bytes, input, false, ctx)?;
    }
    let stream = args.get(1).is_some_and(JsValue::to_boolean);
    let mut decoder = state.decoder.borrow_mut().take().unwrap_or_else(|| {
        if state.ignore_bom {
            state.encoding.new_decoder_without_bom_handling()
        } else {
            state.encoding.new_decoder_with_bom_removal()
        }
    });
    let too_long = || JsNativeError::range().with_message("The data is too long to decode");
    let capacity = decoder.max_utf8_buffer_length(bytes.len()).ok_or_else(too_long)?;
    let mut text = String::with_capacity(capacity);
    if state.fatal {
        let (result, _) = decoder.decode_to_string_without_replacement(&bytes, &mut text, !stream);
        if matches!(result, DecoderResult::Malformed(..)) {
            return Err(JsNativeError::typ().with_message("The encoded data was not valid").into());
        }
    } else {
        let _ = decoder.decode_to_string(&bytes, &mut text, !stream);
    }
    if stream {
        *state.decoder.borrow_mut() = Some(decoder);
    }
    Ok(JsString::from(text.as_str()).into())
}

/// `decoder(label, fatal, ignoreBOM)` returns `{ encoding, decode }`.
pub(crate) fn decoder(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let label = args.first().cloned().unwrap_or_default().to_string(ctx)?.to_std_string_lossy();
    let encoding = Encoding::for_label_no_replacement(label.as_bytes())
        .ok_or_else(|| JsNativeError::range().with_message(format!("Unsupported encoding: {label}")))?;
    let state = State {
        encoding,
        decoder: Rc::default(),
        fatal: args.get(1).is_some_and(JsValue::to_boolean),
        ignore_bom: args.get(2).is_some_and(JsValue::to_boolean),
    };
    let decode = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure_with_captures(decode, state))
        .name(js_string!("decode")).build();
    let name = JsString::from(encoding.name().to_ascii_lowercase().as_str());
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("encoding"), name, Attribute::all())
        .property(js_string!("decode"), decode, Attribute::all())
        .build()
        .into())
}
