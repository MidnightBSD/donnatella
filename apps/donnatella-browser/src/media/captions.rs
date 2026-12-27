//! Default subtitle and caption tracks for HTML video.

mod paint;
mod placement;

use gtk4::prelude::*;
pub(super) use placement::Rect;

use donnatella_dom::{Document, NodeId};
use std::sync::mpsc;

use donnatella_net::{Client, RequestCancellation};
use donnatella_render::webvtt;

pub(super) use webvtt::{Cue, Source};

pub(super) struct DisplayCue {
    cue: Cue,
    text: String,
}

impl DisplayCue {
    pub(super) fn prepare(cue: Cue) -> Self {
        let text = cue
            .display_text()
            .split('\n')
            .map(|line| line.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n");
        Self { cue, text }
    }
}

pub(super) fn active(cues: &[DisplayCue], time_ms: u64) -> Vec<usize> {
    cues.iter()
        .enumerate()
        .take_while(|(_, cue)| cue.cue.start <= time_ms)
        .filter(|(_, cue)| time_ms < cue.cue.end && !cue.text.trim().is_empty())
        .map(|(index, _)| index)
        .collect()
}

pub(super) fn paint(
    snapshot: &gtk4::Snapshot,
    widget: &impl IsA<gtk4::Widget>,
    viewport: Rect,
    controls: Rect,
    cues: &[DisplayCue],
    active: &[usize],
) {
    if active.is_empty() {
        return;
    }
    paint::captions(
        snapshot,
        widget,
        viewport,
        controls,
        active.iter().filter_map(|&index| cues.get(index)),
    );
}

pub(super) fn default_track(doc: &Document, video: NodeId) -> Option<Source> {
    let track = doc.showing_caption_track(video)?;
    webvtt::resolve_source(doc, track, false)
}

pub(super) struct Fetch {
    receiver: mpsc::Receiver<Option<Vec<Cue>>>,
    cancellation: RequestCancellation,
}

impl Fetch {
    pub(super) fn start(source: Source) -> Self {
        let cancellation = RequestCancellation::default();
        let client = Client {
            cookies: Some(crate::store()),
            cancellation: Some(cancellation.clone()),
            ..Client::default()
        };
        let (sender, receiver) = mpsc::channel();
        crate::spawn_worker(move || {
            let _ = sender.send(webvtt::fetch(&source, client));
        });
        Self {
            receiver,
            cancellation,
        }
    }

    pub(super) fn try_recv(&self) -> Result<Option<Vec<Cue>>, mpsc::TryRecvError> {
        self.receiver.try_recv()
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webvtt::{active_text, parse};

    #[test]
    fn parses_vtt_and_returns_overlapping_cues_only_within_their_times() {
        let input = "\u{feff}WEBVTT sample\r\n\r\nNOTE --> ignored\r\nignore it\r\n\r\n\
            id\r\n00:00.500 --> 00:01.500 align:start\r\n<v Ada><b>One</b> &amp; two\r\n\r\n\
            00:00:01.000 --> 00:00:02.000\r\nNext line\r\nline two\r\n\r\n\
            00:02.000 --> 00:01.000\r\nbackwards\r\n\r\n\
            00:60.000 --> 01:01.000\r\nbad seconds\r\n";
        let cues = parse(input.as_bytes()).unwrap();
        assert_eq!(cues.len(), 2);
        assert_eq!(active_text(&cues, 499), "");
        assert_eq!(active_text(&cues, 500), "One & two");
        assert_eq!(active_text(&cues, 1000), "One & two\nNext line\nline two");
        assert_eq!(active_text(&cues, 1500), "Next line\nline two");
        assert_eq!(active_text(&cues, 2000), "");
        assert!(parse(b"WEBVTT_INVALID\n\n").is_none());
    }

    #[test]
    fn selects_one_default_display_track_with_the_document_base_and_origin() {
        let mut doc = donnatella_html::parse(
            "<base href=/assets/>
             <video id=v><track kind=chapters default src=chapters.vtt>
               <track src=other.vtt><track kind=CAPTIONS default src=en.vtt></video>
             <video id=cross><track default src=https://other.test/cross.vtt></video>
             <video id=local><track default src=file:///tmp/local.vtt></video>",
        );
        doc.url = Some("https://example.test/media/page.html".into());
        let select = |id| default_track(&doc, doc.get_element_by_id(id).unwrap());
        assert_eq!(
            select("v").unwrap().url.to_string(),
            "https://example.test/assets/en.vtt"
        );
        assert!(select("cross").is_none());
        assert!(select("local").is_none());
    }

    #[test]
    fn text_track_mode_selects_an_alternate_caption_source_without_playback() {
        use donnatella_dom::TextTrackMode;

        let mut doc = donnatella_html::parse(
            "<video id=v><track default src=en.vtt><track kind=captions src=fr.vtt></video>",
        );
        doc.url = Some("https://example.test/media/page.html".into());
        let video = doc.get_element_by_id("v").unwrap();
        let tracks: Vec<_> = doc.media_tracks(video).collect();
        assert_eq!(
            default_track(&doc, video).unwrap().url.to_string(),
            "https://example.test/media/en.vtt"
        );
        doc.set_text_track_mode(tracks[1], TextTrackMode::Showing);
        assert_eq!(
            default_track(&doc, video).unwrap().url.to_string(),
            "https://example.test/media/fr.vtt"
        );
        doc.set_text_track_mode(tracks[0], TextTrackMode::Disabled);
        doc.set_text_track_mode(tracks[1], TextTrackMode::Hidden);
        assert!(default_track(&doc, video).is_none());
    }
}
