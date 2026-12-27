//! Native players and in-flight loads owned by one GTK page.

use std::collections::BTreeMap;
use std::sync::Arc;

use donnatella_dom::NodeId;
use donnatella_js::MediaSeek;
use donnatella_render::webvtt::CaptionFrame;
use gtk4::{prelude::*, subclass::prelude::*};

use super::{Autoload, ClockSample, MediaResult, PendingLoad, PlayResult, Player, Request};
use crate::webview::WebView;

#[derive(Default)]
pub(crate) struct MediaView {
    slots: BTreeMap<NodeId, Slot>,
    results: Vec<MediaResult>,
}

struct Slot {
    request: Arc<Request>,
    player: Option<Player>,
    load: Option<PendingLoad>,
    play: Option<u64>,
    seek: Option<MediaSeek>,
    automatic: Option<Autoload>,
    manual: bool,
}

impl Slot {
    fn new(request: Arc<Request>) -> Self {
        Self {
            request,
            player: None,
            load: None,
            play: None,
            seek: None,
            automatic: None,
            manual: false,
        }
    }

    fn complete_play(
        &mut self,
        result: Result<(), (&'static str, String)>,
        results: &mut Vec<MediaResult>,
    ) {
        if let Some(id) = self.play.take() {
            results.push(MediaResult::Play(PlayResult {
                node: self.request.node,
                id,
                result,
            }));
        }
    }

    fn fail_seek(&mut self, results: &mut Vec<MediaResult>) {
        if let Some(seek) = self.seek.take() {
            results.push(MediaResult::SeekFailed {
                node: self.request.node,
                id: seek.id,
            });
        }
    }

    fn fail(&mut self, name: &'static str, message: String, results: &mut Vec<MediaResult>) {
        self.complete_play(Err((name, message)), results);
        self.fail_seek(results);
        if name == "NotSupportedError" {
            results.push(MediaResult::LoadFailed(self.request.node));
        }
    }

    fn begin(&mut self, request: &Arc<Request>, playing: bool) -> bool {
        if let Some(load) = &mut self.load {
            load.playing |= playing;
            return false;
        }
        self.load = Some(PendingLoad {
            request: request.clone(),
            playing,
        });
        true
    }
}

impl MediaView {
    fn slot(&mut self, request: &Arc<Request>) -> &mut Slot {
        let slot = self
            .slots
            .entry(request.node)
            .or_insert_with(|| Slot::new(request.clone()));
        if !slot.request.same_resource(request) {
            slot.fail(
                "AbortError",
                "The media source changed".into(),
                &mut self.results,
            );
            *slot = Slot::new(request.clone());
        }
        slot
    }

    fn matching(&mut self, request: &Request) -> Option<&mut Slot> {
        self.slots
            .get_mut(&request.node)
            .filter(|slot| slot.request.same_resource(request))
    }

    pub(crate) fn snapshot(&self, snapshot: &gtk4::Snapshot, widget: &impl IsA<gtk4::Widget>) {
        for player in self.slots.values().filter_map(|slot| slot.player.as_ref()) {
            player.snapshot(snapshot, widget);
        }
    }
}

impl WebView {
    pub(crate) fn clear_media(&self) {
        self.imp().media.take();
        self.queue_draw();
    }

    pub(crate) fn begin_script_play(&self, request: &Arc<Request>, id: u64) -> bool {
        let mut media = self.imp().media.borrow_mut();
        let slot = media.slot(request);
        slot.manual = true;
        slot.play = Some(id);
        if let Some(player) = &mut slot.player {
            let result = player.set_playing(true);
            drop(media);
            if let Err(error) = result {
                self.fail_media(request, "NotSupportedError", error);
            }
            self.queue_draw();
            return false;
        }
        slot.begin(request, true)
    }

    pub(crate) fn begin_script_seek(&self, request: &Arc<Request>, seek: MediaSeek) -> bool {
        let mut media = self.imp().media.borrow_mut();
        let slot = media.slot(request);
        slot.seek = Some(seek);
        if let Some(player) = &mut slot.player {
            player.queue_seek(seek);
            return false;
        }
        slot.begin(request, false)
    }

    pub(crate) fn script_pause(&self, request: Option<&Arc<Request>>, node: NodeId) {
        let mut media = self.imp().media.borrow_mut();
        if let Some(request) = request {
            media.slot(request);
        }
        let MediaView { slots, results } = &mut *media;
        let Some(slot) = slots.get_mut(&node) else {
            return;
        };
        slot.manual = true;
        slot.complete_play(
            Err(("AbortError", "Playback was interrupted by pause()".into())),
            results,
        );
        if let Some(load) = &mut slot.load {
            if slot.seek.is_some() || slot.automatic.is_some() {
                load.playing = false;
            } else {
                slot.load.take();
            }
        }
        if let Some(player) = &mut slot.player {
            if player.set_playing(false).is_ok() {
                self.queue_draw();
            }
        }
    }

    pub(crate) fn fail_media(&self, request: &Request, name: &'static str, message: String) {
        let mut media = self.imp().media.borrow_mut();
        let MediaView { slots, results } = &mut *media;
        if let Some(slot) = slots
            .get_mut(&request.node)
            .filter(|slot| slot.request.same_resource(request))
        {
            slot.fail(name, message, results);
        }
    }

    pub(crate) fn take_media_results(&self) -> Vec<MediaResult> {
        std::mem::take(&mut self.imp().media.borrow_mut().results)
    }

    pub(crate) fn toggle_media(&self, request: &Request) -> Result<Option<bool>, String> {
        let mut media = self.imp().media.borrow_mut();
        let MediaView { slots, results } = &mut *media;
        let Some(slot) = slots
            .get_mut(&request.node)
            .filter(|slot| slot.request.same_resource(request))
        else {
            return Ok(None);
        };
        let Some(player) = &mut slot.player else {
            return Ok(None);
        };
        slot.manual = true;
        player.toggle()?;
        let playing = player.playing;
        if !playing {
            slot.complete_play(Err(("AbortError", "Playback was paused".into())), results);
        }
        self.queue_draw();
        Ok(Some(playing))
    }

    pub(crate) fn begin_media_request(&self, request: &Arc<Request>) -> bool {
        let mut media = self.imp().media.borrow_mut();
        let slot = media.slot(request);
        slot.manual = true;
        slot.begin(request, true)
    }

    pub(crate) fn begin_automatic_media(&self, request: &Arc<Request>, policy: Autoload) -> bool {
        let mut media = self.imp().media.borrow_mut();
        // Leave explicit requests unrestricted. Automatic loading is scheduled
        // again as each pending fetch completes.
        if media
            .slots
            .values()
            .filter(|slot| slot.load.is_some())
            .count()
            >= 4
        {
            return false;
        }
        let slot = media.slot(request);
        let playing = policy == Autoload::Play && !slot.manual;
        if slot.automatic.is_some_and(|previous| previous >= policy) {
            return false;
        }
        let attempted = slot.automatic.replace(policy).is_some();
        if let Some(player) = &mut slot.player {
            if playing && player.set_playing(true).is_err() {
                drop(media);
                self.fail_media(
                    request,
                    "NotSupportedError",
                    "Could not start autoplay".into(),
                );
            }
            return false;
        }
        if attempted && slot.load.is_none() {
            return false;
        }
        slot.begin(request, playing)
    }

    pub(crate) fn take_media_request(&self, request: &Arc<Request>) -> Option<PendingLoad> {
        let mut media = self.imp().media.borrow_mut();
        let slot = media.matching(request)?;
        if slot
            .load
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(&pending.request, request))
        {
            slot.load.take()
        } else {
            None
        }
    }

    pub(crate) fn start_media(
        &self,
        request: Arc<Request>,
        bytes: Vec<u8>,
        bounds: [f64; 4],
        playing: bool,
    ) -> Result<(), String> {
        let mut media = self.imp().media.borrow_mut();
        let slot = media.slot(&request);
        slot.player = Some(Player::start(request, bytes, bounds, playing, slot.seek)?);
        self.queue_draw();
        Ok(())
    }

    pub(crate) fn sync_media_element(
        &self,
        current: impl Fn(&Request) -> Option<([f64; 4], bool)>,
    ) {
        let mut media = self.imp().media.borrow_mut();
        let MediaView { slots, results } = &mut *media;
        let mut redraw = false;
        slots.retain(|_, slot| {
            let Some((bounds, controls)) = current(&slot.request) else {
                slot.fail("AbortError", "The media source changed".into(), results);
                redraw |= slot.player.is_some();
                return false;
            };
            if let Some(player) = &mut slot.player {
                redraw |= player.bounds != bounds || player.controls != controls;
                player.bounds = bounds;
                player.controls = controls;
            }
            true
        });
        if redraw {
            self.queue_draw();
        }
    }

    pub(crate) fn update_media(&self) -> (BTreeMap<NodeId, ClockSample>, Vec<String>) {
        let mut media = self.imp().media.borrow_mut();
        let MediaView { slots, results } = &mut *media;
        let mut clocks = BTreeMap::new();
        let mut errors = Vec::new();
        let mut redraw = false;
        for slot in slots.values_mut() {
            let Some(player) = &mut slot.player else {
                continue;
            };
            match player.update() {
                Ok(changed) => redraw |= changed,
                Err(error) => {
                    slot.player.take();
                    slot.fail("NotSupportedError", error.clone(), results);
                    errors.push(error);
                    redraw = true;
                    continue;
                }
            }
            if player
                .take_failed_seek()
                .is_some_and(|id| slot.seek.is_some_and(|seek| seek.id == id))
            {
                slot.fail_seek(results);
            }
            if let Some(clock) = slot.player.as_ref().and_then(Player::clock) {
                if slot
                    .seek
                    .is_some_and(|seek| clock.completed_seek == Some(seek.id))
                {
                    slot.seek = None;
                }
                if clock.playing || clock.ended {
                    slot.complete_play(Ok(()), results);
                }
                clocks.insert(slot.request.node, clock);
            }
        }
        if redraw {
            self.queue_draw();
        }
        (clocks, errors)
    }

    pub(crate) fn show_captions(&self, request: &Arc<Request>, frame: Arc<CaptionFrame>) {
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media
            .matching(request)
            .and_then(|slot| slot.player.as_mut())
            .filter(|player| Arc::ptr_eq(&player.request, request))
        {
            player.set_captions(frame);
            self.queue_draw();
        }
    }

    pub(crate) fn pause_for_cue(&self, request: &Arc<Request>) {
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media
            .matching(request)
            .and_then(|slot| slot.player.as_mut())
            .filter(|player| player.playing && Arc::ptr_eq(&player.request, request))
        {
            if player.set_playing(false).is_ok() {
                self.queue_draw();
            }
        }
    }
}
