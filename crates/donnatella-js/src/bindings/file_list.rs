//! FileList snapshots exposed by file inputs.

use std::sync::Arc;

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject, builtins::JsWeakMap};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsData, JsNativeError, JsResult, JsValue, js_string};
use donnatella_dom::FormFile;

use super::{ElCap, element_obj};
use crate::blob::File;

#[derive(Trace, Finalize, JsData)]
struct FileList {
    #[unsafe_ignore_trace]
    selection: Arc<[FormFile]>,
}

#[derive(Trace, Finalize, JsData)]
struct InputFileLists(JsWeakMap);

impl Class for FileList {
    const NAME: &'static str = "FileList";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let length = FunctionObjectBuilder::new(class.context().realm(), NativeFunction::from_fn_ptr(length))
            .name(js_string!("get length")).build();
        let array_proto = class.context().intrinsics().constructors().array().prototype();
        let values = array_proto.get(js_string!("values"), class.context())?;
        class
            .accessor(js_string!("length"), Some(length), None, Attribute::ENUMERABLE | Attribute::CONFIGURABLE)
            .method(js_string!("item"), 1, NativeFunction::from_fn_ptr(item))
            .property(JsSymbol::iterator(), values, Attribute::WRITABLE | Attribute::CONFIGURABLE)
            .property(JsSymbol::to_string_tag(), js_string!("FileList"), Attribute::CONFIGURABLE);
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ().with_message("Illegal constructor").into())
    }
}

fn receiver(value: &JsValue) -> JsResult<JsObject<FileList>> {
    value.as_object().and_then(|object| object.downcast::<FileList>().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a FileList").into())
}

fn length(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok((receiver(this)?.borrow().data().selection.len() as u32).into())
}

fn item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = receiver(this)?;
    let Some(index) = args.first() else {
        return Err(JsNativeError::typ().with_message("FileList.item requires an index").into());
    };
    let index = index.to_u32(ctx)?;
    if (index as usize) < list.borrow().data().selection.len() {
        list.upcast().get(index, ctx)
    } else {
        Ok(JsValue::null())
    }
}

pub(super) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<FileList>()?;
    let cache = JsWeakMap::new(ctx);
    ctx.insert_data(InputFileLists(cache));
    Ok(())
}

pub(super) fn get(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let selection = {
        let mut doc = cap.host.doc.borrow_mut();
        if !doc.is_input_type(cap.node, "file") {
            return Ok(JsValue::null());
        }
        doc.file_selection(cap.node).unwrap_or_else(|| {
            let empty = Arc::from([]);
            doc.set_selected_files(cap.node, Arc::clone(&empty));
            empty
        })
    };
    let input = element_obj(&cap.host, cap.node, ctx)?;
    let cache = ctx.get_data::<InputFileLists>().expect("installed FileList").0.clone();
    let cached = cache.get(&input, ctx)?;
    if let Some(list) = cached.as_object().and_then(|object| object.downcast::<FileList>().ok()) {
        if Arc::ptr_eq(&list.borrow().data().selection, &selection) {
            return Ok(cached);
        }
    }
    let list = FileList::from_data(FileList { selection: selection.clone() }, ctx)?;
    for (index, file) in selection.iter().enumerate() {
        let file = File::from_selection(file, ctx)?;
        list.define_property_or_throw(
            index as u32,
            PropertyDescriptor::builder().value(file).enumerable(true).build(),
            ctx,
        )?;
    }
    let list: JsValue = list.upcast().into();
    cache.set(&input, list.clone(), ctx)?;
    Ok(list)
}

pub(super) fn set(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let Some(value) = args.first().filter(|value| !value.is_null_or_undefined()) else {
        return Ok(JsValue::undefined());
    };
    let selection = receiver(value)?.borrow().data().selection.clone();
    {
        let mut doc = cap.host.doc.borrow_mut();
        if !doc.is_input_type(cap.node, "file") {
            return Ok(JsValue::undefined());
        }
        doc.set_selected_files(cap.node, selection);
    }
    let input = element_obj(&cap.host, cap.node, ctx)?;
    let cache = ctx.get_data::<InputFileLists>().expect("installed FileList").0.clone();
    cache.set(&input, value.clone(), ctx)?;
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}
