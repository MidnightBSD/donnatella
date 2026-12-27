//! Restricted Location properties for cross-origin WindowProxy access.

use std::rc::{Rc, Weak};

use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::{JsArray, JsProxy};
use boa_engine::{Context, JsData, JsObject, JsResult, JsValue, NativeFunction, js_string};
use donnatella_net::Url;

use crate::{DomHost, NavigationInitiator, NavigationRequest, Origin};

use super::{fallback_keys, security_error};

#[derive(Clone, Trace, Finalize)]
pub(super) struct Location {
    pub(super) object: JsObject,
    pub(super) write: JsObject,
    pub(super) read: JsObject,
}

#[derive(Trace, Finalize, JsData)]
struct LocationTarget {
    write: JsObject,
    replace: JsObject,
}

#[derive(Clone, Trace, Finalize)]
struct Navigation {
    #[unsafe_ignore_trace]
    owner: Weak<DomHost>,
    #[unsafe_ignore_trace]
    destination: Weak<DomHost>,
    owner_origin: Origin,
}

impl Location {
    pub(super) fn new(
        owner: Weak<DomHost>,
        owner_origin: Origin,
        destination: &Rc<DomHost>,
        ctx: &mut Context,
    ) -> JsResult<Self> {
        let navigation = Navigation {
            owner,
            destination: Rc::downgrade(destination),
            owner_origin,
        };
        let write: JsObject = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(
                |_, args, navigation: &Navigation, ctx| navigate(navigation, args, false, ctx),
                navigation.clone(),
            ),
        )
        .name(js_string!("set href"))
        .length(1)
        .build()
        .into();
        let replace: JsObject = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(
                |_, args, navigation: &Navigation, ctx| navigate(navigation, args, true, ctx),
                navigation,
            ),
        )
        .name(js_string!("replace"))
        .length(1)
        .build()
        .into();
        let object: JsObject = JsProxy::builder(JsObject::from_proto_and_data(
            None,
            LocationTarget {
                write: write.clone(),
                replace,
            },
        ))
        .get(get)
        .set(set)
        .has(has)
        .get_own_property_descriptor(descriptor)
        .own_keys(own_keys)
        .define_property(deny)
        .delete_property(deny)
        .set_prototype_of(|_, args, _| Ok(args[1].is_null().into()))
        .prevent_extensions(|_, _, _| Ok(false.into()))
        .build(ctx)?
        .into();
        let read = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(
                |_, _, location: &JsObject, _| Ok(location.clone().into()),
                object.clone(),
            ),
        )
        .name(js_string!("get location"))
        .build()
        .into();
        Ok(Self {
            object,
            write,
            read,
        })
    }
}

fn navigate(
    navigation: &Navigation,
    args: &[JsValue],
    replace: bool,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    // This capability only grants the embedding document navigation of its
    // own child. It stays bound to the specific document that issued it.
    if !crate::origin::caller_origin(ctx)
        .is_some_and(|origin| origin.same_origin(&navigation.owner_origin))
    {
        return Err(security_error(ctx));
    }
    let value = args.first().cloned().unwrap_or_default().to_string(ctx)?;
    let owner = navigation
        .owner
        .upgrade()
        .filter(|host| host.has_browsing_context.get())
        .ok_or_else(|| security_error(ctx))?;
    let destination = navigation
        .destination
        .upgrade()
        .filter(|host| host.has_browsing_context.get())
        .ok_or_else(|| security_error(ctx))?;
    let source = crate::caller_navigation_host(ctx).unwrap_or_else(|| owner.clone());
    if crate::bindings::document_global(&source).is_none()
        || !source
            .navigation_sandbox
            .get()
            .permits(&source, &destination)
    {
        return Err(security_error(ctx));
    }
    let initiator = NavigationInitiator::capture(ctx)
        .unwrap_or_else(|| NavigationInitiator::from_host(&owner, navigation.owner_origin.clone()));
    let base = Url::parse(&initiator.base_url).ok();
    let url = Url::parse_with_base(&value.to_std_string_lossy(), base.as_ref()).map_err(|_| {
        crate::dom_exception::new_error("SyntaxError", "Invalid navigation URL", ctx)
    })?;
    if !matches!(url.scheme(), "http" | "https" | "data") && !crate::is_about_blank(&url) {
        return Err(security_error(ctx));
    }
    *destination.navigated_to.borrow_mut() = Some(NavigationRequest::Load {
        url: url.to_string(),
        replace,
        initiator: Some(initiator),
    });
    destination.mark_dirty();
    Ok(JsValue::undefined())
}

fn target(args: &[JsValue]) -> JsObject<LocationTarget> {
    args[0]
        .as_object()
        .expect("location proxy target")
        .downcast::<LocationTarget>()
        .expect("native location proxy target")
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if args[1] == JsValue::from(js_string!("replace")) {
        return Ok(target(args).borrow().data().replace.clone().into());
    }
    if fallback_keys().contains(&args[1]) {
        return Ok(JsValue::undefined());
    }
    Err(security_error(ctx))
}

fn set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if args[1] != JsValue::from(js_string!("href")) {
        return Err(security_error(ctx));
    }
    let write = target(args).borrow().data().write.clone();
    write.call(&JsValue::undefined(), &args[2..3], ctx)?;
    Ok(true.into())
}

fn has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if args[1] == JsValue::from(js_string!("href")) {
        return Ok(true.into());
    }
    get(&JsValue::undefined(), args, ctx).map(|_| true.into())
}

fn descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let descriptor = JsObject::with_null_proto();
    if args[1] == JsValue::from(js_string!("href")) {
        descriptor.create_data_property_or_throw(
            js_string!("set"),
            target(args).borrow().data().write.clone(),
            ctx,
        )?;
    } else {
        descriptor.create_data_property_or_throw(
            js_string!("value"),
            get(&JsValue::undefined(), args, ctx)?,
            ctx,
        )?;
    }
    descriptor.create_data_property_or_throw(js_string!("configurable"), true, ctx)?;
    Ok(descriptor.into())
}

fn own_keys(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let keys = [
        JsValue::from(js_string!("href")),
        js_string!("replace").into(),
    ]
    .into_iter()
    .chain(fallback_keys());
    Ok(JsArray::from_iter(keys, ctx).into())
}

fn deny(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Err(security_error(ctx))
}
