//! Web IDL DOMException objects for browser API failures.

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{Context, JsData, JsError, JsNativeError, JsResult, JsString, JsValue, js_string};

// The numeric codes are one-based. Obsolete constants without a corresponding
// current exception name still exist on the interface.
const EXCEPTIONS: [(&str, Option<&str>); 25] = [
    ("INDEX_SIZE_ERR", Some("IndexSizeError")),
    ("DOMSTRING_SIZE_ERR", None),
    ("HIERARCHY_REQUEST_ERR", Some("HierarchyRequestError")),
    ("WRONG_DOCUMENT_ERR", Some("WrongDocumentError")),
    ("INVALID_CHARACTER_ERR", Some("InvalidCharacterError")),
    ("NO_DATA_ALLOWED_ERR", None),
    ("NO_MODIFICATION_ALLOWED_ERR", Some("NoModificationAllowedError")),
    ("NOT_FOUND_ERR", Some("NotFoundError")),
    ("NOT_SUPPORTED_ERR", Some("NotSupportedError")),
    ("INUSE_ATTRIBUTE_ERR", Some("InUseAttributeError")),
    ("INVALID_STATE_ERR", Some("InvalidStateError")),
    ("SYNTAX_ERR", Some("SyntaxError")),
    ("INVALID_MODIFICATION_ERR", Some("InvalidModificationError")),
    ("NAMESPACE_ERR", Some("NamespaceError")),
    ("INVALID_ACCESS_ERR", Some("InvalidAccessError")),
    ("VALIDATION_ERR", None),
    ("TYPE_MISMATCH_ERR", Some("TypeMismatchError")),
    ("SECURITY_ERR", Some("SecurityError")),
    ("NETWORK_ERR", Some("NetworkError")),
    ("ABORT_ERR", Some("AbortError")),
    ("URL_MISMATCH_ERR", Some("URLMismatchError")),
    ("QUOTA_EXCEEDED_ERR", Some("QuotaExceededError")),
    ("TIMEOUT_ERR", Some("TimeoutError")),
    ("INVALID_NODE_TYPE_ERR", Some("InvalidNodeTypeError")),
    ("DATA_CLONE_ERR", Some("DataCloneError")),
];

#[derive(Trace, Finalize, JsData)]
struct DomException {
    name: JsString,
    message: JsString,
}

impl Class for DomException {
    const NAME: &'static str = "DOMException";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        for (index, (constant, _)) in EXCEPTIONS.iter().enumerate() {
            let key = js_string!(*constant);
            let code = (index + 1) as u32;
            class.property(key.clone(), code, Attribute::ENUMERABLE)
                .static_property(key, code, Attribute::ENUMERABLE);
        }
        for (property, getter) in [
            ("name", name as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>),
            ("message", message),
            ("code", code),
        ] {
            let getter = FunctionObjectBuilder::new(class.context().realm(), NativeFunction::from_fn_ptr(getter))
                .name(js_string!(format!("get {property}"))).build();
            class.accessor(js_string!(property), Some(getter), None, Attribute::ENUMERABLE | Attribute::CONFIGURABLE);
        }
        class.property(JsSymbol::to_string_tag(), js_string!("DOMException"), Attribute::CONFIGURABLE);
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let mut string = |index, fallback: &str| {
            args.get(index).filter(|value: &&JsValue| !value.is_undefined())
                .map_or_else(|| Ok(JsString::from(fallback)), |value| value.to_string(ctx))
        };
        let message = string(0, "")?;
        let name = string(1, "Error")?;
        Ok(Self { name, message })
    }
}

fn receiver(value: &JsValue) -> JsResult<JsObject<DomException>> {
    value.as_object().and_then(|object| object.downcast::<DomException>().ok())
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a DOMException receiver").into())
}

fn name(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(receiver(this)?.borrow().data().name.clone().into())
}

fn message(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(receiver(this)?.borrow().data().message.clone().into())
}

fn code(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let exception = receiver(this)?;
    let exception = exception.borrow();
    let name = exception.data().name.to_std_string_lossy();
    let code = EXCEPTIONS.iter().position(|(_, candidate)| *candidate == Some(name.as_str()))
        .map_or(0, |index| (index + 1) as u32);
    Ok(code.into())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<DomException>()?;
    ctx.global_object().define_property_or_throw(
        js_string!("DOMException"),
        PropertyDescriptor::builder().enumerable(false).build(),
        ctx,
    )?;
    let prototype = ctx.intrinsics().constructors().error().prototype();
    ctx.get_global_class::<DomException>().expect("registered DOMException")
        .prototype().set_prototype(Some(prototype));
    Ok(())
}

pub(crate) fn new_error(name: &str, message: &str, ctx: &mut Context) -> JsError {
    match DomException::from_data(DomException {
        name: JsString::from(name),
        message: JsString::from(message),
    }, ctx) {
        Ok(object) => JsError::from_opaque(object.into()),
        Err(error) => error,
    }
}
