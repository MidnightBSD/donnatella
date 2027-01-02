//! GStreamer playback for media resources fetched by Donnatella.
use std::sync::{Arc, Mutex};

use donnatella_dom::{Document, NodeId};
use donnatella_js::MediaSeek;
use donnatella_net::{Client, Url};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::{AppSink, AppSrc, AppSrcCallbacks, AppStreamType};
use gstreamer_video::{prelude::VideoFrameExt, VideoFrameRef, VideoInfo};
use gtk4::{gdk, glib, graphene, prelude::*};

use crate::form_state::disclosure_visible;

mod captions;
mod controls;
mod view;
pub(crate) use view::{ControlSeek, MediaView, Scrub};

#[derive(PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) node: NodeId,
    origin: Url,
    cors: Option<donnatella_net::CorsMode>,
    policy: donnatella_dom::Policy,
    urls: Vec<Url>,
    kind: Kind,
    muted: bool,
    looped: bool,
    poster: bool,
    pub(crate) controls: bool,
}

impl Request {
    pub(crate) fn current(&self, doc: &Document) -> Option<Self> {
        let current = resolve_request(doc, self.node)?;
        self.same_resource(&current).then_some(current)
    }

    pub(crate) fn same_resource(&self, other: &Self) -> bool {
        self.node == other.node && self.urls == other.urls && self.kind == other.kind
            && self.cors == other.cors && self.origin == other.origin && self.policy == other.policy
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Audio,
    Video,
}

/// Find supported media at the hit node without consuming clicks on links or
/// fallback descendants inside the element.
pub(crate) fn request(doc: &Document, node: NodeId) -> Option<Request> {
    if !doc.is_live_node(node) || !doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
        || !disclosure_visible(doc, node) {
        return None;
    }
    let initial = node;
    let mut node = node;
    // Fallback links and controls keep their normal interaction.
    loop {
        if doc.is_html_element(node, "a") && doc.has_attribute(node, "href")
            || ["button", "input", "select", "textarea"]
                .iter()
                .any(|name| doc.is_html_element(node, name))
        {
            return None;
        }
        if ["video", "audio", "object", "embed"]
            .iter()
            .any(|name| doc.is_html_element(node, name))
        {
            break;
        }
        node = doc.parent(node)?;
    }
    if node != initial && !doc.is_html_element(node, "object") {
        return None;
    }
    let request = resolve_request(doc, node)?;
    request.controls.then_some(request)
}

pub(crate) fn scripted_request(doc: &Document, node: NodeId) -> Option<Request> {
    if !doc.is_html_element(node, "video") && !doc.is_html_element(node, "audio") {
        return None;
    }
    resolve_request(doc, node)
}

/// The default preload hint prepares metadata without starting playback.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Autoload {
    Metadata,
    Play,
}

pub(crate) fn autoload(doc: &Document) -> Vec<(Request, Autoload)> {
    let mut resources: Vec<_> = doc.get_elements_by_tag_name("*").into_iter().filter_map(|node| {
        if !doc.is_html_element(node, "audio") && !doc.is_html_element(node, "video") {
            return None;
        }
        let policy = if doc.has_attribute(node, "autoplay") {
            Autoload::Play
        } else if doc.get_attribute(node, "preload").is_some_and(|hint| hint.trim().eq_ignore_ascii_case("none")) {
            return None;
        } else {
            Autoload::Metadata
        };
        Some((resolve_request(doc, node)?, policy))
    }).collect();
    resources.sort_by_key(|(_, policy)| std::cmp::Reverse(*policy));
    resources
}

fn resolve_request(doc: &Document, node: NodeId) -> Option<Request> {
    if !doc.is_live_node(node) || !doc.is_in_subtree(node, donnatella_dom::DOCUMENT_NODE)
        || doc.in_dormant_object_declaration(node) || doc.legacy_object_has_classid(node)
    {
        return None;
    }
    let embedded = doc.is_html_element(node, "object") || doc.is_html_element(node, "embed");
    let kind = if doc.is_html_element(node, "video") {
        Kind::Video
    } else if doc.is_html_element(node, "audio") {
        Kind::Audio
    } else if embedded {
        embedded_kind(doc.get_attribute(node, "type")?)?
    } else {
        return None;
    };
    let origin = Url::parse(doc.url.as_deref()?).ok()?;
    let base = donnatella_render::resolve_document_base(doc, Some(&origin)).unwrap_or_else(|| origin.clone());
    let source = |value: &str| {
        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        let url = if embedded {
            crate::embedded::resolve_object_resource_url(doc, node, &base, value)?
        } else {
            Url::parse_with_base_and_encoding(value, Some(&base), doc.character_encoding).ok()?
        };
        match url.scheme() {
            "http" | "https" | "data" => Some(url),
            "file" if origin.scheme() == "file" => Some(url),
            _ => None,
        }
    };
    let attr = if doc.is_html_element(node, "object") {
        "data"
    } else {
        "src"
    };
    let urls: Vec<_> = if let Some(src) = doc.get_attribute(node, attr) {
        source(src).into_iter().collect()
    } else if embedded {
        Vec::new()
    } else {
        doc.children(node)
            .iter()
            .copied()
            .filter(|&child| doc.is_html_element(child, "source"))
            .filter_map(|child| doc.get_attribute(child, "src"))
            .filter_map(source)
            .collect()
    };
    if urls.is_empty() {
        return None;
    }
    Some(Request {
        policy: doc.policy.clone(),
        cors: doc.get_attribute(node, "crossorigin").map(|value| {
            if value.eq_ignore_ascii_case("use-credentials") {
                donnatella_net::CorsMode::UseCredentials
            } else {
                donnatella_net::CorsMode::Anonymous
            }
        }),
        origin,
        node,
        urls,
        kind,
        muted: doc.has_attribute(node, "muted"),
        looped: doc.has_attribute(node, "loop"),
        poster: doc.get_attribute(node, "poster").is_some_and(|poster| !poster.trim().is_empty()),
        controls: embedded || doc.has_attribute(node, "controls"),
    })
}

fn embedded_kind(value: &str) -> Option<Kind> {
    let mime = value.split(';').next()?.trim().to_ascii_lowercase();
    match mime.as_str() {
        "video/webm" | "video/mp4" | "video/ogg" | "video/x-matroska" | "video/x-msvideo" => {
            Some(Kind::Video)
        }
        "audio/webm" | "audio/mp4" | "audio/ogg" | "audio/mpeg" | "audio/wav" | "audio/x-wav"
        | "audio/flac" => Some(Kind::Audio),
        _ => None,
    }
}

pub(crate) fn fetch(request: &Request) -> Result<Vec<u8>, String> {
    let client = Client {
        policy: donnatella_net::ResourcePolicy::default().for_document(&request.origin.to_string())
            .with_csp(&request.policy).destination("media-src"),
        cookies: Some(crate::store()),
        ..Client::default()
    };
    for url in &request.urls {
        let body = match url.scheme() {
            "http" | "https" => match request.cors {
                Some(mode) => donnatella_net::fetch_cors_with(
                    &client, url, Some(&request.origin), mode, request.policy.sandboxed_origin(),
                ),
                None => donnatella_net::fetch_http_with(&client, &url.to_string()),
            },
            _ => donnatella_net::fetch_with(&client, &url.to_string()),
        };
        let Ok(response) = body else { continue };
        if (200..300).contains(&response.status) && is_media_file(&response.body) {
            return Ok(response.body);
        }
    }
    Err("No supported media resource could be loaded".into())
}

// Playback consumes self-contained media. Playlist text and manifests can
// direct a GStreamer demuxer to perform its own network requests.
fn is_media_file(bytes: &[u8]) -> bool {
    bytes.starts_with(b"OggS") || bytes.starts_with(b"fLaC") || bytes.starts_with(b"ID3")
        || bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) // EBML (Matroska/WebM)
        || bytes.get(4..8) == Some(b"ftyp")
        || bytes.starts_with(b"RIFF") && matches!(bytes.get(8..12), Some(b"WAVE" | b"AVI "))
        || bytes.first() == Some(&0xff) && bytes.get(1).is_some_and(|b| b & 0xe0 == 0xe0)
}

fn attach_source(source: &AppSrc, bytes: Arc<[u8]>) {
    source.set_format(gst::Format::Bytes);
    source.set_stream_type(AppStreamType::Seekable);
    source.set_size(bytes.len() as i64);
    let offset = Arc::new(Mutex::new(0usize));
    let seek = offset.clone();
    let size = bytes.len();
    source.set_callbacks(
        AppSrcCallbacks::builder()
            .need_data(move |source, requested| {
                let mut offset = offset.lock().unwrap();
                if *offset >= bytes.len() {
                    let _ = source.end_of_stream();
                    return;
                }
                let length = if requested == 0 || requested == u32::MAX {
                    64 * 1024
                } else {
                    requested as usize
                };
                let end = offset.saturating_add(length).min(bytes.len());
                let buffer = gst::Buffer::from_slice(bytes[*offset..end].to_vec());
                *offset = end;
                drop(offset);
                let _ = source.push_buffer(buffer);
            })
            .seek_data(move |_, position| {
                let Ok(position) = usize::try_from(position) else {
                    return false;
                };
                if position > size {
                    return false;
                }
                *seek.lock().unwrap() = position;
                true
            })
            .build(),
    );
}

pub(crate) struct PendingLoad {
    pub(crate) request: Arc<Request>,
    pub(crate) playing: bool,
}

pub(crate) enum MediaResult {
    Play(PlayResult),
    SeekFailed { node: NodeId, id: u64 },
    LoadFailed(NodeId),
}

pub(crate) struct PlayResult {
    pub(crate) node: NodeId,
    pub(crate) id: u64,
    pub(crate) result: Result<(), (&'static str, String)>,
}

#[derive(Clone)]
pub(crate) struct ClockSample {
    pub(crate) request: Arc<Request>,
    pub(crate) seconds: f64,
    pub(crate) duration: Option<f64>,
    pub(crate) ready_state: u16,
    pub(crate) seekable: Option<(f64, f64)>,
    pub(crate) playing: bool,
    pub(crate) ended: bool,
    pub(crate) completed_seek: Option<u64>,
}

impl ClockSample {
    pub(crate) fn same_state(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.request, &other.request) && self.seconds == other.seconds
            && self.completed_seek == other.completed_seek && self.duration == other.duration
            && self.seekable == other.seekable && self.ready_state == other.ready_state && self.playing == other.playing && self.ended == other.ended
    }
}

pub(crate) struct Player {
    pipeline: gst::Element,
    sink: AppSink,
    pub(crate) request: Arc<Request>,
    pub(crate) bounds: [f64; 4],
    pub(crate) texture: Option<gdk::MemoryTexture>,
    pub(crate) playing: bool,
    pub(crate) controls: bool,
    kind: Kind,
    looped: bool,
    ended: bool,
    position: Option<gst::ClockTime>,
    queued_seek: Option<MediaSeek>,
    seeking: Option<(u64, gst::ClockTime)>,
    completed_seek: Option<u64>,
    seekable: Option<(f64, f64)>,
    failed_seek: Option<u64>,
    initial_seek: bool,
    reached_playing: bool,
    show_frame: bool,
    captions: Option<captions::Overlay>,
}

impl Player {
    pub(crate) fn start(
        request: Arc<Request>,
        bytes: Vec<u8>,
        bounds: [f64; 4],
        playing: bool,
        seek: Option<MediaSeek>,
    ) -> Result<Self, String> {
        gst::init().map_err(|error| error.to_string())?;
        let sink = AppSink::builder()
            .caps(
                &gst::Caps::builder("video/x-raw")
                    .field("format", "RGBA")
                    .build(),
            )
            .max_buffers(2)
            .drop(true)
            .wait_on_eos(false)
            .build();
        let pipeline = gst::ElementFactory::make("playbin")
            .property("uri", "appsrc://donnatella")
            .property("video-sink", &sink)
            .property("mute", request.muted)
            .build()
            .map_err(|error| error.to_string())?;
        let bytes: Arc<[u8]> = bytes.into();
        pipeline.connect("source-setup", false, move |values| {
            let element = values
                .get(1)
                .and_then(|value| value.get::<gst::Element>().ok())?;
            if let Ok(source) = element.downcast::<AppSrc>() {
                attach_source(&source, bytes.clone());
            }
            None
        });
        let initial_state = if playing && seek.is_none() { gst::State::Playing } else { gst::State::Paused };
        let player = Self {
            pipeline,
            sink,
            request: request.clone(),
            bounds,
            texture: None,
            playing,
            controls: request.controls,
            kind: request.kind,
            looped: request.looped,
            ended: false,
            position: None,
            queued_seek: seek,
            seeking: None,
            completed_seek: None,
            seekable: None,
            failed_seek: None,
            initial_seek: seek.is_some(),
            reached_playing: false,
            show_frame: playing || seek.is_some() || !request.poster,
            captions: None,
        };
        player.pipeline.set_state(initial_state).map_err(|error| error.to_string())?;
        Ok(player)
    }

    pub(crate) fn set_captions(&mut self, frame: Arc<donnatella_render::webvtt::CaptionFrame>) {
        self.captions = Some(captions::Overlay::new(frame, self.captions.take()));
    }

    pub(crate) fn toggle(&mut self) -> Result<(), String> {
        self.set_playing(!self.playing)
    }

    pub(crate) fn set_playing(&mut self, playing: bool) -> Result<(), String> {
        if playing == self.playing {
            return Ok(());
        }
        self.show_frame |= playing;
        if self.initial_seek {
            self.playing = playing;
            return Ok(());
        }
        if playing && self.ended {
            self.pipeline
                .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO)
                .map_err(|error| error.to_string())?;
            self.ended = false;
        }
        let next = if playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        self.pipeline
            .set_state(next)
            .map_err(|error| error.to_string())?;
        self.playing = playing;
        self.reached_playing = false;
        Ok(())
    }

    pub(crate) fn queue_seek(&mut self, seek: MediaSeek) {
        self.queued_seek = Some(seek);
        self.show_frame = true;
    }

    fn send_seek(&mut self, seek: MediaSeek) -> Result<(), String> {
        let (start, end) = self.seekable.unwrap_or_else(|| (0.0,
            self.pipeline.query_duration::<gst::ClockTime>().map_or(f64::INFINITY, |duration| duration.seconds_f64())));
        let target = gst::ClockTime::try_from_seconds_f64(seek.seconds.clamp(start, end))
            .unwrap_or(gst::ClockTime::MAX);
        self.pipeline.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, target)
            .map_err(|error| error.to_string())?;
        self.ended = false;
        self.seeking = Some((seek.id, target));
        Ok(())
    }

    pub(crate) fn take_failed_seek(&mut self) -> Option<u64> {
        self.failed_seek.take()
    }

    fn resume_after_initial_seek(&mut self) -> Result<(), String> {
        if std::mem::take(&mut self.initial_seek) && self.playing {
            self.pipeline.set_state(gst::State::Playing).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn toolbar(&self) -> Option<controls::Toolbar> {
        let bounds = self.bounds.map(|coordinate| coordinate as f32);
        (self.controls && bounds[2] > 0.0 && bounds[3] > 0.0)
            .then(|| controls::Toolbar::new(bounds, self.kind == Kind::Audio, self.seekable))
    }

    fn timeline(&self) -> Option<controls::Timeline> {
        self.toolbar()?.timeline
    }

    fn displayed_seconds(&self) -> f64 {
        if let Some(seek) = self.queued_seek {
            seek.seconds
        } else {
            self.seeking.map(|(_, target)| target).or(self.position)
                .map_or(0.0, |position| position.seconds_f64())
        }
    }

    pub(crate) fn snapshot(&self, snapshot: &gtk4::Snapshot, widget: &impl IsA<gtk4::Widget>,
        preview: Option<f64>, timeline_focused: bool)
    {
        let [x, y, width, height] = self.bounds.map(|value| value as f32);
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let bounds = graphene::Rect::new(x, y, width, height);
        snapshot.push_clip(&bounds);
        let texture = self.texture.as_ref().filter(|_| self.show_frame);
        if self.kind == Kind::Audio || texture.is_some() {
            snapshot.append_color(&gdk::RGBA::BLACK, &bounds);
        }
        let mut viewport = captions::Rect { x, y, width, height };
        if let Some(texture) = texture {
            let natural_width = texture.width() as f32;
            let natural_height = texture.height() as f32;
            let scale = (width / natural_width).min(height / natural_height);
            let draw_width = natural_width * scale;
            let draw_height = natural_height * scale;
            viewport = captions::Rect {
                x: x + (width - draw_width) / 2.0,
                y: y + (height - draw_height) / 2.0,
                width: draw_width,
                height: draw_height,
            };
            snapshot.append_texture(texture, &graphene::Rect::new(
                viewport.x, viewport.y, viewport.width, viewport.height,
            ));
        }
        let toolbar = self.toolbar();
        if self.kind == Kind::Video && !self.ended {
            if let Some(captions) = &self.captions {
                let controls = toolbar.as_ref().map_or(
                    captions::Rect { x, y: y + height, width, height: 0.0 }, |bar| bar.bounds,
                );
                captions.paint(snapshot, widget, viewport, controls);
            }
        }
        if let Some(toolbar) = toolbar {
            toolbar.paint(snapshot, widget, self.playing,
                preview.unwrap_or_else(|| self.displayed_seconds()), timeline_focused);
        }
        snapshot.pop();
    }

    fn query_seekable(&self) -> Option<(f64, f64)> {
        use gst::GenericFormattedValue::Time;

        let mut query = gst::query::Seeking::new(gst::Format::Time);
        if !self.pipeline.query(&mut query) {
            return None;
        }
        let (true, Time(Some(start)), Time(end)) = query.result() else {
            return None;
        };
        let end = end.or_else(|| self.pipeline.query_duration::<gst::ClockTime>())?;
        (start <= end).then(|| (start.seconds_f64(), end.seconds_f64()))
    }

    pub(crate) fn clock(&self) -> Option<ClockSample> {
        let position = self.position?;
        let duration = self.pipeline.query_duration::<gst::ClockTime>().map(|time| time.seconds_f64());
        let ready_state = if self.texture.is_some()
            || self.kind == Kind::Audio && self.pipeline.current_state() >= gst::State::Paused
        {
            4
        } else {
            u16::from(duration.is_some())
        };
        Some(ClockSample {
            request: self.request.clone(),
            seconds: position.seconds_f64(),
            duration,
            ready_state,
            seekable: self.seekable,
            playing: self.playing && self.reached_playing,
            ended: self.ended,
            completed_seek: self.completed_seek,
        })
    }

    pub(crate) fn update(&mut self) -> Result<bool, String> {
        let prior_position = self.position;
        let mut redraw = false;
        let mut seek_done = false;
        if let Some(bus) = self.pipeline.bus() {
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(error) => return Err(error.error().to_string()),
                    gst::MessageView::AsyncDone(_) if message.src() == Some(self.pipeline.upcast_ref::<gst::Object>()) => {
                        seek_done = self.seeking.is_some();
                    }
                    gst::MessageView::Eos(_) if self.seeking.is_some() => {
                        seek_done = true;
                        self.ended = self.playing;
                        self.playing = false;
                        redraw = true;
                    }
                    gst::MessageView::Eos(_) if self.looped => {
                        self.pipeline
                            .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO)
                            .map_err(|error| error.to_string())?;
                    }
                    gst::MessageView::Eos(_) => {
                        self.ended = true;
                        self.playing = false;
                        redraw = true;
                    }
                    _ => {}
                }
            }
        }
        let state = self.pipeline.current_state();
        if state == gst::State::Playing && self.playing {
            self.reached_playing = true;
        }
        let frame = if state == gst::State::Paused {
            self.sink.try_pull_preroll(gst::ClockTime::ZERO)
        } else {
            self.sink.try_pull_sample(gst::ClockTime::ZERO)
        };
        if let Some(texture) = frame.as_ref().and_then(video_texture) {
            self.texture = Some(texture);
            redraw = true;
        }

        let completed = if seek_done { self.seeking.take() } else { None };
        if let Some((id, target)) = completed {
            self.position = Some(target);
            redraw = true;
            if self.queued_seek.is_none() {
                self.completed_seek = Some(id);
                self.resume_after_initial_seek()?;
            }
        } else if self.seeking.is_none() {
            self.position = self.pipeline.query_position::<gst::ClockTime>().or(self.position);
        }
        if self.seeking.is_none() && self.position.is_some() {
            if self.seekable.is_none() {
                self.seekable = self.query_seekable();
                redraw |= self.seekable.is_some();
            }
            if let Some(seek) = self.queued_seek.take() {
                if self.send_seek(seek).is_err() {
                    self.failed_seek = Some(seek.id);
                    self.resume_after_initial_seek()?;
                }
            }
        }
        let captions_moving = self.bounds[2] > 0.0 && self.bounds[3] > 0.0
            && self.captions.as_ref().is_some_and(captions::Overlay::needs_frame);
        Ok(redraw || captions_moving || self.controls && self.seekable.is_some() && self.position != prior_position)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn video_texture(sample: &gst::Sample) -> Option<gdk::MemoryTexture> {
    let info = VideoInfo::from_caps(sample.caps()?).ok()?;
    let frame = VideoFrameRef::from_buffer_ref_readable(sample.buffer()?, &info).ok()?;
    let width = i32::try_from(info.width()).ok()?;
    let height = i32::try_from(info.height()).ok()?;
    let stride = usize::try_from(*frame.plane_stride().first()?).ok()?;
    let length = stride.checked_mul(height as usize)?;
    let data = frame.plane_data(0).ok()?.get(..length)?;
    if width <= 0 || height <= 0 || stride < (width as usize).checked_mul(4)? {
        return None;
    }
    Some(gdk::MemoryTexture::new(
        width,
        height,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from(data),
        stride,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_cors_mode_invalidates_previous_load() {
        let mut doc = donnatella_html::parse("<video id=v src=movie.webm></video>");
        doc.set_url(Some("https://page.test/".into()));
        let node = doc.get_element_by_id("v").unwrap();
        let initial = resolve_request(&doc, node).unwrap();
        doc.set_attribute(node, "crossorigin", "");
        let anonymous = resolve_request(&doc, node).unwrap();
        assert_eq!(anonymous.cors, Some(donnatella_net::CorsMode::Anonymous));
        assert!(!initial.same_resource(&anonymous));
        doc.set_attribute(node, "crossorigin", "use-credentials");
        assert!(!anonymous.same_resource(&resolve_request(&doc, node).unwrap()));
    }

    #[test]
    fn automatic_selection_prioritizes_autoplay_over_metadata_and_respects_preload_none() {
        let mut doc = donnatella_html::parse(
            "<video id=metadata src=one.webm preload=metadata></video>
             <video id=idle src=two.webm preload=none></video>
             <video id=autoplay autoplay src=three.webm preload=none></video>
             <video id=empty autoplay src=''></video>
             <video id=default><source src=four.webm></video>
             <object type=video/webm data=five.webm></object>",
        );
        doc.set_url(Some("https://example.test/page".into()));
        let resources = autoload(&doc);
        assert_eq!(resources.len(), 3);
        assert!(resources[0].1 == Autoload::Play);
        assert_eq!(Some(resources[0].0.node), doc.get_element_by_id("autoplay"));
        assert_eq!(Some(resources[1].0.node), doc.get_element_by_id("metadata"));
        assert_eq!(Some(resources[2].0.node), doc.get_element_by_id("default"));
    }

    #[test]
    fn media_sources_preserve_order_and_reject_local_files_from_remote_pages() {
        let mut doc = donnatella_html::parse(
            "<video controls muted loop id=v><source src=file:///tmp/movie.webm>
             <source src=first.webm><source src=second.mp4></video>
             <video controls id=override src=selected.webm><source src=ignored.webm></video>",
        );
        doc.url = Some("https://example.test/media/page.html".into());
        let first = request(&doc, doc.get_element_by_id("v").unwrap()).unwrap();
        assert_eq!(
            first.urls.iter().map(Url::to_string).collect::<Vec<_>>(),
            [
                "https://example.test/media/first.webm",
                "https://example.test/media/second.mp4"
            ],
        );
        assert!(first.muted && first.looped);
        let direct = request(&doc, doc.get_element_by_id("override").unwrap()).unwrap();
        assert_eq!(
            direct.urls[0].to_string(),
            "https://example.test/media/selected.webm"
        );
        assert_eq!(direct.urls.len(), 1);
        assert!(!is_media_file(b"#EXTM3U"));
    }

    #[test]
    fn media_sources_use_the_document_query_encoding() {
        for (encoding, query) in [
            ("windows-1252", "%E5"),
            ("windows-1251", "%26%23229%3B"),
            ("UTF-8", "%C3%A5"),
        ] {
            let mut doc = donnatella_html::parse(
                "<!doctype html><base href='/assets/'>
                 <audio id=audio src='songå.ogg?q=å#å'></audio>
                 <video id=video src='movieå.webm?q=å#å'></video>
                 <video id=source><source src='alternateå.mp4?q=å#å'></video>",
            );
            doc.set_url(Some("https://example.test/media/page.html".into()));
            doc.character_encoding = encoding;
            for (id, path) in [
                ("audio", "song%C3%A5.ogg"),
                ("video", "movie%C3%A5.webm"),
                ("source", "alternate%C3%A5.mp4"),
            ] {
                let node = doc.get_element_by_id(id).unwrap();
                let request = scripted_request(&doc, node).unwrap();
                assert_eq!(
                    request.urls.iter().map(Url::to_string).collect::<Vec<_>>(),
                    [format!("https://example.test/assets/{path}?q={query}#%C3%A5")],
                );
            }
        }
    }

    #[test]
    fn media_resolves_base_and_rejects_stale_or_replaced_elements() {
        let mut doc = donnatella_html::parse("<!doctype html><base href='/assets/'><video id=v controls src=movie.webm></video>");
        doc.url = Some("https://example.test/media/page.html".into());
        let node = doc.get_element_by_id("v").unwrap();
        let original = request(&doc, node).unwrap();
        assert_eq!(original.urls[0].to_string(), "https://example.test/assets/movie.webm");
        assert_eq!(original.current(&doc).map(|request| request.node), Some(node));
        doc.set_attribute(node, "src", "changed.webm");
        assert_eq!(original.current(&doc).map(|request| request.node), None);
        doc.set_attribute(node, "src", "movie.webm");
        let replacement = doc.clone_node(node, true);
        let parent = doc.parent(node).unwrap();
        doc.insert_before(parent, replacement, Some(node));
        doc.detach(node);
        assert_eq!(original.current(&doc).map(|request| request.node), None);
        let base = doc.get_elements_by_tag_name("base")[0];
        doc.set_attribute(base, "href", "file:///tmp/");
        assert!(request(&doc, replacement).is_none());
    }

    #[test]
    fn object_media_honors_legacy_classid_fallback_and_ignores_it_in_html5() {
        let markup = r#"<body><object id="video" type="video/webm" data="/movie.webm"></object></body>"#;
        let xhtml = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml">{markup}</html>"#);
        for (mut doc, legacy) in [
            (donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4), true),
            (donnatella_xml::parse(&xhtml).unwrap(), true),
            (donnatella_html::parse(markup), false),
        ] {
            doc.set_url(Some("https://example.test/parent".into()));
            let node = doc.get_element_by_id("video").unwrap();
            let native = resolve_request(&doc, node).unwrap();
            let revision = doc.object_resource_revision(node);
            doc.set_attribute(node, "classid", "/unsupported");
            assert_eq!(native.current(&doc).is_none(), legacy);
            assert_eq!(resolve_request(&doc, node).is_none(), legacy);
            assert_eq!(doc.object_resource_revision(node) != revision, legacy);
        }
    }

    #[test]
    fn object_and_embed_media_keep_fallback_links_and_reject_unsupported_types() {
        let mut doc = donnatella_html::parse("<object id=o type='video/webm; codecs=vp8' data='movie.webm?q=å'><span id=s>Play</span><a id=a href='fallback'>Fallback</a></object><embed id=e type='audio/ogg' src='sound.ogg?q=å'><object id=u type='application/pdf' data='x.pdf'>PDF</object><embed id=bad type='video/webm' src='file:///tmp/x.webm'>");
        doc.url = Some("https://example.test/page".into());
        doc.character_encoding = "windows-1252";
        let object = request(&doc, doc.get_element_by_id("s").unwrap()).unwrap();
        assert!(object.kind == Kind::Video);
        assert_eq!(
            object.urls[0].to_string(),
            "https://example.test/movie.webm?q=%E5"
        );
        assert!(request(&doc, doc.get_element_by_id("a").unwrap()).is_none());
        let embed = request(&doc, doc.get_element_by_id("e").unwrap()).unwrap();
        assert!(embed.kind == Kind::Audio);
        assert_eq!(embed.urls[0].to_string(), "https://example.test/sound.ogg?q=%E5");
        assert!(request(&doc, doc.get_element_by_id("u").unwrap()).is_none());
        assert!(request(&doc, doc.get_element_by_id("bad").unwrap()).is_none());
    }
}
