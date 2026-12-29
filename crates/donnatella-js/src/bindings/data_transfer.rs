//! Script-created HTML drag data stores.

use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Gc, GcRefCell, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{builtins::JsArray, FunctionObjectBuilder, IntegrityLevel, JsObject};
use boa_engine::property::Attribute;
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsString, JsValue};
use donnatella_dom::FormFile;

use super::{file_list::LiveFileList, indexed_list};
use crate::{blob::File, dom_exception::new_error, DomHost};

#[derive(Trace, Finalize, JsData)]
struct TaskHost(#[unsafe_ignore_trace] Weak<DomHost>);

#[derive(Trace, Finalize, JsData)]
struct DataTransfer {
    items: JsObject,
    #[unsafe_ignore_trace]
    drop_effect: Cell<&'static str>,
    #[unsafe_ignore_trace]
    effect_allowed: Cell<&'static str>,
}

#[derive(Trace, Finalize, JsData)]
struct DataTransferItemList(Gc<GcRefCell<Store>>);

#[derive(Trace, Finalize)]
struct Store {
    items: Vec<JsObject>,
    files: LiveFileList,
    types: Option<JsObject>,
    writable: bool,
}

#[derive(Trace, Finalize, JsData)]
struct DataTransferItem(GcRefCell<Option<Item>>);

#[derive(Trace, Finalize)]
enum Item {
    Text {
        format: JsString,
        value: JsString,
    },
    File {
        object: JsObject,
        #[unsafe_ignore_trace]
        data: FormFile,
    },
}

type Binding = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn accessor(class: &mut ClassBuilder<'_>, name: &str, get: Binding, set: Option<Binding>) {
    let realm = class.context().realm().clone();
    let get = FunctionObjectBuilder::new(&realm, NativeFunction::from_fn_ptr(get))
        .name(js_string!(format!("get {name}")))
        .build();
    let set = set.map(|set| {
        FunctionObjectBuilder::new(&realm, NativeFunction::from_fn_ptr(set))
            .name(js_string!(format!("set {name}")))
            .length(1)
            .build()
    });
    class.accessor(
        js_string!(name),
        Some(get),
        set,
        Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
    );
}

impl Class for DataTransfer {
    const NAME: &'static str = "DataTransfer";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        accessor(class, "items", items, None);
        accessor(class, "files", files, None);
        accessor(class, "types", types, None);
        accessor(class, "dropEffect", drop_effect, Some(set_drop_effect));
        accessor(
            class,
            "effectAllowed",
            effect_allowed,
            Some(set_effect_allowed),
        );
        class
            .method(
                js_string!("getData"),
                1,
                NativeFunction::from_fn_ptr(get_data),
            )
            .method(
                js_string!("setData"),
                2,
                NativeFunction::from_fn_ptr(set_data),
            )
            .method(
                js_string!("clearData"),
                0,
                NativeFunction::from_fn_ptr(clear_data),
            )
            .property(
                JsSymbol::to_string_tag(),
                js_string!(Self::NAME),
                Attribute::CONFIGURABLE,
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let files = LiveFileList::new(ctx)?;
        let store = Store {
            items: Vec::new(),
            files,
            types: None,
            writable: true,
        };
        let target = DataTransferItemList::from_data(
            DataTransferItemList(Gc::new(GcRefCell::new(store))),
            ctx,
        )?;
        Ok(Self {
            items: indexed_list::wrap(&target, ctx)?,
            drop_effect: Cell::new("none"),
            effect_allowed: Cell::new("none"),
        })
    }
}

impl Class for DataTransferItemList {
    const NAME: &'static str = "DataTransferItemList";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        accessor(class, "length", length, None);
        class
            .method(js_string!("add"), 1, NativeFunction::from_fn_ptr(add))
            .method(js_string!("remove"), 1, NativeFunction::from_fn_ptr(remove))
            .method(js_string!("clear"), 0, NativeFunction::from_fn_ptr(clear))
            .property(
                JsSymbol::to_string_tag(),
                js_string!(Self::NAME),
                Attribute::CONFIGURABLE,
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("Illegal constructor")
            .into())
    }
}

impl Class for DataTransferItem {
    const NAME: &'static str = "DataTransferItem";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        accessor(class, "kind", kind, None);
        accessor(class, "type", item_type, None);
        class
            .method(
                js_string!("getAsFile"),
                0,
                NativeFunction::from_fn_ptr(get_as_file),
            )
            .method(
                js_string!("getAsString"),
                1,
                NativeFunction::from_fn_ptr(get_as_string),
            )
            .property(
                JsSymbol::to_string_tag(),
                js_string!(Self::NAME),
                Attribute::CONFIGURABLE,
            );
        Ok(())
    }

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(JsNativeError::typ()
            .with_message("Illegal constructor")
            .into())
    }
}

pub(super) fn install(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<DataTransferItem>()?;
    ctx.register_global_class::<DataTransferItemList>()?;
    ctx.register_global_class::<DataTransfer>()?;
    ctx.realm().host_defined_mut().insert(TaskHost(Rc::downgrade(host)));
    Ok(())
}

fn receiver<T: Class>(value: &JsValue) -> JsResult<JsObject<T>> {
    value
        .as_object()
        .and_then(|object| object.downcast::<T>().ok())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message(format!("Expected a {}", T::NAME))
                .into()
        })
}

fn list_receiver(value: &JsValue, ctx: &mut Context) -> JsResult<JsObject<DataTransferItemList>> {
    receiver(&indexed_list::target(value, ctx)?.map_or_else(JsValue::undefined, JsValue::from))
}

fn list(this: &JsValue, ctx: &mut Context) -> JsResult<JsObject<DataTransferItemList>> {
    let items = receiver::<DataTransfer>(this)?
        .borrow()
        .data()
        .items
        .clone();
    list_receiver(&items.into(), ctx)
}

fn required(args: &[JsValue], index: usize) -> JsResult<&JsValue> {
    args.get(index).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("Missing required argument")
            .into()
    })
}

fn items(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(receiver::<DataTransfer>(this)?
        .borrow()
        .data()
        .items
        .clone()
        .into())
}

fn files(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(list(this, ctx)?
        .borrow()
        .data()
        .0
        .borrow()
        .files
        .object
        .clone()
        .into())
}

fn types(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list(this, ctx)?;
    let list = list.borrow();
    let mut store = list.data().0.borrow_mut();
    if let Some(types) = &store.types {
        return Ok(types.clone().into());
    }
    let mut formats = Vec::<JsValue>::new();
    let mut has_files = false;
    for object in &store.items {
        let item = object
            .downcast_ref::<DataTransferItem>()
            .expect("stored item");
        match item.0.borrow().as_ref() {
            Some(Item::Text { format, .. }) => formats.push(format.clone().into()),
            Some(Item::File { .. }) => has_files = true,
            None => {}
        };
    }
    if has_files {
        formats.push(js_string!("Files").into());
    }
    let array: JsObject = JsArray::from_iter(formats, ctx).into();
    array.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    store.types = Some(array.clone());
    Ok(array.into())
}

const DROP_EFFECTS: &[&str] = &["none", "copy", "link", "move"];
const ALLOWED_EFFECTS: &[&str] = &[
    "none",
    "copy",
    "copyLink",
    "copyMove",
    "link",
    "linkMove",
    "move",
    "all",
    "uninitialized",
];

fn drop_effect(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(js_string!(receiver::<DataTransfer>(this)?
        .borrow()
        .data()
        .drop_effect
        .get())
    .into())
}

fn effect_allowed(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(js_string!(receiver::<DataTransfer>(this)?
        .borrow()
        .data()
        .effect_allowed
        .get())
    .into())
}

fn set_drop_effect(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let transfer = receiver::<DataTransfer>(this)?;
    let value = required(args, 0)?.to_string(ctx)?;
    if let Some(effect) = DROP_EFFECTS
        .iter()
        .find(|effect| value == js_string!(**effect))
    {
        transfer.borrow().data().drop_effect.set(effect);
    }
    Ok(JsValue::undefined())
}

fn set_effect_allowed(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let transfer = receiver::<DataTransfer>(this)?;
    let value = required(args, 0)?.to_string(ctx)?;
    if let Some(effect) = ALLOWED_EFFECTS
        .iter()
        .find(|effect| value == js_string!(**effect))
    {
        transfer.borrow().data().effect_allowed.set(effect);
    }
    Ok(JsValue::undefined())
}

fn normalized_format(value: &JsValue, ctx: &mut Context) -> JsResult<(JsString, bool)> {
    let raw = value
        .to_string(ctx)?
        .to_std_string_lossy()
        .to_ascii_lowercase();
    let raw = raw.trim_matches(|c: char| c.is_ascii_whitespace());
    match raw {
        "text" => Ok((js_string!("text/plain"), false)),
        "url" => Ok((js_string!("text/uri-list"), true)),
        _ => {
            let mime = raw.split(';').next().unwrap_or(raw).trim_ascii_end();
            let format = if matches!(mime, "text/plain" | "text/uri-list") {
                mime
            } else {
                raw
            };
            Ok((js_string!(format), false))
        }
    }
}

impl Store {
    fn text_index(&self, format: &JsString) -> Option<usize> {
        self.items.iter().position(|object| {
            let item = object
                .downcast_ref::<DataTransferItem>()
                .expect("stored item");
            let item = item.0.borrow();
            matches!(item.as_ref(), Some(Item::Text { format: current, .. }) if current == format)
        })
    }

    fn changed(
        &mut self,
        list: &JsObject,
        old_len: usize,
        files_changed: bool,
        ctx: &mut Context,
    ) -> JsResult<()> {
        indexed_list::set_indices(list, &self.items, old_len, ctx)?;
        self.types = None;
        if files_changed {
            let mut objects = Vec::new();
            let mut files = Vec::new();
            for object in &self.items {
                let item = object
                    .downcast_ref::<DataTransferItem>()
                    .expect("stored item");
                if let Some(Item::File { object, data }) = item.0.borrow().as_ref() {
                    objects.push(object.clone());
                    files.push(data.clone());
                };
            }
            self.files.replace(&objects, files.into(), ctx)?;
        }
        Ok(())
    }
}

// Native paste exposes only the text representation received from the system.
pub(crate) fn clipboard_data(text: Option<&str>, ctx: &mut Context) -> JsResult<JsObject> {
    let data = DataTransfer::data_constructor(&JsValue::undefined(), &[], ctx)?;
    let object = DataTransfer::from_data(data, ctx)?.upcast();
    if let Some(text) = text {
        let receiver = object.clone().into();
        set_data(&receiver, &[js_string!("text/plain").into(), JsString::from(text).into()], ctx)?;
        list(&receiver, ctx)?.borrow().data().0.borrow_mut().writable = false;
    }
    Ok(object)
}

// The store is attached to the event only during dispatch. Read any scripted
// text override before detaching the data from a retained event or item.
pub(crate) fn finish_clipboard_data(object: JsObject, ctx: &mut Context) -> JsResult<Option<String>> {
    let list = list(&object.into(), ctx)?;
    let state = list.borrow().data().0.clone();
    let mut store = state.borrow_mut();
    let format = js_string!("text/plain");
    let text = store.text_index(&format)
        .and_then(|index| store.items[index].downcast_ref::<DataTransferItem>())
        .and_then(|item| match item.0.borrow().as_ref() {
            Some(Item::Text { value, .. }) => Some(value.to_std_string_lossy()),
            _ => None,
        });
    let old_len = store.items.len();
    let mut files_changed = false;
    for item in store.items.drain(..) {
        files_changed |= matches!(detach(&item), Some(Item::File { .. }));
    }
    store.writable = false;
    store.changed(&list.upcast(), old_len, files_changed, ctx)?;
    Ok(text)
}

fn detach(object: &JsObject) -> Option<Item> {
    object
        .downcast_ref::<DataTransferItem>()
        .expect("stored item")
        .0
        .borrow_mut()
        .take()
}

fn get_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list(this, ctx)?;
    let (format, convert_urls) = normalized_format(required(args, 0)?, ctx)?;
    let list = list.borrow();
    let store = list.data().0.borrow();
    let Some(index) = store.text_index(&format) else {
        return Ok(js_string!().into());
    };
    let item = store.items[index]
        .downcast_ref::<DataTransferItem>()
        .expect("stored item");
    let data = item.0.borrow();
    let Some(Item::Text { value, .. }) = data.as_ref() else {
        return Ok(js_string!().into());
    };
    if convert_urls {
        let urls = value.to_std_string_lossy();
        let url = urls
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'));
        return Ok(js_string!(url.unwrap_or_default()).into());
    }
    Ok(value.clone().into())
}

fn set_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list(this, ctx)?;
    let (format, _) = normalized_format(required(args, 0)?, ctx)?;
    let value = required(args, 1)?.to_string(ctx)?;
    let state = list.borrow().data().0.clone();
    let mut store = state.borrow_mut();
    if !store.writable { return Ok(JsValue::undefined()); }
    let old_len = store.items.len();
    let existing = store.text_index(&format);
    let item = DataTransferItem::from_data(
        DataTransferItem(GcRefCell::new(Some(Item::Text { format, value }))),
        ctx,
    )?;
    if let Some(index) = existing {
        detach(&store.items[index]);
        store.items[index] = item;
    } else {
        store.items.push(item);
    }
    store.changed(&list.upcast(), old_len, false, ctx)?;
    Ok(JsValue::undefined())
}

fn clear_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list(this, ctx)?;
    let format = args
        .first()
        .filter(|value| !value.is_undefined())
        .map(|value| normalized_format(value, ctx))
        .transpose()?
        .map(|(format, _)| format);
    let state = list.borrow().data().0.clone();
    let mut store = state.borrow_mut();
    if !store.writable { return Ok(JsValue::undefined()); }
    let old_len = store.items.len();
    store.items.retain(|object| {
        let item = object
            .downcast_ref::<DataTransferItem>()
            .expect("stored item");
        let mut item = item.0.borrow_mut();
        let remove = matches!(item.as_ref(), Some(Item::Text { format: current, .. })
            if format.as_ref().is_none_or(|format| current == format));
        if remove {
            item.take();
        }
        !remove
    });
    if store.items.len() != old_len {
        store.changed(&list.upcast(), old_len, false, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn length(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok((list_receiver(this, ctx)?
        .borrow()
        .data()
        .0
        .borrow()
        .items
        .len() as u32)
        .into())
}

fn add(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list_receiver(this, ctx)?;
    let value = required(args, 0)?;
    let item = if args.len() == 1 {
        let file = receiver::<File>(value)?;
        let data = file.borrow().data().selection_data();
        Item::File {
            object: file.upcast(),
            data,
        }
    } else {
        let value = value.to_string(ctx)?;
        let format = args[1]
            .to_string(ctx)?
            .to_std_string_lossy()
            .to_ascii_lowercase();
        Item::Text {
            format: js_string!(format),
            value,
        }
    };
    let state = list.borrow().data().0.clone();
    let mut store = state.borrow_mut();
    if !store.writable { return Ok(JsValue::null()); }
    if matches!(&item, Item::Text { format, .. } if store.text_index(format).is_some()) {
        return Err(new_error(
            "NotSupportedError",
            "A text item already uses this type",
            ctx,
        ));
    }
    let files_changed = matches!(item, Item::File { .. });
    let item = DataTransferItem::from_data(DataTransferItem(GcRefCell::new(Some(item))), ctx)?;
    let old_len = store.items.len();
    store.items.push(item.clone());
    store.changed(&list.upcast(), old_len, files_changed, ctx)?;
    Ok(item.into())
}

fn remove(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list_receiver(this, ctx)?;
    let index = required(args, 0)?.to_u32(ctx)? as usize;
    let state = list.borrow().data().0.clone();
    let mut store = state.borrow_mut();
    if !store.writable {
        return Err(new_error("InvalidStateError", "The data store is read-only", ctx));
    }
    let old_len = store.items.len();
    if index < old_len {
        let files_changed = matches!(detach(&store.items.remove(index)), Some(Item::File { .. }));
        store.changed(&list.upcast(), old_len, files_changed, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn clear(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = list_receiver(this, ctx)?;
    let state = list.borrow().data().0.clone();
    let mut store = state.borrow_mut();
    if !store.writable { return Ok(JsValue::undefined()); }
    let old_len = store.items.len();
    if old_len != 0 {
        let mut files_changed = false;
        for item in store.items.drain(..) {
            files_changed |= matches!(detach(&item), Some(Item::File { .. }));
        }
        store.changed(&list.upcast(), old_len, files_changed, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn kind(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let item = receiver::<DataTransferItem>(this)?;
    let item = item.borrow();
    let data = item.data().0.borrow();
    Ok(js_string!(match data.as_ref() {
        Some(Item::Text { .. }) => "string",
        Some(Item::File { .. }) => "file",
        None => "",
    })
    .into())
}

fn item_type(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let item = receiver::<DataTransferItem>(this)?;
    let item = item.borrow();
    let data = item.data().0.borrow();
    Ok(match data.as_ref() {
        Some(Item::Text { format, .. }) => format.clone(),
        Some(Item::File { data, .. }) => js_string!(data.content_type.as_str()),
        None => js_string!(),
    }
    .into())
}

fn get_as_file(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let item = receiver::<DataTransferItem>(this)?;
    let item = item.borrow();
    let data = item.data().0.borrow();
    Ok(match data.as_ref() {
        Some(Item::File { object, .. }) => object.clone().into(),
        _ => JsValue::null(),
    })
}

fn get_as_string(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let item = receiver::<DataTransferItem>(this)?;
    let callback = required(args, 0)?;
    if callback.is_null_or_undefined() {
        return Ok(JsValue::undefined());
    }
    let callback = callback
        .as_callable()
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a callback"))?;
    let text = match item.borrow().data().0.borrow().as_ref() {
        Some(Item::Text { value, .. }) => value.clone(),
        _ => return Ok(JsValue::undefined()),
    };
    let host = ctx.realm().host_defined().get::<TaskHost>().and_then(|host| host.0.upgrade());
    if let Some(host) = host {
        let task = NativeFunction::from_copy_closure_with_captures(
            |_, _, (callback, value), ctx| {
                callback.call(&JsValue::undefined(), &[value.clone().into()], ctx)
            },
            (callback, text),
        );
        let task = FunctionObjectBuilder::new(ctx.realm(), task).build();
        host.schedule_timer(0, task.into());
    }
    Ok(JsValue::undefined())
}
