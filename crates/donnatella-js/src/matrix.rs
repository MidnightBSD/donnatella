//! Minimal `DOMMatrix` stub. Parses the CSS `transform` lists
//! `getComputedStyle` produces (`none`, `matrix(...)`, `matrix3d(...)`) and
//! exposes the component properties scripts read (`a`..`f`, `m11`..`m44`,
//! `is2D`, `isIdentity`). Transform *arithmetic* methods are approximate:
//! they return a new matrix but only `translate` composes translation
//! components exactly. Enough for feature-detection and animation code
//! that inspects computed transforms.

use boa_engine::gc::{Finalize, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsObject, JsValue};

use crate::bindings::{arg_string, nf, JsResult2};

/// `DOMMatrix.prototype`, stored in the context so `matrix_object` can root
/// instances at it and `instanceof DOMMatrix` walks the chain. (boa's
/// `FunctionObjectBuilder` does not create a `prototype` property, so without
/// this `x instanceof DOMMatrix` throws "function has non-object prototype".)
#[derive(Trace, Finalize, JsData)]
struct DomMatrixPrototype(JsObject);

pub fn install(ctx: &mut Context) -> JsResult2<()> {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    let ctor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(ctor))
        .name(js_string!("DOMMatrix"))
        .constructor(true)
        .build();
    ctor.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder().value(proto.clone()).build(),
        ctx,
    )?;
    proto.define_property_or_throw(
        js_string!("constructor"),
        PropertyDescriptor::builder()
            .value(ctor.clone())
            .writable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    proto.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!("DOMMatrix"))
            .configurable(true)
            .build(),
        ctx,
    )?;
    ctx.register_global_property(
        js_string!("DOMMatrix"),
        JsValue::from(ctor),
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )?;
    ctx.realm().host_defined_mut().insert(DomMatrixPrototype(proto));
    Ok(())
}

/// The 4x4 matrix in column-major m11..m44 order (m41/m42 = e/f).
type Matrix = [f64; 16];

const IDENTITY: Matrix = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

fn parse_matrix(init: &str) -> (Matrix, bool) {
    let init = init.trim();
    if init.is_empty() || init.eq_ignore_ascii_case("none") {
        return (IDENTITY, true);
    }
    let (name, args) = match init.split_once('(') {
        Some((name, rest)) => (name.trim(), rest.trim_end_matches(')')),
        None => return (IDENTITY, true),
    };
    let values: Vec<f64> = args
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches("px").parse::<f64>().unwrap_or(0.0))
        .collect();
    match name.to_ascii_lowercase().as_str() {
        "matrix" if values.len() == 6 => {
            let [a, b, c, d, e, f] = [values[0], values[1], values[2], values[3], values[4], values[5]];
            (
                [
                    a, b, 0.0, 0.0, //
                    c, d, 0.0, 0.0, //
                    0.0, 0.0, 1.0, 0.0, //
                    e, f, 0.0, 1.0,
                ],
                true,
            )
        }
        "matrix3d" if values.len() == 16 => {
            let mut m = [0.0; 16];
            m.copy_from_slice(&values);
            (m, false)
        }
        "translate" | "translatex" | "translatey" => {
            let mut m = IDENTITY;
            let x = values.first().copied().unwrap_or(0.0);
            let y = if name.eq_ignore_ascii_case("translatex") {
                0.0
            } else {
                values.get(1).copied().unwrap_or(0.0)
            };
            m[12] = x;
            m[13] = if name.eq_ignore_ascii_case("translatey") { x } else { y };
            (m, true)
        }
        "scale" | "scalex" | "scaley" => {
            let mut m = IDENTITY;
            let x = values.first().copied().unwrap_or(1.0);
            let y = if name.eq_ignore_ascii_case("scalex") {
                1.0
            } else {
                values.get(1).copied().unwrap_or(x)
            };
            m[0] = x;
            m[5] = if name.eq_ignore_ascii_case("scaley") { x } else { y };
            (m, true)
        }
        _ => (IDENTITY, true),
    }
}

fn matrix_object(m: Matrix, is_2d: bool, ctx: &mut Context) -> JsResult2<JsValue> {
    let obj = match ctx.realm().host_defined().get::<DomMatrixPrototype>() {
        Some(proto) => JsObject::from_proto_and_data(proto.0.clone(), boa_engine::builtins::object::OrdinaryObject),
        None => JsObject::with_object_proto(ctx.intrinsics()),
    };
    // 2D shorthand components
    for (name, value) in [
        ("a", m[0]),
        ("b", m[1]),
        ("c", m[4]),
        ("d", m[5]),
        ("e", m[12]),
        ("f", m[13]),
    ] {
        obj.create_data_property_or_throw(js_string!(name), JsValue::from(value), ctx)?;
    }
    // Full 4x4 components (column-major storage: m[col * 4 + row], and the
    // spec names them m<column><row>, so m41/m42 are the 2D e/f translation).
    for col in 0..4 {
        for row in 0..4 {
            let name = format!("m{}{}", col + 1, row + 1);
            obj.create_data_property_or_throw(
                js_string!(name.as_str()),
                JsValue::from(m[col * 4 + row]),
                ctx,
            )?;
        }
    }
    let identity = m.iter().enumerate().all(|(i, v)| *v == IDENTITY[i]);
    obj.create_data_property_or_throw(js_string!("is2D"), JsValue::from(is_2d), ctx)?;
    obj.create_data_property_or_throw(js_string!("isIdentity"), JsValue::from(identity), ctx)?;
    // Arithmetic methods: approximate but chainable.
    for name in [
        "multiply", "multiplySelf", "translate", "translateSelf", "scale", "scaleSelf", "rotate",
        "rotateSelf", "rotateAxisAngle", "rotateAxisAngleSelf", "skewX", "skewXSelf", "skewY",
        "skewYSelf", "inverse", "invertSelf",
    ] {
        let f = nf(
            NativeFunction::from_copy_closure_with_captures(
                |_t, _args, (m, is_2d): &(Matrix, bool), ctx: &mut Context| {
                    Ok(matrix_object(*m, *is_2d, ctx)?)
                },
                (m, is_2d),
            ),
            ctx,
        );
        obj.create_data_property_or_throw(js_string!(name), f, ctx)?;
    }
    let to_string = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_t, _args, (m, is_2d): &(Matrix, bool), ctx: &mut Context| {
                let s = if *is_2d {
                    format!(
                        "matrix({}, {}, {}, {}, {}, {})",
                        m[0], m[1], m[4], m[5], m[12], m[13]
                    )
                } else {
                    let inner: Vec<String> = m.iter().map(|v| v.to_string()).collect();
                    format!("matrix3d({})", inner.join(", "))
                };
                let _ = ctx;
                Ok(JsValue::from(js_string!(s.as_str())))
            },
            (m, is_2d),
        ),
        ctx,
    );
    obj.create_data_property_or_throw(js_string!("toString"), to_string, ctx)?;
    Ok(JsValue::from(obj))
}

fn ctor(_t: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let init = arg_string(args, 0, ctx)?;
    let (m, is_2d) = parse_matrix(&init);
    matrix_object(m, is_2d, ctx)
}
