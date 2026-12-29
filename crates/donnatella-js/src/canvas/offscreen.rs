//! Native backing for window OffscreenCanvas 2D contexts.

use std::rc::{Rc, Weak};

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::gc::{Finalize, Gc, GcRefCell, Trace};
use boa_engine::native_function::NativeFunction;
use boa_engine::object::{builtins::JsPromise, FunctionObjectBuilder, JsObject};
use boa_engine::property::Attribute;
use boa_engine::symbol::JsSymbol;
use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsValue};

use super::{
    bitmap::{self, Snapshot},
    export::{BlobTask, Format},
    install_context_methods, BackingBudget, Canvas, CanvasBitmap, CanvasTarget, ContextBinding,
};
use crate::dom_exception::new_error;
use crate::host::DomHost;

#[derive(Trace, Finalize, JsData)]
struct RealmHost(#[unsafe_ignore_trace] Weak<DomHost>);

pub(super) type Backing = Gc<GcRefCell<State>>;

#[derive(Trace, Finalize)]
pub(super) struct State {
    #[unsafe_ignore_trace]
    owner: Weak<DomHost>,
    #[unsafe_ignore_trace]
    budget: BackingBudget,
    dimensions: (u64, u64),
    alpha: bool,
    canvas: Option<Canvas>,
    context: Option<JsObject>,
}

impl State {
    pub(super) fn owner(&self) -> Option<Rc<DomHost>> {
        self.owner.upgrade()
    }

    pub(super) fn canvas(&self) -> Option<&Canvas> {
        self.canvas.as_ref()
    }

    pub(super) fn canvas_mut(&mut self) -> Option<&mut Canvas> {
        self.canvas.as_mut()
    }

    pub(super) fn ensure(&mut self) -> bool {
        if self.canvas.is_none() {
            let (w, h) = self.dimensions;
            if let (Ok(w), Ok(h)) = (u32::try_from(w), u32::try_from(h)) {
                self.canvas = Canvas::with_alpha((w, h), &self.budget, self.alpha);
            }
        }
        self.canvas.is_some()
    }
}

#[derive(Trace, Finalize, JsData)]
struct OffscreenCanvas(Backing);

#[derive(Trace, Finalize, JsData)]
struct Context2d {
    canvas: JsObject,
    backing: Backing,
}

type Callback = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn getter(class: &mut ClassBuilder<'_>, name: &str, read: Callback, write: Option<Callback>) {
    let realm = class.context().realm().clone();
    let get = FunctionObjectBuilder::new(&realm, NativeFunction::from_fn_ptr(read))
        .name(js_string!(format!("get {name}")))
        .build();
    let set = write.map(|write| {
        FunctionObjectBuilder::new(&realm, NativeFunction::from_fn_ptr(write))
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

impl Class for OffscreenCanvas {
    const NAME: &'static str = "OffscreenCanvas";
    const LENGTH: usize = 2;

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        getter(
            class,
            "width",
            |this, _, _| Ok((receiver(this)?.borrow().dimensions.0 as f64).into()),
            Some(|this, args, ctx| set_dimension(this, args, ctx, true)),
        );
        getter(
            class,
            "height",
            |this, _, _| Ok((receiver(this)?.borrow().dimensions.1 as f64).into()),
            Some(|this, args, ctx| set_dimension(this, args, ctx, false)),
        );
        class.method(
            js_string!("getContext"),
            1,
            NativeFunction::from_fn_ptr(get_context),
        );
        class.method(
            js_string!("transferToImageBitmap"),
            0,
            NativeFunction::from_fn_ptr(transfer_to_image_bitmap),
        );
        class.method(
            js_string!("convertToBlob"),
            0,
            NativeFunction::from_fn_ptr(convert_to_blob),
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("OffscreenCanvas"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let [width, height, ..] = args else {
            return Err(JsNativeError::typ()
                .with_message("OffscreenCanvas requires width and height")
                .into());
        };
        let dimensions = (dimension(width, ctx)?, dimension(height, ctx)?);
        let owner = ctx
            .realm()
            .host_defined()
            .get::<RealmHost>()
            .and_then(|host| host.0.upgrade())
            .ok_or_else(|| {
                JsNativeError::typ().with_message("OffscreenCanvas has no owning document")
            })?;
        Ok(Self(Gc::new(GcRefCell::new(State {
            owner: Rc::downgrade(&owner),
            budget: owner.canvas_budget.clone(),
            dimensions,
            alpha: true,
            canvas: None,
            context: None,
        }))))
    }
}

impl Class for Context2d {
    const NAME: &'static str = "OffscreenCanvasRenderingContext2D";

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        getter(
            class,
            "canvas",
            |this, _, _| {
                let object = this.as_object().ok_or_else(context_error)?;
                let context = object.downcast_ref::<Self>().ok_or_else(context_error)?;
                Ok(context.canvas.clone().into())
            },
            None,
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_string!("OffscreenCanvasRenderingContext2D"),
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

fn context_error() -> JsNativeError {
    JsNativeError::typ().with_message("Expected an OffscreenCanvasRenderingContext2D")
}

pub(super) fn context_target(value: &JsValue) -> JsResult<CanvasTarget> {
    value
        .as_object()
        .and_then(|object| {
            object
                .downcast_ref::<Context2d>()
                .map(|data| CanvasTarget::Offscreen(data.backing.clone()))
        })
        .ok_or_else(|| context_error().into())
}

pub(crate) fn install(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult<()> {
    ctx.realm()
        .host_defined_mut()
        .insert(RealmHost(Rc::downgrade(host)));
    ctx.register_global_class::<OffscreenCanvas>()?;
    ctx.register_global_class::<Context2d>()?;
    let prototype = ctx
        .get_global_class::<Context2d>()
        .expect("registered offscreen context")
        .prototype();
    install_context_methods(&prototype, ContextBinding::Offscreen, ctx)
}

fn dimension(value: &JsValue, ctx: &mut Context) -> JsResult<u64> {
    let number = value.to_number(ctx)?.trunc();
    if !(0.0..18_446_744_073_709_551_616.0).contains(&number) {
        return Err(JsNativeError::typ()
            .with_message("OffscreenCanvas dimension is out of range")
            .into());
    }
    Ok(number as u64)
}

pub(super) fn backing(value: &JsValue) -> Option<Backing> {
    value
        .as_object()?
        .downcast_ref::<OffscreenCanvas>()
        .map(|canvas| canvas.0.clone())
}

fn receiver(value: &JsValue) -> JsResult<Backing> {
    backing(value).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("Expected an OffscreenCanvas")
            .into()
    })
}

fn set_dimension(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
    width: bool,
) -> JsResult<JsValue> {
    let backing = receiver(this)?;
    let value = dimension(&args.first().cloned().unwrap_or_default(), ctx)?;
    let mut state = backing.borrow_mut();
    if width {
        state.dimensions.0 = value;
    } else {
        state.dimensions.1 = value;
    }
    // Keep the context object while discarding the pixels and drawing state,
    // including when an assignment sets the dimension to its previous value.
    state.canvas = None;
    Ok(JsValue::undefined())
}

fn get_context(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let backing = receiver(this)?;
    let kind = args
        .first()
        .cloned()
        .unwrap_or_default()
        .to_string(ctx)?
        .to_std_string_escaped();
    match kind.as_str() {
        "2d" => {}
        "bitmaprenderer" | "webgl" | "webgl2" | "webgpu" => return Ok(JsValue::null()),
        _ => {
            return Err(JsNativeError::typ()
                .with_message("Unknown OffscreenCanvas context type")
                .into())
        }
    }
    if let Some(context) = backing.borrow().context.clone() {
        return Ok(context.into());
    }
    let alpha = if let Some(options) = args.get(1).and_then(JsValue::as_object) {
        let alpha = options.get(js_string!("alpha"), ctx)?;
        alpha.is_undefined() || alpha.to_boolean()
    } else {
        true
    };
    {
        let mut state = backing.borrow_mut();
        // An option getter can already have selected this context.
        if let Some(context) = state.context.clone() {
            return Ok(context.into());
        }
        state.alpha = alpha;
        state.canvas = None;
        if !state.ensure() {
            return Ok(JsValue::null());
        }
    }
    let context = Context2d::from_data(
        Context2d {
            canvas: this.as_object().expect("checked canvas receiver"),
            backing: backing.clone(),
        },
        ctx,
    )?;
    backing.borrow_mut().context = Some(context.clone());
    Ok(context.into())
}

pub(super) fn image_source(
    backing: &Backing,
    target: Option<&Rc<DomHost>>,
    freeze: bool,
    ctx: &mut Context,
) -> JsResult<Option<Snapshot>> {
    let mut state = backing.borrow_mut();
    if state.dimensions.0 == 0 || state.dimensions.1 == 0 {
        drop(state);
        return Err(new_error(
            "InvalidStateError",
            "Canvas source has no pixels",
            ctx,
        ));
    }
    if !state.ensure() {
        return Ok(None);
    }
    let canvas = state.canvas().expect("backing ensured");
    let clean = state
        .owner()
        .zip(target)
        .is_some_and(|(owner, target)| super::same_source_origin(&owner, target));
    let surface = if freeze {
        state.budget.copy_surface(&canvas.surface, canvas.size)
    } else {
        Some(canvas.surface.clone())
    };
    Ok(surface.map(|surface| Snapshot {
        surface,
        origin_clean: canvas.origin_clean.get() && clean,
    }))
}

fn transfer_to_image_bitmap(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let backing = receiver(this)?;
    let snapshot = {
        let mut state = backing.borrow_mut();
        if state.context.is_none() {
            drop(state);
            return Err(new_error(
                "InvalidStateError",
                "OffscreenCanvas has no rendering context",
                ctx,
            ));
        }
        if !state.ensure() || state.dimensions.0 == 0 || state.dimensions.1 == 0 {
            drop(state);
            return Err(new_error(
                "UnknownError",
                "OffscreenCanvas has no transferable bitmap",
                ctx,
            ));
        }
        let canvas = state.canvas().expect("backing ensured");
        state
            .budget
            .copy_surface(&canvas.surface, canvas.size)
            .map(|surface| Snapshot {
                surface,
                origin_clean: canvas.origin_clean.get(),
            })
    };
    let snapshot = snapshot.ok_or_else(|| {
        new_error(
            "UnknownError",
            "OffscreenCanvas bitmap allocation failed",
            ctx,
        )
    })?;
    let bitmap = bitmap::into_object(snapshot, ctx)?;
    let cleared = {
        let state = backing.borrow();
        let canvas = state.canvas().expect("backing ensured");
        let draw = &canvas.draw;
        // Cairo binds its path, clip and saved states to the drawing context.
        // Rotate the pixels through a leased copy and clear without resetting that context.
        draw.save()
            .and_then(|()| {
                draw.identity_matrix();
                draw.reset_clip();
                draw.set_operator(cairo::Operator::Clear);
                let painted = draw.paint();
                let restored = draw.restore();
                painted.and(restored)
            })
            .map(|()| canvas.origin_clean.set(true))
    };
    cleared.map_err(|_| {
        new_error(
            "UnknownError",
            "OffscreenCanvas could not clear its bitmap",
            ctx,
        )
    })?;
    Ok(bitmap.into())
}

fn convert_to_blob(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (promise, resolver) = JsPromise::new_pending(ctx);
    let input = (|| {
        let backing = receiver(this)?;
        let format = Format::from_options(args.first(), ctx)?;
        let state = backing.borrow();
        let owner = state.owner();
        let security_error = state
            .canvas()
            .is_some_and(|canvas| !canvas.origin_clean.get());
        let (width, height) = state.dimensions;
        let snapshot =
            if !security_error && width != 0 && height != 0 {
                let size = u32::try_from(width).ok().zip(u32::try_from(height).ok());
                size.filter(|&size| Canvas::supports_size(size))
                    .and_then(|size| Some((size, state.budget.reserve(size)?)))
                    .map(|((width, height), lease)| {
                        let bitmap = state.canvas().and_then(Canvas::bitmap).unwrap_or_else(|| {
                            CanvasBitmap {
                                width,
                                height,
                                rgba: vec![0; width as usize * height as usize * 4],
                            }
                        });
                        (bitmap, lease)
                    })
            } else {
                None
            };
        drop(state);
        let owner = owner.ok_or_else(|| {
            new_error(
                "InvalidStateError",
                "OffscreenCanvas has no owning document",
                ctx,
            )
        })?;
        if security_error {
            return Err(new_error(
                "SecurityError",
                "Canvas contains cross-origin pixels",
                ctx,
            ));
        }
        if width == 0 || height == 0 {
            return Err(new_error(
                "IndexSizeError",
                "OffscreenCanvas has no pixels",
                ctx,
            ));
        }
        let (bitmap, lease) = snapshot
            .ok_or_else(|| new_error("EncodingError", "Canvas bitmap allocation failed", ctx))?;
        Ok((owner, format, bitmap, lease))
    })();
    match input {
        Ok((host, format, bitmap, lease)) => host.canvas_blob_tasks.borrow_mut().push(
            BlobTask::promise(resolver, ctx.realm().clone(), format, bitmap, lease),
        ),
        Err(error) => {
            resolver
                .reject
                .call(&JsValue::undefined(), &[error.into_opaque(ctx)?], ctx)?;
        }
    }
    Ok(promise.into())
}
