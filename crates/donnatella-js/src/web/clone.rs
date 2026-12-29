//! Native transferable validation and commit for window structuredClone.

use std::collections::HashSet;

use boa_engine::object::builtins::{AlignedVec, JsArray, JsArrayBuffer};
use boa_engine::{Context, JsResult, JsValue};

use crate::canvas::{bitmap, offscreen};
use crate::dom_exception::new_error;

fn clone_error(ctx: &mut Context) -> boa_engine::JsError {
    new_error("DataCloneError", "The value cannot be transferred", ctx)
}

pub(super) fn copy_platform(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let value = args.first().cloned().unwrap_or_default();
    if bitmap::is_bitmap(&value) {
        return bitmap::clone_bitmap(&value, ctx);
    }
    if offscreen::is_offscreen(&value) {
        return Err(clone_error(ctx));
    }
    Ok(JsValue::undefined())
}

pub(super) fn stage(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let value = args.first().cloned().unwrap_or_default();
    if offscreen::is_offscreen(&value) {
        return offscreen::stage_transfer(ctx);
    }
    if bitmap::is_bitmap(&value) {
        return bitmap::stage_transfer(ctx);
    }
    let buffer = array_buffer(&value, ctx)?;
    if args.get(1).is_some_and(JsValue::to_boolean) {
        let bytes = buffer.data().ok_or_else(|| clone_error(ctx))?;
        let copy = AlignedVec::from_iter(0, bytes.iter().copied());
        return Ok(JsArrayBuffer::from_byte_block(copy, ctx)?.into());
    }
    // A null slot marks a buffer the script walker has yet to snapshot.
    Ok(JsValue::null())
}

fn array_buffer(value: &JsValue, ctx: &mut Context) -> JsResult<JsArrayBuffer> {
    value
        .as_object()
        .and_then(|object| JsArrayBuffer::from_object(object).ok())
        .ok_or_else(|| clone_error(ctx))
}

pub(super) fn commit(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = |index: usize, ctx: &mut Context| {
        args.get(index)
            .and_then(JsValue::as_object)
            .and_then(|object| JsArray::from_object(object).ok())
            .ok_or_else(|| clone_error(ctx))
    };
    let originals = list(0, ctx)?;
    let receivers = list(1, ctx)?;
    let length = originals.length(ctx)?;
    if length != receivers.length(ctx)? {
        return Err(clone_error(ctx));
    }
    // Check list identity before processing any transfer steps. The clone
    // walker has completed serialization before it calls this native hook.
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for index in 0..length {
        let sender = originals.get(index as u32, ctx)?;
        if !sender.as_object().is_some_and(|object| seen.insert(object)) {
            return Err(clone_error(ctx));
        }
        entries.push((sender, receivers.get(index as u32, ctx)?));
    }
    // Complete each transfer in list order. A later invalid item cannot undo
    // the earlier transfers, and serialization failures never reach here.
    for (sender, receiver) in entries {
        if offscreen::is_offscreen(&sender) {
            offscreen::PreparedTransfer::validate(&sender, &receiver, ctx)?.commit();
        } else if bitmap::is_bitmap(&sender) {
            bitmap::transfer(&sender, &receiver, ctx)?;
        } else {
            array_buffer(&sender, ctx)?
                .detach(&JsValue::undefined())
                .map_err(|_| clone_error(ctx))?;
        }
    }
    Ok(JsValue::undefined())
}
