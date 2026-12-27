//! Default subtitle and caption tracks for HTML video.

mod paint;
mod placement;
mod ruby;
mod scroll;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

use gtk4::prelude::*;
pub(super) use placement::Rect;

use donnatella_render::webvtt::{CaptionFrame, CueSettings, RegionStyle, StyledText};
use scroll::RegionMotion;

pub(super) struct Overlay {
    frame: Arc<CaptionFrame>,
    cues: Vec<DisplayCue>,
    region_styles: Vec<RegionStyle>,
    region_motion: RefCell<HashMap<u64, RegionMotion>>,
}

pub(super) struct DisplayCue {
    key: u64,
    settings: CueSettings,
    region: Option<usize>,
    text: StyledText,
}

impl Overlay {
    pub(super) fn new(frame: Arc<CaptionFrame>, previous: Option<Self>) -> Self {
        let region_styles: Vec<_> = frame
            .regions
            .iter()
            .map(|region| region.styled(&frame.document_styles))
            .collect();
        let cues: Vec<_> = frame
            .cues
            .iter()
            .filter_map(|cue| {
                let text = match cue.region.and_then(|index| region_styles.get(index)) {
                    Some(region) => cue.styled_text_in_region(&frame.document_styles, region),
                    None => cue.styled_text(&frame.document_styles),
                };
                (!text.text.trim().is_empty() || !text.ruby.is_empty()).then_some(DisplayCue {
                    key: cue.display_key,
                    settings: cue.settings,
                    region: cue.region,
                    text,
                })
            })
            .collect();
        let mut region_motion = HashMap::new();
        if let Some(previous) =
            previous.filter(|prior| prior.frame.scroll_epoch == frame.scroll_epoch)
        {
            let mut prior_motion = previous.region_motion.into_inner();
            let active: HashSet<_> = cues.iter().filter_map(|cue| cue.region).collect();
            for (index, (region, style)) in frame.regions.iter().zip(&region_styles).enumerate() {
                if !active.contains(&index) {
                    continue;
                }
                let Some(motion) = prior_motion.remove(&region.display_key) else {
                    continue;
                };
                if previous
                    .frame
                    .regions
                    .iter()
                    .zip(&previous.region_styles)
                    .any(|(old, old_style)| {
                        old.display_key == region.display_key
                            && old.settings == region.settings
                            && old_style == style
                    })
                {
                    region_motion.insert(region.display_key, motion);
                }
            }
        }
        Self {
            frame,
            cues,
            region_styles,
            region_motion: RefCell::new(region_motion),
        }
    }

    pub(super) fn needs_frame(&self) -> bool {
        let now = std::time::Instant::now();
        let mut redraw = false;
        for motion in self.region_motion.borrow_mut().values_mut() {
            redraw |= motion.tick(now);
        }
        redraw
    }

    pub(super) fn paint(
        &self,
        snapshot: &gtk4::Snapshot,
        widget: &impl IsA<gtk4::Widget>,
        viewport: Rect,
        controls: Rect,
    ) {
        if !self.cues.is_empty() {
            paint::captions(
                snapshot,
                widget,
                viewport,
                controls,
                &self.cues,
                &self.frame.regions,
                &self.region_styles,
                &mut self.region_motion.borrow_mut(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use donnatella_dom::{Document, NodeId};
    use donnatella_render::webvtt::{active_text, parse, resolve_source, Source};

    fn default_source(doc: &Document, video: NodeId) -> Option<Source> {
        resolve_source(doc, doc.showing_caption_track(video)?, false)
    }

    #[test]
    fn parses_vtt_and_returns_overlapping_cues_only_within_their_times() {
        let input = "\u{feff}WEBVTT sample\r\n\r\nNOTE --> ignored\r\nignore it\r\n\r\n\
            id\r\n00:00.500 --> 00:01.500 align:start\r\n<v Ada><b>One</b> &amp; two\r\n\r\n\
            00:00:01.000 --> 00:00:02.000\r\nNext line\r\nline two\r\n\r\n\
            00:02.000 --> 00:01.000\r\nbackwards\r\n\r\n\
            00:60.000 --> 01:01.000\r\nbad seconds\r\n";
        let cues = parse(input.as_bytes()).unwrap().cues;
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
        let select = |id| default_source(&doc, doc.get_element_by_id(id).unwrap());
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
            default_source(&doc, video).unwrap().url.to_string(),
            "https://example.test/media/en.vtt"
        );
        doc.set_text_track_mode(tracks[1], TextTrackMode::Showing);
        assert_eq!(
            default_source(&doc, video).unwrap().url.to_string(),
            "https://example.test/media/fr.vtt"
        );
        doc.set_text_track_mode(tracks[0], TextTrackMode::Disabled);
        doc.set_text_track_mode(tracks[1], TextTrackMode::Hidden);
        assert!(default_source(&doc, video).is_none());
    }
}
