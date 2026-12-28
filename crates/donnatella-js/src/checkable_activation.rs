//! Checkbox and radio state belongs to the input even if a listener moves it.

use boa_engine::{Context, JsResult};

use crate::bindings::ElCap;
use crate::events::{self, EventDetail};
use crate::UiEvent;

enum Previous {
    Checkbox { checked: bool, indeterminate: bool },
    Radio { checked: bool, peer: Option<ElCap> },
}

/// Apply legacy pre-activation before dispatch, then commit or roll back.
/// The callback returns true when the click's default action is allowed.
pub(crate) fn dispatch(
    cap: &ElCap,
    ctx: &mut Context,
    click: impl FnOnce(&mut Context) -> JsResult<bool>,
) -> JsResult<bool> {
    let previous = {
        let mut doc = cap.host.doc.borrow_mut();
        let checked = doc.input_checked(cap.node);
        if doc.is_input_type(cap.node, "checkbox") {
            let indeterminate = doc.input_indeterminate(cap.node);
            doc.set_input_checked(cap.node, !checked);
            doc.set_input_indeterminate(cap.node, false);
            Some(Previous::Checkbox {
                checked,
                indeterminate,
            })
        } else if doc.is_input_type(cap.node, "radio") {
            let peer = doc
                .checked_radio_peer(cap.node)
                .map(|node| ElCap::new(cap.host.clone(), node));
            doc.set_input_checked(cap.node, true);
            Some(Previous::Radio { checked, peer })
        } else {
            None
        }
    };
    let Some(previous) = previous else {
        return click(ctx);
    };
    cap.host.mark_dirty();
    let result = click(ctx);
    let cap = cap.current();
    if !matches!(&result, Ok(true)) {
        let mut doc = cap.host.doc.borrow_mut();
        match previous {
            Previous::Checkbox {
                checked,
                indeterminate,
            } if doc.is_input_type(cap.node, "checkbox") => {
                doc.set_input_checked(cap.node, checked);
                doc.set_input_indeterminate(cap.node, indeterminate);
            }
            Previous::Radio { checked, peer } if doc.is_input_type(cap.node, "radio") => {
                let peer = peer.map(|peer| peer.current()).filter(|peer| {
                    std::rc::Rc::ptr_eq(&cap.host, &peer.host)
                        && doc.is_radio_peer(cap.node, peer.node)
                });
                if let Some(peer) = peer {
                    doc.set_input_checked(peer.node, true);
                } else {
                    doc.set_input_checked(cap.node, checked);
                }
            }
            _ => {}
        }
        cap.host.mark_dirty();
        return result;
    }
    let changed = {
        let doc = cap.host.doc.borrow();
        doc.is_connected(cap.node)
            && match previous {
                Previous::Checkbox { .. } => doc.is_input_type(cap.node, "checkbox"),
                Previous::Radio { checked, .. } => !checked && doc.is_input_type(cap.node, "radio"),
            }
    };
    if changed {
        events::dispatch(
            ctx,
            &cap.host,
            cap.node,
            UiEvent::notification("input"),
            EventDetail::None,
        )?;
        let cap = cap.current();
        events::dispatch(
            ctx,
            &cap.host,
            cap.node,
            UiEvent::notification("change"),
            EventDetail::None,
        )?;
    }
    result
}
