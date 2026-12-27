//! Live text track and cue collections for HTML media elements.

pub(crate) mod loading;
mod cue_settings;
pub(crate) mod playback;
pub(crate) mod list_events;
#[cfg(test)]
mod realm_tests;

use std::cell::{Cell, RefCell};

use boa_engine::gc::GcRefCell;
use boa_engine::object::builtins::{JsArray, JsProxy, JsWeakMap};
use boa_engine::property::PropertyKey;
use boa_engine::symbol::JsSymbol;
use donnatella_dom::{TextTrackKind, TextTrackMode};

use super::metadata::{receiver, Interface};
use super::{
    define_accessor, install_event_constructor, js_string, Context, ElCap, ElementCapture,
    Finalize, FunctionObjectBuilder, JsData, JsNativeError, JsObject, JsResult2, JsString, JsValue,
    NativeFunction, PropertyDescriptor, Trace,
};

#[derive(Trace, Finalize, JsData)]
struct Prototypes {
    track: JsObject,
    cue_list: JsObject,
    track_list: JsObject,
    cue: JsObject,
}

// Keep caches keyed by object identity across realms so adopting a DOM node
// keeps the TextTrack or TextTrackList already associated with it.
#[derive(Trace, Finalize, JsData)]
struct Interfaces {
    element_tracks: JsWeakMap,
    media_lists: JsWeakMap,
    added_owners: JsWeakMap,
    proxy_targets: JsWeakMap,
    next_display_key: Cell<u64>,
}

#[derive(Trace, Finalize, JsData)]
struct TextTrack {
    element: Option<ElementCapture>,
    #[unsafe_ignore_trace]
    kind: TextTrackKind,
    label: JsString,
    language: JsString,
    #[unsafe_ignore_trace]
    mode: Cell<TextTrackMode>,
    cues: GcRefCell<Vec<JsObject>>,
    cue_list: GcRefCell<Option<JsObject>>,
    active_list: GcRefCell<Option<JsObject>>,
    active_cues: GcRefCell<Vec<JsObject>>,
    #[unsafe_ignore_trace]
    active_clock: RefCell<std::rc::Weak<()>>,
    #[unsafe_ignore_trace]
    styles: RefCell<std::sync::Arc<donnatella_render::webvtt::CueStyleSheet>>,
    listeners: list_events::Listeners,
}

#[derive(Trace, Finalize, JsData)]
struct Cue {
    display_key: u64,
    #[unsafe_ignore_trace]
    start: Cell<f64>,
    #[unsafe_ignore_trace]
    end: Cell<f64>,
    text: GcRefCell<JsString>,
    id: GcRefCell<JsString>,
    pause_on_exit: Cell<bool>,
    listeners: list_events::Listeners,
    #[unsafe_ignore_trace]
    settings: RefCell<donnatella_render::webvtt::CueSettings>,
    region: GcRefCell<Option<JsObject>>,
    owner: GcRefCell<Option<JsObject>>,
}

#[derive(Trace, Finalize, JsData)]
enum List {
    Tracks {
        media: ElementCapture,
        added: GcRefCell<Vec<JsObject>>,
        listeners: list_events::Listeners,
    },
    Cues {
        track: JsObject,
        active: bool,
    },
}

fn illegal_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    Err(JsNativeError::typ()
        .with_message("Illegal constructor")
        .into())
}

pub(super) fn install(ctx: &mut Context, cap: &super::Cap) -> JsResult2<()> {
    let track = JsObject::with_object_proto(ctx.intrinsics());
    let track_list = JsObject::with_object_proto(ctx.intrinsics());
    let cue_list = JsObject::with_object_proto(ctx.intrinsics());
    let cue_base = JsObject::with_object_proto(ctx.intrinsics());
    let cue = JsObject::from_proto_and_data(
        cue_base.clone(),
        boa_engine::builtins::object::OrdinaryObject,
    );
    for (name, prototype) in [
        ("TextTrack", &track),
        ("TextTrackList", &track_list),
        ("TextTrackCueList", &cue_list),
        ("TextTrackCue", &cue_base),
        ("VTTCue", &cue),
    ] {
        let native = if name == "VTTCue" {
            NativeFunction::from_fn_ptr(construct_cue)
        } else {
            NativeFunction::from_fn_ptr(illegal_constructor)
        };
        let constructor = FunctionObjectBuilder::new(ctx.realm(), native)
            .name(js_string!(name))
            .length(if name == "VTTCue" { 3 } else { 0 })
            .constructor(true)
            .build();
        install_event_constructor(name, prototype, &constructor, ctx)?;
    }
    for name in [
        "kind",
        "label",
        "language",
        "id",
        "mode",
        "cues",
        "activeCues",
        "inBandMetadataTrackDispatchType",
    ] {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| track_get(this, name, ctx));
        let set = (name == "mode").then(|| NativeFunction::from_fn_ptr(set_mode));
        accessor(&track, name, get, set, ctx)?;
    }
    add_method(&track, "addCue", 1, add_cue, ctx)?;
    add_method(&track, "removeCue", 1, remove_cue, ctx)?;

    let array_prototype = ctx.intrinsics().constructors().array().prototype();
    let iterator = array_prototype.get(JsSymbol::iterator(), ctx)?;
    for (prototype, lookup) in [(&track_list, "getTrackById"), (&cue_list, "getCueById")] {
        accessor(
            prototype,
            "length",
            NativeFunction::from_fn_ptr(list_length),
            None,
            ctx,
        )?;
        add_method(prototype, lookup, 1, lookup_id, ctx)?;
        prototype.define_property_or_throw(
            JsSymbol::iterator(),
            PropertyDescriptor::builder()
                .value(iterator.clone())
                .writable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    for name in ["startTime", "endTime", "id", "pauseOnExit", "track", "text"] {
        let get = NativeFunction::from_copy_closure(move |this, _, _| cue_get(this, name));
        let set = (name != "track").then(|| {
            NativeFunction::from_copy_closure(move |this, args, ctx| cue_set(this, args, ctx, name))
        });
        accessor(
            if name == "text" { &cue } else { &cue_base },
            name,
            get,
            set,
            ctx,
        )?;
    }
    let fragment = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(get_cue_as_html, cap.clone()),
    ).name(js_string!("getCueAsHTML")).build();
    cue.define_property_or_throw(
        js_string!("getCueAsHTML"),
        PropertyDescriptor::builder().value(fragment).writable(true).enumerable(true).configurable(true).build(),
        ctx,
    )?;
    cue_settings::install(&cue, ctx)?;
    list_events::install_target(&track, cap, &[("oncuechange", "cuechange")], ctx)?;
    list_events::install_target(&cue_base, cap, &[("onenter", "enter"), ("onexit", "exit")], ctx)?;
    playback::install(ctx);
    let media = Interface::Media
        .prototype(ctx)
        .expect("HTMLMediaElement prototype");
    accessor(
        &media,
        "textTracks",
        NativeFunction::from_fn_ptr(media_list_get),
        None,
        ctx,
    )?;
    add_method(&media, "addTextTrack", 1, add_track, ctx)?;
    add_method(&media, "removeTextTrack", 1, remove_track, ctx)?;
    let element = Interface::Track
        .prototype(ctx)
        .expect("HTMLTrackElement prototype");
    accessor(
        &element,
        "track",
        NativeFunction::from_fn_ptr(element_track_get),
        None,
        ctx,
    )?;

    loading::install(&element, ctx)?;
    list_events::install(&track_list, cap, ctx)?;

    ctx.realm().host_defined_mut().insert(Prototypes { track, cue_list, track_list, cue });
    if !ctx.has_data::<Interfaces>() {
        let element_tracks = JsWeakMap::new(ctx);
        let media_lists = JsWeakMap::new(ctx);
        let added_owners = JsWeakMap::new(ctx);
        let proxy_targets = JsWeakMap::new(ctx);
        ctx.insert_data(Interfaces {
            element_tracks,
            media_lists,
            added_owners,
            proxy_targets,
            next_display_key: Cell::new(0),
        });
    }
    Ok(())
}

fn display_key(ctx: &Context) -> u64 {
    let next_key = &interfaces(ctx).next_display_key;
    let key = next_key.get();
    next_key.set(key + 1);
    key
}

pub(super) fn accessor(
    object: &JsObject,
    name: &str,
    get: NativeFunction,
    set: Option<NativeFunction>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), get)
        .name(js_string!(format!("get {name}")))
        .build();
    let set = set.map(|set| {
        FunctionObjectBuilder::new(ctx.realm(), set)
            .name(js_string!(format!("set {name}")))
            .length(1)
            .build()
            .into()
    });
    define_accessor(object, name, get.into(), set, ctx)
}

pub(super) fn add_method(
    prototype: &JsObject,
    name: &str,
    length: usize,
    method: fn(&JsValue, &[JsValue], &mut Context) -> JsResult2<JsValue>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let function = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(method))
        .name(js_string!(name))
        .length(length)
        .build();
    prototype.define_property_or_throw(
        js_string!(name),
        PropertyDescriptor::builder()
            .value(function)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    Ok(())
}

fn cue_prototype(ctx: &Context) -> JsObject {
    ctx.realm().host_defined().get::<Prototypes>().expect("text track prototypes").cue.clone()
}

fn interfaces(ctx: &Context) -> &Interfaces {
    ctx.get_data::<Interfaces>().expect("text track interfaces")
}

fn element_track(cap: ElCap, ctx: &mut Context) -> JsResult2<JsObject> {
    let owner = super::element_obj(&cap.host, cap.node, ctx)?;
    let cache = interfaces(ctx).element_tracks.clone();
    if let Some(track) = cache.get(&owner, ctx)?.as_object() {
        return Ok(track);
    }
    let track = super::in_document_realm(&cap.host, ctx, |ctx| {
        create_track(
            Some(cap.capture()),
            TextTrackKind::Subtitles,
            JsString::default(),
            JsString::default(),
            ctx,
        )
    });
    cache.set(&owner, track.clone().into(), ctx)?;
    Ok(track)
}

fn element_track_get(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let (host, node) = receiver(this, Interface::Track, ctx)?;
    Ok(element_track(ElCap::new(host, node), ctx)?.into())
}

fn create_track(
    element: Option<ElementCapture>,
    kind: TextTrackKind,
    label: JsString,
    language: JsString,
    ctx: &Context,
) -> JsObject {
    JsObject::from_proto_and_data(
        ctx.realm().host_defined().get::<Prototypes>().expect("text track prototypes").track.clone(),
        TextTrack {
            element,
            kind,
            label,
            language,
            mode: Cell::new(TextTrackMode::Hidden),
            cues: GcRefCell::default(),
            cue_list: GcRefCell::default(),
            active_list: GcRefCell::default(),
            active_cues: GcRefCell::default(),
            active_clock: RefCell::default(),
            styles: RefCell::default(),
            listeners: Default::default(),
        },
    )
}

fn track_mode(track: &TextTrack) -> TextTrackMode {
    track.element.as_ref().map_or_else(
        || track.mode.get(),
        |element| {
            let cap = element.resolved();
            let mode = cap.host.doc.borrow().text_track_mode(cap.node);
            mode
        },
    )
}

fn track_get(this: &JsValue, name: &str, ctx: &mut Context) -> JsResult2<JsValue> {
    let object = track_object(this)?;
    let track = object.downcast_ref::<TextTrack>().expect("validated track");
    let element = track.element.as_ref().map(ElementCapture::resolved);
    match name {
        "kind" => {
            let kind = element.map_or(track.kind, |cap| {
                cap.host.doc.borrow().text_track_kind(cap.node)
            });
            Ok(JsString::from(kind.as_str()).into())
        }
        "label" | "language" | "id" => {
            let (attribute, fallback) = match name {
                "label" => ("label", track.label.clone()),
                "language" => ("srclang", track.language.clone()),
                _ => ("id", JsString::default()),
            };
            let value = element.map_or(fallback, |cap| {
                JsString::from(
                    cap.host
                        .doc
                        .borrow()
                        .get_attribute(cap.node, attribute)
                        .unwrap_or(""),
                )
            });
            Ok(value.into())
        }
        "mode" => Ok(JsString::from(track_mode(&track).as_str()).into()),
        "cues" | "activeCues" => {
            if track_mode(&track) == TextTrackMode::Disabled {
                return Ok(JsValue::null());
            }
            let active = name == "activeCues";
            let slot = if active {
                &track.active_list
            } else {
                &track.cue_list
            };
            if let Some(list) = slot.borrow().clone() {
                return Ok(list.into());
            }
            let list = make_list(
                List::Cues {
                    track: object.clone(),
                    active,
                },
                ctx,
            )?;
            *slot.borrow_mut() = Some(list.clone());
            Ok(list.into())
        }
        _ => Ok(JsString::default().into()),
    }
}

fn track_object(value: &JsValue) -> JsResult2<JsObject> {
    value
        .as_object()
        .filter(|object| object.is::<TextTrack>())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected a TextTrack")
                .into()
        })
}

fn set_mode(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let object = track_object(this)?;
    let mode = match args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_string(ctx)?
        .to_std_string_escaped()
        .as_str()
    {
        "disabled" => TextTrackMode::Disabled,
        "hidden" => TextTrackMode::Hidden,
        "showing" => TextTrackMode::Showing,
        _ => return Ok(JsValue::undefined()),
    };
    let track = object.downcast_ref::<TextTrack>().expect("validated track");
    if let Some(element) = &track.element {
        let cap = element.resolved();
        let (previous, parent) = {
            let mut doc = cap.host.doc.borrow_mut();
            let previous = doc.text_track_mode(cap.node);
            doc.set_text_track_mode(cap.node, mode);
            (previous, doc.text_track_parent(cap.node))
        };
        if previous != mode {
            if let Some(media) = parent {
                list_events::mode_changed(ElCap::new(cap.host.clone(), media), ctx)?;
            }
            cap.host.mark_dirty();
        }
    } else if track.mode.replace(mode) != mode {
        if let Some(list) = interfaces(ctx).added_owners.clone().get(&object, ctx)?.as_object() {
            list_events::enqueue(list, "change", None, ctx)?;
        }
    }
    Ok(JsValue::undefined())
}

fn media_list(this: &JsValue, ctx: &mut Context) -> JsResult2<JsObject> {
    let (host, node) = receiver(this, Interface::Media, ctx)?;
    media_list_for(ElCap::new(host, node), ctx)
}

fn media_list_for(cap: ElCap, ctx: &mut Context) -> JsResult2<JsObject> {
    let owner = super::element_obj(&cap.host, cap.node, ctx)?;
    let cache = interfaces(ctx).media_lists.clone();
    if let Some(list) = cache.get(&owner, ctx)?.as_object() {
        return Ok(list);
    }
    let list = super::in_document_realm(&cap.host, ctx, |ctx| {
        make_list(
            List::Tracks {
                media: cap.capture(),
                added: GcRefCell::default(),
                listeners: list_events::Listeners::default(),
            },
            ctx,
        )
    })?;
    cache.set(&owner, list.clone().into(), ctx)?;
    Ok(list)
}

fn media_list_get(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(media_list(this, ctx)?.into())
}

fn add_track(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    receiver(this, Interface::Media, ctx)?;
    let kind = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_string(ctx)?;
    let kind = TextTrackKind::ALL
        .into_iter()
        .find(|value| kind == js_string!(value.as_str()))
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid TextTrackKind"))?;
    let optional = |index, ctx: &mut Context| {
        args.get(index)
            .filter(|value: &&JsValue| !value.is_undefined())
            .map_or(Ok(JsString::default()), |value| value.to_string(ctx))
    };
    let label = optional(1, ctx)?;
    let language = optional(2, ctx)?;
    let object = create_track(None, kind, label, language, ctx);
    let list = media_list(this, ctx)?;
    let target = list_target(&list.clone().into(), ctx)?;
    let data = target.downcast_ref::<List>().expect("track list");
    let List::Tracks { added, .. } = &*data else {
        unreachable!("media list kind")
    };
    added.borrow_mut().push(object.clone());
    interfaces(ctx).added_owners.clone().set(&object, list.clone().into(), ctx)?;
    list_events::enqueue(list, "addtrack", Some(object.clone()), ctx)?;
    Ok(object.into())
}

fn remove_track(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    receiver(this, Interface::Media, ctx)?;
    let track = track_object(args.first().unwrap_or(&JsValue::undefined()))?;
    let list = media_list(this, ctx)?;
    let target = list_target(&list.clone().into(), ctx)?;
    let data = target.downcast_ref::<List>().expect("track list");
    let List::Tracks { added, .. } = &*data else {
        unreachable!("media list kind")
    };
    let mut added = added.borrow_mut();
    let index = added
        .iter()
        .position(|item| JsObject::equals(item, &track))
        .ok_or_else(|| {
            crate::dom_exception::new_error("NotFoundError", "No such programmatic track", ctx)
        })?;
    added.remove(index);
    drop(added);
    interfaces(ctx).added_owners.clone().delete(&track, ctx)?;
    list_events::enqueue(list, "removetrack", Some(track), ctx)?;
    Ok(JsValue::undefined())
}

fn make_list(data: List, ctx: &mut Context) -> JsResult2<JsObject> {
    let prototype = {
        let realm_data = ctx.realm().host_defined();
        let prototypes = realm_data.get::<Prototypes>().expect("text track prototypes");
        match data {
            List::Tracks { .. } => prototypes.track_list.clone(),
            List::Cues { .. } => prototypes.cue_list.clone(),
        }
    };
    let target = JsObject::from_proto_and_data(prototype, data);
    let proxy: JsObject = JsProxy::builder(target.clone())
        .get(list_get)
        .has(list_has)
        .own_keys(list_keys)
        .get_own_property_descriptor(list_descriptor)
        .set(list_set)
        .define_property(list_define)
        .delete_property(list_delete)
        .prevent_extensions(|_, _, _| Ok(false.into()))
        .build(ctx)?
        .into();
    let cache = interfaces(ctx).proxy_targets.clone();
    cache.set(&proxy, target.into(), ctx)?;
    Ok(proxy)
}

fn list_target(value: &JsValue, ctx: &mut Context) -> JsResult2<JsObject> {
    let proxy = value
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid text track list"))?;
    let cache = interfaces(ctx).proxy_targets.clone();
    cache.get(&proxy, ctx)?.as_object().ok_or_else(|| {
        JsNativeError::typ()
            .with_message("Invalid text track list")
            .into()
    })
}

fn list_members(target: &JsObject, ctx: &mut Context) -> JsResult2<Vec<JsObject>> {
    let data = target
        .downcast_ref::<List>()
        .expect("text track proxy target");
    match &*data {
        List::Tracks { media, added, .. } => {
            let cap = media.resolved();
            let nodes: Vec<_> = cap.host.doc.borrow().media_tracks(cap.node).collect();
            let mut tracks = nodes
                .into_iter()
                .map(|node| element_track(ElCap::new(cap.host.clone(), node), ctx))
                .collect::<JsResult2<Vec<_>>>()?;
            tracks.extend(added.borrow().iter().cloned());
            Ok(tracks)
        }
        List::Cues { track, active } => {
            let track = track.downcast_ref::<TextTrack>().expect("cue list owner");
            let mut cues = track.cues.borrow().clone();
            if *active {
                let active_cues = track.active_cues.borrow();
                if track_mode(&track) == TextTrackMode::Disabled {
                    return Ok(Vec::new());
                }
                cues.retain(|cue| active_cues.contains(cue));
            }
            sort_cues(&mut cues);
            Ok(cues)
        }
    }
}

fn sort_cues(cues: &mut [JsObject]) {
    cues.sort_by(|first, second| {
                let a = first.downcast_ref::<Cue>().expect("text track cue");
                let b = second.downcast_ref::<Cue>().expect("text track cue");
                a.start
                    .get()
                    .partial_cmp(&b.start.get())
                    .expect("finite start")
                    .then_with(|| b.end.get().partial_cmp(&a.end.get()).expect("non-NaN end"))
            });
}

fn list_length(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = list_target(this, ctx)?;
    Ok(JsValue::from(list_members(&target, ctx)?.len() as u32))
}

fn lookup_id(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = list_target(this, ctx)?;
    let id = args
        .first()
        .ok_or_else(|| JsNativeError::typ().with_message("An ID is required"))?
        .to_string(ctx)?;
    if id.is_empty()
        && matches!(
            &*target.downcast_ref::<List>().expect("text track list"),
            List::Cues { .. }
        )
    {
        return Ok(JsValue::null());
    }
    for member in list_members(&target, ctx)? {
        let member_id = if let Some(cue) = member.downcast_ref::<Cue>() {
            cue.id.borrow().clone()
        } else {
            let track = member
                .downcast_ref::<TextTrack>()
                .expect("track list member");
            track
                .element
                .as_ref()
                .map_or_else(JsString::default, |element| {
                    let cap = element.resolved();
                    let value = JsString::from(
                        cap.host
                            .doc
                            .borrow()
                            .get_attribute(cap.node, "id")
                            .unwrap_or(""),
                    );
                    value
                })
        };
        if member_id == id {
            return Ok(member.into());
        }
    }
    Ok(JsValue::null())
}

fn indexed(args: &[JsValue], ctx: &mut Context) -> JsResult2<Option<JsObject>> {
    let PropertyKey::Index(index) = args[1].to_property_key(ctx)? else {
        return Ok(None);
    };
    let target = args[0].as_object().expect("text track proxy target");
    Ok(list_members(&target, ctx)?
        .get(index.get() as usize)
        .cloned())
}

fn list_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if let Some(member) = indexed(args, ctx)? {
        return Ok(member.into());
    }
    super::table::reflect_call("get", args, ctx)
}

fn list_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if indexed(args, ctx)?.is_some() {
        return Ok(true.into());
    }
    let target = args[0].as_object().expect("text track proxy target");
    let key = args[1].to_property_key(ctx)?;
    Ok(target.has_property(key, ctx)?.into())
}

fn list_keys(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let target = args[0].as_object().expect("text track proxy target");
    let count = list_members(&target, ctx)?.len();
    let extra = target.own_property_keys(ctx)?;
    let keys = (0..count)
        .map(|index| JsString::from(index.to_string()).into())
        .chain(
            extra
                .into_iter()
                .filter(|key| !matches!(key, PropertyKey::Index(i) if (i.get() as usize) < count))
                .map(JsValue::from),
        );
    Ok(JsArray::from_iter(keys, ctx).into())
}

fn list_descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if let Some(member) = indexed(args, ctx)? {
        let descriptor = JsObject::with_object_proto(ctx.intrinsics());
        for (key, value) in [
            ("value", JsValue::from(member)),
            ("writable", JsValue::from(false)),
            ("enumerable", JsValue::from(true)),
            ("configurable", JsValue::from(true)),
        ] {
            descriptor.create_data_property_or_throw(js_string!(key), value, ctx)?;
        }
        return Ok(descriptor.into());
    }
    super::table::reflect_call("getOwnPropertyDescriptor", args, ctx)
}

fn list_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if matches!(args[1].to_property_key(ctx)?, PropertyKey::Index(_)) {
        return Ok(false.into());
    }
    super::table::reflect_call("set", args, ctx)
}

fn list_define(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if matches!(args[1].to_property_key(ctx)?, PropertyKey::Index(_)) {
        return Ok(false.into());
    }
    super::table::reflect_call("defineProperty", args, ctx)
}

fn list_delete(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    if indexed(args, ctx)?.is_some() {
        return Ok(false.into());
    }
    super::table::reflect_call("deleteProperty", args, ctx)
}

fn finite_time(value: &JsValue, ctx: &mut Context) -> JsResult2<f64> {
    let time = value.to_number(ctx)?;
    if !time.is_finite() {
        return Err(JsNativeError::typ()
            .with_message("Cue time must be finite")
            .into());
    }
    Ok(time)
}

fn end_time(value: &JsValue, ctx: &mut Context) -> JsResult2<f64> {
    let time = value.to_number(ctx)?;
    if time.is_nan() || time == f64::NEG_INFINITY {
        return Err(JsNativeError::typ()
            .with_message("Invalid cue end time")
            .into());
    }
    Ok(time)
}

fn construct_cue(new_target: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let constructor = new_target
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("VTTCue must be constructed with new"))?;
    let [start, end, text, ..] = args else {
        return Err(JsNativeError::typ()
            .with_message("VTTCue requires three arguments")
            .into());
    };
    let start = finite_time(start, ctx)?;
    let end = end_time(end, ctx)?;
    let text = text.to_string(ctx)?;
    let prototype = constructor
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .unwrap_or_else(|| cue_prototype(ctx));
    Ok(JsObject::from_proto_and_data(
        prototype,
        Cue {
            display_key: display_key(ctx),
            start: Cell::new(start),
            end: Cell::new(end),
            text: GcRefCell::new(text),
            id: GcRefCell::default(),
            pause_on_exit: Cell::new(false),
            listeners: Default::default(),
            settings: RefCell::default(),
            region: GcRefCell::default(),
            owner: GcRefCell::default(),
        },
    )
    .into())
}

fn cue_object(value: &JsValue) -> JsResult2<JsObject> {
    value
        .as_object()
        .filter(|object| object.is::<Cue>())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected a TextTrackCue")
                .into()
        })
}

fn get_cue_as_html(
    this: &JsValue, _: &[JsValue], cap: &super::Cap, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let object = cue_object(this)?;
    let cue = object.downcast_ref::<Cue>().expect("validated cue");
    let text = cue.text.borrow().to_std_string_lossy();
    let fragment = donnatella_html::webvtt::cue_fragment(&mut cap.host.doc.borrow_mut(), &text);
    super::node_to_js(&cap.host, fragment, ctx)
}

fn cue_get(this: &JsValue, name: &str) -> JsResult2<JsValue> {
    let object = cue_object(this)?;
    let cue = object.downcast_ref::<Cue>().expect("validated cue");
    Ok(match name {
        "startTime" => cue.start.get().into(),
        "endTime" => cue.end.get().into(),
        "pauseOnExit" => cue.pause_on_exit.get().into(),
        "track" => cue
            .owner
            .borrow()
            .clone()
            .map_or_else(JsValue::null, Into::into),
        "id" => cue.id.borrow().clone().into(),
        _ => cue.text.borrow().clone().into(),
    })
}

fn cue_set(this: &JsValue, args: &[JsValue], ctx: &mut Context, name: &str) -> JsResult2<JsValue> {
    let object = cue_object(this)?;
    let cue = object.downcast_ref::<Cue>().expect("validated cue");
    let undefined = JsValue::undefined();
    let value = args.first().unwrap_or(&undefined);
    match name {
        "startTime" => cue.start.set(finite_time(value, ctx)?),
        "endTime" => cue.end.set(end_time(value, ctx)?),
        "pauseOnExit" => cue.pause_on_exit.set(value.to_boolean()),
        "id" => {
            let value = value.to_string(ctx)?;
            *cue.id.borrow_mut() = value;
        }
        _ => {
            let value = value.to_string(ctx)?;
            *cue.text.borrow_mut() = value;
        }
    }
    Ok(JsValue::undefined())
}

fn add_cue(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    let track = track_object(this)?;
    let object = cue_object(args.first().unwrap_or(&JsValue::undefined()))?;
    let cue = object.downcast_ref::<Cue>().expect("validated cue");
    let previous = cue.owner.borrow().clone();
    if previous
        .as_ref()
        .is_some_and(|owner| JsObject::equals(owner, &track))
    {
        return Ok(JsValue::undefined());
    }
    if let Some(previous) = previous {
        previous
            .downcast_ref::<TextTrack>()
            .expect("cue owner")
            .cues
            .borrow_mut()
            .retain(|item| !JsObject::equals(item, &object));
    }
    *cue.owner.borrow_mut() = Some(track.clone());
    track
        .downcast_ref::<TextTrack>()
        .expect("validated track")
        .cues
        .borrow_mut()
        .push(object.clone());
    Ok(JsValue::undefined())
}

fn remove_cue(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let track = track_object(this)?;
    let object = cue_object(args.first().unwrap_or(&JsValue::undefined()))?;
    let cue = object.downcast_ref::<Cue>().expect("validated cue");
    if !cue
        .owner
        .borrow()
        .as_ref()
        .is_some_and(|owner| JsObject::equals(owner, &track))
    {
        return Err(crate::dom_exception::new_error(
            "NotFoundError",
            "Cue does not belong to this track",
            ctx,
        ));
    }
    track
        .downcast_ref::<TextTrack>()
        .expect("validated track")
        .cues
        .borrow_mut()
        .retain(|item| !JsObject::equals(item, &object));
    *cue.owner.borrow_mut() = None;
    Ok(JsValue::undefined())
}
