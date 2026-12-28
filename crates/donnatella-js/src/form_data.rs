//! The ordered, mutable entry list used by FormData and form submission.

use std::cell::Cell;
use std::rc::Rc;

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, GcRefCell, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsData, JsNativeError, JsResult, JsString, JsValue, js_string};
use donnatella_dom::{DOCUMENT_NODE, FormFile, Namespace, NodeKind};

use crate::bindings::{ElCap, element_cap, formdata_event};
use crate::blob::{Blob, File};
use crate::form_entries::{EntryValue, FormEntry, Submitter, collect_entries};

#[derive(Clone, Trace, Finalize)]
struct Entry {
    name: String,
    value: JsValue,
    legacy_isindex: bool,
    contains_password: bool,
}

#[derive(Trace, Finalize, JsData)]
struct FormData(GcRefCell<Vec<Entry>>);

impl Class for FormData {
    const NAME: &'static str = "FormData";
    const LENGTH: usize = 0;

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        for (name, length, method) in [
            (
                "append",
                2,
                append as boa_engine::native_function::NativeFunctionPointer,
            ),
            ("delete", 1, delete),
            ("get", 1, get),
            ("getAll", 1, get_all),
            ("has", 1, has),
            ("set", 2, set),
            ("forEach", 1, for_each),
            ("entries", 0, entries),
            ("keys", 0, keys),
            ("values", 0, values),
        ] {
            class.method(
                JsString::from(name),
                length,
                NativeFunction::from_fn_ptr(method),
            );
        }
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("FormData"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let form = args
            .first()
            .filter(|value| !value.is_undefined())
            .map(|value| {
                element_cap(value, ctx)
                    .filter(|form| form.host.doc.borrow().is_html_element(form.node, "form"))
                    .ok_or_else(|| JsNativeError::typ().with_message("Expected an HTMLFormElement"))
            })
            .transpose()?;
        let submitter = args
            .get(1)
            .filter(|value| !value.is_null_or_undefined())
            .map(|value| {
                element_cap(value, ctx)
                    .filter(|element| {
                        matches!(
                            element.host.doc.borrow().kind(element.node),
                            NodeKind::Element {
                                namespace: Namespace::Html,
                                ..
                            }
                        )
                    })
                    .ok_or_else(|| JsNativeError::typ().with_message("Expected an HTMLElement"))
            })
            .transpose()?;
        let Some(form) = form else {
            return Ok(Self(GcRefCell::new(Vec::new())));
        };
        let submitter = if let Some(button) = submitter {
            let doc = button.host.doc.borrow();
            if !doc.is_submit_button(button.node) {
                return Err(JsNativeError::typ()
                    .with_message("Expected a submit button")
                    .into());
            }
            if !Rc::ptr_eq(&form.host, &button.host)
                || doc.form_owner(button.node) != Some(form.node)
            {
                return Err(crate::dom_exception::new_error(
                    "NotFoundError",
                    "The submit button is not owned by the form",
                    ctx,
                ));
            }
            Some(Submitter {
                node: button.node,
                image_coordinates: (0, 0),
            })
        } else {
            None
        };
        let entries = construct(&form, submitter, encoding_rs::UTF_8, ctx)?.ok_or_else(|| {
            crate::dom_exception::new_error(
                "InvalidStateError",
                "The form is already constructing its entry list",
                ctx,
            )
        })?;
        Ok(Self(GcRefCell::new(entries)))
    }
}

#[derive(Trace, Finalize, JsData)]
struct IteratorPrototype(JsObject);

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<FormData>()?;
    let prototype = ctx
        .get_global_class::<FormData>()
        .expect("registered FormData")
        .prototype();
    let entries = prototype.get(js_string!("entries"), ctx)?;
    prototype.define_property_or_throw(
        JsSymbol::iterator(),
        PropertyDescriptor::builder()
            .value(entries)
            .writable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    let iterator_prototype = ObjectInitializer::with_native_data_and_proto(
        boa_engine::builtins::object::OrdinaryObject,
        ctx.intrinsics().constructors().iterator().prototype(),
        ctx,
    )
    .function(
        NativeFunction::from_fn_ptr(iterator_next),
        js_string!("next"),
        0,
    )
    .property(
        JsSymbol::to_string_tag(),
        js_string!("FormData Iterator"),
        Attribute::CONFIGURABLE,
    )
    .build();
    ctx.realm().host_defined_mut().insert(IteratorPrototype(iterator_prototype));
    Ok(())
}

pub(crate) fn is_form_data(object: &JsObject) -> bool {
    object.is::<FormData>()
}

fn form_data(value: &JsValue) -> JsResult<JsObject<FormData>> {
    value
        .as_object()
        .and_then(|object| object.downcast::<FormData>().ok())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected FormData")
                .into()
        })
}

struct EntryListGuard<'a>(&'a Cell<bool>);

impl Drop for EntryListGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

fn construct(
    form: &ElCap,
    submitter: Option<Submitter>,
    encoding: &'static encoding_rs::Encoding,
    ctx: &mut Context,
) -> JsResult<Option<Vec<Entry>>> {
    let constructing = &form.identity.constructing_entry_list;
    if constructing.replace(true) {
        return Ok(None);
    }
    let _guard = EntryListGuard(constructing);
    let entries = {
        let doc = form.host.doc.borrow();
        collect_entries(&doc, form.node, submitter, encoding, |node| {
            Some(doc.selected_files(node))
        })
    };
    let entries = entries
        .into_iter()
        .map(|entry| {
            let value = match entry.value {
                EntryValue::Text(text) => JsString::from(text).into(),
                EntryValue::File(_) if entry.selected_file.is_some() => {
                    let (input, index) = entry.selected_file.expect("selected file");
                    crate::bindings::file_list::selected_file(
                        &ElCap::new(form.host.clone(), input),
                        index,
                        ctx,
                    )?
                }
                EntryValue::File(file) => {
                    let file = file.unwrap_or_else(|| {
                        Blob::new(Vec::new(), "application/octet-stream").file_data(String::new())
                    });
                    File::from_selection(&file, ctx)?.into()
                }
            };
            Ok(Entry {
                name: entry.name.clone(),
                value,
                legacy_isindex: entry.legacy_isindex,
                contains_password: entry.contains_password,
            })
        })
        .collect::<JsResult<Vec<_>>>()?;
    let data = FormData::from_data(FormData(GcRefCell::new(entries)), ctx)?
        .downcast::<FormData>()
        .expect("constructed FormData");
    let event = formdata_event(
        &form.host,
        "formdata",
        data.clone().upcast(),
        (true, false, false),
        true,
        ctx,
    )?;
    crate::events::dispatch_object(ctx, &form.host, form.node, &event)?;
    let entries = data.borrow().data().0.borrow().clone();
    Ok(Some(entries))
}

pub(crate) fn submission_entries(
    form: &ElCap,
    submitter: Option<Submitter>,
    ctx: &mut Context,
) -> JsResult<Option<crate::form_entries::SubmissionData>> {
    let encoding = crate::form_entries::submission_encoding(&form.host.doc.borrow(), form.node);
    let Some(entries) = construct(form, submitter, encoding, ctx)? else {
        return Ok(None);
    };
    let current = form.current();
    if !Rc::ptr_eq(&form.host, &current.host)
        || form.node != current.node
        || !form
            .host
            .doc
            .borrow()
            .is_in_subtree(form.node, DOCUMENT_NODE)
    {
        return Ok(None);
    }
    Ok(Some(crate::form_entries::SubmissionData {
        encoding,
        entries: entries
            .into_iter()
            .map(|entry| {
                let value = match entry.value.as_string() {
                    Some(text) => EntryValue::Text(text.to_std_string_lossy()),
                    None => {
                        let file = entry
                            .value
                            .as_object()
                            .expect("FormData value is a File")
                            .downcast::<File>()
                            .expect("FormData value is a File");
                        let file = file.borrow().data().selection_data();
                        EntryValue::File(Some(file))
                    }
                };
                FormEntry {
                    name: entry.name.clone(),
                    value,
                    legacy_isindex: entry.legacy_isindex,
                    contains_password: entry.contains_password,
                    selected_file: None,
                }
            })
            .collect(),
    }))
}

fn required(args: &[JsValue], index: usize) -> JsResult<&JsValue> {
    args.get(index).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("Missing FormData argument")
            .into()
    })
}

fn string(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(value.to_string(ctx)?.to_std_string_lossy())
}

fn convert_entry(args: &[JsValue], ctx: &mut Context) -> JsResult<Entry> {
    let value = required(args, 1)?;
    let object = value.as_object();
    let file = object
        .as_ref()
        .and_then(|object| object.clone().downcast::<File>().ok());
    let blob = object.and_then(|object| object.downcast::<Blob>().ok());
    let filename = args.get(2).filter(|value| !value.is_undefined());
    if file.is_none() && blob.is_none() && args.len() > 2 {
        return Err(JsNativeError::typ()
            .with_message("A filename requires a Blob or File")
            .into());
    }
    let name = string(&args[0], ctx)?;
    let filename = filename.map(|value| string(value, ctx)).transpose()?;
    let value = match (file, blob, filename) {
        (Some(_), _, None) => value.clone(),
        (Some(file), _, Some(name)) => {
            let mut file: FormFile = file.borrow().data().selection_data();
            file.name = name;
            File::from_selection(&file, ctx)?.into()
        }
        (_, Some(blob), name) => {
            let file = blob
                .borrow()
                .data()
                .file_data(name.unwrap_or_else(|| "blob".to_owned()));
            File::from_selection(&file, ctx)?.into()
        }
        _ => JsString::from(string(value, ctx)?).into(),
    };
    Ok(Entry {
        name,
        value,
        legacy_isindex: false,
        contains_password: false,
    })
}

fn append(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let entry = convert_entry(args, ctx)?;
    data.borrow().data().0.borrow_mut().push(entry);
    Ok(JsValue::undefined())
}

fn delete(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let name = string(required(args, 0)?, ctx)?;
    data.borrow()
        .data()
        .0
        .borrow_mut()
        .retain(|entry| entry.name != name);
    Ok(JsValue::undefined())
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let name = string(required(args, 0)?, ctx)?;
    let value = data
        .borrow()
        .data()
        .0
        .borrow()
        .iter()
        .find(|entry| entry.name == name)
        .map_or_else(JsValue::null, |entry| entry.value.clone());
    Ok(value)
}

fn get_all(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let name = string(required(args, 0)?, ctx)?;
    let data = data.borrow();
    let list = data.data().0.borrow();
    Ok(JsArray::from_iter(
        list.iter()
            .filter(|entry| entry.name == name)
            .map(|entry| entry.value.clone()),
        ctx,
    )
    .into())
}

fn has(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let name = string(required(args, 0)?, ctx)?;
    let found = data
        .borrow()
        .data()
        .0
        .borrow()
        .iter()
        .any(|entry| entry.name == name);
    Ok(found.into())
}

fn set(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let mut replacement = convert_entry(args, ctx)?;
    let data = data.borrow();
    let mut list = data.data().0.borrow_mut();
    if let Some(index) = list.iter().position(|entry| entry.name == replacement.name) {
        replacement.contains_password = list.iter().any(|entry| {
            entry.name == replacement.name
                && entry.contains_password
                && entry.value == replacement.value
        });
        let mut position = 0;
        list.retain(|entry| {
            let keep = position <= index || entry.name != replacement.name;
            position += 1;
            keep
        });
        list[index] = replacement;
    } else {
        list.push(replacement);
    }
    Ok(JsValue::undefined())
}

fn for_each(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let callback = required(args, 0)?.as_callable().ok_or_else(|| {
        JsNativeError::typ().with_message("Expected a callable FormData callback")
    })?;
    let receiver = args.get(1).cloned().unwrap_or_else(JsValue::undefined);
    for index in 0.. {
        let entry = data.borrow().data().0.borrow().get(index).cloned();
        let Some(entry) = entry else { break };
        callback.call(
            &receiver,
            &[
                entry.value.clone(),
                JsString::from(entry.name.as_str()).into(),
                this.clone(),
            ],
            ctx,
        )?;
    }
    Ok(JsValue::undefined())
}

#[derive(Clone, Copy)]
enum IterationKind {
    Entries,
    Keys,
    Values,
}

#[derive(Trace, Finalize, JsData)]
struct FormDataIterator {
    data: JsObject<FormData>,
    #[unsafe_ignore_trace]
    index: Cell<Option<usize>>,
    #[unsafe_ignore_trace]
    kind: IterationKind,
}

fn iterator(this: &JsValue, kind: IterationKind, ctx: &mut Context) -> JsResult<JsValue> {
    let data = form_data(this)?;
    let prototype = ctx
        .realm().host_defined().get::<IteratorPrototype>()
        .expect("installed FormData iterator")
        .0
        .clone();
    let object = JsObject::from_proto_and_data(
        prototype,
        FormDataIterator {
            data,
            index: Cell::new(Some(0)),
            kind,
        },
    );
    Ok(object.upcast().into())
}

fn iterator_next(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .and_then(|object| object.downcast::<FormDataIterator>().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a FormData iterator"))?;
    let object = object.borrow();
    let iterator = object.data();
    let index = iterator.index.get();
    let entry =
        index.and_then(|index| iterator.data.borrow().data().0.borrow().get(index).cloned());
    let (value, done) = if let Some(entry) = entry {
        iterator.index.set(index.map(|index| index + 1));
        let key: JsValue = JsString::from(entry.name.as_str()).into();
        let value = match iterator.kind {
            IterationKind::Entries => JsArray::from_iter([key, entry.value.clone()], ctx).into(),
            IterationKind::Keys => key,
            IterationKind::Values => entry.value.clone(),
        };
        (value, false)
    } else {
        iterator.index.set(None);
        (JsValue::undefined(), true)
    };
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("value"), value, Attribute::all())
        .property(js_string!("done"), done, Attribute::all())
        .build()
        .into())
}

fn entries(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    iterator(this, IterationKind::Entries, ctx)
}

fn keys(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    iterator(this, IterationKind::Keys, ctx)
}

fn values(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    iterator(this, IterationKind::Values, ctx)
}
