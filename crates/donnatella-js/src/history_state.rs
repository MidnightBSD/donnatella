//! Structured data for session history and queued window messages.

use std::collections::HashMap;
use std::sync::Arc;

use boa_engine::builtins::object::OrdinaryObject;
use boa_engine::builtins::{array_buffer::ArrayBuffer, date::Date};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::{
    builtins::{AlignedVec, JsArray, JsArrayBuffer, JsDate},
    JsObject,
};
use boa_engine::property::PropertyKey;
use boa_engine::realm::Realm;
use boa_engine::{
    js_string, Context, JsBigInt, JsData, JsError, JsNativeError, JsResult, JsString, JsValue,
};

use crate::canvas::bitmap::{self, Snapshot};

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Undefined,
    Null,
    Boolean(bool),
    Number(u64),
    String(Vec<u16>),
    BigInt(String),
    Object(usize),
}

#[derive(Clone, Debug, PartialEq)]
enum ObjectData {
    Properties {
        array_length: Option<u64>,
        properties: Vec<(Vec<u16>, Value)>,
    },
    Date(u64),
    Bitmap(usize),
    Buffer {
        bytes: Vec<u8>,
        maximum_length: Option<u64>,
    },
}

#[derive(Clone, Trace, Finalize, JsData)]
struct BufferGetters {
    resizable: JsObject,
    maximum_length: JsObject,
}

pub(crate) fn install_clone_intrinsics(ctx: &mut Context) -> JsResult<()> {
    let prototype = ctx.intrinsics().constructors().array_buffer().prototype();
    let mut getter = |name: &str| -> JsResult<JsObject> {
        let descriptor = OrdinaryObject::get_own_property_descriptor(
            &JsValue::undefined(),
            &[prototype.clone().into(), js_string!(name).into()],
            ctx,
        )?;
        Ok(descriptor
            .as_object()
            .expect("ArrayBuffer descriptor")
            .get(js_string!("get"), ctx)?
            .as_callable()
            .expect("ArrayBuffer getter"))
    };
    let getters = BufferGetters {
        resizable: getter("resizable")?,
        maximum_length: getter("maxByteLength")?,
    };
    ctx.realm().host_defined_mut().insert(getters);
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
struct Graph {
    root: Value,
    objects: Vec<ObjectData>,
}

/// A state snapshot can be retained after the realm which created it unloads.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryState(Arc<Graph>);

/// Frame messages are delivered by a Boa task in the same realm agent.
/// Their immutable bitmap references stay outside the sendable history graph.
pub(crate) struct SerializedMessage {
    graph: HistoryState,
    bitmaps: Vec<Snapshot>,
}

impl SerializedMessage {
    pub(crate) fn serialize(
        value: &JsValue,
        transfer_list: &[JsValue],
        error_realm: &Realm,
        ctx: &mut Context,
    ) -> JsResult<Self> {
        let mut bitmaps = Vec::new();
        let graph = HistoryState::serialize_graph(
            value,
            transfer_list,
            Some(&mut bitmaps),
            error_realm,
            ctx,
        )?;
        Ok(Self { graph, bitmaps })
    }

    pub(crate) fn deserialize(&self, ctx: &mut Context) -> JsResult<JsValue> {
        self.graph.deserialize_graph(&self.bitmaps, ctx)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryScrollRestoration {
    #[default]
    Auto,
    Manual,
}

#[derive(Clone, Debug)]
pub struct HistoryEdit {
    pub url: String,
    pub state: HistoryState,
    pub replace: bool,
    pub viewport_offset: [f64; 2],
    pub element_scroll: Vec<(donnatella_dom::NodeId, [f64; 2])>,
    pub scroll_restoration: Option<HistoryScrollRestoration>,
}

#[derive(Clone, Default)]
pub struct HistoryPosition {
    pub length: usize,
    pub index: usize,
    pub state: Option<HistoryState>,
    pub scroll_restoration: HistoryScrollRestoration,
}

pub(crate) fn named_error(name: &'static str, message: &'static str, ctx: &mut Context) -> JsError {
    let error = JsNativeError::error()
        .with_message(message)
        .into_opaque(ctx);
    let _ = error.set(js_string!("name"), js_string!(name), true, ctx);
    JsError::from_opaque(error.into())
}

fn clone_error(realm: &Realm, message: &str, ctx: &mut Context) -> JsError {
    let previous = ctx.enter_realm(realm.clone());
    let error = crate::dom_exception::new_error("DataCloneError", message, ctx);
    ctx.enter_realm(previous);
    error
}

fn buffer_maximum_length(object: &JsObject, ctx: &mut Context) -> JsResult<Option<u64>> {
    let getters = ctx
        .realm()
        .host_defined()
        .get::<BufferGetters>()
        .cloned()
        .expect("installed ArrayBuffer clone intrinsics");
    let receiver = JsValue::from(object.clone());
    if getters.resizable.call(&receiver, &[], ctx)?.to_boolean() {
        Ok(Some(
            getters
                .maximum_length
                .call(&receiver, &[], ctx)?
                .as_number()
                .expect("buffer maximum length") as u64,
        ))
    } else {
        Ok(None)
    }
}

impl HistoryState {
    pub(crate) fn serialize(value: &JsValue, ctx: &mut Context) -> JsResult<Self> {
        Self::serialize_graph(value, &[], None, &ctx.realm().clone(), ctx)
    }

    fn serialize_graph(
        value: &JsValue,
        transfer_list: &[JsValue],
        mut bitmaps: Option<&mut Vec<Snapshot>>,
        error_realm: &Realm,
        ctx: &mut Context,
    ) -> JsResult<Self> {
        fn scalar(
            value: &JsValue,
            queued: &mut Vec<JsObject>,
            seen: &mut HashMap<JsObject, usize>,
            allow_bitmaps: bool,
            error_realm: &Realm,
            ctx: &mut Context,
        ) -> JsResult<Value> {
            if value.is_undefined() {
                return Ok(Value::Undefined);
            }
            if value.is_null() {
                return Ok(Value::Null);
            }
            if let Some(value) = value.as_boolean() {
                return Ok(Value::Boolean(value));
            }
            if let Some(value) = value.as_number() {
                return Ok(Value::Number(value.to_bits()));
            }
            if let Some(value) = value.as_string() {
                return Ok(Value::String(value.iter().collect()));
            }
            if let Some(value) = value.as_bigint() {
                return Ok(Value::BigInt(value.to_string_radix(10)));
            }
            if let Some(object) = value.as_object().filter(|object| {
                object.is_array()
                    || object.is::<OrdinaryObject>()
                    || object.is::<Date>()
                    || object.is::<ArrayBuffer>()
                    || (allow_bitmaps && bitmap::is_bitmap(value))
            }) {
                let index = *seen.entry(object.clone()).or_insert_with(|| {
                    let index = queued.len();
                    queued.push(object);
                    index
                });
                return Ok(Value::Object(index));
            }
            Err(clone_error(
                error_realm,
                "The value cannot be serialized",
                ctx,
            ))
        }

        let mut queued = Vec::new();
        let mut seen = HashMap::new();
        let mut transfers = Vec::with_capacity(transfer_list.len());
        for entry in transfer_list {
            let Some(object) = entry.as_object().filter(|object| {
                object.is::<ArrayBuffer>() || (bitmaps.is_some() && bitmap::is_bitmap(entry))
            }) else {
                return Err(clone_error(
                    error_realm,
                    "The value cannot be transferred between windows",
                    ctx,
                ));
            };
            if seen.insert(object.clone(), queued.len()).is_some() {
                return Err(clone_error(
                    error_realm,
                    "The transfer list contains the same object twice",
                    ctx,
                ));
            }
            transfers.push(object.clone());
            queued.push(object);
        }
        let root = scalar(
            value,
            &mut queued,
            &mut seen,
            bitmaps.is_some(),
            error_realm,
            ctx,
        )?;
        let mut objects = Vec::new();
        // Reserve the first graph entries for transfers. Payload getters may
        // still change their bytes or resize the buffers during serialization.
        while let Some(object) = queued.get(transfers.len() + objects.len()).cloned() {
            if object.is::<Date>() {
                let date = JsDate::from_object(object)?;
                let time = date.get_time(ctx)?.as_number().expect("Date time value");
                objects.push(ObjectData::Date(time.to_bits()));
                continue;
            }
            if object.is::<ArrayBuffer>() {
                let buffer = JsArrayBuffer::from_object(object.clone())?;
                let Some(bytes) = buffer.to_vec() else {
                    return Err(clone_error(
                        error_realm,
                        "A detached ArrayBuffer cannot be serialized",
                        ctx,
                    ));
                };
                let maximum_length = buffer_maximum_length(&object, ctx)?;
                objects.push(ObjectData::Buffer {
                    bytes,
                    maximum_length,
                });
                continue;
            }
            let value = JsValue::from(object.clone());
            if bitmap::is_bitmap(&value) {
                let bitmaps = bitmaps.as_deref_mut().expect("message bitmap");
                objects.push(serialize_bitmap(&value, bitmaps, false, error_realm, ctx)?);
                continue;
            }
            let array_length = if object.is_array() {
                Some(JsArray::from_object(object.clone())?.length(ctx)?)
            } else {
                None
            };
            let mut properties = Vec::new();
            for key in object.own_property_keys(ctx)? {
                let key = match key {
                    PropertyKey::String(key) => key,
                    PropertyKey::Index(index) => JsString::from(index.get().to_string()),
                    PropertyKey::Symbol(_) => continue,
                };
                let descriptor = OrdinaryObject::get_own_property_descriptor(
                    &JsValue::undefined(),
                    &[object.clone().into(), key.clone().into()],
                    ctx,
                )?;
                let Some(descriptor) = descriptor.as_object() else {
                    continue;
                };
                if descriptor.get(js_string!("enumerable"), ctx)?.to_boolean() {
                    let value = object.get(key.clone(), ctx)?;
                    properties.push((
                        key.iter().collect(),
                        scalar(
                            &value,
                            &mut queued,
                            &mut seen,
                            bitmaps.is_some(),
                            error_realm,
                            ctx,
                        )?,
                    ));
                }
            }
            objects.push(ObjectData::Properties {
                array_length,
                properties,
            });
        }
        if transfers.is_empty() {
            return Ok(Self(Arc::new(Graph { root, objects })));
        }
        let mut completed = Vec::with_capacity(queued.len());
        for object in transfers {
            let value = JsValue::from(object.clone());
            if bitmap::is_bitmap(&value) {
                let bitmaps = bitmaps.as_deref_mut().expect("message bitmap");
                completed.push(serialize_bitmap(&value, bitmaps, true, error_realm, ctx)?);
                continue;
            }
            let maximum_length = buffer_maximum_length(&object, ctx)?;
            let buffer = JsArrayBuffer::from_object(object)?;
            let bytes = buffer.detach(&JsValue::undefined()).map_err(|_| {
                clone_error(error_realm, "The ArrayBuffer cannot be transferred", ctx)
            })?;
            completed.push(ObjectData::Buffer {
                bytes: bytes.to_vec(),
                maximum_length,
            });
        }
        completed.extend(objects);
        Ok(Self(Arc::new(Graph {
            root,
            objects: completed,
        })))
    }

    pub(crate) fn deserialize(&self, ctx: &mut Context) -> JsResult<JsValue> {
        self.deserialize_graph(&[], ctx)
    }

    fn deserialize_graph(&self, bitmaps: &[Snapshot], ctx: &mut Context) -> JsResult<JsValue> {
        fn value(value: &Value, objects: &[JsObject]) -> JsValue {
            match value {
                Value::Undefined => JsValue::undefined(),
                Value::Null => JsValue::null(),
                Value::Boolean(value) => (*value).into(),
                Value::Number(bits) => f64::from_bits(*bits).into(),
                Value::String(value) => JsString::from(value.as_slice()).into(),
                Value::BigInt(value) => JsBigInt::from_string_radix(value, 10)
                    .expect("serialized BigInt")
                    .into(),
                Value::Object(index) => objects[*index].clone().into(),
            }
        }
        let mut objects = Vec::with_capacity(self.0.objects.len());
        for entry in &self.0.objects {
            let object = match entry {
                ObjectData::Properties {
                    array_length: Some(length),
                    ..
                } => {
                    let array = JsArray::new(ctx)?;
                    array.set(js_string!("length"), *length, true, ctx)?;
                    array.into()
                }
                ObjectData::Properties {
                    array_length: None, ..
                } => JsObject::with_object_proto(ctx.intrinsics()),
                ObjectData::Bitmap(index) => bitmap::into_object(bitmaps[*index].clone(), ctx)?,
                ObjectData::Date(bits) => {
                    let date = JsDate::new(ctx);
                    date.set_time(f64::from_bits(*bits), ctx)?;
                    date.into()
                }
                ObjectData::Buffer {
                    bytes,
                    maximum_length,
                } => {
                    let buffer = JsArrayBuffer::from_byte_block(
                        AlignedVec::from_iter(0, bytes.iter().copied()),
                        ctx,
                    )?;
                    if let Some(maximum_length) = maximum_length {
                        buffer.with_max_byte_length(*maximum_length).into()
                    } else {
                        buffer.into()
                    }
                }
            };
            objects.push(object);
        }
        for (object, entry) in objects.iter().zip(&self.0.objects) {
            let ObjectData::Properties { properties, .. } = entry else {
                continue;
            };
            for (key, item) in properties {
                object.create_data_property_or_throw(
                    JsString::from(key.as_slice()),
                    value(item, &objects),
                    ctx,
                )?;
            }
        }
        Ok(value(&self.0.root, &objects))
    }
}

fn serialize_bitmap(
    value: &JsValue,
    bitmaps: &mut Vec<Snapshot>,
    transfer: bool,
    error_realm: &Realm,
    ctx: &mut Context,
) -> JsResult<ObjectData> {
    let snapshot = bitmap::serializable_snapshot(value, transfer).ok_or_else(|| {
        clone_error(
            error_realm,
            "ImageBitmap is detached or contains cross-origin pixels",
            ctx,
        )
    })?;
    let index = bitmaps.len();
    bitmaps.push(snapshot);
    Ok(ObjectData::Bitmap(index))
}
