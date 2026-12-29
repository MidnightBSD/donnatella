//! Native backing for window OffscreenCanvas 2D contexts.

use std::cell::RefCell;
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
    install_context_methods, BackingBudget, BackingLease, Canvas, CanvasBitmap, CanvasTarget,
    ContextBinding,
};
use crate::bindings::ElCap;
use crate::dom_exception::new_error;
use crate::host::DomHost;
use donnatella_dom::NodeId;

#[derive(Trace, Finalize, JsData)]
struct RealmHost(#[unsafe_ignore_trace] Weak<DomHost>);

pub(super) type Backing = Gc<GcRefCell<State>>;

struct PlaceholderLink {
    target: RefCell<(Weak<DomHost>, NodeId)>,
}

#[derive(Trace, Finalize)]
pub(crate) struct Placeholder {
    #[unsafe_ignore_trace]
    link: Rc<PlaceholderLink>,
    pending: Option<Backing>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Live,
    TransferTarget,
    Detached,
}

#[derive(Trace, Finalize)]
pub(super) struct State {
    #[unsafe_ignore_trace]
    mode: Mode,
    #[unsafe_ignore_trace]
    owner: Weak<DomHost>,
    #[unsafe_ignore_trace]
    budget: BackingBudget,
    #[unsafe_ignore_trace]
    placeholder: Weak<PlaceholderLink>,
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
        if self.mode != Mode::Live {
            return false;
        }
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

impl OffscreenCanvas {
    fn new(
        owner: &Rc<DomHost>,
        dimensions: (u64, u64),
        placeholder: Weak<PlaceholderLink>,
    ) -> Self {
        Self(Gc::new(GcRefCell::new(State {
            mode: Mode::Live,
            owner: Rc::downgrade(owner),
            budget: owner.canvas_budget.clone(),
            placeholder,
            dimensions,
            alpha: true,
            canvas: None,
            context: None,
        })))
    }
}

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
        Ok(Self::new(&owner, dimensions, Weak::new()))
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
    require_live(&backing, ctx)?;
    let mut state = backing.borrow_mut();
    if width {
        state.dimensions.0 = value;
    } else {
        state.dimensions.1 = value;
    }
    // Keep the context object while discarding the pixels and drawing state,
    // including when an assignment sets the dimension to its previous value.
    state.canvas = None;
    drop(state);
    schedule_publication(&backing);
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
    require_live(&backing, ctx)?;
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
        require_live(&backing, ctx)?;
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
    schedule_publication(&backing);
    Ok(context.into())
}

pub(super) fn image_source(
    backing: &Backing,
    target: Option<&Rc<DomHost>>,
    freeze: bool,
    ctx: &mut Context,
) -> JsResult<Option<Snapshot>> {
    require_live(backing, ctx)?;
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
    require_live(&backing, ctx)?;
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
    schedule_publication(&backing);
    Ok(bitmap.into())
}

fn convert_to_blob(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (promise, resolver) = JsPromise::new_pending(ctx);
    let input = (|| {
        let backing = receiver(this)?;
        let format = Format::from_options(args.first(), ctx)?;
        require_live(&backing, ctx)?;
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

pub(crate) fn transfer_control(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let size = {
        let doc = cap.host.doc.borrow();
        if doc.is_canvas_placeholder(cap.node)
            || cap
                .host
                .canvas_contexts
                .borrow()
                .iter()
                .any(|(node, _)| *node == cap.node)
        {
            return Err(new_error(
                "InvalidStateError",
                "The canvas mode has already been set",
                ctx,
            ));
        }
        doc.canvas_dimensions(cap.node)
    };
    let link = Rc::new(PlaceholderLink {
        target: RefCell::new((Rc::downgrade(&cap.host), cap.node)),
    });
    let offscreen = OffscreenCanvas::new(
        &cap.host,
        (u64::from(size.0), u64::from(size.1)),
        Rc::downgrade(&link),
    );
    let object = OffscreenCanvas::from_data(offscreen, ctx)?;
    cap.host
        .doc
        .borrow_mut()
        .set_canvas_placeholder_size(cap.node, size);
    cap.host.canvas_placeholders.borrow_mut().insert(
        cap.node,
        Placeholder {
            link,
            pending: None,
        },
    );
    Ok(object.into())
}

pub(super) fn schedule_publication(backing: &Backing) {
    let Some(link) = backing.borrow().placeholder.upgrade() else {
        return;
    };
    let target = link.target.borrow();
    let Some(host) = target.0.upgrade() else {
        return;
    };
    let mut placeholders = host.canvas_placeholders.borrow_mut();
    if let Some(placeholder) = placeholders.get_mut(&target.1) {
        placeholder.pending = Some(backing.clone());
    }
}

pub(crate) fn adopt_placeholder(target: &Rc<DomHost>, source: &DomHost, old: NodeId, new: NodeId) {
    if let Some(placeholder) = source.canvas_placeholders.borrow_mut().remove(&old) {
        *placeholder.link.target.borrow_mut() = (Rc::downgrade(target), new);
        target
            .canvas_placeholders
            .borrow_mut()
            .insert(new, placeholder);
        if let Some(size) = source.doc.borrow_mut().take_canvas_placeholder_size(old) {
            target
                .doc
                .borrow_mut()
                .set_canvas_placeholder_size(new, size);
        }
    }
}

pub(crate) fn has_pending(host: &DomHost) -> bool {
    host.canvas_placeholders
        .borrow()
        .values()
        .any(|placeholder| placeholder.pending.is_some())
}

pub(crate) fn publish_pending(host: &Rc<DomHost>) {
    let pending: Vec<_> = host
        .canvas_placeholders
        .borrow_mut()
        .iter_mut()
        .filter_map(|(&node, placeholder)| Some((node, placeholder.pending.take()?)))
        .collect();
    if pending.is_empty() {
        return;
    }
    for (node, backing) in pending {
        let mut state = backing.borrow_mut();
        let (width, height) = state.dimensions;
        let size = (
            u32::try_from(width).unwrap_or(u32::MAX),
            u32::try_from(height).unwrap_or(u32::MAX),
        );
        host.doc
            .borrow_mut()
            .set_canvas_placeholder_size(node, size);
        if state.context.is_none() || size.0 == 0 || size.1 == 0 || !state.ensure() {
            host.canvases.borrow_mut().remove(&node);
            continue;
        }
        let source = state.canvas().expect("backing ensured");
        if super::ensure_canvas(host, node) {
            let canvases = host.canvases.borrow();
            let destination = &canvases[&node];
            let draw = &destination.draw;
            draw.set_operator(cairo::Operator::Source);
            if draw.set_source_surface(&source.surface, 0.0, 0.0).is_ok() {
                let _ = draw.paint();
            }
            draw.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            let clean = source.origin_clean.get()
                && state
                    .owner()
                    .is_some_and(|owner| super::same_source_origin(&owner, host));
            destination.origin_clean.set(clean);
        }
    }
    host.mark_dirty();
}

fn require_live(backing: &Backing, ctx: &mut Context) -> JsResult<()> {
    if backing.borrow().mode != Mode::Live {
        return Err(new_error(
            "InvalidStateError",
            "OffscreenCanvas is detached",
            ctx,
        ));
    }
    Ok(())
}

pub(crate) fn is_offscreen(value: &JsValue) -> bool {
    backing(value).is_some()
}

fn transfer_owner(source: &Backing, ctx: &mut Context) -> JsResult<Rc<DomHost>> {
    let state = source.borrow();
    if state.mode != Mode::Live {
        return Err(new_error(
            "DataCloneError",
            "OffscreenCanvas is detached",
            ctx,
        ));
    }
    state.owner().ok_or_else(|| {
        new_error(
            "DataCloneError",
            "OffscreenCanvas has no owning document",
            ctx,
        )
    })
}

pub(crate) fn stage_transfer(ctx: &mut Context) -> JsResult<JsValue> {
    let owner = ctx
        .realm()
        .host_defined()
        .get::<RealmHost>()
        .and_then(|host| host.0.upgrade());
    let owner = owner.ok_or_else(|| {
        new_error(
            "DataCloneError",
            "OffscreenCanvas has no receiving document",
            ctx,
        )
    })?;
    let staged = OffscreenCanvas::new(&owner, (0, 0), Weak::new());
    staged.0.borrow_mut().mode = Mode::TransferTarget;
    Ok(OffscreenCanvas::from_data(staged, ctx)?.into())
}

pub(crate) struct PreparedTransfer {
    source: Backing,
    destination: Backing,
    new_lease: Option<BackingLease>,
    origin_clean: bool,
}

impl PreparedTransfer {
    pub(crate) fn validate(
        source: &JsValue,
        target: &JsValue,
        ctx: &mut Context,
    ) -> JsResult<Self> {
        let source = receiver(source)?;
        let source_owner = transfer_owner(&source, ctx)?;
        if source.borrow().context.is_some() {
            return Err(new_error(
                "InvalidStateError",
                "OffscreenCanvas already has a context",
                ctx,
            ));
        }

        let destination = receiver(target)?;
        let target_owner = destination.borrow().owner().ok_or_else(|| {
            new_error(
                "DataCloneError",
                "OffscreenCanvas has no receiving document",
                ctx,
            )
        })?;
        let agent = |host: &DomHost| {
            host.realm_agent
                .borrow()
                .as_ref()
                .and_then(|(agent, _)| agent.upgrade())
        };
        if destination.borrow().mode != Mode::TransferTarget
            || !agent(&source_owner)
                .zip(agent(&target_owner))
                .is_some_and(|(a, b)| Rc::ptr_eq(&a, &b))
        {
            return Err(new_error(
                "DataCloneError",
                "Invalid OffscreenCanvas transfer target",
                ctx,
            ));
        }
        let origin = |host: &DomHost| {
            host.realm_agent
                .borrow()
                .as_ref()
                .map(|(_, origin)| origin.clone())
        };
        let origin_clean = origin(&source_owner)
            .zip(origin(&target_owner))
            .is_some_and(|(a, b)| a.same_origin(&b));
        let new_lease = {
            let original = source.borrow();
            let recipient = destination.borrow();
            if let Some(canvas) = original
                .canvas()
                .filter(|canvas| !Rc::ptr_eq(&canvas.lease.budget.0, &recipient.budget.0))
            {
                Some(recipient.budget.reserve(canvas.size).ok_or_else(|| {
                    new_error(
                        "DataCloneError",
                        "OffscreenCanvas exceeds the receiving backing budget",
                        ctx,
                    )
                })?)
            } else {
                None
            }
        };
        Ok(Self {
            source,
            destination,
            new_lease,
            origin_clean,
        })
    }

    pub(crate) fn commit(mut self) {
        let mut source = self.source.borrow_mut();
        let mut destination = self.destination.borrow_mut();
        destination.dimensions = std::mem::take(&mut source.dimensions);
        destination.alpha = source.alpha;
        destination.canvas = source.canvas.take();
        destination.placeholder = std::mem::take(&mut source.placeholder);
        if let Some(canvas) = destination.canvas_mut() {
            if let Some(lease) = self.new_lease.take() {
                canvas.lease = lease;
            }
            canvas
                .origin_clean
                .set(canvas.origin_clean.get() && self.origin_clean);
        }
        source.mode = Mode::Detached;
        destination.mode = Mode::Live;
        let link = destination.placeholder.upgrade();
        drop(destination);
        drop(source);
        let Some(link) = link else { return };
        let target = link.target.borrow();
        let Some(host) = target.0.upgrade() else {
            return;
        };
        let mut placeholders = host.canvas_placeholders.borrow_mut();
        if let Some(placeholder) = placeholders.get_mut(&target.1) {
            // A resize queued before the transfer belongs to the same placeholder.
            if placeholder
                .pending
                .as_ref()
                .is_some_and(|state| Gc::ptr_eq(state, &self.source))
            {
                placeholder.pending = Some(self.destination.clone());
            }
        }
    }
}
