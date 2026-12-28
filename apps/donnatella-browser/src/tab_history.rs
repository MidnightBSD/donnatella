//! Session history entries for the top-level browsing context.

use std::sync::Arc;

use donnatella_js::{HistoryEdit, HistoryPosition, HistoryScrollRestoration, HistoryState};

use crate::{HistoryAction, fragment, history_regions::ScrollRegions};

#[derive(Clone)]
struct Entry {
    url: String,
    resource_url: String,
    document: u64,
    state: Option<HistoryState>,
    network_get: bool,
    viewport_offset: Option<[f64; 2]>,
    element_scroll: Option<Arc<ScrollRegions>>,
    scroll_restoration: HistoryScrollRestoration,
}

#[derive(Default)]
pub(crate) struct TabHistory {
    entries: Vec<Entry>,
    index: usize,
}

impl TabHistory {
    pub(crate) fn position(&self) -> HistoryPosition {
        HistoryPosition {
            length: self.entries.len().max(1),
            index: self.index,
            state: self
                .entries
                .get(self.index)
                .and_then(|entry| entry.state.clone()),
            scroll_restoration: self.scroll_restoration(),
        }
    }

    pub(crate) fn destination(&self, delta: isize) -> Option<(usize, String)> {
        let index = self.index.checked_add_signed(delta)?;
        let entry = self.entries.get(index)?;
        (index != self.index).then(|| (index, entry.url.clone()))
    }

    pub(crate) fn same_document(&self, index: usize) -> bool {
        self.entries
            .get(index)
            .zip(self.entries.get(self.index))
            .is_some_and(|(to, from)| to.document == from.document)
    }

    pub(crate) fn resource_url(&self, index: usize) -> Option<&str> {
        Some(&self.entries.get(index)?.resource_url)
    }

    pub(crate) fn current_resource_url(&self) -> Option<&str> {
        self.resource_url(self.index)
    }

    pub(crate) fn can_reload(&self) -> bool {
        self.entries
            .get(self.index)
            .is_some_and(|entry| entry.network_get)
    }

    pub(crate) fn scroll_restoration(&self) -> HistoryScrollRestoration {
        self.entries
            .get(self.index)
            .map_or(HistoryScrollRestoration::Auto, |entry| {
                entry.scroll_restoration
            })
    }

    pub(crate) fn update_scroll_restoration(
        &mut self,
        index: usize,
        mode: HistoryScrollRestoration,
    ) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.scroll_restoration = mode;
        }
    }

    pub(crate) fn save_viewport(&mut self, offset: [f64; 2]) {
        if let Some(entry) = self.entries.get_mut(self.index) {
            entry.viewport_offset = Some(offset);
        }
    }

    pub(crate) fn restored_viewport(&self) -> Option<[f64; 2]> {
        let entry = self.entries.get(self.index)?;
        (entry.scroll_restoration == HistoryScrollRestoration::Auto)
            .then_some(entry.viewport_offset)
            .flatten()
    }

    pub(crate) fn save_element_scroll(&mut self, regions: Arc<ScrollRegions>) {
        if let Some(entry) = self.entries.get_mut(self.index) {
            entry.element_scroll = Some(regions);
        }
    }

    pub(crate) fn restored_element_scroll(&self) -> Option<Arc<ScrollRegions>> {
        let entry = self.entries.get(self.index)?;
        (entry.scroll_restoration == HistoryScrollRestoration::Auto)
            .then(|| entry.element_scroll.clone())
            .flatten()
    }

    fn push(&mut self, entry: Entry) {
        self.entries.truncate(self.index + 1);
        self.entries.push(entry);
        self.index = self.entries.len() - 1;
    }

    pub(crate) fn loaded(
        &mut self,
        url: String,
        action: HistoryAction,
        document: u64,
        network_get: bool,
    ) -> String {
        let entry = Entry {
            resource_url: url.clone(),
            url,
            document,
            state: None,
            network_get,
            viewport_offset: None,
            element_scroll: None,
            scroll_restoration: HistoryScrollRestoration::Auto,
        };
        if self.entries.is_empty() {
            self.push(entry);
            return self.entries[0].url.clone();
        }
        match action {
            HistoryAction::Push if self.entries[self.index].url != entry.url => self.push(entry),
            HistoryAction::Traverse(index) => {
                self.index = index;
                let previous = &mut self.entries[index];
                // A virtual History API URL may have no corresponding server resource.
                // Restore it only if reloading its backing resource did not redirect elsewhere.
                if fragment::same_document(&previous.resource_url, &entry.resource_url) {
                    previous.network_get = entry.network_get;
                } else {
                    *previous = entry;
                }
            }
            HistoryAction::Reload
                if fragment::same_document(&self.entries[self.index].url, &entry.url) =>
            {
                let previous = &mut self.entries[self.index];
                previous.resource_url = entry.resource_url;
                previous.network_get = entry.network_get;
            }
            HistoryAction::Push | HistoryAction::Replace | HistoryAction::Reload => {
                self.entries[self.index] = entry
            }
        }
        self.entries[self.index].url.clone()
    }

    pub(crate) fn fragment(&mut self, url: &str, action: HistoryAction) -> Option<HistoryPosition> {
        let previous = self.entries.get(self.index)?;
        match action {
            HistoryAction::Traverse(index) if index != self.index => self.index = index,
            HistoryAction::Push | HistoryAction::Replace if previous.url != url => {
                let next = Entry {
                    url: url.to_owned(),
                    state: None,
                    viewport_offset: None,
                    element_scroll: None,
                    ..previous.clone()
                };
                if matches!(action, HistoryAction::Replace) {
                    self.entries[self.index] = next;
                } else {
                    self.push(next);
                }
            }
            _ => return None,
        }
        Some(self.position())
    }

    pub(crate) fn edit(&mut self, edit: HistoryEdit) {
        self.save_viewport(edit.viewport_offset);
        let previous = &self.entries[self.index];
        let next = Entry {
            url: edit.url,
            state: Some(edit.state),
            scroll_restoration: edit
                .scroll_restoration
                .unwrap_or(previous.scroll_restoration),
            ..previous.clone()
        };
        if edit.replace {
            self.entries[self.index] = next;
        } else {
            self.push(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use donnatella_js::JsEngine;

    fn engine(url: &str) -> JsEngine {
        let mut document = donnatella_html::parse("<p id=target>Text");
        document.set_url(Some(url.to_owned()));
        JsEngine::new(document).unwrap()
    }

    #[test]
    fn history_state_survives_a_virtual_url_and_reloaded_document() {
        let resource = "https://example.test/page";
        let virtual_url = "https://example.test/virtual#target";
        let other = "https://example.test/other";
        let mut history = TabHistory::default();
        history.loaded(resource.into(), HistoryAction::Push, 1, true);
        let mut first = engine(resource);
        first
            .set_child_history_position(&history.position(), false)
            .unwrap();
        let rejected = first
            .eval(
                r#"
            let rejected = false;
            try { history.pushState(null, '', 'https://name@example.test/page'); }
            catch (error) { rejected = error.name === 'SecurityError'; }
            rejected;
        "#,
            )
            .unwrap();
        assert!(rejected.to_boolean());
        first.eval("history.pushState({count: 1}, '', '/virtual#target'); history.replaceState({count: 2}, '')").unwrap();
        for edit in first.take_history_edits() {
            history.edit(edit);
        }
        assert_eq!(history.position().length, 2);
        assert!(history.same_document(0));
        assert_eq!(
            history
                .fragment(resource, HistoryAction::Traverse(0))
                .unwrap()
                .state,
            None
        );
        let restored = history
            .fragment(virtual_url, HistoryAction::Traverse(1))
            .unwrap();
        first.set_child_history_position(&restored, false).unwrap();
        assert_eq!(
            first.eval("history.state.count").unwrap().as_number(),
            Some(2.0)
        );

        history.loaded(other.into(), HistoryAction::Push, 2, true);
        assert!(!history.same_document(1));
        assert_eq!(history.destination(-1), Some((1, virtual_url.into())));
        assert_eq!(history.resource_url(1), Some(resource));
        assert_eq!(
            history.loaded(resource.into(), HistoryAction::Traverse(1), 3, true),
            virtual_url
        );
        assert!(history.same_document(0));
        let mut reloaded = engine(virtual_url);
        history.loaded(virtual_url.into(), HistoryAction::Reload, 4, true);
        reloaded
            .set_child_history_position(&history.position(), false)
            .unwrap();
        assert_eq!(
            reloaded.eval("history.state.count").unwrap().as_number(),
            Some(2.0)
        );
        assert_eq!(history.position().length, 3);
        assert!(history.can_reload());

        reloaded
            .eval("history.pushState(null, '', '/new')")
            .unwrap();
        for edit in reloaded.take_history_edits() {
            history.edit(edit);
        }
        assert_eq!(history.position().length, 3);
        assert_eq!(history.destination(1), None);
    }

    #[test]
    fn scroll_mode_and_viewport_are_stored_per_entry() {
        use HistoryScrollRestoration::{Auto, Manual};

        let resource = "https://example.test/page";
        let mut history = TabHistory::default();
        history.loaded(resource.into(), HistoryAction::Push, 1, true);
        let mut engine = engine(resource);
        engine
            .set_child_history_position(&history.position(), false)
            .unwrap();
        engine.set_tab_history_scroll_restoration(history.scroll_restoration());
        engine.sync_viewport_scroll([140.0, 320.0], None);
        engine
            .eval(
                r##"
            history.scrollRestoration = "manual";
            history.pushState(null, "", "#first");
            history.scrollRestoration = "auto";
            history.pushState(null, "", "#second");
        "##,
            )
            .unwrap();
        for edit in engine.take_history_edits() {
            history.edit(edit);
        }
        for (index, mode) in engine.take_history_scroll_updates() {
            history.update_scroll_restoration(index, mode);
        }
        history.save_viewport([190.0, 920.0]);
        assert_eq!(history.scroll_restoration(), Auto);
        assert_eq!(history.restored_viewport(), Some([190.0, 920.0]));
        history
            .fragment(resource, HistoryAction::Traverse(0))
            .unwrap();
        assert_eq!(history.scroll_restoration(), Manual);
        assert_eq!(history.restored_viewport(), None);
        history.update_scroll_restoration(0, Auto);
        assert_eq!(history.restored_viewport(), Some([140.0, 320.0]));
        history
            .fragment(
                "https://example.test/page#first",
                HistoryAction::Traverse(1),
            )
            .unwrap();
        assert_eq!(history.scroll_restoration(), Auto);
        history
            .fragment(
                "https://example.test/page#second",
                HistoryAction::Traverse(2),
            )
            .unwrap();
        history.loaded(
            "https://example.test/other".into(),
            HistoryAction::Push,
            2,
            true,
        );
        assert_eq!(history.restored_viewport(), None);
        history.loaded(resource.into(), HistoryAction::Traverse(2), 3, true);
        assert_eq!(history.restored_viewport(), Some([190.0, 920.0]));
    }

    #[test]
    fn cross_resource_redirect_starts_a_fresh_history_document() {
        let resource = "https://example.test/page";
        let redirect = "https://other.test/finish";
        let mut history = TabHistory::default();
        history.loaded(resource.into(), HistoryAction::Push, 1, true);
        let mut engine = engine(resource);
        engine
            .set_child_history_position(&history.position(), false)
            .unwrap();
        engine
            .eval("history.pushState({private: true}, '', '/virtual')")
            .unwrap();
        for edit in engine.take_history_edits() {
            history.edit(edit);
        }
        history.loaded(
            "https://example.test/other".into(),
            HistoryAction::Push,
            2,
            false,
        );
        assert!(!history.can_reload());
        assert_eq!(
            history.loaded(redirect.into(), HistoryAction::Traverse(1), 3, true),
            redirect
        );
        assert_eq!(history.position().state, None);
        assert!(!history.same_document(0));
    }
}
