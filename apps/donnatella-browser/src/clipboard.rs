//! Native text clipboard requests cross the GTK/DOM worker boundary only
//! while the original browsing context and text control retain focus.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use donnatella_dom::NodeId;
use donnatella_js::{FocusStamp, JsEngine, UiEvent};
use gtk4::{gdk, gio, glib, prelude::*};

use crate::{
    child_events, frames, page_runtime::LiveForms, text_edit, PageCmd, PageState, WebView,
};

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Copy,
    Cut,
    Paste,
}

impl Operation {
    fn key(self) -> &'static str {
        match self {
            Self::Copy => "c",
            Self::Cut => "x",
            Self::Paste => "v",
        }
    }
}

pub(crate) enum Request {
    Begin {
        node: NodeId,
        operation: Operation,
        respond: Box<dyn FnOnce(Reply) + Send>,
    },
    Paste {
        node: NodeId,
        focus: FocusStamp,
        text: String,
    },
}

pub(crate) enum Reply {
    Read(FocusStamp),
    Write(String),
}

fn valid(engine: &JsEngine, node: NodeId, focus: &FocusStamp) -> bool {
    let doc = engine.host.doc.borrow();
    engine.host.matches_focus_stamp(focus)
        && engine.focused_node() == Some(node)
        && doc.text_selection_applies(node)
        && doc.focus_allowed(node)
        && doc.dialog_allows_interaction(node)
        && crate::form_state::disclosure_visible(&doc, node)
}

pub(crate) fn run(
    engine: &mut JsEngine,
    live: &mut LiveForms,
    request: Request,
    input_time: Instant,
) {
    match request {
        Request::Begin {
            node,
            operation,
            respond,
        } => {
            let focus = engine.host.focus_stamp();
            if !valid(engine, node, &focus) {
                return;
            }
            engine.notify_user_activation(input_time);
            let allowed = matches!(
                engine.dispatch_modified_keyboard_event(
                    node,
                    UiEvent::cancelable("keydown"),
                    operation.key(),
                    false,
                    true,
                ),
                Ok(false)
            );
            if allowed && valid(engine, node, &focus) {
                match operation {
                    Operation::Paste => respond(Reply::Read(engine.host.focus_stamp())),
                    Operation::Copy | Operation::Cut => {
                        copy_or_cut(engine, live, node, &focus, operation, respond);
                    }
                }
            }
            if valid(engine, node, &focus) {
                let _ = engine.dispatch_modified_keyboard_event(
                    node,
                    UiEvent::cancelable("keyup"),
                    operation.key(),
                    false,
                    true,
                );
            }
        }
        Request::Paste { node, focus, text } => {
            if !valid(engine, node, &focus) {
                return;
            }
            if matches!(
                engine.dispatch_clipboard_event(node, "paste", Some(&text)),
                Ok((false, _))
            ) && valid(engine, node, &focus)
            {
                live.edit_text(engine, node, text_edit::Action::Paste(text));
            }
        }
    }
}

fn copy_or_cut(
    engine: &mut JsEngine,
    live: &mut LiveForms,
    node: NodeId,
    focus: &FocusStamp,
    operation: Operation,
    respond: Box<dyn FnOnce(Reply) + Send>,
) {
    if engine.host.doc.borrow().is_input_type(node, "password") {
        return;
    }
    let kind = if matches!(operation, Operation::Cut) {
        "cut"
    } else {
        "copy"
    };
    let Ok((canceled, written)) = engine.dispatch_clipboard_event(node, kind, None) else {
        return;
    };
    if !valid(engine, node, focus) || engine.host.doc.borrow().is_input_type(node, "password") {
        return;
    }
    if canceled {
        if let Some(text) = written {
            respond(Reply::Write(text));
        }
        return;
    }
    let selected = {
        let doc = engine.host.doc.borrow();
        if matches!(operation, Operation::Cut) && doc.has_attribute(node, "readonly") {
            return;
        }
        text_edit::selected_text(&doc, node)
    };
    let Some(text) = selected else { return };
    // The clipboard write precedes deletion. A beforeinput handler
    // can cancel the deletion after the cut event allowed the copy.
    respond(Reply::Write(text));
    if matches!(operation, Operation::Cut) {
        live.edit_text(engine, node, text_edit::Action::Cut);
    }
}

#[derive(Clone)]
enum Target {
    Root(NodeId),
    Direct(child_events::Target, NodeId),
    Nested(child_events::NestedTarget, NodeId),
}

impl Target {
    fn same(&self, other: &Self) -> bool {
        let direct = |a: &child_events::Target, b: &child_events::Target| {
            a.source == b.source && Arc::ptr_eq(&a.token, &b.token)
        };
        match (self, other) {
            (Self::Root(a), Self::Root(b)) => a == b,
            (Self::Direct(a, x), Self::Direct(b, y)) => x == y && direct(a, b),
            (Self::Nested(a, x), Self::Nested(b, y)) => {
                x == y
                    && direct(&a.outer, &b.outer)
                    && crate::embedded::LiveHop::same_path(&a.path, &b.path)
            }
            _ => false,
        }
    }

    fn node(&self) -> NodeId {
        match self {
            Self::Root(node) | Self::Direct(_, node) | Self::Nested(_, node) => *node,
        }
    }

    fn send(&self, page: &Rc<RefCell<PageState>>, request: Request) -> bool {
        let page = page.borrow();
        let Some(live) = page
            .live
            .as_ref()
            .filter(|live| live.navigation == page.navigation_seq)
        else {
            return false;
        };
        let now = Instant::now();
        let command = match self {
            Self::Root(_) => PageCmd::Clipboard(request, now),
            Self::Direct(target, _) => PageCmd::ChildInteraction(
                target.clone(),
                child_events::Action::Clipboard(request),
                now,
            ),
            Self::Nested(target, _) => PageCmd::NestedInteraction(
                target.clone(),
                child_events::Action::Clipboard(request),
                now,
                None,
            ),
        };
        live.sender.send(command).is_ok()
    }
}

fn focused(page: &Rc<RefCell<PageState>>) -> Option<Target> {
    let source = page.borrow().frame_focus;
    crate::with_document(page, |doc| {
        let page = page.borrow();
        let live = page
            .live
            .as_ref()
            .filter(|live| live.navigation == page.navigation_seq)?;
        let Some(source) = source else {
            let node = live.focus.get().or_else(|| page.forms.focus_target(doc))?;
            return doc
                .text_selection_applies(node)
                .then_some(Target::Root(node));
        };
        let owner = source.node();
        let host = frames::InlineTarget::from_document(doc, owner)?;
        let frames = page.child_frames(source).lock().unwrap();
        let frame = frames
            .child(owner)
            .filter(|frame| frames.child_was_presented(frame))?;
        if let Some(focus) = page
            .nested_focus
            .as_ref()
            .filter(|focus| focus.target.outer.source == source)
        {
            if !Arc::ptr_eq(&focus.target.outer.token, &frame.document_token) {
                return None;
            }
            let (leaf, _) = frame.live_leaf_at(&focus.target.path, None)?;
            return leaf
                .document
                .text_selection_applies(focus.node)
                .then(|| Target::Nested(focus.target.clone(), focus.node));
        }
        if !frame.scripted {
            return None;
        }
        let node = frames.focused_node(owner)?;
        frame.document.text_selection_applies(node).then(|| {
            Target::Direct(
                child_events::Target {
                    source,
                    host,
                    token: frame.document_token.clone(),
                },
                node,
            )
        })
    })
    .flatten()
}

struct Pending {
    target: Target,
    navigation: u64,
    pointer: u64,
}

impl Pending {
    fn page(&self, view: &WebView) -> Option<Rc<RefCell<PageState>>> {
        if !view.has_focus() || !view.root()?.downcast::<gtk4::Window>().ok()?.is_active() {
            return None;
        }
        let page = view.page()?;
        {
            let state = page.borrow();
            if state.navigation_seq != self.navigation || state.pointer_sequence != self.pointer {
                return None;
            }
        }
        focused(&page)
            .is_some_and(|target| self.target.same(&target))
            .then_some(page)
    }
}

pub(crate) fn shortcut(view: &WebView, key: gdk::Key, mods: gdk::ModifierType) -> bool {
    let modifiers = mods
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::META_MASK
            | gdk::ModifierType::SUPER_MASK);
    if modifiers != gdk::ModifierType::CONTROL_MASK || !view.has_focus() {
        return false;
    }
    let operation = match key {
        gdk::Key::c | gdk::Key::C => Operation::Copy,
        gdk::Key::x | gdk::Key::X => Operation::Cut,
        gdk::Key::v | gdk::Key::V => Operation::Paste,
        _ => return false,
    };
    let Some(page) = view.page() else {
        return false;
    };
    let Some(target) = focused(&page) else {
        return false;
    };
    let (navigation, pointer) = {
        let state = page.borrow();
        (state.navigation_seq, state.pointer_sequence)
    };
    let pending = Pending {
        target: target.clone(),
        navigation,
        pointer,
    };
    let view = glib::SendWeakRef::from(view.downgrade());
    let respond = Box::new(move |reply| {
        glib::idle_add_once(move || {
            let Some(widget) = view.upgrade() else { return };
            match reply {
                Reply::Write(text) => widget.clipboard().set_text(&text.replace('\0', "\u{fffd}")),
                Reply::Read(focus) => {
                    if pending.page(&widget).is_none() {
                        return;
                    }
                    widget
                        .clipboard()
                        .read_text_async(gio::Cancellable::NONE, move |text| {
                            let Some(widget) = view.upgrade() else { return };
                            let Some(page) = pending.page(&widget) else {
                                return;
                            };
                            if let Ok(Some(text)) = text {
                                pending.target.send(
                                    &page,
                                    Request::Paste {
                                        node: pending.target.node(),
                                        focus,
                                        text: text.to_string(),
                                    },
                                );
                            }
                        });
                }
            }
        });
    });
    target.send(
        &page,
        Request::Begin {
            node: target.node(),
            operation,
            respond,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn begin(
        engine: &mut JsEngine,
        live: &mut LiveForms,
        node: NodeId,
        operation: Operation,
    ) -> Option<Reply> {
        let (send, receive) = channel();
        let respond = Box::new(move |reply| send.send(reply).unwrap());
        run(
            engine,
            live,
            Request::Begin {
                node,
                operation,
                respond,
            },
            Instant::now(),
        );
        receive.try_recv().ok()
    }

    #[test]
    fn clipboard_editing_respects_focus_password_and_cancellation() {
        let doc = donnatella_html::parse(
            "<textarea id=t>alpha😀\nbeta</textarea><input id=p value=secret type=password>             <input id=r value=readonly readonly><input id=other>",
        );
        let node = doc.get_element_by_id("t").unwrap();
        let secret = doc.get_element_by_id("p").unwrap();
        let readonly = doc.get_element_by_id("r").unwrap();
        let other = doc.get_element_by_id("other").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        let mut live = LiveForms::default();
        engine.set_native_focus(Some(node)).unwrap();
        engine
            .eval(
                r#"
            const t = document.getElementById('t');
            t.select();
            let events = [], keyEvents = [], block = '';
            t.onkeydown = e => {
                if (e.ctrlKey && e.key === 'v' && block === 'keydown') e.preventDefault();
            };
            t.onkeyup = e => keyEvents.push([e.key, e.ctrlKey, e.isTrusted].join(':'));
            t.oncopy = e => {
                events.push(e instanceof ClipboardEvent && e.clipboardData instanceof DataTransfer
                    && e.isTrusted && e.composed && e.cancelable);
                if (block === 'override') {
                    e.clipboardData.setData('text/plain', 'override');
                    e.preventDefault();
                }
            };
            t.onpaste = e => {
                e.clipboardData.setData('text/plain', 'changed');
                events.push(e.clipboardData.getData('text/plain'));
                globalThis.saved = e.clipboardData;
                if (block === 'paste') e.preventDefault();
            };
            t.onbeforeinput = e => {
                events.push(e.inputType);
                if (block === e.inputType) e.preventDefault();
            };
            t.oninput = e => events.push(e.inputType + ':input');
        "#,
            )
            .unwrap();
        assert!(
            matches!(begin(&mut engine, &mut live, node, Operation::Copy),
            Some(Reply::Write(text)) if text == "alpha😀\nbeta")
        );
        assert!(engine.eval("events.pop() === true").unwrap().to_boolean());
        engine.eval("block='override'").unwrap();
        assert!(
            matches!(begin(&mut engine, &mut live, node, Operation::Copy),
            Some(Reply::Write(text)) if text == "override")
        );
        engine.eval("block='deleteByCut'").unwrap();
        assert!(
            matches!(begin(&mut engine, &mut live, node, Operation::Cut),
            Some(Reply::Write(text)) if text == "alpha😀\nbeta")
        );
        assert!(engine
            .eval("t.value.startsWith('alpha')")
            .unwrap()
            .to_boolean());
        engine.eval("block=''").unwrap();
        assert!(
            matches!(begin(&mut engine, &mut live, node, Operation::Cut),
            Some(Reply::Write(text)) if text == "alpha😀\nbeta")
        );
        assert!(engine
            .eval("t.value === '' && events.includes('deleteByCut:input')")
            .unwrap()
            .to_boolean());

        engine
            .eval("block='keydown'; keyEvents.length = 0; events.length = 0")
            .unwrap();
        assert!(begin(&mut engine, &mut live, node, Operation::Paste).is_none());
        assert!(engine
            .eval("keyEvents.join() === 'v:true:true' && events.length === 0")
            .unwrap()
            .to_boolean());
        engine.eval("block=''").unwrap();
        let Some(Reply::Read(focus)) = begin(&mut engine, &mut live, node, Operation::Paste) else {
            panic!()
        };
        assert!(engine
            .eval("keyEvents.join() === 'v:true:true,v:true:true' && events.length === 0")
            .unwrap()
            .to_boolean());
        run(
            &mut engine,
            &mut live,
            Request::Paste {
                node,
                focus,
                text: "row\r\nrow".into(),
            },
            Instant::now(),
        );
        assert!(engine.eval(r#"t.value === 'row\nrow' && events.includes('row\r\nrow')             && events.includes('insertFromPaste:input') && saved.getData('text/plain') === ''"#).unwrap().to_boolean());
        engine.eval("block='paste'").unwrap();
        let Some(Reply::Read(focus)) = begin(&mut engine, &mut live, node, Operation::Paste) else {
            panic!()
        };
        run(
            &mut engine,
            &mut live,
            Request::Paste {
                node,
                focus,
                text: "blocked".into(),
            },
            Instant::now(),
        );
        assert!(engine
            .eval(r#"t.value === 'row\nrow'"#)
            .unwrap()
            .to_boolean());

        let Some(Reply::Read(focus)) = begin(&mut engine, &mut live, node, Operation::Paste) else {
            panic!()
        };
        engine.set_native_focus(Some(other)).unwrap();
        engine.set_native_focus(Some(node)).unwrap();
        run(
            &mut engine,
            &mut live,
            Request::Paste {
                node,
                focus,
                text: "stale".into(),
            },
            Instant::now(),
        );
        assert!(engine
            .eval("!events.includes('stale')")
            .unwrap()
            .to_boolean());

        engine.set_native_focus(Some(secret)).unwrap();
        engine
            .eval("document.getElementById('p').select()")
            .unwrap();
        assert!(begin(&mut engine, &mut live, secret, Operation::Copy).is_none());
        assert!(begin(&mut engine, &mut live, secret, Operation::Cut).is_none());
        engine.set_native_focus(Some(readonly)).unwrap();
        engine
            .eval("document.getElementById('r').select()")
            .unwrap();
        assert!(
            matches!(begin(&mut engine, &mut live, readonly, Operation::Copy),
            Some(Reply::Write(text)) if text == "readonly")
        );
        assert!(begin(&mut engine, &mut live, readonly, Operation::Cut).is_none());
        let Some(Reply::Read(focus)) = begin(&mut engine, &mut live, readonly, Operation::Paste)
        else {
            panic!()
        };
        run(
            &mut engine,
            &mut live,
            Request::Paste {
                node: readonly,
                focus,
                text: "blocked".into(),
            },
            Instant::now(),
        );
        assert!(engine
            .eval("document.getElementById('r').value === 'readonly'")
            .unwrap()
            .to_boolean());
    }
}
