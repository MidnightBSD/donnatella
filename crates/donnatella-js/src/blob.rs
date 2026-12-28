//! Immutable Blob data returned by browser APIs.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::{
    AlignedVec, JsArrayBuffer, JsDataView, JsPromise, JsTypedArray, JsUint8Array,
};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::Attribute;
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsString, JsValue};

#[derive(Trace, Finalize, JsData)]
pub(crate) struct Blob {
    #[unsafe_ignore_trace]
    bytes: Arc<[u8]>,
    mime: String,
}

impl Blob {
    pub(crate) fn new(bytes: Vec<u8>, mime: &str) -> Self {
        Self {
            bytes: bytes.into(),
            mime: mime.to_owned(),
        }
    }

    pub(crate) fn resource(&self) -> (Arc<[u8]>, String) {
        (Arc::clone(&self.bytes), self.mime.clone())
    }

    pub(crate) fn file_data(&self, name: String) -> donnatella_dom::FormFile {
        donnatella_dom::FormFile {
            name,
            bytes: self.bytes.clone(),
            content_type: self.mime.clone(),
            last_modified: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64,
        }
    }
}

impl Class for Blob {
    const NAME: &'static str = "Blob";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let size =
            FunctionObjectBuilder::new(class.context().realm(), NativeFunction::from_fn_ptr(size))
                .name(js_string!("get size"))
                .build();
        let mime =
            FunctionObjectBuilder::new(class.context().realm(), NativeFunction::from_fn_ptr(mime))
                .name(js_string!("get type"))
                .build();
        class
            .accessor(
                js_string!("size"),
                Some(size),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            )
            .accessor(
                js_string!("type"),
                Some(mime),
                None,
                Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            )
            .method(js_string!("slice"), 0, NativeFunction::from_fn_ptr(slice))
            .method(js_string!("text"), 0, NativeFunction::from_fn_ptr(text))
            .method(
                js_string!("arrayBuffer"),
                0,
                NativeFunction::from_fn_ptr(array_buffer),
            )
            .method(js_string!("bytes"), 0, NativeFunction::from_fn_ptr(bytes))
            .property(
                JsSymbol::to_string_tag(),
                js_string!("Blob"),
                Attribute::CONFIGURABLE,
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        Self::from_parts(args.first(), dictionary(args.get(1))?.as_ref(), ctx)
    }
}

fn dictionary(value: Option<&JsValue>) -> JsResult<Option<JsObject>> {
    value.filter(|value| !value.is_null_or_undefined())
        .map(|value| value.as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("Expected a Blob or File options object").into()))
        .transpose()
}

impl Blob {
    fn from_parts(parts: Option<&JsValue>, options: Option<&JsObject>, ctx: &mut Context) -> JsResult<Self> {
        let (mime, native_endings) = match options
        {
            Some(opts) => {
                let endings = opts.get(js_string!("endings"), ctx)?;
                let native_endings = if endings.is_undefined() {
                    false
                } else {
                    match endings.to_string(ctx)?.to_std_string_lossy().as_str() {
                        "transparent" => false,
                        "native" => true,
                        _ => {
                            return Err(JsNativeError::typ()
                                .with_message("Invalid Blob endings")
                                .into())
                        }
                    }
                };
                let mime = opts.get(js_string!("type"), ctx)?;
                (mime_type(Some(&mime), ctx)?, native_endings)
            }
            None => (String::new(), false),
        };
        let mut bytes = Vec::new();
        if let Some(parts) = parts.filter(|value| !value.is_undefined()) {
            let parts_object = parts
                .as_object()
                .ok_or_else(|| JsNativeError::typ().with_message("Expected iterable Blob parts"))?;
            let iterator = parts_object
                .get(JsSymbol::iterator(), ctx)?
                .as_callable()
                .ok_or_else(|| JsNativeError::typ().with_message("Expected iterable Blob parts"))?
                .call(parts, &[], ctx)?;
            let iterator_object = iterator
                .as_object()
                .ok_or_else(|| JsNativeError::typ().with_message("Invalid Blob parts iterator"))?;
            let next = iterator_object
                .get(js_string!("next"), ctx)?
                .as_callable()
                .ok_or_else(|| {
                    JsNativeError::typ().with_message("Expected callable Blob parts iterator")
                })?;
            loop {
                let entry = next.call(&iterator, &[], ctx)?;
                let entry = entry.as_object().ok_or_else(|| {
                    JsNativeError::typ().with_message("Invalid Blob part iterator result")
                })?;
                if entry.get(js_string!("done"), ctx)?.to_boolean() {
                    break;
                }
                let part = entry.get(js_string!("value"), ctx)?;
                if let Err(error) = append_part(&mut bytes, &part, native_endings, ctx) {
                    if let Ok(close) = iterator_object.get(js_string!("return"), ctx) {
                        if let Some(close) = close.as_callable() {
                            let _ = close.call(&iterator, &[], ctx);
                        }
                    }
                    return Err(error);
                }
            }
        }
        Ok(Self { bytes: bytes.into(), mime })
    }
}

#[derive(Trace, Finalize, JsData)]
pub(crate) struct File {
    blob: Blob,
    name: String,
    last_modified: i64,
}

impl File {
    pub(crate) fn selection_data(&self) -> donnatella_dom::FormFile {
        donnatella_dom::FormFile {
            bytes: self.blob.bytes.clone(),
            content_type: self.blob.mime.clone(),
            name: self.name.clone(),
            last_modified: self.last_modified,
        }
    }

    pub(crate) fn from_selection(file: &donnatella_dom::FormFile, ctx: &mut Context) -> JsResult<JsObject> {
        Ok(Self::from_data(Self {
            blob: Blob { bytes: file.bytes.clone(), mime: file.content_type.to_ascii_lowercase() },
            name: file.name.clone(),
            last_modified: file.last_modified,
        }, ctx)?.upcast())
    }
}

impl Class for File {
    const NAME: &'static str = "File";
    const LENGTH: usize = 2;

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let name = FunctionObjectBuilder::new(class.context().realm(), NativeFunction::from_fn_ptr(file_name))
            .name(js_string!("get name")).build();
        let last_modified = FunctionObjectBuilder::new(class.context().realm(), NativeFunction::from_fn_ptr(file_last_modified))
            .name(js_string!("get lastModified")).build();
        class
            .accessor(js_string!("name"), Some(name), None, Attribute::ENUMERABLE | Attribute::CONFIGURABLE)
            .accessor(js_string!("lastModified"), Some(last_modified), None, Attribute::ENUMERABLE | Attribute::CONFIGURABLE)
            .property(JsSymbol::to_string_tag(), js_string!("File"), Attribute::CONFIGURABLE);
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let [parts, name, ..] = args else {
            return Err(JsNativeError::typ().with_message("File requires parts and a name").into());
        };
        if !parts.is_object() {
            return Err(JsNativeError::typ().with_message("Expected iterable File parts").into());
        }
        let name = name.to_string(ctx)?.to_std_string_lossy();
        let options = dictionary(args.get(2))?;
        let blob = Blob::from_parts(Some(parts), options.as_ref(), ctx)?;
        let last_modified = match options.as_ref().map(|options| options.get(js_string!("lastModified"), ctx)).transpose()? {
            Some(value) if !value.is_undefined() => {
                let number = value.to_number(ctx)?;
                if number.is_finite() {
                    // Web IDL long long conversion truncates and wraps modulo 2^64.
                    let number = number.trunc();
                    let magnitude = (number.abs() % 18_446_744_073_709_551_616.0) as u64;
                    if number < 0.0 { magnitude.wrapping_neg() as i64 } else { magnitude as i64 }
                } else { 0 }
            }
            _ => SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64,
        };
        Ok(Self { blob, name, last_modified })
    }
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<Blob>()?;
    ctx.register_global_class::<File>()?;
    let blob = ctx.get_global_class::<Blob>().expect("registered Blob");
    let file = ctx.get_global_class::<File>().expect("registered File");
    file.prototype().set_prototype(Some(blob.prototype()));
    file.constructor().set_prototype(Some(blob.constructor()));
    Ok(())
}

fn file_receiver(value: &JsValue) -> JsResult<JsObject<File>> {
    value.as_object().and_then(|object| object.downcast::<File>().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a File receiver").into())
}

fn file_name(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from(file_receiver(this)?.borrow().data().name.as_str()).into())
}

fn file_last_modified(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok((file_receiver(this)?.borrow().data().last_modified as f64).into())
}

fn mime_type(value: Option<&JsValue>, ctx: &mut Context) -> JsResult<String> {
    let Some(value) = value.filter(|value| !value.is_undefined()) else {
        return Ok(String::new());
    };
    let value = value.to_string(ctx)?.to_std_string_lossy();
    if value.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
        Ok(value.to_ascii_lowercase())
    } else {
        Ok(String::new())
    }
}

pub(crate) fn append_part(
    bytes: &mut Vec<u8>,
    part: &JsValue,
    native_endings: bool,
    ctx: &mut Context,
) -> JsResult<()> {
    if let Some(object) = part.as_object() {
        if let Some(blob) = object.downcast_ref::<Blob>() {
            bytes.extend_from_slice(&blob.bytes);
            return Ok(());
        }
        if let Some(file) = object.downcast_ref::<File>() {
            bytes.extend_from_slice(&file.blob.bytes);
            return Ok(());
        }
        if let Ok(buffer) = JsArrayBuffer::from_object(object.clone()) {
            if let Some(data) = buffer.data() {
                bytes.extend_from_slice(&data);
            }
            return Ok(());
        }
        let view = if let Ok(array) = JsTypedArray::from_object(object.clone()) {
            Some((
                array.buffer(ctx)?,
                array.byte_offset(ctx)?,
                array.byte_length(ctx)?,
            ))
        } else if let Ok(view) = JsDataView::from_object(object) {
            Some((
                view.buffer(ctx)?,
                view.byte_offset(ctx)? as usize,
                view.byte_length(ctx)? as usize,
            ))
        } else {
            None
        };
        if let Some((buffer, start, length)) = view {
            if let Some(buffer) = buffer.as_object() {
                if let Some(data) = JsArrayBuffer::from_object(buffer)?.data() {
                    bytes.extend_from_slice(&data[start..start + length]);
                }
            }
            return Ok(());
        }
    }
    let mut string = part.to_string(ctx)?.to_std_string_lossy();
    if native_endings {
        string = string.replace("\r\n", "\n").replace('\r', "\n");
        if cfg!(windows) {
            string = string.replace('\n', "\r\n");
        }
    }
    bytes.extend(string.bytes());
    Ok(())
}

pub(crate) fn with_blob<T>(value: &JsValue, read: impl FnOnce(&Blob) -> T) -> JsResult<T> {
    if let Some(object) = value.as_object() {
        if let Some(blob) = object.downcast_ref::<Blob>() {
            return Ok(read(&blob));
        }
        if let Some(file) = object.downcast_ref::<File>() {
            return Ok(read(&file.blob));
        }
    }
    Err(JsNativeError::typ().with_message("Expected a Blob receiver").into())
}

fn size(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_blob(this, |blob| (blob.bytes.len() as f64).into())
}

fn mime(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_blob(this, |blob| JsString::from(blob.mime.as_str()).into())
}

fn slice(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = with_blob(this, |blob| blob.bytes.clone())?;
    let len = data.len();
    let position = |value: Option<&JsValue>, default, ctx: &mut Context| -> JsResult<usize> {
        let Some(value) = value.filter(|value| !value.is_undefined()) else {
            return Ok(default);
        };
        let value = value.to_number(ctx)?.trunc();
        if value.is_nan() {
            Ok(0)
        } else if value < 0.0 {
            Ok((len as f64 + value).max(0.0) as usize)
        } else {
            Ok(value.min(len as f64) as usize)
        }
    };
    let start = position(args.first(), 0, ctx)?;
    let end = position(args.get(1), len, ctx)?.max(start);
    let mime = mime_type(args.get(2), ctx)?;
    let bytes = Arc::from(&data[start..end]);
    Ok(Blob::from_data(Blob { bytes, mime }, ctx)?.into())
}

fn text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let value = with_blob(this, |blob| {
        let data = blob.bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&blob.bytes);
        JsString::from(String::from_utf8_lossy(data).as_ref())
    })?;
    Ok(JsPromise::resolve(value, ctx)?.into())
}

fn read_buffer(this: &JsValue, ctx: &mut Context) -> JsResult<JsArrayBuffer> {
    let data = with_blob(this, |blob| AlignedVec::from_iter(0, blob.bytes.iter().copied()))?;
    JsArrayBuffer::from_byte_block(data, ctx)
}

fn array_buffer(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let buffer = read_buffer(this, ctx)?;
    Ok(JsPromise::resolve(buffer, ctx)?.into())
}

fn bytes(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let buffer = read_buffer(this, ctx)?;
    let view = JsUint8Array::from_array_buffer(buffer, ctx)?;
    Ok(JsPromise::resolve(view, ctx)?.into())
}
