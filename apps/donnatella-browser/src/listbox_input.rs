//! Keyboard interaction for customizable in-page select listboxes.

use std::time::{Duration, Instant};

use donnatella_dom::NodeId;
use donnatella_js::{JsEngine, UiEvent};
use gtk4::gdk::Key;

#[derive(Default)]
pub(crate) struct Keys {
    typeahead: Option<(NodeId, Instant, String)>,
}

pub(crate) fn takes_key(key: Key, control: bool) -> bool {
    !control
        && (matches!(
            key,
            Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::Page_Up
                | Key::Page_Down
                | Key::Return
                | Key::KP_Enter
                | Key::space
        ) || key.to_unicode().is_some_and(|ch| !ch.is_control()))
}

pub(crate) fn focus_hit(engine: &mut JsEngine, select: NodeId, hit: NodeId) {
    let option = {
        let doc = engine.host.doc.borrow();
        crate::ancestor_element(&doc, hit, "option")
    };
    if let Some(option) = option.filter(|option| {
        engine
            .listbox_options(select)
            .is_some_and(|options| options.contains(option))
    }) {
        let _ = engine.focus_listbox_option(option);
    }
}

impl Keys {
    pub(crate) fn interact(
        &mut self,
        engine: &mut JsEngine,
        select: NodeId,
        key: Key,
        shift: bool,
        control: bool,
        time: Instant,
    ) -> bool {
        if !takes_key(key, control) {
            return false;
        }
        let focused = engine.focused_node();
        // GUI input may carry the select from the last painted snapshot.
        // Scripts can move focus to another listbox before the input arrives.
        let select = focused
            .and_then(|node| {
                let doc = engine.host.doc.borrow();
                doc.is_html_element(node, "option")
                    .then(|| doc.option_select(node))
                    .flatten()
            })
            .unwrap_or(select);
        let Some(options) = engine.listbox_options(select) else {
            return false;
        };
        let target = focused
            .filter(|node| options.contains(node))
            .unwrap_or(select);
        let name = crate::child_events::key_value(key);
        engine.notify_user_activation(time);
        let canceled = engine
            .dispatch_modified_keyboard_event(
                target,
                UiEvent::cancelable("keydown"),
                &name,
                shift,
                control,
            )
            .unwrap_or(true);
        if !canceled && engine.focused_node() == focused {
            if let Some(options) = engine.listbox_options(select) {
                self.apply_default(engine, select, &options, target, key, time);
            }
        }
        let release = engine.focused_node().unwrap_or(target);
        if engine.host.doc.borrow().is_connected(release) {
            let _ = engine.dispatch_modified_keyboard_event(
                release,
                UiEvent::cancelable("keyup"),
                &name,
                shift,
                control,
            );
        }
        true
    }

    fn apply_default(
        &mut self,
        engine: &mut JsEngine,
        select: NodeId,
        options: &[NodeId],
        target: NodeId,
        key: Key,
        time: Instant,
    ) {
        let current = options.iter().position(|&option| option == target);
        let navigate = match key {
            Key::Up => current.map_or_else(
                || options.last(),
                |index| options.get(index.saturating_sub(1)),
            ),
            Key::Down => options.get(current.map_or(0, |index| (index + 1).min(options.len() - 1))),
            Key::Home => options.first(),
            Key::End => options.last(),
            Key::Page_Up | Key::Page_Down => {
                self.typeahead = None;
                if let Some(option) =
                    engine.listbox_page_target(select, options, target, key == Key::Page_Down)
                {
                    let _ = engine.focus_listbox_option(option);
                }
                return;
            }
            Key::Return | Key::KP_Enter | Key::space => {
                self.typeahead = None;
                if let Some(option) = current.and_then(|index| options.get(index)).copied() {
                    toggle_option(engine, select, option);
                }
                return;
            }
            _ => {
                if let Some(character) = key.to_unicode() {
                    if let Some(option) =
                        self.typeahead(engine, select, options, current, character, time)
                    {
                        let _ = engine.focus_listbox_option(option);
                    }
                }
                return;
            }
        };
        self.typeahead = None;
        if let Some(&option) = navigate {
            let _ = engine.focus_listbox_option(option);
        }
    }

    fn typeahead(
        &mut self,
        engine: &JsEngine,
        select: NodeId,
        options: &[NodeId],
        current: Option<usize>,
        character: char,
        time: Instant,
    ) -> Option<NodeId> {
        let character = character.to_lowercase().collect::<String>();
        let mut prefix = self
            .typeahead
            .take()
            .filter(|(owner, prior, _)| {
                *owner == select && time.saturating_duration_since(*prior) < Duration::from_secs(1)
            })
            .map_or_else(String::new, |(_, _, prefix)| prefix);
        let cycle = prefix.is_empty() || prefix == character;
        if cycle {
            prefix.clone_from(&character);
        } else {
            prefix.push_str(&character);
        }
        let first = current.map_or(0, |index| index + usize::from(cycle));
        let doc = engine.host.doc.borrow();
        let labels = doc
            .select_options(select)
            .into_iter()
            .map(|option| (option.node, option.label))
            .collect::<std::collections::HashMap<_, _>>();
        let found = options
            .iter()
            .cycle()
            .skip(first)
            .take(options.len())
            .copied()
            .find(|option| {
                labels
                    .get(option)
                    .is_some_and(|label| label.trim_start().to_lowercase().starts_with(&prefix))
            });
        self.typeahead = Some((select, time, prefix));
        found
    }
}

fn toggle_option(engine: &mut JsEngine, select: NodeId, option: NodeId) {
    {
        let mut doc = engine.host.doc.borrow_mut();
        let selected = doc.option_selected(option);
        doc.set_option_selected(option, !selected);
    }
    engine.host.mark_dirty();
    let _ = engine.dispatch_ui_event(select, UiEvent::notification("input"));
    let _ = engine.dispatch_ui_event(select, UiEvent::notification("change"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listbox_keyboard_focus_moves_and_toggles_live_selection() {
        let doc = donnatella_html::parse(
            r#"
            <style>select { appearance: base-select } .hidden { display:none }</style>
            <select id=list size=2>
              <option id=one>One</option><option disabled>Disabled</option>
              <option id=two>Two</option><option class=hidden>Hidden</option>
              <option id=three>Three</option><option id=four>Four</option>
            </select>
        "#,
        );
        let by_id = |id| doc.get_element_by_id(id).unwrap();
        let (list, one, two, three, four) = (
            by_id("list"),
            by_id("one"),
            by_id("two"),
            by_id("three"),
            by_id("four"),
        );
        let mut engine = JsEngine::new(doc).unwrap();
        let mut keys = Keys::default();
        engine.set_native_focus(Some(list)).unwrap();
        assert_eq!(engine.focused_node(), Some(one));
        engine.eval(r#"
            var list = document.getElementById('list'), events = [];
            for (const kind of ['input', 'change']) {
                list.addEventListener(kind, e => events.push(kind + ':' + list.value + ':' + e.isTrusted));
            }
            var prevent = e => { if (e.target.id === 'two') e.preventDefault() };
            list.addEventListener('keydown', prevent);
        "#).unwrap();
        let start = Instant::now();
        let mut press = |engine: &mut JsEngine, key, ms| {
            assert!(keys.interact(
                engine,
                list,
                key,
                false,
                false,
                start + Duration::from_millis(ms)
            ));
        };
        press(&mut engine, Key::Down, 0);
        assert_eq!(engine.focused_node(), Some(two));
        press(&mut engine, Key::space, 20);
        assert!(
            engine
                .eval("list.selectedIndex === -1 && events.length === 0")
                .unwrap()
                .to_boolean()
        );
        engine
            .eval("list.removeEventListener('keydown', prevent)")
            .unwrap();
        press(&mut engine, Key::space, 40);
        assert!(engine.eval("list.value === 'Two'").unwrap().to_boolean());
        press(&mut engine, Key::Return, 60);
        assert!(
            engine
                .eval("list.selectedIndex === -1")
                .unwrap()
                .to_boolean()
        );
        press(&mut engine, Key::End, 80);
        assert_eq!(engine.focused_node(), Some(four));
        assert!(engine.eval("list.scrollTop > 0").unwrap().to_boolean());
        press(&mut engine, Key::Page_Up, 100);
        assert_eq!(engine.focused_node(), Some(three));
        press(&mut engine, Key::Home, 120);
        assert_eq!(engine.focused_node(), Some(one));
        assert!(engine.eval("list.scrollTop === 0").unwrap().to_boolean());
        press(&mut engine, Key::t, 140);
        assert_eq!(engine.focused_node(), Some(two));
        press(&mut engine, Key::h, 160);
        assert_eq!(engine.focused_node(), Some(three));
        assert!(
            engine
                .eval(
                    r#"
            list.selectedIndex === -1 &&
            events.join(',') === 'input:Two:true,change:Two:true,input::true,change::true'
        "#
                )
                .unwrap()
                .to_boolean()
        );
    }

    #[test]
    fn listbox_focus_honors_selected_options_and_programmatic_focus() {
        let doc = donnatella_html::parse(
            r#"
            <style>#list, #other { appearance: base-select }</style>
            <select id=list multiple>
              <option id=one>One</option><option selected disabled>Disabled</option>
              <option id=three selected>Three</option>
            </select>
            <select id=other size=2><option id=other_a>A</option><option id=other_b>B</option></select>
            <select id=native size=2><option id=native_option>Native</option></select>
        "#,
        );
        let by_id = |id| doc.get_element_by_id(id).unwrap();
        let (list, one, three, native) =
            (by_id("list"), by_id("one"), by_id("three"), by_id("native"));
        let other_b = by_id("other_b");
        let mut engine = JsEngine::new(doc).unwrap();
        engine.set_native_focus(Some(list)).unwrap();
        assert_eq!(engine.focused_node(), Some(three));
        engine
            .eval("document.getElementById('one').focus()")
            .unwrap();
        assert_eq!(engine.focused_node(), Some(one));
        engine
            .eval("document.getElementById('other_a').focus()")
            .unwrap();
        assert!(Keys::default().interact(
            &mut engine,
            list,
            Key::Down,
            false,
            false,
            Instant::now()
        ));
        assert_eq!(engine.focused_node(), Some(other_b));
        engine.set_native_focus(Some(native)).unwrap();
        engine
            .eval("document.getElementById('native_option').focus()")
            .unwrap();
        assert_eq!(engine.focused_node(), Some(native));
        assert!(!Keys::default().interact(
            &mut engine,
            native,
            Key::Down,
            false,
            false,
            Instant::now()
        ));
    }
}
