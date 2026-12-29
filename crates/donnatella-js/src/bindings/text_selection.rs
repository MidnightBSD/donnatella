//! Text control selection APIs and their queued events.

use std::{collections::VecDeque, rc::Rc};

use boa_engine::gc::GcRefCell;
use donnatella_dom::{SelectionDirection, SelectionMode, TextSelection, TextSelectionError};

use super::metadata::{bound_method, install_accessors, Interface};
use super::{
    arg_string, js_string, Context, ElCap, ElementCapture, ElementGetter, Finalize,
    FunctionObjectBuilder, JsData, JsNativeError, JsObject, JsResult2, JsValue, PropertyDescriptor,
    Trace,
};

#[derive(Trace, Finalize)]
struct SelectionTask {
    element: ElementCapture,
    #[unsafe_ignore_trace]
    name: &'static str,
}

#[derive(Default, Trace, Finalize, JsData)]
struct SelectionTasks(GcRefCell<VecDeque<SelectionTask>>);

pub(super) fn install(
    prototype: &JsObject,
    interface: Interface,
    ctx: &mut Context,
) -> JsResult2<()> {
    install_accessors(
        prototype,
        interface,
        &[
            ("selectionStart", start, Some(set_start)),
            ("selectionEnd", end, Some(set_end)),
            ("selectionDirection", direction, Some(set_direction)),
            ("onselect", get_onselect, Some(set_onselect)),
            (
                "onselectionchange",
                get_onselectionchange,
                Some(set_onselectionchange),
            ),
        ],
        ctx,
    )?;
    for (name, length, method) in [
        ("select", 0, select as ElementGetter),
        ("setSelectionRange", 2, set_range),
        ("setRangeText", 1, replace_range),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), bound_method(interface, method))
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
    }
    Ok(())
}

fn current(cap: &ElCap) -> Option<TextSelection> {
    cap.host.doc.borrow().text_selection_range(cap.node)
}

fn current_for_select(cap: &ElCap) -> Option<TextSelection> {
    cap.host.doc.borrow().text_selection(cap.node)
}

fn required_selection(cap: &ElCap, ctx: &mut Context) -> JsResult2<TextSelection> {
    current(cap).ok_or_else(|| {
        crate::dom_exception::new_error(
            "InvalidStateError",
            "This control does not support text selection",
            ctx,
        )
    })
}

fn start(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(current(cap).map_or_else(JsValue::null, |range| range.start.into()))
}

fn end(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(current(cap).map_or_else(JsValue::null, |range| range.end.into()))
}

fn direction(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(current(cap).map_or_else(JsValue::null, |range| {
        js_string!(match range.direction {
            SelectionDirection::None => "none",
            SelectionDirection::Forward => "forward",
            SelectionDirection::Backward => "backward",
        })
        .into()
    }))
}

fn parse_direction(value: &str) -> SelectionDirection {
    match value {
        "forward" => SelectionDirection::Forward,
        "backward" => SelectionDirection::Backward,
        _ => SelectionDirection::None,
    }
}

fn set_start(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let start = args.first().cloned().unwrap_or_default().to_u32(ctx)?;
    let cap = cap.current();
    let previous = required_selection(&cap, ctx)?;
    set_selection(
        &cap,
        previous,
        start,
        previous.end.max(start),
        previous.direction,
        ctx,
    );
    Ok(JsValue::undefined())
}

fn set_end(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let end = args.first().cloned().unwrap_or_default().to_u32(ctx)?;
    let cap = cap.current();
    let previous = required_selection(&cap, ctx)?;
    set_selection(&cap, previous, previous.start, end, previous.direction, ctx);
    Ok(JsValue::undefined())
}

fn set_direction(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let direction = parse_direction(&arg_string(args, 0, ctx)?);
    let cap = cap.current();
    let previous = required_selection(&cap, ctx)?;
    set_selection(&cap, previous, previous.start, previous.end, direction, ctx);
    Ok(JsValue::undefined())
}

fn select(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = cap.current();
    if let Some(previous) = current_for_select(&cap) {
        set_selection(&cap, previous, 0, u32::MAX, SelectionDirection::None, ctx);
    }
    Ok(JsValue::undefined())
}

fn set_range(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [start, end, ..] = args else {
        return Err(argument_error("setSelectionRange", 2));
    };
    let start = start.to_u32(ctx)?;
    let end = end.to_u32(ctx)?;
    let direction = parse_direction(&arg_string(args, 2, ctx)?);
    let cap = cap.current();
    let previous = required_selection(&cap, ctx)?;
    set_selection(&cap, previous, start, end, direction, ctx);
    Ok(JsValue::undefined())
}

fn replace_range(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let explicit_range = match args.len() {
        0 => return Err(argument_error("setRangeText", 1)),
        1 => false,
        2 => return Err(argument_error("setRangeText", 3)),
        _ => true,
    };
    let replacement = args[0].to_string(ctx)?.to_std_string_lossy();
    let range = if explicit_range {
        Some((args[1].to_u32(ctx)?, args[2].to_u32(ctx)?))
    } else {
        None
    };
    let mode = match args.get(3) {
        None => SelectionMode::Preserve,
        Some(mode) if mode.is_undefined() => SelectionMode::Preserve,
        Some(mode) => match mode.to_string(ctx)?.to_std_string_escaped().as_str() {
            "select" => SelectionMode::Select,
            "start" => SelectionMode::Start,
            "end" => SelectionMode::End,
            "preserve" => SelectionMode::Preserve,
            _ => {
                return Err(JsNativeError::typ()
                    .with_message("Invalid selection mode")
                    .into());
            }
        },
    };
    let cap = cap.current();
    let previous = required_selection(&cap, ctx)?;
    let (start, end) = range.unwrap_or((previous.start, previous.end));
    let result =
        cap.host
            .doc
            .borrow_mut()
            .replace_text_range(cap.node, &replacement, start, end, mode);
    match result {
        Ok(()) => {
            cap.host.mark_dirty();
            queue_if_changed(&cap, Some(previous), true, ctx);
            Ok(JsValue::undefined())
        }
        Err(error) => {
            let (name, message) = match error {
                TextSelectionError::InvalidState => (
                    "InvalidStateError",
                    "This control does not support text selection",
                ),
                TextSelectionError::IndexSize => {
                    ("IndexSizeError", "The range starts after its end")
                }
            };
            Err(crate::dom_exception::new_error(name, message, ctx))
        }
    }
}

fn argument_error(method: &str, count: usize) -> boa_engine::JsError {
    JsNativeError::typ()
        .with_message(format!("{method} requires at least {count} arguments"))
        .into()
}

fn set_selection(
    cap: &ElCap,
    previous: TextSelection,
    start: u32,
    end: u32,
    direction: SelectionDirection,
    ctx: &mut Context,
) {
    let upstream = {
        let mut doc = cap.host.doc.borrow_mut();
        let upstream = doc.text_caret_upstream(cap.node);
        doc.set_text_selection(cap.node, start, end, direction);
        upstream
    };
    if upstream { cap.host.mark_dirty(); }
    queue_if_changed(cap, Some(previous), true, ctx);
}

pub(crate) fn queue_if_changed(
    cap: &ElCap,
    previous: Option<TextSelection>,
    select: bool,
    ctx: &mut Context,
) {
    if previous.is_none() || previous == current_for_select(cap) {
        return;
    }
    if ctx.get_data::<SelectionTasks>().is_none() {
        ctx.insert_data(SelectionTasks::default());
    }
    let mut queue = ctx
        .get_data::<SelectionTasks>()
        .expect("selection tasks installed")
        .0
        .borrow_mut();
    if !queue.iter().any(|task| {
        task.name == "selectionchange" && Rc::ptr_eq(&task.element.identity, &cap.identity)
    }) {
        queue.push_back(SelectionTask {
            element: cap.capture(),
            name: "selectionchange",
        });
    }
    if select {
        queue.push_back(SelectionTask {
            element: cap.capture(),
            name: "select",
        });
    }
}

pub(crate) fn pending(ctx: &Context) -> bool {
    ctx.get_data::<SelectionTasks>()
        .is_some_and(|tasks| !tasks.0.borrow().is_empty())
}

pub(crate) fn pump(ctx: &mut Context) -> JsResult2<usize> {
    let count = ctx
        .get_data::<SelectionTasks>()
        .map_or(0, |tasks| tasks.0.borrow().len());
    for _ in 0..count {
        let task = ctx
            .get_data::<SelectionTasks>()
            .and_then(|tasks| tasks.0.borrow_mut().pop_front());
        let Some(task) = task else {
            break;
        };
        let cap = task.element.resolved();
        if cap.host.doc.borrow().is_live_node(cap.node) {
            crate::events::dispatch(
                ctx,
                &cap.host,
                cap.node,
                crate::UiEvent {
                    kind: task.name,
                    bubbles: true,
                    cancelable: false,
                },
                crate::events::EventDetail::None,
            )?;
            ctx.run_jobs()?;
        }
    }
    Ok(count)
}

fn get_onselect(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "select"))
}

fn set_onselect(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(
        cap.node,
        "select",
        args.first().cloned().unwrap_or_else(JsValue::null),
    );
    Ok(JsValue::undefined())
}

fn get_onselectionchange(
    _: &JsValue,
    _: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "selectionchange"))
}

fn set_onselectionchange(
    _: &JsValue,
    args: &[JsValue],
    cap: &ElCap,
    _: &mut Context,
) -> JsResult2<JsValue> {
    cap.host.set_element_handler(
        cap.node,
        "selectionchange",
        args.first().cloned().unwrap_or_else(JsValue::null),
    );
    Ok(JsValue::undefined())
}
