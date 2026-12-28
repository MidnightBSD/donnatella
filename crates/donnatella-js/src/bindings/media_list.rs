//! Live CSSOM media query collections.

use std::cell::RefCell;

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, JsData, JsNativeError, JsObject, JsString, JsValue, NativeFunction, js_string,
};
use donnatella_css::serialize_media_queries;

use super::{JsResult2, indexed_list, stylesheet, table};

#[derive(Trace, Finalize, JsData)]
struct Interface(JsObject);

#[derive(Trace, Finalize, JsData)]
struct MediaList {
    owner: JsObject,
    #[unsafe_ignore_trace]
    state: RefCell<MediaState>,
}

struct MediaState {
    text: String,
    queries: Vec<String>,
}

pub(super) fn install(ctx: &mut Context) -> JsResult2<()> {
    let prototype = JsObject::with_object_proto(ctx.intrinsics());
    let constructor = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, _, _| {
            Err(JsNativeError::typ()
                .with_message("Illegal constructor")
                .into())
        }),
    )
    .name(js_string!("MediaList"))
    .constructor(true)
    .build();
    super::install_event_constructor("MediaList", &prototype, &constructor, ctx)?;

    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(text))
        .name(js_string!("get mediaText"))
        .build();
    let set = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(set_text))
        .name(js_string!("set mediaText"))
        .length(1)
        .build();
    super::define_accessor(&prototype, "mediaText", get.into(), Some(set.into()), ctx)?;
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(length))
        .name(js_string!("get length"))
        .build();
    super::define_accessor(&prototype, "length", get.into(), None, ctx)?;
    for (name, arity, callback) in [
        (
            "item",
            1,
            item as boa_engine::native_function::NativeFunctionPointer,
        ),
        ("appendMedium", 1, append_medium),
        ("deleteMedium", 1, delete_medium),
        ("toString", 0, text),
    ] {
        let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(callback))
            .name(js_string!(name))
            .length(arity)
            .build();
        prototype.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .value(method)
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    ctx.realm().host_defined_mut().insert(Interface(prototype));
    Ok(())
}

pub(super) fn create(owner: JsObject, text: String, ctx: &mut Context) -> JsResult2<JsObject> {
    let prototype = ctx
        .realm()
        .host_defined()
        .get::<Interface>()
        .expect("MediaList prototype")
        .0
        .clone();
    let queries = serialize_media_queries(&text);
    let values = strings(&queries);
    let target = JsObject::from_proto_and_data(
        prototype,
        MediaList {
            owner,
            state: RefCell::new(MediaState { text, queries }),
        },
    );
    indexed_list::set_indices(&target, &values, 0, ctx)?;
    indexed_list::wrap_with(
        &target,
        |builder| {
            builder
                .get(get)
                .has(has)
                .own_keys(keys)
                .get_own_property_descriptor(descriptor)
        },
        ctx,
    )
}

fn strings(queries: &[String]) -> Vec<JsString> {
    queries
        .iter()
        .map(|query| JsString::from(query.as_str()))
        .collect()
}

fn receiver(this: &JsValue, ctx: &mut Context) -> JsResult2<JsObject> {
    indexed_list::target(this, ctx)?
        .filter(|target| target.is::<MediaList>())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Invalid MediaList receiver")
                .into()
        })
}

fn refresh(target: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let changed = {
        let list = target
            .downcast_ref::<MediaList>()
            .expect("MediaList target");
        let state = list.state.borrow();
        stylesheet::associated_media_text(&list.owner)
            .filter(|text| *text != state.text)
            .map(|text| (text, state.queries.len()))
    };
    if let Some((text, old_len)) = changed {
        let queries = serialize_media_queries(&text);
        indexed_list::set_indices(target, &strings(&queries), old_len, ctx)?;
        let list = target
            .downcast_ref::<MediaList>()
            .expect("MediaList target");
        *list.state.borrow_mut() = MediaState { text, queries };
    }
    Ok(())
}

fn replace(target: &JsObject, queries: Vec<String>, ctx: &mut Context) -> JsResult2<()> {
    let (owner, old_len) = {
        let list = target
            .downcast_ref::<MediaList>()
            .expect("MediaList target");
        let previous = list.state.borrow();
        (list.owner.clone(), previous.queries.len())
    };
    let text = queries.join(", ");
    stylesheet::set_associated_media_text(&owner, text.clone(), ctx)?;
    indexed_list::set_indices(target, &strings(&queries), old_len, ctx)?;
    let list = target
        .downcast_ref::<MediaList>()
        .expect("MediaList target");
    *list.state.borrow_mut() = MediaState { text, queries };
    Ok(())
}

fn text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = receiver(this, ctx)?;
    refresh(&target, ctx)?;
    let list = target
        .downcast_ref::<MediaList>()
        .expect("MediaList target");
    let text = list.state.borrow().queries.join(", ");
    Ok(JsString::from(text).into())
}

fn set_text(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = receiver(this, ctx)?;
    let value = args.first().cloned().unwrap_or_default();
    let text = if value.is_null() {
        String::new()
    } else {
        value.to_string(ctx)?.to_std_string_escaped()
    };
    replace(&target, serialize_media_queries(&text), ctx)?;
    Ok(JsValue::undefined())
}

fn length(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = receiver(this, ctx)?;
    refresh(&target, ctx)?;
    let list = target
        .downcast_ref::<MediaList>()
        .expect("MediaList target");
    let length = list.state.borrow().queries.len() as u32;
    Ok(length.into())
}

fn item(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = receiver(this, ctx)?;
    let index = required(args)?.to_u32(ctx)? as usize;
    refresh(&target, ctx)?;
    let list = target
        .downcast_ref::<MediaList>()
        .expect("MediaList target");
    let state = list.state.borrow();
    Ok(state
        .queries
        .get(index)
        .map_or_else(JsValue::null, |value| JsString::from(value.as_str()).into()))
}

fn required(args: &[JsValue]) -> JsResult2<&JsValue> {
    args.first().ok_or_else(|| {
        JsNativeError::typ()
            .with_message("Missing MediaList argument")
            .into()
    })
}

fn append_medium(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = receiver(this, ctx)?;
    let input = required(args)?.to_string(ctx)?.to_std_string_escaped();
    let mut parsed = serialize_media_queries(&input);
    if parsed.len() != 1 {
        return Ok(JsValue::undefined());
    }
    refresh(&target, ctx)?;
    let mut current = target
        .downcast_ref::<MediaList>()
        .expect("MediaList target")
        .state
        .borrow()
        .queries
        .clone();
    let value = parsed.pop().expect("one media query");
    if !current.contains(&value) {
        current.push(value);
        replace(&target, current, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn delete_medium(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = receiver(this, ctx)?;
    let input = required(args)?.to_string(ctx)?.to_std_string_escaped();
    let parsed = serialize_media_queries(&input);
    let [value] = parsed.as_slice() else {
        return Ok(JsValue::undefined());
    };
    refresh(&target, ctx)?;
    let mut current = target
        .downcast_ref::<MediaList>()
        .expect("MediaList target")
        .state
        .borrow()
        .queries
        .clone();
    let count = current.len();
    current.retain(|query| query != value);
    if current.len() == count {
        return Err(crate::dom_exception::new_error(
            "NotFoundError",
            "Media query was not present",
            ctx,
        ));
    }
    replace(&target, current, ctx)?;
    Ok(JsValue::undefined())
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("MediaList target");
    if matches!(args[1].to_property_key(ctx)?, PropertyKey::Index(_)) {
        refresh(&target, ctx)?;
    }
    table::reflect_call("get", args, ctx)
}

fn has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("MediaList target");
    let key = args[1].to_property_key(ctx)?;
    if matches!(key, PropertyKey::Index(_)) {
        refresh(&target, ctx)?;
    }
    Ok(target.has_property(key, ctx)?.into())
}

fn keys(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("MediaList target");
    refresh(&target, ctx)?;
    Ok(JsArray::from_iter(
        target
            .own_property_keys(ctx)?
            .into_iter()
            .map(JsValue::from),
        ctx,
    )
    .into())
}

fn descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("MediaList target");
    if matches!(args[1].to_property_key(ctx)?, PropertyKey::Index(_)) {
        refresh(&target, ctx)?;
    }
    table::reflect_call("getOwnPropertyDescriptor", args, ctx)
}
