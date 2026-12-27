//! Markup-backed text tracks shared by the DOM bindings and video player.

use crate::{Document, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTrackKind {
    Subtitles,
    Captions,
    Descriptions,
    Chapters,
    Metadata,
}

impl TextTrackKind {
    pub const ALL: [Self; 5] = [
        Self::Subtitles,
        Self::Captions,
        Self::Descriptions,
        Self::Chapters,
        Self::Metadata,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Subtitles => "subtitles",
            Self::Captions => "captions",
            Self::Descriptions => "descriptions",
            Self::Chapters => "chapters",
            Self::Metadata => "metadata",
        }
    }

    pub fn is_caption(self) -> bool {
        matches!(self, Self::Subtitles | Self::Captions)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTrackMode {
    Disabled,
    Hidden,
    Showing,
}

impl TextTrackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Hidden => "hidden",
            Self::Showing => "showing",
        }
    }
}

impl Document {
    pub fn enable_text_track_events(&mut self) {
        if self.text_track_changes.is_none() {
            self.text_track_changes = Some(self.text_track_elements().filter_map(|track| {
                self.text_track_parent(track).map(|media| (media, track, true))
            }).collect());
        }
    }

    pub fn take_text_track_changes(&mut self) -> Vec<(NodeId, NodeId, bool)> {
        self.text_track_changes.as_mut().map_or_else(Vec::new, std::mem::take)
    }

    pub(crate) fn record_text_track_change(&mut self, parent: NodeId, child: NodeId, added: bool) {
        if self.text_track_changes.is_some()
            && self.is_html_element(child, "track")
            && (self.is_html_element(parent, "audio") || self.is_html_element(parent, "video"))
        {
            self.text_track_changes.as_mut().unwrap().push((parent, child, added));
        }
    }

    pub fn text_track_elements(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.text_track_nodes.iter().copied()
    }

    pub fn text_track_parent(&self, track: NodeId) -> Option<NodeId> {
        self.parent(track)
            .filter(|&node| self.is_html_element(node, "audio") || self.is_html_element(node, "video"))
    }

    pub fn media_tracks(&self, media: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(media)
            .iter()
            .copied()
            .filter(|&child| self.is_html_element(child, "track"))
    }

    pub fn text_track_kind(&self, track: NodeId) -> TextTrackKind {
        self.get_attribute(track, "kind")
            .map_or(TextTrackKind::Subtitles, |value| {
                TextTrackKind::ALL
                    .into_iter()
                    .find(|kind| kind.as_str().eq_ignore_ascii_case(value))
                    .unwrap_or(TextTrackKind::Metadata)
            })
    }

    pub fn text_track_mode(&self, track: NodeId) -> TextTrackMode {
        self.text_track_modes
            .get(&track)
            .copied()
            .unwrap_or(TextTrackMode::Disabled)
    }

    pub fn set_text_track_mode(&mut self, track: NodeId, mode: TextTrackMode) {
        self.text_track_modes.insert(track, mode);
    }

    fn automatic_caption_track(&self, media: NodeId) -> Option<NodeId> {
        if !self.is_html_element(media, "video") && !self.is_html_element(media, "audio") {
            return None;
        }
        self.media_tracks(media).find(|&track| {
            self.has_attribute(track, "default")
                && self.text_track_kind(track).is_caption()
                && !self.text_track_modes.contains_key(&track)
        })
    }

    pub fn showing_caption_track(&self, media: NodeId) -> Option<NodeId> {
        self.media_tracks(media)
            .find(|&track| {
                self.text_track_kind(track).is_caption()
                    && self.text_track_modes.get(&track) == Some(&TextTrackMode::Showing)
            })
            .or_else(|| self.automatic_caption_track(media))
    }
}
