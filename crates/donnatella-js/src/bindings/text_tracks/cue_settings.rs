//! VTTCue and VTTRegion settings.

use std::{cell::RefCell, sync::Arc};

use donnatella_render::webvtt::{self, CaptionRegion, CueStyleSheet, Region};

use super::{
    Context, Finalize, FunctionObjectBuilder, GcRefCell, JsData, JsNativeError, JsObject,
    JsResult2, JsString, JsValue, NativeFunction, Trace, accessor, cue_object,
    install_event_constructor, js_string,
};

#[derive(Trace, Finalize, JsData)]
struct RegionPrototype(JsObject);

#[derive(Trace, Finalize, JsData)]
struct RegionData {
    id: GcRefCell<JsString>,
    display_key: u64,
    #[unsafe_ignore_trace]
    settings: RefCell<Region>,
    #[unsafe_ignore_trace]
    styles: Option<Arc<CueStyleSheet>>,
}

pub(super) fn install(cue: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    for name in [
        "vertical",
        "line",
        "snapToLines",
        "lineAlign",
        "position",
        "positionAlign",
        "size",
        "align",
        "region",
    ] {
        let get = NativeFunction::from_copy_closure(move |this, _, _| cue_get(this, name));
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            cue_set(this, args, name, ctx)
        });
        accessor(cue, name, get, Some(set), ctx)?;
    }
    let region = JsObject::with_object_proto(ctx.intrinsics());
    let constructor =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(construct_region))
            .name(js_string!("VTTRegion"))
            .constructor(true)
            .build();
    install_event_constructor("VTTRegion", &region, &constructor, ctx)?;
    for name in [
        "id",
        "width",
        "lines",
        "regionAnchorX",
        "regionAnchorY",
        "viewportAnchorX",
        "viewportAnchorY",
        "scroll",
    ] {
        let get = NativeFunction::from_copy_closure(move |this, _, _| region_get(this, name));
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            region_set(this, args, name, ctx)
        });
        accessor(&region, name, get, Some(set), ctx)?;
    }
    ctx.realm().host_defined_mut().insert(RegionPrototype(region));
    Ok(())
}

fn cue_get(this: &JsValue, name: &str) -> JsResult2<JsValue> {
    let object = cue_object(this)?;
    let cue = object.downcast_ref::<super::Cue>().expect("validated cue");
    let settings = cue.settings.borrow();
    Ok(match name {
        "vertical" => js_string!(settings.vertical).into(),
        "line" => settings
            .line
            .map_or_else(|| js_string!("auto").into(), Into::into),
        "snapToLines" => settings.snap_to_lines.into(),
        "lineAlign" => js_string!(settings.line_align).into(),
        "position" => settings
            .position
            .map_or_else(|| js_string!("auto").into(), Into::into),
        "positionAlign" => js_string!(settings.position_align).into(),
        "size" => settings.size.into(),
        "align" => js_string!(settings.align).into(),
        "region" => cue
            .region
            .borrow()
            .clone()
            .map_or_else(JsValue::null, Into::into),
        _ => unreachable!("cue setting"),
    })
}

fn cue_set(this: &JsValue, args: &[JsValue], name: &str, ctx: &mut Context) -> JsResult2<JsValue> {
    let object = cue_object(this)?;
    let cue = object.downcast_ref::<super::Cue>().expect("validated cue");
    let undefined = JsValue::undefined();
    let input = args.first().unwrap_or(&undefined);
    match name {
        "line" => cue.settings.borrow_mut().line = number_or_auto(input, ctx)?,
        "position" => {
            let position = number_or_auto(input, ctx)?
                .map(|number| percent(number, ctx))
                .transpose()?;
            cue.settings.borrow_mut().position = position;
        }
        "size" => cue.settings.borrow_mut().size = percent(finite_number(input, ctx)?, ctx)?,
        "snapToLines" => cue.settings.borrow_mut().snap_to_lines = input.to_boolean(),
        "region" => {
            let region = if input.is_null_or_undefined() {
                None
            } else {
                Some(region_object(input)?)
            };
            *cue.region.borrow_mut() = region;
        }
        "vertical" | "lineAlign" | "positionAlign" | "align" => {
            let value = input.to_string(ctx)?;
            let (accepted, slot): (_, fn(&mut webvtt::CueSettings) -> &mut &'static str) =
                match name {
                    "vertical" => (webvtt::VERTICAL, |s| &mut s.vertical),
                    "lineAlign" => (webvtt::LINE_ALIGN, |s| &mut s.line_align),
                    "positionAlign" => (webvtt::POSITION_ALIGN, |s| &mut s.position_align),
                    _ => (webvtt::TEXT_ALIGN, |s| &mut s.align),
                };
            if let Some(keyword) = keyword(&value, accepted) {
                *slot(&mut cue.settings.borrow_mut()) = keyword;
            }
        }
        _ => unreachable!("cue setting"),
    }
    Ok(JsValue::undefined())
}

fn keyword(value: &JsString, accepted: &[&'static str]) -> Option<&'static str> {
    accepted
        .iter()
        .copied()
        .find(|&keyword| *value == js_string!(keyword))
}

fn number_or_auto(value: &JsValue, ctx: &mut Context) -> JsResult2<Option<f64>> {
    if value.is_number() {
        return finite_number(value, ctx).map(Some);
    }
    if value.to_string(ctx)? == js_string!("auto") {
        return Ok(None);
    }
    Err(JsNativeError::typ()
        .with_message("Expected a number or 'auto'")
        .into())
}

fn finite_number(value: &JsValue, ctx: &mut Context) -> JsResult2<f64> {
    let number = value.to_number(ctx)?;
    if number.is_finite() {
        return Ok(number);
    }
    Err(JsNativeError::typ()
        .with_message("Expected a finite number")
        .into())
}

fn percent(number: f64, ctx: &mut Context) -> JsResult2<f64> {
    if (0.0..=100.0).contains(&number) {
        return Ok(number);
    }
    Err(crate::dom_exception::new_error(
        "IndexSizeError",
        "Expected a percentage between 0 and 100",
        ctx,
    ))
}

fn prototype(ctx: &Context) -> JsObject {
    ctx.realm().host_defined().get::<RegionPrototype>()
        .expect("VTTRegion interface")
        .0
        .clone()
}

pub(super) fn parsed_region(settings: &Region, styles: Arc<CueStyleSheet>, ctx: &Context) -> JsObject {
    JsObject::from_proto_and_data(
        prototype(ctx),
        RegionData {
            display_key: super::display_key(ctx),
            id: GcRefCell::new(JsString::from(settings.id.as_str())),
            settings: RefCell::new(settings.clone()),
            styles: Some(styles),
        },
    )
}

pub(super) fn region_snapshot(object: &JsObject, track_styles: &Arc<CueStyleSheet>) -> CaptionRegion {
    let data = object.downcast_ref::<RegionData>().expect("cue region");
    let mut settings = data.settings.borrow().clone();
    settings.id = data.id.borrow().to_std_string_lossy();
    let styles = data.styles.as_ref().unwrap_or(track_styles).clone();
    CaptionRegion { display_key: data.display_key, settings, styles }
}

fn construct_region(new_target: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let constructor = new_target
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("VTTRegion requires new"))?;
    let prototype = constructor
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .unwrap_or_else(|| prototype(ctx));
    Ok(JsObject::from_proto_and_data(
        prototype,
        RegionData {
            display_key: super::display_key(ctx),
            id: GcRefCell::default(),
            settings: RefCell::default(),
            styles: None,
        },
    )
    .into())
}

fn region_object(value: &JsValue) -> JsResult2<JsObject> {
    value
        .as_object()
        .filter(|object| object.is::<RegionData>())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected a VTTRegion")
                .into()
        })
}

fn region_get(this: &JsValue, name: &str) -> JsResult2<JsValue> {
    let object = region_object(this)?;
    let region = object
        .downcast_ref::<RegionData>()
        .expect("validated region");
    let settings = region.settings.borrow();
    Ok(match name {
        "id" => region.id.borrow().clone().into(),
        "width" => settings.width.into(),
        "lines" => settings.lines.into(),
        "regionAnchorX" => settings.region_anchor.0.into(),
        "regionAnchorY" => settings.region_anchor.1.into(),
        "viewportAnchorX" => settings.viewport_anchor.0.into(),
        "viewportAnchorY" => settings.viewport_anchor.1.into(),
        "scroll" => js_string!(settings.scroll).into(),
        _ => unreachable!("region setting"),
    })
}

fn region_set(
    this: &JsValue,
    args: &[JsValue],
    name: &str,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let object = region_object(this)?;
    let region = object
        .downcast_ref::<RegionData>()
        .expect("validated region");
    let undefined = JsValue::undefined();
    let value = args.first().unwrap_or(&undefined);
    match name {
        "id" => *region.id.borrow_mut() = value.to_string(ctx)?,
        "lines" => region.settings.borrow_mut().lines = value.to_u32(ctx)?,
        "scroll" => {
            let value = value.to_string(ctx)?;
            if let Some(keyword) = keyword(&value, webvtt::SCROLL) {
                region.settings.borrow_mut().scroll = keyword;
            }
        }
        "width" | "regionAnchorX" | "regionAnchorY" | "viewportAnchorX" | "viewportAnchorY" => {
            let number = percent(finite_number(value, ctx)?, ctx)?;
            let mut settings = region.settings.borrow_mut();
            match name {
                "width" => settings.width = number,
                "regionAnchorX" => settings.region_anchor.0 = number,
                "regionAnchorY" => settings.region_anchor.1 = number,
                "viewportAnchorX" => settings.viewport_anchor.0 = number,
                "viewportAnchorY" => settings.viewport_anchor.1 = number,
                _ => unreachable!("region percentage"),
            }
        }
        _ => unreachable!("region setting"),
    }
    Ok(JsValue::undefined())
}
