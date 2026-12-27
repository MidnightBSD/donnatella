//! File lists exposed by file inputs and script-created data transfers.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject, builtins::JsWeakMap};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsData, JsNativeError, JsResult, JsValue, js_string};
use donnatella_dom::FormFile;

use super::{ElCap, NodeIdentity, element_obj, indexed_list};
use crate::blob::File;

#[derive(Trace, Finalize, JsData)]
struct FileList {
    #[unsafe_ignore_trace]
    selection: RefCell<Arc<[FormFile]>>,
    #[unsafe_ignore_trace]
    inputs: RefCell<Vec<Weak<NodeIdentity>>>,
    live: bool,
}

impl FileList {
    fn new(selection: Arc<[FormFile]>, live: bool) -> Self {
        Self { selection: RefCell::new(selection), inputs: RefCell::default(), live }
    }
}

#[derive(Trace, Finalize)]
pub(super) struct LiveFileList {
    pub(super) object: JsObject,
    target: JsObject,
}

impl LiveFileList {
    pub(super) fn new(ctx: &mut Context) -> JsResult<Self> {
        let target = FileList::from_data(FileList::new(Arc::from([]), true), ctx)?;
        let object = indexed_list::wrap(&target, ctx)?;
        Ok(Self { object, target })
    }

    pub(super) fn replace(&self, items: &[JsObject], files: Arc<[FormFile]>, ctx: &mut Context) -> JsResult<()> {
        let old_len = self.target.downcast_ref::<FileList>().expect("live FileList target").selection.borrow().len();
        indexed_list::set_indices(&self.target, items, old_len, ctx)?;
        let list = self.target.downcast_ref::<FileList>().expect("live FileList target");
        let previous = list.selection.replace(files.clone());
        list.inputs.borrow_mut().retain(|input| {
            let Some(input) = input.upgrade() else { return false };
            let location = input.location();
            {
                let mut doc = location.host.doc.borrow_mut();
                if !doc.file_selection(location.node).is_some_and(|selection| Arc::ptr_eq(&selection, &previous)) {
                    return false;
                }
                doc.set_selected_files(location.node, files.clone());
            }
            location.host.mark_dirty();
            true
        });
        Ok(())
    }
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

fn receiver(value: &JsValue, ctx: &mut Context) -> JsResult<JsObject<FileList>> {
    indexed_list::target(value, ctx)?.and_then(|object| object.downcast::<FileList>().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a FileList").into())
}

fn length(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok((receiver(this, ctx)?.borrow().data().selection.borrow().len() as u32).into())
}

fn item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = receiver(this, ctx)?;
    let Some(index) = args.first() else {
        return Err(JsNativeError::typ().with_message("FileList.item requires an index").into());
    };
    let index = index.to_u32(ctx)?;
    if (index as usize) < list.borrow().data().selection.borrow().len() {
        list.upcast().get(index, ctx)
    } else {
        Ok(JsValue::null())
    }
}

pub(super) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<FileList>()?;
    if !ctx.has_data::<InputFileLists>() {
        let cache = JsWeakMap::new(ctx);
        ctx.insert_data(InputFileLists(cache));
    }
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
    if let Some(list) = indexed_list::target(&cached, ctx)?.and_then(|object| object.downcast::<FileList>().ok()) {
        if Arc::ptr_eq(&list.borrow().data().selection.borrow(), &selection) {
            return Ok(cached);
        }
    }
    let list = FileList::from_data(FileList::new(selection.clone(), false), ctx)?;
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

pub(crate) fn selected_file(cap: &ElCap, index: u32, ctx: &mut Context) -> JsResult<JsValue> {
    let list = get(&JsValue::undefined(), &[], cap, ctx)?;
    receiver(&list, ctx)?.upcast().get(index, ctx)
}

pub(super) fn set(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let Some(value) = args.first().filter(|value| !value.is_null_or_undefined()) else {
        return Ok(JsValue::undefined());
    };
    let list = receiver(value, ctx)?;
    let list = list.borrow();
    let data = list.data();
    let selection = data.selection.borrow().clone();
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
    if data.live {
        let weak = Rc::downgrade(&cap.identity);
        let mut inputs = data.inputs.borrow_mut();
        if !inputs.iter().any(|existing| existing.ptr_eq(&weak)) {
            inputs.push(weak);
        }
    }
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}
